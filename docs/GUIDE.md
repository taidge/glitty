# Glitty 使用与构建指南

Glitty 是用 Rust 编写的桌面终端。每个标签可以包含多个独立的本地 Shell 窗格，Glory 负责界面和字符网格，Alacritty 负责终端模拟与 PTY。Windows 使用 ConPTY，Linux 使用 Unix PTY。主窗口可以选择 Wry 或 Native 渲染。macOS 已做交叉检查，原生运行仍待验证。

## 开始使用

从项目目录打开 `target\release\glitty.exe`，或在 PowerShell 运行以下命令。默认启动 Windows PowerShell，工作目录继承自启动 Glitty 的进程。

```powershell
.\target\release\glitty.exe
.\target\release\glitty.exe pwsh.exe -NoLogo
.\target\release\glitty.exe cmd.exe /D
.\target\release\glitty.exe wsl.exe
```

示例中的 PowerShell 7 和 WSL 需要本机已安装。首个参数是要执行的程序，其余参数传给该程序。新标签与新窗格采用相同的启动命令，优先使用焦点窗格上报且仍然存在的本地目录，否则回到初始目录。进程退出后保留输出，按 Enter 会重新执行原始命令。关闭标签会结束其中所有会话，最后一个标签关闭时窗口退出。一次关闭多个运行中的会话会弹出确认框，单个会话直接关闭。

Linux 和 macOS 默认使用 `$SHELL`，未设置则使用 `/bin/sh`。配置文件使用 `$XDG_CONFIG_HOME/glitty/config.json`，未设置时为 `~/.config/glitty/config.json`。

## 保存和恢复布局

用 Ctrl+Shift+P 搜索并执行 **Save layout**。下次启动时使用 `glitty --restore-layout`，Windows 从项目目录运行 `.\target\release\glitty.exe --restore-layout`。普通启动仍只开一个窗格。

布局保存在用户默认配置目录的 `layout.json`，与 `GLITTY_CONFIG` 指定的自定义配置文件相互独立。包含标签顺序、自定义名称、分屏方向及比例、活动标签、焦点、独占和只读状态。每个窗格启动新的默认 Shell，不存储进程、历史、工作目录或启动命令。恢复时不接受自定义启动命令。最多 32 个窗格、16 层嵌套。文件无效、窗口放不下或创建失败时会提示并尝试打开单个默认会话。

## 键盘、读屏和图片预览

- 应用请求 [Kitty 键盘协议](https://sw.kovidgoyal.net/kitty/keyboard-protocol/) 后，支持常用 CSI u 组合键、方向键、F1–F12、重复与释放事件。默认保留传统编码。系统保留键、非美式布局、数字小键盘、输入法组合文本和完整修饰键集合尚未全部覆盖。
- Ctrl+Shift+U 打开当前窗格的只读文本快照，按显示行和网格列恢复空白，可用键盘选择、复制或交给读屏软件。输出继续运行，快照保持不变，Esc 关闭。默认不会逐行播报持续输出。
- 设置 `"image_preview": true` 后，接收 [iTerm2 单段 OSC 1337](https://iterm2.com/documentation-images.html) 的 `File=inline=1` 静态 PNG。状态栏出现 PNG 后，在命令面板执行 **Preview last inline PNG**。每个窗格仅保留最近一张候选图片，关闭选项会清除缓存。输入最多 1 MiB，宽高各不超过 2048 像素，重新编码后最多 2 MiB。仅提供独立预览，不支持网格内排版、文件下载、GIF、Sixel 或 Kitty 图形协议。

## Shell 集成

支持 [OSC 7 工作目录](https://ghostty.org/docs/vt/osc/7) 和 [OSC 133 命令标记](https://learn.microsoft.com/en-us/windows/terminal/tutorials/shell-integration)。若 Shell 已发送这些序列，无需额外配置。Windows PowerShell 可在项目目录启动 Glitty 并为每个新会话加载可选脚本。

```powershell
$hook = (Resolve-Path .\crates\glory-term\integrations\glitty.ps1).Path
.\target\release\glitty.exe powershell.exe -NoLogo -NoExit -File $hook
```

也可在现有 PowerShell 会话中运行 `. .\crates\glory-term\integrations\glitty.ps1`。脚本包装当前提示符，报告本地目录、提示符边界与上次命令状态，不修改用户配置文件。它不接管 PSReadLine，缺少输出起点标记时跳转只选择输入所在的逻辑行，PowerShell 非原生错误的数字状态为近似值。自定义提示符若已有同类集成，请避免重复加载。

Glitty 不从终端文字推断目录。远端主机、UNC、非法路径和失效目录不会作为新会话的工作目录。目录由当前进程报告，建议只在可信会话中使用。重排网格或切换备用屏幕会清空旧命令定位标记，已有回滚文本仍可用搜索定位。

## 快捷键和鼠标

| 操作 | 按键 |
| --- | --- |
| 搜索命令、查看绑定 | Ctrl+Shift+P 或点击左上角星形图标，用方向键选择，Enter 执行，Esc 取消 |
| 上一个、下一个提示符 | Ctrl+Shift+↑、Ctrl+Shift+↓，需 Shell 集成 |
| 阅读可见文本 | Ctrl+Shift+U |
| 设置窗口 | Ctrl+逗号 或 **… → Settings** |
| 新建标签 | Ctrl+Shift+T |
| 向左或向右移动标签 | 拖动标签名，或 Ctrl+Shift+PageUp / PageDown |
| 关闭焦点窗格，若只剩一个则关闭标签 | Ctrl+Shift+W |
| 关闭整个标签 | 点击标签上的 × 或中键点击标签 |
| 下一个或上一个标签 | Ctrl+Tab 或 Ctrl+Shift+Tab |
| 向右、向下分屏 | Ctrl+Shift+D、Ctrl+Shift+E |
| 切换窗格 | 点击窗格或 Alt+方向键 |
| 移动分隔线 | 拖动分隔线，或按 Alt+Shift+方向键每次移动 5% |
| 均分布局、放大或还原焦点窗格 | Ctrl+Shift+B、Ctrl+Shift+Z |
| 搜索焦点窗格的可见内容与历史 | Ctrl+Shift+F 或点击放大镜 |
| 向前查找更早的匹配、向后查找更新的匹配 | Enter、Shift+Enter |
| 退出搜索、取消待确认操作 | Esc |
| 切换焦点窗格只读状态 | Ctrl+Shift+R |
| 跳至历史顶部或底部 | Ctrl+Shift+Home 或 Ctrl+Shift+End |
| 重新读取配置 | Ctrl+Shift+逗号 |
| 复制选区 | Ctrl+Shift+C 或更多菜单中的 Copy selection |
| 粘贴 | Ctrl+Shift+V、Shift+Insert 或更多菜单中的 Paste from clipboard |
| 向 Shell 发送中断 | Ctrl+C |
| 放大、缩小、恢复字号 | Ctrl++、Ctrl+-、Ctrl+0 |
| 查看历史 | 滚轮或 Shift+PageUp / PageDown |
| 选择文字、词、行 | 拖动、双击、三击 |
| 在应用接管鼠标时选择 | 按住 Shift 拖动 |

搜索默认按普通文本匹配并忽略大小写。Wry 下点击 Aa 切换大小写匹配，点击 .* 启用正则。Native 下按 Alt+C 切换大小写匹配，Alt+R 切换正则，Ctrl+V 粘贴第一行查询文本。按 Enter 从最新结果开始向上查找，再次按键循环定位。显示当前序号与总数，蓝色选区可直接复制，其余可见匹配为金色。编辑查询、切换匹配模式或关闭搜索会取消旧检索。每次查询最多索引一百万个匹配，超出时总数带 +。搜索以当前终端缓冲区为准，不会读取 Shell 的历史文件。

通过 Glitty 粘贴时，换行、ESC 或超过 4096 字节的内容会触发确认。确认前检查预览，Esc 可取消。Ctrl+V 仍是发送给终端程序的控制键，Shell 自己读取剪贴板时不会走 Glitty 的粘贴流程。

## 标签栏与外观

Windows 默认将标签和窗口按钮放在同一行。拖动空白区域可移动窗口。窗口变窄时，部分操作收进右侧 **…** 菜单。点击加号旁的下拉箭头可查看全部标签，也能在标签上滚动切换。

- 按住标签名拖动，插入线显示放置位置。靠近标签区边缘停留可滚到隐藏的标签，Esc 取消。移动不会切换焦点或重启进程。使用 **Save layout** 可保存新顺序。
- 双击标签名，或在右键菜单、命令面板选择 **Rename tab**，按 Enter 确认，留空恢复自动标题。默认使用 Shell 上报的目录名，未上报时显示 Shell 名。数字徽标表示窗格数量。
- 通过 **…** 或命令面板执行 **Swap with next pane** 交换位置，或用 **Move pane to new tab** 把当前窗格移到相邻的新标签。两个操作都会保留运行中的会话。
- **Toggle light / dark theme** 即时切换界面和终端配色。切换仅在当前窗口生效，重载会重新读取配置。将 `"theme": "light"` 写入配置可默认使用浅色。

## 选择渲染器

按 **Ctrl+逗号** 打开 **Settings → Terminal → Terminal renderer**。选择后保存，下一次启动 Glitty 时生效。现有窗口维持当前渲染器和会话。关闭窗口会结束其中的 Shell，可先启动另一个 Glitty 窗口验证。旧配置默认使用 Wry。

| 后端 | 工作方式及差异 |
| --- | --- |
| Wry | 默认。Windows 使用 WebView2，Linux 使用 WebKitGTK。包含完整菜单、Windows 一体式标题栏、背景透明度、PNG 预览及正则搜索 |
| Native | 实验性。Glory Apace 布局，默认 Vello CPU + softbuffer，可开启 GPU 加速。Windows 原生构建优先使用 Direct3D 11，其他平台使用 wgpu。主窗口不创建 WebView。使用系统标题栏和不透明背景，支持命令面板和正则搜索。PNG 预览仅在 Wry 可用 |

选择 **Native** 后会显示 **GPU acceleration**。开启后保存并重新启动，状态栏显示 `Native · GPU`，再次进入设置可查看显卡名称和图形 API。未检测到硬件适配器、初始化失败或运行时设备丢失时，Glitty 会尝试用 CPU 继续显示原有会话。追求低内存可保持关闭。Native 自动局部重绘，CPU 和 GPU 都能复用连续上滚的内容。GPU 模式在窗口最小化或尺寸为零满 3 秒后释放该窗口的绘制资源。最后一个使用设备的窗口休眠或关闭时，设备和图集一起释放。Shell 继续运行，恢复时首次显示会稍慢。参见[实测对比](PERFORMANCE.md)。

Native GPU 对单窗格的普通等宽文字和基本汉字复用布局。中文输出时按需回收字形图集中的旧行，遇到组合字符、特殊样式或分屏时自动使用 Apace 完整排版。Windows 增加了微软雅黑作为中文回退字体。可用 `python tools/compare.py --modes gpu --han --rounds 3` 复测中文输出。

Native 中按 **Ctrl+Shift+N** 或在命令面板选择 **New window**，可从当前窗格的工作目录新开独立窗口。自定义快捷键优先。通过此方式打开的窗口共享兼容的 GPU 设备、着色器、实例缓冲和字形图集，输入、标签、滚动历史和 Shell 各自独立。单独启动多个 Glitty 进程不会共享。Windows 上可在启动前设定 `WGPU_BACKEND=vulkan` 或 `WGPU_BACKEND=dx12` 来指定 wgpu 后端。

Native 的文本查看器可使用滚轮、方向键、PageUp / PageDown 和 Home / End 浏览。Ctrl+Shift+C 复制整个快照，Esc 返回终端。在搜索、重命名和命令面板内用 Ctrl+V 只粘贴剪贴板首行，最多容纳 1024 个字符。

两种模式都使用独立的 Wry 设置窗口。Native 可点击顶部 Settings，或按 Ctrl+逗号切回 Wry。单击 Split 左右分屏，Shift+单击 Split 上下分屏。右键标签可重命名，中键关闭。标题栏、透明度和图片预览的原有偏好会保留。

也可在配置文件中写 `"renderer": "native"` 或 `"renderer": "wry"`。如需临时绕过配置，设置环境变量 `GLITTY_RENDERER` 为 `wry` 或 `native` 再启动。环境变量优先于配置，不会改写文件。PowerShell 中执行 `Remove-Item Env:GLITTY_RENDERER` 后新窗口将重新使用配置文件。

## 设置窗口

按 **Ctrl+逗号** 打开独立窗口。可随时返回终端查看效果。**Save** 或 Ctrl+S 保存，**Cancel**、Esc 或关闭窗口恢复原先外观。恢复默认值也需要保存才会写入文件，原有快捷键保留。

| 页面 | 可调设置 |
| --- | --- |
| Appearance | Midnight、Daylight、Dusk、Forest 或跟随系统。背景不透明度可从 20% 调到 100%，默认完全不透明。主题与不透明度实时预览。Windows 可选系统标题栏，重启后生效 |
| ANSI colors | 为每套主题单独编辑 8 个标准色和 8 个亮色。点击色块或输入 `#RRGGBB`。Reset palette 只还原当前色板。跟随系统时使用 Midnight 或 Daylight 的色板 |
| Text & cursor | 预览等宽字体、字号、行高和光标。Windows 的 Choose font 打开系统字体对话框。保存后才会重排终端网格 |
| Terminal | 主窗口渲染器、回滚行数、PNG 预览和配置文件路径。减少回滚行数会在保存后丢弃超出的历史 |

透明度仅作用于终端默认底色。工具栏、光标、选区和程序绘制的背景保持实色，实际穿透效果取决于桌面合成器支持。

## 配置

配置文件为可选项，Windows 默认查找 `%APPDATA%\Glitty\config.json`，其他平台使用 `$XDG_CONFIG_HOME/glitty/config.json` 或 `~/.config/glitty/config.json`。也可设置 `GLITTY_CONFIG` 指向一个 JSON 文件。可用项目中的 [配置示例](../crates/glitty/config.example.json) 试运行。设置窗口会写入指定的文件，以下示例使用临时副本。

```powershell
$env:GLITTY_CONFIG = (New-TemporaryFile).FullName
Copy-Item .\crates\glitty\config.example.json $env:GLITTY_CONFIG
.\target\release\glitty.exe
```

| 字段 | 默认值 | 可选范围 |
| --- | --- | --- |
| `renderer` | wry | wry 或 native，保存后下次启动生效 |
| `native_gpu` | false | 仅对 Native 生效。设置为 true 后，下次启动优先使用 GPU |
| `theme` | dark | dark、light、dusk、forest、system |
| `background_opacity` | 1.0 | 0.2 到 1.0 |
| `ansi` | {} | 键为 dark、light、dusk、forest 中的一个或多个，值为 16 个 `#RRGGBB` 字符串，依次对应 ANSI 0–15 |
| `native_titlebar` | false | Windows 设为 true 使用系统标题栏，重启生效。其他平台始终使用系统标题栏 |
| `font_family` | Cascadia Mono | 已安装的等宽字体名 |
| `font_size` | 16 | 10 到 32 像素 |
| `line_height` | 1.4 | 字号的 1 到 2 倍 |
| `scrollback` | 10000 | 0 到 100000 行 |
| `cursor` | block | block、beam、underline、hollow |
| `image_preview` | false | 启用单段静态 PNG 预览 |
| `shortcuts` | 内置绑定 | 命令 ID 到组合键的映射，空字符串取消绑定 |

[命令清单](../crates/glitty/src/commands.json) 每行依次为 ID、名称、默认键、内部动作。示例 `"shortcuts": {"palette": "Ctrl+Alt+P", "copy": ""}`。修饰键按 Ctrl、Alt、Shift 顺序填写，至少包含 Ctrl 或 Alt，主键可用 A–Z、F1–F12、Tab、PageUp、PageDown、Home、End、Comma 或 ArrowLeft 等方向键。Alt+F4、重复键及未知命令会被拒绝。字号、翻页和 Shift+Insert 等固定辅助键不在命令清单中。

修改后按 Ctrl+Shift+逗号应用到现有会话，字号缩放重置为配置值。减少历史行数会释放旧内容。光标形状可由终端程序覆盖。启动时配置无效会回退到默认值，重载无效配置则保留原设置。

## 构建与验证

使用 Rust 1.99 或更高版本。Windows 构建需要 MSVC 工具链和 Windows SDK，运行需要支持 ConPTY 的 Windows 及 WebView2 Runtime。依赖来自 crates.io 和工作区，CSS、输入脚本均编入可执行文件。

```powershell
cargo run --locked
cargo build --release --workspace --locked
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
node --test crates/glitty/src/controls.test.cjs
```

在 Debian 12 上构建需安装 Rust、常规编译工具和 [Wry 的 WebKitGTK 开发库](https://docs.rs/wry/latest/wry/)。以下命令包括 Linux 图形测试所需的虚拟显示、字体和辅助功能服务。

```sh
sudo apt-get install build-essential pkg-config libwebkit2gtk-4.1-dev libxdo-dev libxkbcommon-dev xvfb xauth fonts-dejavu-core dbus-x11 at-spi2-core
cargo build --workspace --release --locked
cargo test --workspace --locked
GLITTY_TEST_WEBVIEW=1 WEBKIT_DISABLE_DMABUF_RENDERER=1 dbus-run-session -- xvfb-run -a cargo test --locked -p glitty --test native
GLITTY_TEST_APACE=1 WEBKIT_DISABLE_DMABUF_RENDERER=1 dbus-run-session -- xvfb-run -a cargo test --locked -p glitty --test native
```

macOS 在安装 Xcode 命令行工具后运行常规 Cargo 构建和测试，并在图形会话中执行 `GLITTY_TEST_WEBVIEW=1 cargo test --locked -p glitty --test native`。三平台检查已写入 [CI](../.github/workflows/desktop.yml)。

Node.js 仅用于事件转换测试。渲染器对比、缩放与四窗格刷新基准见 [PERFORMANCE.md](PERFORMANCE.md)。Windows 测试会启动短生命周期的 PowerShell、cmd 子进程和隐藏的 WebView2 测试窗口。若桌面宿主启动失败，可检查 `%LOCALAPPDATA%\Glitty\startup-error.log`。WebView2 配置目录位于 `%LOCALAPPDATA%\Glitty\WebView`。

## 工程结构与范围

根目录是虚拟 Cargo workspace，所有 crate 位于 `crates/` 下。[桌面程序](../crates/glitty) 管理窗口、布局、输入和配置，[glory-term](../crates/glory-term) 提供可复用的终端会话、搜索与 Glory 视口。参见 [设计说明](DESIGN.md) 和 [功能对照与后续计划](ROADMAP.md)。

已在 Windows 和 Debian 上运行原生 WebView 与真实 PTY 测试。macOS、真实读屏软件、不同中文输入法和复杂 Emoji 序列仍需实机验证。
