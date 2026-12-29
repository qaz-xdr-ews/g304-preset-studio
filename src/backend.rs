//! Restricted G304 HID++ transport. No mode, directory, macro or firmware writes.
//! The native macOS second whitelist is compiled statically into this executable.
use crate::engine::{Device, Snapshot, crc_ok};

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use std::fmt;
    use std::process::Command;
    use std::sync::{Mutex, MutexGuard};
    use std::time::{Duration, Instant};

    static OPEN_LOCK: Mutex<()> = Mutex::new(());
    const ROOT: u16 = 0;
    const FIRMWARE: u16 = 0x0003;
    const NAME: u16 = 0x0005;
    const BATTERY: u16 = 0x1000;
    const ONBOARD: u16 = 0x8100;
    const SW_ID: u8 = 0x0b;
    const SLOT: u8 = 1;
    const SIZE: usize = 255;

    unsafe extern "C" {
        fn open_shared() -> i32;
        fn receiver_registry_id() -> u64;
        fn query(buf: *const u8, n: i32) -> i32;
        fn answer(dst: *mut u8, timeout: i32) -> i32;
        fn load_plan(old: *const u8, candidate: *const u8, n: i32) -> i32;
        fn arm_profile(which: i32) -> i32;
        fn write_progress() -> i32;
        fn shut();
    }

    #[derive(Debug)]
    enum ProtocolError {
        Receiver(u8),
        Hidpp(u8),
        Timeout,
        Transport(String),
        Format(String),
    }
    impl fmt::Display for ProtocolError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self {
                Self::Receiver(c) => write!(f, "接收器 HID++1 错误 0x{c:02x}"),
                Self::Hidpp(c) => write!(f, "HID++2 错误 0x{c:02x}"),
                Self::Timeout => write!(f, "鼠标无响应，请唤醒后再读取"),
                Self::Transport(s) | Self::Format(s) => f.write_str(s),
            }
        }
    }
    type PResult<T> = Result<T, ProtocolError>;

    fn frame(idx: u8, function: u8, params: &[u8]) -> PResult<[u8; 20]> {
        if function > 15 || params.len() > 16 {
            return Err(ProtocolError::Format("HID++ 长报告参数非法".into()));
        }
        let mut msg = [0u8; 20];
        msg[..4].copy_from_slice(&[0x11, SLOT, idx, (function << 4) | SW_ID]);
        msg[4..4 + params.len()].copy_from_slice(params);
        Ok(msg)
    }

    fn write_frames(idx: u8, data: &[u8]) -> PResult<Vec<[u8; 20]>> {
        if data.len() != SIZE || idx == 0 {
            return Err(ProtocolError::Format(
                "目标必须为 255 字节已识别配置扇区".into(),
            ));
        }
        let mut frames = vec![frame(idx, 6, &[0, 1, 0, 0, 0, 255])?];
        for chunk in data.chunks(16) {
            frames.push(frame(idx, 7, chunk)?);
        }
        frames.push(frame(idx, 8, &[])?);
        Ok(frames)
    }

    // Independently gate all ordinary frames before the C whitelist.
    fn allowed_read(feature: u16, function: u8, params: &[u8]) -> bool {
        match (feature, function) {
            (ROOT, 0) => {
                params.len() == 2
                    && matches!(
                        u16::from_be_bytes([params[0], params[1]]),
                        FIRMWARE | NAME | BATTERY | ONBOARD
                    )
            }
            (ROOT, 1) => params == [0, 0, 0x5a],
            (FIRMWARE, 0) => params.len() == 1 && params[0] <= 2,
            (NAME, 0) | (BATTERY, 0) | (ONBOARD, 0 | 2 | 4) => params.is_empty(),
            (NAME, 1) => params.len() == 1,
            (ONBOARD, 5) => {
                params.len() == 4
                    && u16::from_be_bytes([params[0], params[1]]) <= 5
                    && u16::from_be_bytes([params[2], params[3]]) <= 239
            }
            _ => false,
        }
    }

    fn parse_reply(sent: &[u8; 20], reply: &[u8]) -> PResult<Option<Vec<u8>>> {
        if reply.len() < 4 || !matches!(reply[0], 0x10 | 0x11) || reply[1] != SLOT {
            return Ok(None);
        }
        if reply[0] == 0x10
            && reply.len() >= 6
            && reply[2] == 0x8f
            && reply[3] == sent[2]
            && reply[4] == sent[3]
        {
            return Err(ProtocolError::Receiver(reply[5]));
        }
        if reply.len() >= 6 && reply[2] == 0xff && reply[3] == sent[2] && reply[4] == sent[3] {
            return Err(ProtocolError::Hidpp(reply[5]));
        }
        if reply[2] == sent[2] && reply[3] == sent[3] {
            return Ok(Some(reply[4..].to_vec()));
        }
        Ok(None)
    }

    fn request(msg: &[u8; 20]) -> PResult<Vec<u8>> {
        let rc = unsafe { query(msg.as_ptr(), 20) };
        if rc != 0 {
            return Err(ProtocolError::Transport(format!(
                "IOKit 传输请求失败：0x{:08x}",
                rc as u32
            )));
        }
        let deadline = Instant::now() + Duration::from_millis(1200);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(ProtocolError::Timeout);
            }
            let mut reply = [0u8; 64];
            let n = unsafe { answer(reply.as_mut_ptr(), left.as_millis().max(1).min(1200) as i32) };
            if n < 0 || n > 64 {
                return Err(ProtocolError::Format("IOKit 回复长度非法".into()));
            }
            if let Some(data) = parse_reply(msg, &reply[..n as usize])? {
                return Ok(data);
            }
        }
    }

    struct MacDevice {
        _lock: MutexGuard<'static, ()>,
        registry: u64,
        indices: BTreeMap<u16, u8>,
        attempts: u8,
        original: Option<Vec<u8>>,
        failed: bool,
    }

    impl Drop for MacDevice {
        fn drop(&mut self) {
            unsafe {
                shut();
            }
        }
    }

    impl MacDevice {
        fn open() -> Result<Self, String> {
            let lock = OPEN_LOCK
                .try_lock()
                .map_err(|_| "已有 G304 事务在进行".to_string())?;
            let rc = unsafe { open_shared() };
            if rc != 0 {
                unsafe {
                    shut();
                }
                return Err(format!(
                    "无法非独占打开唯一 C53F 厂商接口 ({rc})。请检查接收器和输入监控授权"
                ));
            }
            let registry = unsafe { receiver_registry_id() };
            if registry == 0 {
                unsafe {
                    shut();
                }
                return Err("接收器身份为空".into());
            }
            Ok(Self {
                _lock: lock,
                registry,
                indices: BTreeMap::new(),
                attempts: 0,
                original: None,
                failed: false,
            })
        }

        fn feature_index(&mut self, feature: u16) -> PResult<u8> {
            if feature == ROOT {
                return Ok(0);
            }
            if let Some(idx) = self.indices.get(&feature) {
                return Ok(*idx);
            }
            let data = self.call(ROOT, 0, &feature.to_be_bytes())?;
            let idx = *data
                .first()
                .ok_or_else(|| ProtocolError::Format("feature index 回复过短".into()))?;
            if idx == 0 {
                return Err(ProtocolError::Hidpp(9));
            }
            if self.indices.values().any(|v| *v == idx) {
                return Err(ProtocolError::Format("HID++ feature index 冲突".into()));
            }
            self.indices.insert(feature, idx);
            Ok(idx)
        }

        fn call(&mut self, feature: u16, function: u8, params: &[u8]) -> PResult<Vec<u8>> {
            if !allowed_read(feature, function, params) {
                return Err(ProtocolError::Format("拒绝非白名单只读命令".into()));
            }
            // Resolve root inline rather than recursively calling feature_index(ROOT).
            let idx = if feature == ROOT {
                0
            } else {
                self.feature_index(feature)?
            };
            request(&frame(idx, function, params)?)
        }

        fn identify(&mut self) -> PResult<()> {
            if unsafe { receiver_registry_id() } != self.registry || self.registry == 0 {
                return Err(ProtocolError::Format("接收器身份已变化".into()));
            }
            let ping = self.call(ROOT, 1, &[0, 0, 0x5a])?;
            if ping.len() < 3 || ping[0] < 2 || ping[2] != 0x5a {
                return Err(ProtocolError::Format("非预期 HID++2 设备".into()));
            }
            let mut ids = BTreeSet::new();
            for entity in 0..=2 {
                let r = match self.call(FIRMWARE, 0, &[entity]) {
                    Ok(r) => r,
                    Err(ProtocolError::Hidpp(_)) if entity > 0 => break,
                    Err(e) => return Err(e),
                };
                for off in [7usize, 9, 11] {
                    if r.len() > off + 1 {
                        let id = u16::from_be_bytes([r[off], r[off + 1]]);
                        if id != 0 {
                            ids.insert(id);
                        }
                    }
                }
            }
            let length = self
                .call(NAME, 0, &[])?
                .first()
                .copied()
                .ok_or_else(|| ProtocolError::Format("设备名称回复过短".into()))?
                as usize;
            if length == 0 || length > 128 {
                return Err(ProtocolError::Format("设备名称长度异常".into()));
            }
            let mut name = Vec::new();
            while name.len() < length {
                let part = self.call(NAME, 1, &[name.len() as u8])?;
                let count = (length - name.len()).min(part.len());
                if count == 0 {
                    return Err(ProtocolError::Format("设备名称数据不完整".into()));
                }
                name.extend_from_slice(&part[..count]);
            }
            let name = String::from_utf8_lossy(&name).to_ascii_uppercase();
            if ids != BTreeSet::from([0x4074]) || (!name.contains("G304") && !name.contains("G305"))
            {
                return Err(ProtocolError::Format(format!(
                    "设备型号验证失败：{name} {ids:?}"
                )));
            }
            Ok(())
        }

        // Read the tail at offset 239, then retain bytes 240..254.
        // A blank macro may return HID++2 error 2 at the FIRST chunk only.
        fn sector(&mut self, sector: u16, blank_allowed: bool) -> PResult<Option<Vec<u8>>> {
            let mut buf = Vec::with_capacity(SIZE);
            for off in (0..SIZE).step_by(16) {
                let at = off.min(SIZE - 16);
                let s = sector.to_be_bytes();
                let o = (at as u16).to_be_bytes();
                let chunk = match self.call(ONBOARD, 5, &[s[0], s[1], o[0], o[1]]) {
                    Ok(r) => r,
                    Err(ProtocolError::Hidpp(2)) if blank_allowed && off == 0 => return Ok(None),
                    Err(e) => return Err(e),
                };
                if chunk.len() < 16 {
                    return Err(ProtocolError::Format("扇区读取不完整".into()));
                }
                let n = 16.min(SIZE - off);
                buf.extend_from_slice(&chunk[off - at..off - at + n]);
            }
            Ok(Some(buf))
        }

        fn capture_snapshot(&mut self) -> PResult<Snapshot> {
            self.identify()?;
            let mut info = self.call(ONBOARD, 0, &[])?;
            info.truncate(16);
            if info.len() != 16
                || info[0] != 1
                || info[1] != 3
                || info[3] != 1
                || info[5] != 6
                || info[6] != 6
                || u16::from_be_bytes([info[7], info[8]]) != 255
                || info[9] & 3 != 2
            {
                return Err(ProtocolError::Format("不支持的 G304 板载布局".into()));
            }
            let mode = self
                .call(ONBOARD, 2, &[])?
                .first()
                .copied()
                .ok_or_else(|| ProtocolError::Format("模式回复过短".into()))?;
            let current = self.call(ONBOARD, 4, &[])?;
            if current.len() < 2 {
                return Err(ProtocolError::Format("当前扇区回复过短".into()));
            }
            let current_sector = u16::from_be_bytes([current[0], current[1]]);
            let directory = self
                .sector(0, false)?
                .ok_or_else(|| ProtocolError::Format("目录不存在".into()))?;
            if !crc_ok(&directory) {
                return Err(ProtocolError::Format(
                    "目录 CRC 错误，不写入或重建目录".into(),
                ));
            }
            let profile = self
                .sector(1, false)?
                .ok_or_else(|| ProtocolError::Format("配置不存在".into()))?;
            let mut macros = BTreeMap::new();
            for sector in 2..=5 {
                if let Some(bytes) = self.sector(sector, true)? {
                    macros.insert(sector, bytes);
                }
            }
            let battery = match self.call(BATTERY, 0, &[]) {
                Ok(response) => response.first().copied().filter(|b| *b <= 100),
                Err(_) => None,
            };
            Ok(Snapshot {
                info,
                directory,
                profile,
                macros,
                mode,
                current_sector,
                identity: format!("IOKit/C53F/{}/slot1/WPID4074", self.registry),
                battery,
            })
        }

        fn perform_write(&mut self, old: &[u8], new: &[u8], rollback: bool) -> Result<(), String> {
            if self.failed || self.attempts != u8::from(rollback) || self.attempts > 1 {
                return Err("写入次数限制或前次结果不明确；停止".into());
            }
            if old.len() != SIZE || new.len() != SIZE || !crc_ok(new) {
                return Err("写入扇区长度或目标 CRC 错误".into());
            }
            if !rollback {
                if !crc_ok(old)
                    || old.iter().zip(new).enumerate().any(|(i, (a, b))| {
                        a != b
                            && !(32..56).contains(&i)
                            && !(96..120).contains(&i)
                            && !matches!(i, 253 | 254)
                    })
                {
                    return Err("原始 CRC 错误或候选变更超出两层按键区".into());
                }
            } else if self.original.as_deref() != Some(new) {
                return Err("恢复只能精确写回本事务原始配置".into());
            }
            check_host_software()?;
            self.identify().map_err(|e| e.to_string())?;
            let idx = self.feature_index(ONBOARD).map_err(|e| e.to_string())?;
            let frames = write_frames(idx, new).map_err(|e| e.to_string())?;
            if !rollback {
                let loaded = unsafe { load_plan(old.as_ptr(), new.as_ptr(), SIZE as i32) };
                if loaded != 0 {
                    return Err(format!("IOKit 白名单拒绝候选 ({loaded})"));
                }
                self.original = Some(old.to_vec());
            }
            if unsafe { arm_profile(i32::from(rollback)) } != 0 {
                return Err("IOKit 白名单拒绝事务顺序".into());
            }
            self.attempts += 1;
            for (i, msg) in frames.iter().enumerate() {
                if let Err(e) = request(msg) {
                    self.failed = true;
                    return Err(format!(
                        "写入 ACK 不完整（第 {} / 18 帧）：{e}；停止，不盲重试",
                        i + 1
                    ));
                }
                if unsafe { write_progress() } != i as i32 + 1 {
                    self.failed = true;
                    return Err("IOKit 写入序列未完整确认；停止".into());
                }
            }
            Ok(())
        }
    }

    impl Device for MacDevice {
        fn snapshot(&mut self) -> Result<Snapshot, String> {
            self.capture_snapshot().map_err(|e| e.to_string())
        }
        fn write_profile(&mut self, old: &[u8], new: &[u8], rollback: bool) -> Result<(), String> {
            self.perform_write(old, new, rollback)
        }
    }

    fn check_host_software() -> Result<(), String> {
        let output = Command::new("/bin/ps")
            .args(["-axo", "comm="])
            .output()
            .map_err(|e| format!("无法检查 Logitech 主机软件：{e}"))?;
        if !output.status.success() {
            return Err("无法检查 Logitech 主机软件；停止写入".into());
        }
        let text = String::from_utf8_lossy(&output.stdout).to_ascii_lowercase();
        if text.lines().any(|s| {
            [
                "lghub",
                "logioptions",
                "logi options",
                "logitech gaming",
                "g hub",
            ]
            .iter()
            .any(|p| s.contains(p))
        }) {
            return Err("检测到 Logitech 主机管理软件，请关闭后重新读取并预览".into());
        }
        Ok(())
    }

    pub fn connect() -> Result<Box<dyn Device>, String> {
        Ok(Box::new(MacDevice::open()?))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn exact_write_protocol() {
            let data: Vec<u8> = (0..255).map(|x| x as u8).collect();
            let p = write_frames(7, &data).unwrap();
            assert_eq!(p.len(), 18);
            assert_eq!(&p[0][..10], &[0x11, 1, 7, 0x6b, 0, 1, 0, 0, 0, 255]);
            let payload: Vec<u8> = p[1..17]
                .iter()
                .flat_map(|m| m[4..].iter().copied())
                .collect();
            assert_eq!(&payload[..255], &data);
            assert_eq!(payload[255], 0);
            assert_eq!(&p[17][..4], &[0x11, 1, 7, 0x8b]);
            assert_eq!(&p[17][4..], &[0; 16]);
            assert!(write_frames(7, &data[..254]).is_err());
        }
        #[test]
        fn whitelist_only_reads() {
            assert!(allowed_read(ONBOARD, 5, &[0, 5, 0, 239]));
            assert!(!allowed_read(ONBOARD, 5, &[0, 6, 0, 0]));
            assert!(!allowed_read(ONBOARD, 5, &[0, 1, 0, 240]));
            for fn_id in [1, 3, 6, 7, 8] {
                assert!(!allowed_read(ONBOARD, fn_id, &[]));
            }
            assert!(!allowed_read(ROOT, 0, &[0xff, 0xff]));
        }
        #[test]
        fn matching_reply_and_errors() {
            let f = frame(7, 5, &[0, 2, 0, 0]).unwrap();
            assert!(parse_reply(&f, &[0x11, 2, 7, 0x5b, 0]).unwrap().is_none());
            assert!(matches!(
                parse_reply(&f, &[0x11, 1, 0xff, 7, 0x5b, 2]),
                Err(ProtocolError::Hidpp(2))
            ));
            assert_eq!(
                parse_reply(&f, &[0x11, 1, 7, 0x5b, 4]).unwrap(),
                Some(vec![4])
            );
        }
    }
}

#[cfg(target_os = "macos")]
pub use platform::connect;

#[cfg(not(target_os = "macos"))]
pub fn connect() -> Result<Box<dyn Device>, String> {
    Err("此版本仅内置 macOS IOKit 通信。其他平台原生 HID 后端尚未实现，请勿将 GUI 可编译视为设备可用。".into())
}
