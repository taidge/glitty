# Glitty

[English](README.md)

Glitty 是一款面向 Windows、Linux 和 macOS 的桌面终端，使用 Rust 开发，由 [Glory](https://github.com/glory-rs/glory) 构建界面，采用 Alacritty 终端引擎。

- 多标签、分屏和布局恢复
- 历史搜索、自定义快捷键和主题
- 可选 Wry 或 Native 渲染，支持 GPU 加速

## 快速开始

[下载发行版](https://github.com/taidge/glitty/releases/latest)，或准备好 Rust 1.100+ 和[系统依赖](docs/GUIDE.md#构建与验证)后运行以下命令。

```sh
cargo install glitty --locked
glitty
```

按 **Ctrl+Shift+P** 打开命令面板。

在支持的 shell 提示符后输入至少两个字符，Glitty 会根据最近的命令和常用命令名提供建议。按 **→** 补全，按 **Enter** 执行。每个窗格仅在内存中保留最近 128 条命令。敏感信息过滤可能有遗漏，私密命令请以空格开头，或设置 `"command_suggestions": false` 关闭建议并清空该历史。

[使用指南](docs/GUIDE.md) · [架构设计](docs/DESIGN.md) · [性能测试](docs/PERFORMANCE.md) · [路线图](docs/ROADMAP.md) · [Apache-2.0](LICENSE)
