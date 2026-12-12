//! `portos-avatar <url> [--data <dir>] [--camera]`: the droid's window. A small,
//! frameless, transparent, always-on-top native webview (`WebView2` on
//! Windows, `WKWebView` on macOS) that shows the avatar page the agent worker
//! serves on loopback. The page holds the voice call, so the webview grants
//! the microphone and autoplay without asking: it only ever loads that page.
//! It grants the camera too, but only with `--camera` (the agent's `camera`
//! setting); without it the camera is denied.
//! The window is moved by the thin strip at its top; closing it (or the
//! worker going away) ends it.

use std::process::ExitCode;

#[cfg(any(windows, target_os = "macos"))]
fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(url) = args.next() else {
        eprintln!("usage: portos-avatar <url> [--data <dir>] [--camera]");
        return ExitCode::from(2);
    };
    let mut data = None;
    let mut camera = false;
    while let Some(a) = args.next() {
        if a == "--data" {
            data = args.next().map(std::path::PathBuf::from);
        } else if a == "--camera" {
            camera = true;
        }
    }
    // Never the webview's default, a folder beside this executable: that is
    // inside the installed plugin release. The worker always passes `--data`
    // (`<instance data>/webview`); started by hand, the user's temp folder.
    let data = data.unwrap_or_else(|| std::env::temp_dir().join("portos-avatar-webview"));
    match window::run(&url, data, camera) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("portos-avatar: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn main() -> ExitCode {
    eprintln!("portos-avatar: the avatar window is supported on Windows and macOS only");
    ExitCode::from(2)
}

#[cfg(any(windows, target_os = "macos"))]
mod window {
    use std::path::PathBuf;

    use tao::dpi::LogicalSize;
    use tao::event::{Event, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoopBuilder};
    use tao::window::WindowBuilder;
    use wry::{PermissionKind, PermissionResponse, WebContext, WebViewBuilder};

    /// A drag strip at the top of the page: the window has no frame.
    const DRAG: &str = r#"
window.addEventListener("DOMContentLoaded", () => {
  const strip = document.createElement("div");
  strip.style.cssText = "position:fixed;top:0;left:0;right:0;height:22px;z-index:99;cursor:move;-webkit-app-region:drag";
  strip.addEventListener("mousedown", (e) => { if (e.button === 0) window.ipc.postMessage("drag"); });
  document.body.appendChild(strip);
});
"#;

    enum User {
        Drag,
        /// A reply another agent asked for: come forward even if minimized.
        Show,
    }

    pub fn run(url: &str, data: PathBuf, camera: bool) -> Result<(), String> {
        let origin = page_origin(url).ok_or("the URL must be a loopback http URL")?;
        let event_loop = EventLoopBuilder::<User>::with_user_event().build();
        let proxy = event_loop.create_proxy();
        let window = WindowBuilder::new()
            .with_title("Droid")
            .with_inner_size(LogicalSize::new(360.0, 480.0))
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top(true)
            .with_resizable(false)
            .build(&event_loop)
            .map_err(|e| e.to_string())?;
        let mut context = WebContext::new(Some(data));
        let builder = WebViewBuilder::new_with_web_context(&mut context)
            .with_url(url)
            .with_transparent(true)
            .with_autoplay(true)
            .with_initialization_script(DRAG)
            .with_ipc_handler(move |req| {
                let event = match req.body().as_str() {
                    "drag" => User::Drag,
                    "show" => User::Show,
                    _ => return,
                };
                let _ = proxy.send_event(event);
            })
            // Only the droid's own page: no navigating away.
            .with_navigation_handler(move |to| to.starts_with(&origin))
            .with_permission_handler(move |kind| match kind {
                PermissionKind::Microphone | PermissionKind::Autoplay => PermissionResponse::Allow,
                PermissionKind::Camera if camera => PermissionResponse::Allow,
                _ => PermissionResponse::Deny,
            });
        #[cfg(windows)]
        let builder = {
            use wry::WebViewBuilderExtWindows;
            builder.with_additional_browser_args("--autoplay-policy=no-user-gesture-required")
        };
        let webview = builder.build(&window).map_err(|e| e.to_string())?;
        event_loop.run(move |event, _, flow| {
            *flow = ControlFlow::Wait;
            let _ = &webview;
            match event {
                Event::UserEvent(User::Drag) => {
                    let _ = window.drag_window();
                }
                Event::UserEvent(User::Show) => {
                    window.set_visible(true);
                    window.set_minimized(false);
                    window.set_focus();
                }
                Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => *flow = ControlFlow::Exit,
                _ => {}
            }
        })
    }

    /// `http://127.0.0.1:<port>` from the page URL; only loopback pages.
    fn page_origin(url: &str) -> Option<String> {
        let rest = url.strip_prefix("http://")?;
        let host = rest.split('/').next()?;
        let name = host.rsplit_once(':').map_or(host, |(h, _)| h);
        matches!(name, "127.0.0.1" | "localhost").then(|| format!("http://{host}/"))
    }
}
