# G304 预设工作室 · G304 Preset Studio

用图形界面预览、保存和切换罗技 G304/G305 的板载按键预设。Rust + CPUI；运行不需要 Python。非 Logitech 官方产品。

## 运行与构建

目前仅 **macOS / Apple Silicon** 有真机读取记录。Intel Mac 未验收；Windows、Linux 尚无 HID 后端，不支持设备连接。构建需要支持 Rust 2024 Edition 的 Rust 工具链及 macOS Command Line Tools。首次构建需取得 Cargo.lock 锁定的依赖；已有完整缓存时可加 `--offline`。

```sh
cargo test --locked --release          # 离线模式与安全事务测试，不连接鼠标
cargo run --locked --release -- --demo # 仅模拟界面
cargo run --locked --release -- --check # 无窗口、无硬件的检查
cargo run --locked --release           # 启动应用，点击“读取设备”才访问硬件
```

生成本机 .app：`./packaging/build-macos.sh`。使用临时签名（ad-hoc），未作 Developer ID 签名或 Apple 公证。请遵循系统安全提示；不要关闭系统安全机制。

## 使用

1. 先用演示模式查看两层按键（普通 / G-Shift）和差异；示例数据为合成数据，不是鼠标备份。
2. 接入鼠标后主动读取当前配置，优先捕获并保存自己的预设。可以使用 GUI 创建、编辑、复制、导入或导出 JSON。见[按键取值和格式](docs/key-values.md)。
3. 选择预设查看精确变化。只有确认后才会尝试写入。示例包含标准导航、Shift+Tab 组合键及演示宏；演示宏要求板载宏内容完全匹配，不会往鼠标安装宏程序。
4. 写入时勿断电或拔出接收器。写前有双读核对与独立本地备份，写后有回读校验；备份不保证能从断电或硬件故障恢复。用户预设/备份位于 `~/.g304-cpui/presets/` 与 `~/.g304-cpui/backups/`；**不要将自己的备份提交到公开仓库**。

驱动仅接受白名单接收器 C53F、第一槽 WPID 4074、板载模式、已启用的单配置扇区 0001。仅改按键区域及 CRC，不改 DPI 数值、回报率、宏程序或固件。Rust 应用的真机写入与回滚尚未验收。开发版曾在 macOS 真机完成只读验证；发布样例仅用于离线测试。

## 源码与第三方声明

`src/gui.rs` 为界面，`src/engine.rs` 负责预设及安全事务，`src/backend.rs` 负责协议，`native/transport.c` 为 macOS IOKit 传输层。上游 g304-onboard 的 MIT 声明保留于 `LICENSE-original`；CPUI/Winc 的 Apache-2.0 许可证及声明保留于 `LICENSE-cpui`、`NOTICE-cpui`。

本项目自有源码以 [MIT License](LICENSE) 发布。依赖各自的许可证不变。原始工具参考过 [libratbag](https://github.com/libratbag/libratbag)、[G-Lite](https://github.com/csmarvz/g-lite) 与 [open-logi](https://github.com/ocigtogalgto/open-logi) 的协议资料。本仓库不含第三方转储、设备备份或预编译二进制。
