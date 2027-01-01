# glitty-core

A local terminal for Rust applications. The host owns the window, event loop, permissions and clipboard. Each session has one PTY and one Alacritty grid. The core does not depend on the Glitty desktop application, Wry, Tao, Sapid or a GPU backend.

## Choosing a build

| Cargo features | Use |
| --- | --- |
| No default features | Feed local bytes to `TerminalModel` and inspect frames or protocol replies without opening a PTY. |
| `pty-alacritty` | Evented local terminal, including the default Glitty desktop backend. |
| `pty-portable` | Local terminal with per-child environment removal and optional shell integration. |
| `glory-view` | Embeddable Glory grid, `TerminalView` and the existing `viewport` API. |

The default features are `pty-alacritty` and `glory-view`. If both PTYs are available, the session builder prefers Alacritty. Choose `.driver(Driver::Portable)` when removing environment variables or enabling shell scripts. An unsupported capability produces an error. The lower-level `Terminal::spawn_monitored` entry point for hosts with their own event routing prefers the portable driver.

## Embedded terminal

Run the [complete example](examples/embeddable.rs) from the Glitty workspace.

```sh
cargo run --locked -p glitty-core --example embeddable
```

The example mounts a borderless view, starts an echo child, writes through its controller and checks the rendered result. An application can use the same flow with a shell.

```rust
use glitty_core::{Geometry, Session, TerminalView};

fn attach(wake: impl Fn() + Send + Sync + 'static)
    -> std::io::Result<(Session, TerminalView)>
{
    let session = Session::builder(glitty_core::default_shell())
        .geometry(Geometry::new(120, 32, 9.0, 18.0))
        .history(10_000)
        .on_wake(wake)
        .spawn()?;
    let view = TerminalView::new(session.controller());
    Ok((session, view))
}
```

Mount `view.widget(scope)` in a Glory tree. The wake callback should schedule work on the host UI thread. Call `session.drain_changes()` there, even for hidden tabs. For a visible dirty pane call `view.present(&session.snapshot_frame())`. Capture the latest frame when a hidden pane becomes visible. The driver answers terminal requests without waiting for the UI.

- `spawn()` waits for startup. `start()` reports asynchronous success or failure through changes. `ExitReason` describes the process, while `Session::exit_status()` reports a shell command marker.
- `Session::rebind()` invalidates old input handles and paste approvals. Drop the view to detach it. Call `Session::close()` to shut down the PTY and wait for the returned receiver off the UI thread.
- Use `Controller::prepare_paste`, review its decision and consume the ticket with `confirm_paste`. Dropping the ticket cancels it. The driver checks bracketed mode again before writing. If the mode changed in the queue, the driver discards the paste and reports `Changes::paste_cancelled`. A partial write always finishes the original sequence.
- Image previews, notification capture, automatic replies and startup scripts are opt-in. Review notification actions and validate reported directories in the host. Replay restores sanitized display history only.
- `Geometry::new` takes columns first, then rows and pixel cell dimensions. Buffer points are absolute row and column pairs. The maximum grid is 600 columns by 300 rows.

Existing `Command`, `Session::spawn_with`, `Session::poll` and `Session::frame` callers can keep their cached run projection. `snapshot_frame()` returns a shared immutable grid frame. Use `source().capture()` only for operations that need a frozen scrollback.

[Source](https://github.com/taidge/glitty/tree/main/crates/core) · Apache-2.0
