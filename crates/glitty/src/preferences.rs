//! One independent native settings window. Its WebView has no terminal IPC.
use crate::{
    Result,
    desktop::Message,
    settings::{Ansi, Appearance, ColorSchemes, Settings},
    ui,
};
use tao::{
    dpi::LogicalSize,
    event_loop::{EventLoopProxy, EventLoopWindowTarget},
    window::{Window, WindowBuilder, WindowId},
};
use wry::{WebContext, WebView, WebViewBuilder};

pub struct Preferences {
    web: WebView,
    window: Window,
    pub preview: (Appearance, f64, ColorSchemes),
}

pub enum Update {
    Preview,
    Saved(Settings),
    Close,
}

impl Preferences {
    pub fn open(
        target: &EventLoopWindowTarget<Message>,
        context: &mut WebContext,
        settings: &Settings,
        active: crate::settings::Backend,
        adapter: Option<&str>,
        proxy: EventLoopProxy<Message>,
    ) -> Result<Self> {
        let window = WindowBuilder::new()
            .with_title("Glitty Settings")
            .with_window_icon(Some(ui::icon()))
            .with_visible(!cfg!(all(test, windows)))
            .with_theme(settings.theme.native())
            .with_inner_size(LogicalSize::new(760., 560.))
            .with_min_inner_size(LogicalSize::new(480., 360.))
            .build(target)?;
        let id = window.id();
        let data = serde_json::json!({
            "config":settings, "active":active, "adapter":adapter, "windows":cfg!(windows),
            "defaults":Settings::default(),
            "palettes":([Appearance::Dark,Appearance::Light,Appearance::Dusk,Appearance::Forest]
                .map(|theme|(theme,Ansi(theme.palette().ansi())))),
            "path":Settings::path().map(|p|p.display().to_string()),
        });
        let html = include_str!("preferences.html")
            .replace("/* STYLES */", include_str!("preferences.css"));
        // NavigateToString reports the in-memory document as a data URL
        // on WebView2. Refuse all subsequent navigations.
        let initial = std::cell::Cell::new(true);
        let builder = WebViewBuilder::new_with_web_context(context)
            .with_devtools(false)
            .with_html(html)
            .with_navigation_handler(move |url| {
                initial.replace(false)
                    && (url == "about:blank" || url.starts_with("data:text/html"))
            })
            .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
            .with_initialization_script(format!("window.preferences={data};"))
            .with_initialization_script(include_str!("preferences.js"))
            .with_ipc_handler(move |req| {
                let _ = proxy.send_event(Message::Preferences(id, req.into_body()));
            });
        #[cfg(windows)]
        let builder = wry::WebViewBuilderExtWindows::with_browser_accelerator_keys(builder, false);
        #[cfg(test)]
        let builder = builder.with_initialization_script(if crate::bench::preview() {
            if std::env::var("GLITTY_UI_SNAPSHOT").as_deref()==Ok("renderer") {
                "document.addEventListener('DOMContentLoaded',()=>{document.querySelector('[data-page=terminal]').click();const el=document.querySelector('#renderer');el.value='native';el.dispatchEvent(new Event('input',{bubbles:true}));setTimeout(()=>window.ipc.postMessage('test:ready'),350);})"
            } else if std::env::var("GLITTY_UI_SNAPSHOT").as_deref()==Ok("colors") {
                "document.addEventListener('DOMContentLoaded',()=>{document.querySelector('[data-page=colors]').click();setTimeout(()=>window.ipc.postMessage('test:ready'),350);})"
            } else {
                "document.addEventListener('DOMContentLoaded',()=>setTimeout(()=>window.ipc.postMessage('test:ready'),350))"
            }
        } else {
            include_str!("preferences_test.js")
        });
        #[cfg(target_os = "linux")]
        let web = {
            use tao::platform::unix::WindowExtUnix;
            use wry::WebViewBuilderExtUnix;
            builder.build_gtk(window.default_vbox().ok_or("Missing GTK container")?)?
        };
        #[cfg(not(target_os = "linux"))]
        let web = builder.build(&window)?;
        Ok(Self {
            web,
            window,
            preview: (
                settings.theme,
                settings.background_opacity,
                settings.ansi.clone(),
            ),
        })
    }
    pub fn id(&self) -> WindowId {
        self.window.id()
    }
    pub fn focus(&self) {
        self.window.set_minimized(false);
        self.window.set_focus();
    }
    pub fn error(&self, message: &str) {
        let data = serde_json::Value::String(message.into());
        let _ = self
            .web
            .evaluate_script(&format!("window.showError({data})"));
    }
    #[cfg(test)]
    pub fn press(&self, name: &str) {
        self.web
            .evaluate_script(&format!("document.getElementById('{name}').click()"))
            .unwrap();
    }
    #[cfg(all(test, windows))]
    pub fn snapshot(&self) -> Result {
        crate::bench::capture(&self.web)
    }
    #[cfg(windows)]
    fn choose_font(&self, current: &str) -> Result<Option<String>> {
        use tao::platform::windows::WindowExtWindows;
        use windows_sys::Win32::{Graphics::Gdi::LOGFONTW, UI::Controls::Dialogs::*};
        let mut font = LOGFONTW::default();
        for (slot, ch) in font
            .lfFaceName
            .iter_mut()
            .take(31)
            .zip(current.encode_utf16())
        {
            *slot = ch;
        }
        let mut dialog = CHOOSEFONTW {
            lStructSize: std::mem::size_of::<CHOOSEFONTW>() as u32,
            hwndOwner: self.window.hwnd() as _,
            lpLogFont: &mut font,
            Flags: CF_SCREENFONTS
                | CF_FIXEDPITCHONLY
                | CF_NOVERTFONTS
                | CF_INITTOLOGFONTSTRUCT
                | CF_NOSCRIPTSEL
                | CF_NOSTYLESEL
                | CF_NOSIZESEL
                | CF_FORCEFONTEXIST,
            ..Default::default()
        };
        // SAFETY: the window belongs to this thread. The native modal dialog
        // borrows our initialized LOGFONTW only for the duration of the call.
        if unsafe { ChooseFontW(&mut dialog) } == 0 {
            // SAFETY: read the extended error immediately on the calling thread.
            let code = unsafe { CommDlgExtendedError() };
            if code != 0 {
                return Err(format!("Font dialog error {code}").into());
            }
            return Ok(None);
        }
        let name = font
            .lfFaceName
            .split(|c| *c == 0)
            .next()
            .unwrap_or_default();
        Ok(Some(String::from_utf16(name)?))
    }
    pub fn update(&mut self, text: &str, saved: &Settings) -> Result<Update> {
        #[cfg(windows)]
        if let Some(font) = text.strip_prefix("font:") {
            if let Some(family) = self.choose_font(font)? {
                let data = serde_json::Value::String(family);
                self.web
                    .evaluate_script(&format!("window.useFont({data})"))?;
            }
            return Ok(Update::Preview);
        }
        if text == "cancel" {
            return Ok(Update::Close);
        }
        if let Some(data) = text.strip_prefix("preview:") {
            let (theme, alpha, ansi): (Appearance, f64, ColorSchemes) = serde_json::from_str(data)?;
            if !(0.2..=1.).contains(&alpha) {
                return Err("Invalid opacity".into());
            }
            if theme != self.preview.0 {
                self.window.set_theme(theme.native());
            }
            self.preview = (theme, alpha, ansi);
            return Ok(Update::Preview);
        }
        let cfg = Settings::parse(
            text.strip_prefix("save:")
                .ok_or("Invalid preferences action")?,
        )?;
        #[cfg(test)]
        {
            let _ = saved;
        }
        #[cfg(not(test))]
        cfg.save_at(
            &Settings::path().ok_or("Missing configuration path")?,
            saved,
        )?;
        Ok(Update::Saved(cfg))
    }
}
