//! GTK and AppKit require creation of the event loop on the main thread.
//! The normal Rust test harness runs tests on worker threads.
#![cfg_attr(unix, allow(unused_imports, dead_code))]
#[cfg(unix)]
mod bench;
#[cfg(unix)]
mod desktop;
#[cfg(unix)]
mod layout;
#[cfg(unix)]
mod preferences;
#[cfg(unix)]
mod settings;
#[cfg(unix)]
mod ui;
#[cfg(unix)]
mod workspace;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
fn main() -> Result {
    #[cfg(unix)]
    if std::env::var_os("GLITTY_TEST_WEBVIEW").is_some()
        || std::env::var_os("GLITTY_TEST_APACE").is_some()
    {
        let native = std::env::var_os("GLITTY_TEST_APACE").is_some();
        desktop::run_with(
            glitty_core::Command {
                program: "/bin/sh".into(),
                args: vec![
                    "-c".into(),
                    "printf 'GLITTY_RENDER_OK\\n中A中\\npid-%s\\n' \"$$\"; read -r _".into(),
                ],
                cwd: std::env::current_dir()?,
            },
            false,
            native.then_some(settings::Backend::Native),
        )?;
        println!(
            "{} smoke test passed",
            if native { "Apace" } else { "Native WebView" }
        );
    }
    Ok(())
}
