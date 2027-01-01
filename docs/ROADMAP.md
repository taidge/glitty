# Glitty 功能对照与后续计划

对照对象为 Ghostty、Windows Terminal 和 WezTerm。以下结论针对 Glitty 当前代码与 Windows 测试结果。优先级按对日常使用的影响排序。

## 已交付和仍有差异的功能

| 参考能力 | Glitty 现状 | 仍需改进 |
| --- | --- | --- |
| [Ghostty 分屏操作](https://ghostty.org/docs/config/keybind/reference#new_split) · [Windows Terminal 窗格](https://learn.microsoft.com/en-us/windows/terminal/panes) | 同一标签可嵌套左右、上下分屏，支持点击与方向键切焦、键盘或拖动调尺寸、均分、独占、与下一窗格交换、移到新标签和关闭 | 将窗格移入已有标签 |
| [Ghostty 搜索](https://ghostty.org/docs/config/keybind/reference#start_search) · [Windows Terminal 搜索](https://learn.microsoft.com/en-us/windows/terminal/search) · [WezTerm 搜索模式](https://wezterm.org/config/lua/keyassignment/Search.html) | 聚焦窗格内搜索可见内容与历史，支持普通文本、正则、区分大小写、可取消的后台检索、匹配计数、可见结果高亮和循环定位 | 超过一百万个结果时当前会限制索引数量，极长单条软换行需进一步优化 |
| [Ghostty 粘贴保护](https://ghostty.org/docs/config/reference#clipboard-paste-protection) · [Windows Terminal 交互设置](https://learn.microsoft.com/en-us/windows/terminal/customize-settings/interaction) | Glitty 的粘贴操作遇到换行、ESC 或超过 4096 字节时显示预览并要求确认，默认焦点为取消 | 更详细的控制字符提示、按配置调整阈值 |
| [Ghostty 只读模式](https://ghostty.org/docs/config/keybind/reference#toggle_readonly) 与[关闭确认](https://ghostty.org/docs/config/reference#confirm-close-surface) | 每个窗格独立只读，仍可查找、选择、复制。关闭涉及两个及以上活动会话的标签或窗口时要求确认 | 根据前台任务判断单会话是否正忙。当前单窗格关闭仍会直接结束该会话 |
| [Ghostty 配置](https://ghostty.org/docs/config/reference) | 支持独立设置窗口、主题、透明度、ANSI 色板、JSON 字体、字号、行高、历史行数、默认光标样式和命令快捷键，支持重载 | 导入外部配色方案、按 Shell 设置不同配置 |
| [Ghostty Shell 集成](https://ghostty.org/docs/features/shell-integration) | 本地 OSC 7 目录继承、OSC 133 命令定位与退出码、可选 PowerShell 提示符脚本 | 网格重排后恢复旧标记、更多 Shell 的集成脚本 |
| [Ghostty 命令面板](https://ghostty.org/docs/config/keybind/reference#toggle_command_palette) | Ctrl+Shift+P 按名称、ID、绑定筛选命令，支持键盘与鼠标执行 | 更多快捷键类型和上下文绑定 |

## 本轮进度

| 优先级 | 状态 | 实现与验收 |
| --- | --- | --- |
| P0 键盘与渲染 | 工程实现完成，实机验收待办 | WebView2 页面缩放 100%、150%、200% 下检查中文双宽字符、选区与输入锚点。纯事件测试覆盖组合输入、取消与重复提交。四窗格基线、快照复用、减少行尾空格传输和三轮复测见 [性能记录](PERFORMANCE.md) |
| P1 Shell 集成 | 已实现 | 真实 ConPTY 测试覆盖中文及空格路径、目录失效回退、PowerShell 脚本上报、子会话实际目录和命令退出码。解析器测试覆盖远程地址拒绝、跨读分片、同屏命令选取与前后跳转 |
| P1 操作与布局 | 已实现 | [命令面板与自定义绑定](GUIDE.md)、拖动嵌套分隔线、最小尺寸保护。测试通过控制器调整两个活动会话的分隔线，验证原进程标识输出和内容保留 |
| P1 搜索反馈 | 已实现 | [后台检索](../crates/core/src/client/live.rs) 支持取消与增量更新。十万行满历史中继续写入，验证定位、循环、新增及淘汰。WebView2 测试检查匹配序号、全部可见中文匹配的颜色和当前选区 |

## 仍需验收

- P0 在真实 Windows 显示缩放 100%、150%、200% 分别检查输入法候选窗、行尾预编辑、选择与复制。WebView2 页面缩放和系统 DPI 是不同的测试条件。[验收步骤](PERFORMANCE.md#缩放回归)。
- P0 隐藏窗口测试只统计 DOM 合并和更新耗时，显示器实际呈现间隔、丢帧仍需可见窗口测量。
- P1 真实鼠标拖动手感、快捷键与用户现有 Shell 插件的交互、长时间高吞吐仍需日常使用验证。

## P2 兼容性和易用性

| 方向 | 已实现和验证 | 待办 |
| --- | --- | --- |
| Linux | Debian 12 x86_64 容器内完成 Release 构建和 35 项测试。GTK、WebKitGTK 在 Xvfb 上完成双窗格图形测试，真实 PTY 覆盖输入、尺寸、退出、PNG 与 CSI u | Wayland、实际桌面输入法与打包安装 |
| macOS | Intel 和 Apple Silicon 的工作区及所有测试目标通过 cargo check。添加主线程 AppKit 测试入口及[三平台 CI](../.github/workflows/desktop.yml) | 在真实 macOS 上链接并运行图形与 PTY 测试。由 GitHub Actions 验证 |
| 键盘 | 接入 [Kitty 键盘协议](https://sw.kovidgoyal.net/kitty/keyboard-protocol/) 的模式协商、常用组合键、重复和释放。Unix PTY 实测 Ctrl+C 编码与模式退出 | 非美式布局、数字小键盘、锁定键和扩展功能键 |
| 图片 | [OSC 1337](https://iterm2.com/documentation-images.html) 单段静态 PNG，默认关闭，每窗格最近一张，用户主动打开预览。Windows 和 Linux 真实 PTY 通过 | 网格内排版、滚动重排及 Kitty 图形分块与删除 |
| 布局 | Save layout 与 `--restore-layout`，保留标签名称与顺序、嵌套比例、焦点、独占和只读。文件校验与真实会话重新创建均已验证 | 恢复窗口尺寸、多个命名布局。运行进程重连独立设计 |
| 可访问性 | Ctrl+Shift+U 打开可选取的只读文本快照。命令面板活动项、确认框和搜索计数补充语义，增强强制颜色下的焦点提示 | 真实 NVDA、VoiceOver 和 Orca 朗读验收 |

Windows Debug 与 Release 各 40 项测试通过，另有 5 项 JavaScript 测试。WebView2 在 100%、150%、200% 页面缩放下检查顶部控件边界、双窗格和中文搜索。Windows 与 Linux 通过子进程打印的 PID 检查交换及分离窗格前后的会话身份。操作和构建命令见 [使用指南](GUIDE.md)。

## 渲染后端

- 已支持独立设置窗口选择 Wry 或 Native，下一次启动生效。Windows 和 Linux 测试覆盖真实 PTY 的双窗格像素、设置窗口及两个方向的渲染器切换。测试配置与用户配置隔离。
- Native 支持多标签、分屏、键鼠、正则和大小写搜索、命令面板、文本查看器翻页及主题。Glory Apace 可使用 Vello CPU 或 终端专用 D3D11 或 wgpu 管线。Windows 已验证硬件双窗格像素、模拟设备丢失后保留会话和[渲染器对比](PERFORMANCE.md)。
- Native 已支持同进程多窗口共享设备和 R8 图集、按变化范围绘制、CPU 和 GPU 整数上滚复用、单页字形图集及最小化后延时释放设备。测试覆盖局部修改和擦除、滚屏与完整重绘像素对比、双窗格 GPU 纹理读回、设备回退及带后台输出的最小化恢复。已加入单窗格等宽文本排版复用、按需缩小字形光栅化暂存区、按行淘汰和中文高频输出基准。后续验证高 DPI 多屏切换、长时间多字体交替输出、分屏快速排版和更多驱动上的工作集。
- 待补充 Native PNG 预览、透明合成、辅助功能接口及 IME 实机验收。在本地高刷新率屏幕上测量实际呈现和输入延迟，并验证 Linux、macOS 硬件适配器。

## 标签栏与外观

布局参考 [Windows Terminal 的标题栏设置](https://learn.microsoft.com/en-us/windows/terminal/customize-settings/appearance)、[Ghostty 的窗口样式](https://ghostty.org/docs/config/reference#macos-titlebar-style) 和 [WezTerm 的标签外观](https://wezterm.org/config/appearance.html)。

- Wry 在 Windows 默认合并标签栏与窗口控制区，可通过 `native_titlebar` 恢复系统标题栏。Linux 与 macOS 保留系统装饰。
- 活动标签始终可见，支持下拉列表、滚轮切换、双击重命名、右键菜单和中键关闭。顶部提供分屏、搜索和更多操作，底部显示状态、目录、当前窗格和行列数。
- 标签支持拖拽排序、边缘滚动和键盘移动。测试用真实 PTY 和合成指针事件检查原会话、标签名称及焦点。
- 独立设置窗口支持四套主题、跟随系统、按主题定制 ANSI 色板和终端背景透明度。已验证预览、取消、重新打开、保存流程和配置文件冲突保护。
- 待在实际桌面验收系统深浅色变化、窗口合成、跨屏拖动、系统字体选择与原生窗口吸附。

## 接下来的验收顺序

1. 优先补 macOS 原生运行，以及前述 P0 窗口拖动、边缘缩放、系统 DPI、候选窗和帧呈现验收。
2. 对照常用全屏编辑器和非美式键盘，扩展 Kitty 键盘协议用例。
3. 验证图片与网格行的定位及失效策略，再扩展图形协议覆盖面。保留显式启用和资源限制。
