# G304 预设工作室：按键取值参考（Rust + CPUI v0.1.0）

对应 `src/engine.rs` 中的实际解析器、候选生成和安全校验。本文的“可输入”表示工具能编码/预览该值，不代表每一种功能均已在 G304 真机触发验证。

## 1. JSON 格式

UTF-8 JSON 文件，必须包含以下三个顶层字段：

| 字段 | 类型及意义 |
|---|---|
| `name` | 预设名称，1–100 字符，不含控制字符或首尾空白 |
| `bindings` | 1–12 个“目标鼠标按键 → 动作字符串”映射 |
| `macro_hashes` | 已引用的宏扇区摘要映射；不使用宏时写 `{}` |

文件最多 64 KiB；不允许重复键、未知顶层字段、未使用的宏摘要或数字型动作值。目标键名必须使用规定的小写写法，动作值为 ASCII 字符串，一般不区分英文大小写（宏引用必须小写）。普通键组合中可以用空格作分隔辅助，例如 `ctrl + shift + s`；不允许值的首尾空白。

GUI 的自定义方案编辑框直接输入下方的**动作值**，不用填写 JSON 整段；留空/省略字段表示保留当前绑定（G-Shift 的自动补位规则见第 5 节）。保存文件不会写鼠标，只有读取、预览、确认应用后才可能写板载配置。

用户方案目录：`~/.g304-cpui/presets/`。可将手写 JSON 通过 GUI 的“导入 JSON”加载；已保存方案亦可导出。

## 2. 目标按键名（bindings 的字段名）

| 物理按键 | 普通层 | G-Shift 组合层 |
|---|---|---|
| 左键 | `left` | `g+left` |
| 右键 | `right` | `g+right` |
| 滚轮中键（按下） | `middle` | `g+middle` |
| 后侧键 | `back` | `g+back` |
| 前侧键 | `forward` | `g+forward` |
| DPI 键 | `dpi` | `g+dpi` |

这里的 `g+` 是目标键名的前缀，不是动作本身的修饰键。用普通层中的某个按键设置 `g-shift` 后，按住它才会使用组合层。不能配置滚轮滚动方向本身为独立目标。

## 3. 普通键盘及组合键动作

可直接输入键名（例如 `tab`），也可显式加 `key:`（例如 `key:shift+tab`）。多个修饰键用 `+` 连接，最多一个非修饰键；单独修饰键也支持。

### 3.1 修饰键

| 动作取值 | 含义 | macOS 常见名称 |
|---|---|---|
| `ctrl`、`rctrl` | 左/右 Ctrl | 左/右 Control |
| `shift`、`rshift` | 左/右 Shift | 左/右 Shift |
| `alt`、`ralt` | 左/右 Alt | 左/右 Option |
| `win`、`rwin` | 左/右 Windows/Meta | 左/右 Command |

解析器同时接受别名：

- `control` → `ctrl`
- `option` → `alt`
- `windows`、`cmd`、`command`、`super`、`meta` → `win`

例如：

- `shift+tab`：Shift + Tab
- `cmd+shift+tab`：Command + Shift + Tab
- `ctrl+alt+shift+s`：Ctrl + Alt + Shift + S
- `rwin`：右 Command（macOS）/右 Windows 键（Windows）
- `key:ctrl+c` 与 `ctrl+c` 等价

### 3.2 普通键

| 分类 | 完整支持取值 |
|---|---|
| 字母 | `a` 至 `z` |
| 数字 | `0` 至 `9`（主键盘数字键） |
| 功能键 | `f1` 至 `f24` |
| 常用控制键 | `enter`、`esc`、`backspace`、`tab`、`space` |
| 编辑及导航键 | `insert`、`delete`、`home`、`end`、`pageup`、`pagedown` |
| 方向键 | `left`、`right`、`up`、`down` |
| 锁定及其他键 | `capslock`、`numlock`、`scrolllock`、`printscreen`、`pause` |

标点键：`-`、`=`、`[`、`]`、反斜杠（ASCII 0x5C）、`;`、`'`、反引号（ASCII 0x60）、`,`、`.`、`/`。写在 JSON 中时反斜杠需转义，例如 `"forward": "\\"`；在 GUI 动作输入框输入一个反斜杠即可。

其他别名：

| 别名 | 标准值 |
|---|---|
| `return` | `enter` |
| `escape` | `esc` |
| `bs` | `backspace` |
| `del` | `delete` |
| `pgup` | `pageup` |
| `pgdn` | `pagedown` |
| `prtsc` | `printscreen` |
| `caps` | `capslock` |

按键码对应 USB HID 键位，不是 Unicode 文本输入；不同系统/键盘布局产生的字符可能不同。若需要常见美式键盘上的加号，可用 `shift+=`；加号本身是组合键语法分隔符。数字小键盘单独键名、任意 Unicode、文本串或两个普通键（如 `a+b`）都不支持。多个普通键顺序执行属于宏，本版不能创建宏。

## 4. 鼠标、媒体、内置功能

### 4.1 鼠标动作（mouse:）

| 动作 | 含义 |
|---|---|
| `mouse:left` | 鼠标左键 |
| `mouse:right` | 鼠标右键 |
| `mouse:middle` | 鼠标中键 |
| `mouse:back` | 鼠标后退键 |
| `mouse:forward` | 鼠标前进键 |

注意：`left`（无前缀）是键盘左方向键；`mouse:left` 才是鼠标左键。

### 4.2 媒体动作（media:）

| 动作 | 含义 |
|---|---|
| `media:play-pause` | 播放/暂停 |
| `media:next-track` | 下一曲 |
| `media:prev-track` | 上一曲 |
| `media:stop` | 停止播放 |
| `media:mute` | 静音 |
| `media:volume-up` | 音量加 |
| `media:volume-down` | 音量减 |
| `media:brightness-up` | 亮度加 |
| `media:brightness-down` | 亮度减 |

这些媒体键由 USB Consumer HID 发送；系统、应用或鼠标固件是否响应，需另行实测。

### 4.3 鼠标内置功能（func: 或 function:）

| 动作取值 | 含义 |
|---|---|
| `func:dpi-up` | 下一较高 DPI 档 |
| `func:dpi-down` | 下一较低 DPI 档 |
| `func:dpi-cycle` | DPI 档位循环 |
| `func:dpi-default` | 默认 DPI |
| `func:dpi-shift` | DPI Shift（临时档） |
| `func:g-shift` | G-Shift 组合层 |
| `func:battery` | 电量指示 |
| `func:scroll-up` | 向上滚动 |
| `func:scroll-down` | 向下滚动 |
| `func:tilt-left` | 滚轮左倾 |
| `func:tilt-right` | 滚轮右倾 |
| `func:profile-next` | 下一个板载配置 |
| `func:profile-prev` | 上一个板载配置 |
| `func:profile-cycle` | 循环板载配置 |

例如 `function:dpi-cycle` 与 `func:dpi-cycle` 相同。G304 当前只支持一份板载配置，profile 相关动作虽可编码，但不代表存在其他板载配置可切换。滚轮倾斜、电量指示等功能同样应以实际硬件能力为准；本版未逐个实测。

### 4.4 特殊取值

- `g-shift` / `gshift`：与 `func:g-shift` 相同。
- `off` / `disabled` / `none`：禁用该绑定（仍受关键按键安全保护）。
- `unset`：仅允许 G-Shift 组合层，表示未设置；若启用 G-Shift，会按下文规则补位。
- `default`：本版明确拒绝，不能用它隐式覆盖为出厂值。
- 不要使用 `unknown:...` 或裸十六进制值，未知编码不允许应用。

## 5. G-Shift 安全规则

- 普通层物理左键必须是 `mouse:left`，右键必须是 `mouse:right`；启用 G-Shift 时组合层的左、右键也必须保留基本点击功能。
- 普通层最多一个 G-Shift 键。组合层对应槽由工具自动设为 G-Shift，其他槽不允许保留另一个 G-Shift。
- 启用 G-Shift 后，组合层中原本为 `unset` 的其他槽，自动补为对应普通层动作；左/右键可用性仍须通过校验。
- 若去掉 G-Shift 键，应同时清除原对应组合层 G-Shift 绑定（例如设为 `unset` 或具体动作），否则候选会被拒绝。
- 所有额外补位均体现在差异预览中。省略字段并不意味着可以绕过以上约束。

## 6. 已存在的宏引用（不支持创建宏）

`macro:00020000` 代表已有板载宏：第1字节 `00` 是宏类型，第2字节 `02` 是用户扇区号，后两字节 `0000` 是大端偏移。只允许用户宏扇区2–5、偏移0–254；必须使用8位小写十六进制。

使用宏时，`macro_hashes` 必须包含相应扇区号（4位小写十六进制，例如 `0002`）→完整255字节扇区 SHA-256（64位小写十六进制）。摘要与当前鼠标实际数据不一致即拒绝。新增/改指宏，必须能解码为有限的按键按下、释放及延时、并以结束标记终止；空宏、未配对释放、循环、跳转、未知指令不准入。最简单可靠的来源是从已读取的设备捕获当前宏预设；不应手填猜测哈希或将另一个鼠标的摘要强行复用。

示例宏在内存中合成，仅供离线预览。真机请先从自己的鼠标捕获配置；没有完全相同的宏扇区时不要尝试写入示例宏。

## 7. 可导入的示例

- [Shift+Tab 组合键](../presets/01-current-shift-tab.json)
- [合成的宏示例](../presets/02-original-macro.json)，不会安装或改写宏
- [标准导航与 DPI 循环](../presets/03-example-navigation.json)

## 8. 当前明确不支持修改的字段

JSON 预设没有 DPI 数值、DPI 默认索引、DPI Shift 数值、回报率、当前板载扇区、板载模式、灯光、固件或宏程序字节这些字段。它们不应出现在预设文件中。DPI 档和回报率可以在 GUI 中查看，DPI 功能可以通过按键映射切换已有档位。

更多使用和安全说明见 [README](../README.md)。
