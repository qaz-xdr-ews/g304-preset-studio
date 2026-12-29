//! Rust/CPUI application: explicit snapshot, immutable preview, confirmed commit.
use crate::{
    backend,
    engine::{self, Plan, Preset, Snapshot},
};
use cpui::{App, Color, FileDialog, FileDialogOutcome, Locale, Options, Ui, Window};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const BUTTONS: [(&str, &str); 6] = [
    ("left", "左键"),
    ("right", "右键"),
    ("middle", "滚轮中键"),
    ("back", "后侧键"),
    ("forward", "前侧键"),
    ("dpi", "DPI 键"),
];
const MACRO_HASH: &str = "efcb53b7ed388c3a1ee268ded413c8534181a0b74dafc938e5c60bc16778be50";
const BUILTINS: [&str; 3] = [
    include_str!("../presets/01-current-shift-tab.json"),
    include_str!("../presets/02-original-macro.json"),
    include_str!("../presets/03-example-navigation.json"),
];
fn target(i: usize) -> String {
    if i < 6 {
        BUTTONS[i].0.into()
    } else {
        format!("g+{}", BUTTONS[i - 6].0)
    }
}
fn offset(i: usize) -> usize {
    if i < 6 {
        0x20 + 4 * i
    } else {
        0x60 + 4 * (i - 6)
    }
}

pub fn demo_snapshot() -> Snapshot {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/fictional-fixture.json"))
            .expect("bundled fixture");
    let data = |key: &str| {
        hex::decode(
            fixture
                .get(key)
                .and_then(|v| v.as_str())
                .expect("fixture field"),
        )
        .expect("fixture hex")
    };
    let mut profile = data("profile");
    let actions = [
        "80010001", "80010002", "900b0000", "80020041", "8002022b", "80020100", "80010001",
        "80010002", "900b0000", "80020042", "80020043", "80020100",
    ];
    for (i, a) in actions.iter().enumerate() {
        profile[offset(i)..offset(i) + 4].copy_from_slice(&hex::decode(a).unwrap());
    }
    let bytes = hex::decode("4302e140002843002b40002844002b4000284402e1ff").unwrap();
    let mut macro_data = bytes;
    macro_data.resize(255, 0xff);
    Snapshot {
        info: data("info"),
        directory: data("directory"),
        profile: engine::with_crc(profile),
        macros: BTreeMap::from([(2, macro_data)]),
        mode: 1,
        current_sector: 1,
        identity: "模拟 G304 · 不连接硬件".into(),
        battery: Some(75),
    }
}
fn data_root() -> Result<PathBuf, String> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|s| !s.is_empty())
        .map(|p| PathBuf::from(p).join(".g304-cpui"))
        .ok_or_else(|| "找不到用户主目录，不能保存预设备份".into())
}
fn local_save(preset: &Preset) -> Result<PathBuf, String> {
    let root = data_root()?.join("presets");
    fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let path = root.join(format!("preset-{nanos}-{}.json", std::process::id()));
    engine::save_preset(&path, preset)?;
    Ok(path)
}
fn label(p: &[u8], i: usize, macros: &BTreeMap<u16, Vec<u8>>) -> String {
    let at = offset(i);
    let Some(raw) = p.get(at..at + 4) else {
        return "未知".into();
    };
    if raw == [0, 2, 0, 0] {
        use sha2::{Digest, Sha256};
        if macros
            .get(&2)
            .is_some_and(|bytes| hex::encode(Sha256::digest(bytes)) == MACRO_HASH)
        {
            return "Shift+Tab 演示宏 · 120ms".into();
        }
    }
    engine::decode_record(raw)
}
fn profile_params(p: &[u8]) -> (String, String, String, String) {
    if p.len() != 255 {
        return ("未知".into(), "未知".into(), "未知".into(), "未知".into());
    }
    let dpi: Vec<u16> = (0..5)
        .map(|i| u16::from_le_bytes([p[3 + i * 2], p[4 + i * 2]]))
        .collect();
    let list = dpi
        .iter()
        .filter(|&&x| x > 0)
        .map(|x| x.to_string())
        .collect::<Vec<_>>()
        .join(" / ");
    let val = |i: usize| {
        dpi.get(i)
            .filter(|&&x| x > 0)
            .map(|x| x.to_string())
            .unwrap_or_else(|| "未知".into())
    };
    let rate = if p[0] == 0 {
        "未知".into()
    } else {
        format!("{:.0} Hz", 1000.0 / p[0] as f64)
    };
    (rate, list, val(p[1] as usize), val(p[2] as usize))
}
#[derive(Clone)]
struct Entry {
    preset: Preset,
    path: Option<PathBuf>,
}
struct Editor {
    name: String,
    actions: [String; 12],
    macro_hashes: BTreeMap<String, String>,
    error: String,
}
impl Editor {
    fn new(preset: Option<&Preset>) -> Self {
        let actions = std::array::from_fn(|i| {
            preset
                .and_then(|p| p.bindings.get(&target(i)))
                .cloned()
                .unwrap_or_default()
        });
        let name = preset
            .map(|p| format!("{} · 副本", p.name))
            .unwrap_or_default();
        Self {
            name,
            actions,
            macro_hashes: preset.map(|p| p.macro_hashes.clone()).unwrap_or_default(),
            error: String::new(),
        }
    }
    fn preset(&self) -> Preset {
        let bindings: BTreeMap<_, _> = self
            .actions
            .iter()
            .enumerate()
            .filter_map(|(i, a)| {
                let a = a.trim();
                if a.is_empty() {
                    None
                } else {
                    Some((target(i), a.to_owned()))
                }
            })
            .collect();
        let macro_hashes = self
            .macro_hashes
            .iter()
            .filter(|(key, _)| {
                bindings.values().any(|a| {
                    a.starts_with("macro:")
                        && a.len() == 14
                        && a.get(8..10)
                            .is_some_and(|sector| format!("00{sector}") == **key)
                })
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        Preset {
            name: self.name.trim().to_owned(),
            bindings,
            macro_hashes,
        }
    }
}
enum WorkerResult {
    Read(Result<Snapshot, String>),
    Applied(Result<(String, Result<Snapshot, String>), String>),
}
struct Studio {
    demo: bool,
    presets: Vec<Entry>,
    selected: Option<usize>,
    snapshot: Option<Snapshot>,
    plan: Option<Plan>,
    preview: String,
    status: String,
    worker: Option<Receiver<WorkerResult>>,
    editor: Option<Editor>,
    confirm: Option<Plan>,
    capture_name: String,
    capture_error: String,
    exporting: Option<Preset>,
}
impl Studio {
    fn new(demo: bool) -> Self {
        let mut this = Self {
            demo,
            presets: Vec::new(),
            selected: None,
            snapshot: None,
            plan: None,
            preview: String::new(),
            status: String::from("未读取设备。不会自动写入配置。"),
            worker: None,
            editor: None,
            confirm: None,
            capture_name: String::new(),
            capture_error: String::new(),
            exporting: None,
        };
        this.reload(None);
        if demo {
            this.snapshot = Some(demo_snapshot());
            this.selected = Some(0);
            this.status = "演示模式：离线样例，禁止设备读取和写入。".into();
        }
        this.preview();
        this
    }
    fn busy(&self) -> bool {
        self.worker.is_some()
    }
    fn selected_preset(&self) -> Option<&Preset> {
        self.selected
            .and_then(|i| self.presets.get(i))
            .map(|e| &e.preset)
    }
    fn reload(&mut self, select: Option<&Path>) {
        let previous = self.selected.and_then(|i| self.presets.get(i)).cloned();
        self.presets = BUILTINS
            .iter()
            .filter_map(|text| serde_json::from_str(text).ok())
            .map(|preset| Entry { preset, path: None })
            .collect();
        let mut invalid = 0;
        if let Ok(root) = data_root() {
            if let Ok(entries) = fs::read_dir(root.join("presets")) {
                let mut paths: Vec<_> = entries
                    .filter_map(Result::ok)
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|ext| ext == "json"))
                    .collect();
                paths.sort();
                for path in paths {
                    match engine::read_preset(&path) {
                        Ok(preset) => self.presets.push(Entry {
                            preset,
                            path: Some(path),
                        }),
                        Err(_) => invalid += 1,
                    }
                }
            }
        }
        self.selected = select
            .and_then(|p| {
                self.presets
                    .iter()
                    .position(|e| e.path.as_deref() == Some(p))
            })
            .or_else(|| {
                previous.as_ref().and_then(|p| {
                    self.presets
                        .iter()
                        .position(|e| e.path == p.path && e.preset.name == p.preset.name)
                })
            })
            .or_else(|| (!self.presets.is_empty()).then_some(0));
        if invalid > 0 {
            self.status = format!("忽略了 {invalid} 个无效本地预设。")
        }
        self.preview();
    }
    fn preview(&mut self) {
        self.plan = None;
        match (self.snapshot.as_ref(), self.selected_preset()) {
            (None, _) => self.preview = "先读取设备，再检查选中方案的精确差异。".into(),
            (_, None) => self.preview = "请选择预设。".into(),
            (Some(s), Some(p)) => match engine::plan(s, p) {
                Ok(plan) => {
                    self.preview = if plan.candidate == s.profile {
                        "与当前板载配置相同，无需写入。".into()
                    } else {
                        format!("{} 项绑定变化。确认应用前不会写入。", plan.changes.len())
                    };
                    self.plan = Some(plan);
                }
                Err(e) => self.preview = format!("此方案不可应用：{e}"),
            },
        }
    }
    fn start_read(&mut self) {
        if self.demo || self.busy() {
            return;
        }
        self.snapshot = None;
        self.confirm = None;
        self.preview();
        self.status = "读取设备中。若鼠标休眠，移动鼠标后重新读取。".into();
        let (tx, rx) = mpsc::channel();
        self.worker = Some(rx);
        thread::spawn(move || {
            let result = backend::connect().and_then(|mut device| device.snapshot());
            let _ = tx.send(WorkerResult::Read(result));
        });
    }
    fn start_apply(&mut self, plan: Plan) {
        if self.demo || self.busy() || plan.before.profile == plan.candidate {
            return;
        }
        let backup = match data_root() {
            Ok(p) => p.join("backups"),
            Err(e) => {
                self.status = e;
                return;
            }
        };
        self.snapshot = None;
        self.preview();
        self.status = "应用中：重新校验基线、备份、单扇区写入和回读校验。请勿断开鼠标。".into();
        let (tx, rx) = mpsc::channel();
        self.worker = Some(rx);
        thread::spawn(move || {
            let result = (|| {
                let mut device = backend::connect()?;
                let report = engine::commit(device.as_mut(), &plan, &backup)?;
                let refreshed = device.snapshot();
                Ok((report, refreshed))
            })();
            let _ = tx.send(WorkerResult::Applied(result));
        });
    }
    fn poll_worker(&mut self) {
        let result = match self.worker.as_ref() {
            Some(r) => r.try_recv(),
            None => return,
        };
        match result {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                self.status = "设备任务通信中断。未确认结果，请重新读取。".into();
                self.snapshot = None;
            }
            Ok(WorkerResult::Read(Ok(s))) => {
                self.snapshot = Some(s);
                self.status = "已读取设备，没有写入。".into();
            }
            Ok(WorkerResult::Read(Err(e))) => {
                self.snapshot = None;
                self.status = format!("读取失败：{e}");
            }
            Ok(WorkerResult::Applied(Ok((report, refreshed)))) => match refreshed {
                Ok(s) => {
                    self.snapshot = Some(s);
                    self.status = report
                }
                Err(e) => {
                    self.snapshot = None;
                    self.status = format!("{report}；刷新失败：{e}")
                }
            },
            Ok(WorkerResult::Applied(Err(e))) => {
                self.snapshot = None;
                self.status = format!("应用结果未确认：{e}。请先重新读取，切勿盲目重试。");
            }
        }
        self.worker = None;
        self.preview();
    }
    fn header(&mut self, ui: &mut Ui) {
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .children(|ui| {
                ui.column().gap(3).children(|ui| {
                    ui.title("G304 / G305 · 预设工作室");
                    ui.text("板载方案管理  /  Rust + CPUI").text_sm().muted();
                });
                if ui
                    .button("读取设备")
                    .primary()
                    .loading(self.busy())
                    .disabled(self.demo || self.busy())
                    .clicked()
                {
                    self.start_read();
                }
            });
        ui.card().w_fill().gap(7).children(|ui| {
            if let Some(s) = self.snapshot.as_ref() {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .children(|ui| {
                        ui.text(&s.identity).font_semibold().text_size(14);
                        ui.text(format!(
                            "电量 {}  |  模式 {}  |  扇区 {:04X}",
                            s.battery
                                .map(|n| format!("{n}%"))
                                .unwrap_or_else(|| "未知".into()),
                            s.mode,
                            s.current_sector
                        ))
                        .text_sm()
                        .muted();
                    });
                let (rate, dpi, default, shift) = profile_params(&s.profile);
                ui.row().w_fill().gap(22).children(|ui| {
                    for (key, val) in [
                        ("回报率", rate),
                        ("DPI 档位", dpi),
                        ("默认 DPI", default),
                        ("Shift DPI", shift),
                    ] {
                        ui.column().gap(4).children(|ui| {
                            ui.text(key).text_sm().muted();
                            ui.text(val).font_medium();
                        });
                    }
                });
            } else {
                ui.heading("尚未读取设备");
                ui.text("连接兼容鼠标后，点击“读取设备”；读取前无法应用任何方案。")
                    .muted();
            }
        });
    }
    fn preset_shelf(&mut self, ui: &mut Ui) {
        ui.card().w(292).gap(9).children(|ui| {
            ui.heading("预设方案");
            let busy = self.busy();
            for i in 0..self.presets.len() {
                let item = &self.presets[i];
                let selected = self.selected == Some(i);
                let name = format!("{} {}", if selected { "✓" } else { "  " }, item.preset.name);
                let b = ui.button(name).w_fill().disabled(busy);
                let clicked = if selected {
                    b.primary().clicked()
                } else {
                    b.outline().clicked()
                };
                if clicked {
                    self.selected = Some(i);
                    self.preview();
                }
            }
            ui.text("本地方案可以随时创建、导入、导出。只有明确应用后才会请求写入。")
                .text_sm()
                .muted()
                .w_fill();
            if ui
                .button("保存读取到的当前配置…")
                .w_fill()
                .disabled(busy || self.snapshot.is_none() || self.demo)
                .clicked()
            {
                self.capture_name.clear();
                self.capture_error.clear();
                ui.open_dialog("capture");
            }
            ui.row().w_fill().gap(7).children(|ui| {
                if ui.button("新建预设").w_fill().disabled(busy).clicked() {
                    self.editor = Some(Editor::new(None));
                    ui.open_dialog("editor");
                }
                if ui
                    .button("复制编辑")
                    .w_fill()
                    .disabled(busy || self.selected_preset().is_none())
                    .clicked()
                {
                    self.editor = Some(Editor::new(self.selected_preset()));
                    ui.open_dialog("editor");
                }
            });
            ui.row().w_fill().gap(7).children(|ui| {
                if ui.button("导入 JSON…").w_fill().disabled(busy).clicked() {
                    ui.show_file_dialog(
                        "import",
                        FileDialog::open_file()
                            .title("导入预设")
                            .filter("JSON", &["json"]),
                    );
                }
                if ui
                    .button("导出 JSON…")
                    .w_fill()
                    .disabled(busy || self.selected_preset().is_none())
                    .clicked()
                {
                    self.exporting = self.selected_preset().cloned();
                    ui.show_file_dialog(
                        "export",
                        FileDialog::save_file()
                            .title("导出预设")
                            .file_name("g304-preset.json")
                            .filter("JSON", &["json"]),
                    );
                }
            });
        });
    }
    fn preview_panel(&mut self, ui: &mut Ui) {
        ui.card().w_fill().gap(9).children(|ui| {
            ui.heading(
                self.selected_preset()
                    .map(|p| p.name.as_str())
                    .unwrap_or("当前板载配置"),
            );
            ui.text(&self.preview).text_sm().muted().w_fill();
            if let Some(snapshot) = self.snapshot.as_ref() {
                let candidate = self.plan.as_ref().map(|p| p.candidate.as_slice());
                let width = (ui.window_size().0 - 360.0).max(450.0);
                let col = ((width - 145.0) / 2.0).max(150.0).min(450.0);
                let theme = ui.theme();
                for layer in 0..2 {
                    ui.text(if layer == 0 {
                        "普通层"
                    } else {
                        "G-Shift 组合层"
                    })
                    .font_semibold();
                    ui.row().w_fill().gap(12).children(|ui| {
                        ui.text("按键").text_sm().muted().w(106);
                        ui.text("当前设备").text_sm().muted().w(col);
                        ui.text("候选方案").text_sm().muted().w_fill();
                    });
                    for j in 0..6 {
                        let i = layer * 6 + j;
                        let at = offset(i);
                        let old = label(&snapshot.profile, i, &snapshot.macros);
                        let new = candidate
                            .map(|p| label(p, i, &snapshot.macros))
                            .unwrap_or_else(|| "—".into());
                        let changed = candidate
                            .is_some_and(|c| snapshot.profile.get(at..at + 4) != c.get(at..at + 4));
                        ui.row().w_fill().gap(12).items_center().children(|ui| {
                            ui.text(BUTTONS[j].1).w(106).text_sm();
                            ui.text(old).w(col).text_sm().truncate();
                            let text = ui.text(new).w_fill().text_sm().truncate();
                            if changed {
                                text.text_color(theme.accent).font_semibold();
                            } else {
                                text.muted();
                            }
                        });
                    }
                    ui.container(cpui::Style::default().w_fill().h(1).bg(theme.border));
                }
            } else {
                ui.text("设备未读取，预览暂不可用。").muted();
            }
            let applicable = self
                .plan
                .as_ref()
                .is_some_and(|p| p.candidate != p.before.profile)
                && !self.demo
                && !self.busy();
            ui.row()
                .w_fill()
                .justify_between()
                .items_center()
                .children(|ui| {
                    ui.text("写入前备份 · CRC 与字节验证").text_sm().muted();
                    if ui
                        .button("检查并应用…")
                        .primary()
                        .disabled(!applicable)
                        .clicked()
                    {
                        self.confirm = self.plan.clone();
                        ui.open_dialog("confirm");
                    }
                });
        });
    }
    fn dialogs(&mut self, ui: &mut Ui) {
        if ui.dialog_dismissed("confirm") {
            self.confirm = None;
        }
        let (mut approve, mut cancel) = (false, false);
        if let Some(plan) = self.confirm.as_ref() {
            ui.sheet("confirm").title("明确确认板载配置写入").size(650).children(|ui|{
                ui.text(format!("设备：{}\n方案：{}",plan.before.identity,plan.preset.name)).font_medium().w_fill();
                ui.scroll().h(220).w_fill().children(|ui|{
                    ui.column().w_fill().gap(7).children(|ui|for change in &plan.changes{ui.text(change).text_sm().selectable().w_fill();});
                });
                ui.text("程序将再次核对原配置、保存备份，然后只写当前配置扇区。写入期间不要断开接收器或关鼠标。").w_fill();
                ui.row().w_fill().gap(8).justify_end().children(|ui|{
                    cancel=ui.button("取消").outline().clicked();
                    approve=ui.button("确认写入").danger().disabled(self.demo||self.busy()).clicked();
                });
            });
        }
        if cancel {
            self.confirm = None;
            ui.close_dialog("confirm");
            self.status = "已取消；未写入鼠标。".into();
        }
        if approve {
            if let Some(plan) = self.confirm.take() {
                ui.close_dialog("confirm");
                self.start_apply(plan);
            }
        }
        if ui.dialog_dismissed("editor") {
            self.editor = None;
        }
        let (mut save, mut cancel_editor) = (false, false);
        if let Some(editor) = self.editor.as_mut() {
            ui.sheet("editor").title("创建本地预设").size(670).children(|ui|{
                ui.text("方案名称").text_sm();
                ui.text_input(&mut editor.name).placeholder("例如：办公快捷键").w_fill();
                ui.row().w_fill().gap(8).children(|ui|{
                    ui.text("按键").w(96);ui.text("普通层").w_fill();ui.text("G-Shift 组合层").w_fill();
                });
                for i in 0..6{
                    ui.key(i,|ui|{
                        ui.row().w_fill().gap(8).items_center().children(|ui|{
                            ui.text(BUTTONS[i].1).w(96).text_sm();
                            ui.text_input(&mut editor.actions[i]).placeholder("留空＝保持").w_fill();
                            ui.text_input(&mut editor.actions[i+6]).placeholder("留空＝保持").w_fill();
                        });
                    });
                }
                ui.text("示例：mouse:left、shift+tab、rwin、g-shift、f11。宏引用仅允许带原始摘要的捕获/导入方案。").text_sm().muted().w_fill();
                if !editor.error.is_empty(){ui.text(&editor.error).text_color(Color::hex(0xdc2626)).w_fill();}
                ui.row().w_fill().gap(8).justify_end().children(|ui|{
                    cancel_editor=ui.button("取消").outline().clicked();save=ui.button("另存为预设").primary().clicked();
                });
            });
        }
        if cancel_editor {
            self.editor = None;
            ui.close_dialog("editor");
        }
        if save {
            if let Some(editor) = self.editor.as_mut() {
                match local_save(&editor.preset()) {
                    Ok(path) => {
                        self.editor = None;
                        ui.close_dialog("editor");
                        self.reload(Some(&path));
                        self.status = "已创建本地预设；未写设备。".into();
                    }
                    Err(e) => editor.error = e,
                }
            }
        }
        let (mut capture, mut cancel_capture) = (false, false);
        ui.dialog("capture")
            .title("保存读取到的板载配置")
            .children(|ui| {
                ui.text("仅保存读取结果到本地文件，不写鼠标。").muted();
                ui.text_input(&mut self.capture_name)
                    .placeholder("方案名称")
                    .w_fill();
                if !self.capture_error.is_empty() {
                    ui.text(&self.capture_error)
                        .text_color(Color::hex(0xdc2626))
                        .w_fill();
                }
                ui.row().w_fill().gap(8).justify_end().children(|ui| {
                    cancel_capture = ui.button("取消").outline().clicked();
                    capture = ui
                        .button("保存预设")
                        .primary()
                        .disabled(self.snapshot.is_none() || self.busy() || self.demo)
                        .clicked();
                });
            });
        if cancel_capture {
            ui.close_dialog("capture");
        }
        if capture {
            if let Some(s) = self.snapshot.as_ref() {
                match engine::capture(self.capture_name.trim(), s).and_then(|p| local_save(&p)) {
                    Ok(path) => {
                        ui.close_dialog("capture");
                        self.reload(Some(&path));
                        self.status = "读取结果已保存为本地预设；未写鼠标。".into();
                    }
                    Err(e) => self.capture_error = e,
                }
            }
        }
    }
    fn file_outcomes(&mut self, ui: &mut Ui) {
        if let Some(outcome) = ui.file_dialog_outcome("import") {
            match outcome{
                FileDialogOutcome::Chosen([path])=>match engine::read_preset(path).and_then(|p|local_save(&p)){
                    Ok(saved)=>{self.reload(Some(&saved));self.status="已导入预设；未写设备。".into();}
                    Err(e)=>self.status=format!("导入失败：{e}"),
                },
                FileDialogOutcome::Unavailable=>self.status="系统文件选择器不可用。可把 JSON 预设放入用户目录下 .g304-cpui/presets 后重启。".into(),
                _=>{}
            }
        }
        if let Some(outcome) = ui.file_dialog_outcome("export") {
            let p = self.exporting.take();
            match outcome {
                FileDialogOutcome::Chosen([path]) => {
                    if let Some(p) = p {
                        match engine::save_preset(path, &p) {
                            Ok(_) => self.status = "已导出；未写设备。".into(),
                            Err(e) => self.status = format!("导出失败（不会覆盖已有文件）：{e}"),
                        }
                    }
                }
                FileDialogOutcome::Unavailable => self.status = "系统文件选择器不可用。".into(),
                _ => {}
            }
        }
    }
}
impl App for Studio {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        self.poll_worker();
        self.file_outcomes(ui);
        ui.scroll().fill().p(18).gap(14).children(|ui| {
            self.header(ui);
            ui.row().w_fill().gap(14).items_start().children(|ui| {
                self.preset_shelf(ui);
                self.preview_panel(ui);
            });
            ui.card().w_fill().children(|ui| {
                ui.text(&self.status).w_fill().selectable();
            });
        });
        self.dialogs(ui);
        if self.busy() {
            ui.request_repaint_after(Duration::from_millis(75));
        }
    }
    fn close_requested(&mut self, _window: Window) -> bool {
        if self.busy() {
            self.status = "设备操作尚未结束，请等待再退出。".into();
            false
        } else {
            true
        }
    }
}
pub fn run(demo: bool) -> Result<(), cpui::Error> {
    cpui::run(
        Options::new("G304 预设工作室")
            .size(1120, 850)
            .min_size(940, 660)
            .centered()
            .locale(Locale::zh_cn()),
        Studio::new(demo),
    )
}

/// Explicit native-window smoke: simulated data only, unfocused window, automatic exit.
pub fn run_smoke() -> Result<(), cpui::Error> {
    struct Smoke {
        studio: Studio,
        frames: u32,
        start: std::time::Instant,
    }
    impl App for Smoke {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            self.studio.ui(ui);
            self.frames += 1;
            println!("CPUI GUI_SMOKE frame={} demo=true", self.frames);
            if self.frames >= 2 && self.start.elapsed() >= Duration::from_millis(300) {
                ui.quit();
            } else {
                ui.request_repaint_after(Duration::from_millis(150));
            }
        }
    }
    cpui::run(
        Options::new("G304 离线窗口验证")
            .size(1120, 850)
            .centered()
            .focused(false)
            .locale(Locale::zh_cn()),
        Smoke {
            studio: Studio::new(true),
            frames: 0,
            start: std::time::Instant::now(),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn demo_params_and_all_presets() {
        let s = demo_snapshot();
        assert!(engine::crc_ok(&s.profile));
        assert_eq!(profile_params(&s.profile).0, "1000 Hz");
        let plans: Vec<_> = BUILTINS
            .iter()
            .map(|raw| {
                let p: Preset = serde_json::from_str(raw).unwrap();
                engine::plan(&s, &p).unwrap()
            })
            .collect();
        assert_eq!(
            plans.iter().map(|p| p.changes.len()).collect::<Vec<_>>(),
            vec![0, 1, 8]
        );
        assert!(plans.iter().all(|p| engine::crc_ok(&p.candidate)));
        assert_eq!(
            label(&plans[1].candidate, 4, &s.macros),
            "Shift+Tab 演示宏 · 120ms"
        );
    }
    #[test]
    fn offscreen_demo_renders() {
        let mut target = cpui::Offscreen::new(1120.0, 850.0, 1.0).expect("offscreen target");
        let mut context = cpui::Context::new(cpui::Theme::light());
        let mut app = Studio::new(true);
        context.frame(&mut target, &mut app);
        assert_eq!(target.snapshot().width, 1120);
        assert_eq!(target.snapshot().height, 850);
        assert!(app.demo);
        assert!(app.worker.is_none());
    }
}

/// Render the exact CPUI component tree into a memory surface; no app/window or device connection.
pub fn render_preview(path: &Path) -> Result<(),String> {
    use std::io::Write;
    let mut target=cpui::Offscreen::new(1120.0,850.0,1.0).map_err(|e|e.to_string())?;
    let mut ctx=cpui::Context::new(cpui::Theme::light());
    let mut studio=Studio::new(true);
    studio.selected=Some(1);
    studio.preview();
    ctx.frame(&mut target,&mut studio);
    let img=target.snapshot();
    if img.width!=1120 || img.height!=850 || img.pixels.len()!=1120*850 {
        return Err("offscreen size mismatch".into());
    }
    if !img.pixels.iter().any(|p|p&0x00ff_ffff!=0xffffff){return Err("empty render".into());}
    let mut file=std::fs::OpenOptions::new().write(true).create_new(true).open(path).map_err(|e|e.to_string())?;
    write!(file,"P6\n{} {}\n255\n",img.width,img.height).map_err(|e|e.to_string())?;
    let rgb:Vec<u8>=img.pixels.iter().flat_map(|p|[((p>>16)&255) as u8,((p>>8)&255) as u8,(p&255) as u8]).collect();
    file.write_all(&rgb).map_err(|e|e.to_string())?;
    println!("OFFSCREEN_RASTER PASS {}x{}; no native window or device access",img.width,img.height);
    Ok(())
}
