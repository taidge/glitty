# Glitty

[简体中文](README.zh-CN.md)

Glitty is a desktop terminal for Windows, Linux and macOS. It combines [Glory](https://github.com/glory-rs/glory) with Alacritty’s terminal engine.

- Open tabs, split panes and restore saved layouts.
- Search scrollback, customize shortcuts and switch themes.
- Choose Wry or Native rendering with optional GPU acceleration.

## Get started

[Download a release](https://github.com/taidge/glitty/releases/latest) or install with Rust 1.100+ and the [platform dependencies](docs/GUIDE.md#构建与验证).

```sh
cargo install glitty --locked
glitty
```

Press **Ctrl+Shift+P** to open the command palette.

At a supported shell prompt, type two characters to see a suggestion from recent commands or common command names. Press **Right** to insert the hint and **Enter** to run the command. Each pane keeps up to 128 commands in memory. Secret detection is approximate. Start a private command with a space or set `"command_suggestions": false` to disable suggestions and clear this history.

[User guide](docs/GUIDE.md) · [Architecture](docs/DESIGN.md) · [Benchmarks](docs/PERFORMANCE.md) · [Roadmap](docs/ROADMAP.md) · [Apache-2.0](LICENSE)
