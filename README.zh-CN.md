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

[使用指南](docs/GUIDE.md) · [架构设计](docs/DESIGN.md) · [性能测试](docs/PERFORMANCE.md) · [路线图](docs/ROADMAP.md) · [Apache-2.0](LICENSE)
