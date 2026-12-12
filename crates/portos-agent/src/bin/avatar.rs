//! `portos-avatar <url> [--data <dir>] [--camera] [--exit-with-stdin]`: the
//! droid's window. A small, frameless, transparent, always-on-top native
//! webview (`WebView2` on Windows, `WKWebView` on macOS) that shows the
//! avatar page the agent worker serves on loopback. The page holds the voice
//! call, so the webview grants the microphone and autoplay without asking:
//! it only ever loads that page. It grants the camera too, but only with
//! `--camera` (the agent's `camera` setting); without it the camera is
//! denied.
//! The window has no title bar: a strip along its top (`assets/window.js`)
//! moves it, and its buttons minimize and close it. Closing it (or the
//! worker going away) ends this process; the droid keeps running. With
//! `--exit-with-stdin` (the worker always passes it) the window also ends
//! when its stdin closes: the worker holds the other end of that pipe, and
//! the system closes it however the worker ends, killed outright included,
//! so the window and its webview never outlive the droid.
//! Grips in its bottom corners scale it and one on its bottom edge frames
//! the character (`assets/resize.js`, sizes in `portos_agent::window_size`);
//! the size is kept in `window.json` in the data folder.

use std::process::ExitCode;

#[cfg(any(windows, target_os = "macos"))]
fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(url) = args.next() else {
        eprintln!("usage: portos-avatar <url> [--data <dir>] [--camera] [--exit-with-stdin]");
        return ExitCode::from(2);
    };
    let mut data = None;
    let mut camera = false;
    let mut exit_with_stdin = false;
    while let Some(a) = args.next() {
        if a == "--data" {
            data = args.next().map(std::path::PathBuf::from);
        } else if a == "--camera" {
            camera = true;
        } else if a == "--exit-with-stdin" {
            exit_with_stdin = true;
        }
    }
    // Never the webview's default, a folder beside this executable: that is
    // inside the installed plugin release. The worker always passes `--data`
    // (`<instance data>/webview`); started by hand, the user's temp folder.
    let data = data.unwrap_or_else(|| std::env::temp_dir().join("portos-avatar-webview"));
    match window::run(&url, data, camera, exit_with_stdin) {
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

    use portos_agent::window_size::{self, Bounds, Request, Size};
    use tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
    use tao::event::{Event, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
    use tao::monitor::MonitorHandle;
    use tao::window::{Window, WindowBuilder};
    use wry::{PermissionKind, PermissionResponse, WebContext, WebViewBuilder};

    /// The window's frame, added to the page: a strip at the top that moves
    /// the window, with minimize and close buttons (the window has no title
    /// bar). Tested in `tests/window_frame.rs`.
    const FRAME: &str = include_str!("../../assets/window.js");
    /// The window's grips and size shortcuts, added to the page as the frame
    /// is. Tested in `tests/window_resize.rs`.
    const RESIZE: &str = include_str!("../../assets/resize.js");

    enum User {
        Drag,
        Minimize,
        /// The frame's close button: the window ends; the droid keeps
        /// running and the tray's Open droid opens it again.
        Close,
        /// A reply another agent asked for: come forward even if minimized.
        Show,
        /// A grip, Ctrl+scroll or the keyboard resizing the window.
        Size(Request),
    }

    /// A monitor's size in logical pixels.
    fn logical(monitor: Option<MonitorHandle>) -> Option<Size> {
        let m = monitor?;
        let s = m.size().to_logical::<f64>(m.scale_factor());
        Some(Size { width: s.width, height: s.height })
    }

    /// The window's size in logical pixels.
    fn inner(window: &Window) -> Size {
        let s = window.inner_size().to_logical::<f64>(window.scale_factor());
        Size { width: s.width, height: s.height }
    }

    pub fn run(url: &str, data: PathBuf, camera: bool, exit_with_stdin: bool) -> Result<(), String> {
        let origin = page_origin(url).ok_or("the URL must be a loopback http URL")?;
        let event_loop = EventLoopBuilder::<User>::with_user_event().build();
        let proxy = event_loop.create_proxy();
        if exit_with_stdin {
            let lifeline = event_loop.create_proxy();
            std::thread::spawn(move || exit_when_stdin_closes(&lifeline));
        }
        // The size it had last time, within the monitor it opens on.
        let start = window_size::restore(window_size::load(&data), &Bounds::new(logical(event_loop.primary_monitor())));
        // Not resizable by the OS: its edges would fight the transparent,
        // borderless window. The page's grips resize it (`resize.js`).
        let window = WindowBuilder::new()
            .with_title("Droid")
            .with_inner_size(LogicalSize::new(start.width, start.height))
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top(true)
            .with_resizable(false)
            .build(&event_loop)
            .map_err(|e| e.to_string())?;
        let state_dir = data.clone();
        let mut context = WebContext::new(Some(data));
        let builder = WebViewBuilder::new_with_web_context(&mut context)
            .with_url(url)
            .with_transparent(true)
            .with_autoplay(true)
            .with_initialization_script(FRAME)
            .with_initialization_script(RESIZE)
            .with_ipc_handler(move |req| {
                let event = match req.body().as_str() {
                    "drag" => User::Drag,
                    "minimize" => User::Minimize,
                    "close" => User::Close,
                    "show" => User::Show,
                    other => match Request::parse(other) {
                        Some(r) => User::Size(r),
                        None => return,
                    },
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
        // The character's shapes (from the page), and the window's size in
        // logical pixels, kept as it changes so a move to a monitor with
        // another scale keeps it.
        let mut ratios = None;
        let mut size = inner(&window);
        event_loop.run(move |event, _, flow| {
            *flow = ControlFlow::Wait;
            let _ = &webview;
            match event {
                Event::UserEvent(User::Drag) => {
                    let _ = window.drag_window();
                }
                Event::UserEvent(User::Size(request)) => {
                    if let Request::Ratios(r) = request {
                        ratios = r;
                    }
                    let bounds = Bounds::new(logical(window.current_monitor())).with_ratios(ratios);
                    let now = inner(&window);
                    if let Some((new, anchor)) = window_size::apply(request, now, &bounds)
                        && new != now
                    {
                        resize(&window, new, anchor);
                        size = new;
                    }
                    if request.saves() {
                        let _ = window_size::save(&state_dir, size);
                    }
                }
                Event::WindowEvent { event: WindowEvent::Resized(physical), .. } => {
                    let s = physical.to_logical::<f64>(window.scale_factor());
                    if s.width > 0.0 && s.height > 0.0 {
                        size = Size { width: s.width, height: s.height };
                    }
                }
                // Dragged to a monitor with another scale: the same logical size.
                Event::WindowEvent { event: WindowEvent::ScaleFactorChanged { scale_factor, new_inner_size }, .. } => {
                    *new_inner_size = LogicalSize::new(size.width, size.height).to_physical(scale_factor);
                }
                Event::UserEvent(User::Show) => {
                    window.set_visible(true);
                    window.set_minimized(false);
                    window.set_focus();
                }
                Event::UserEvent(User::Minimize) => window.set_minimized(true),
                Event::UserEvent(User::Close) | Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => *flow = ControlFlow::Exit,
                _ => {}
            }
        })
    }

    /// Waits for stdin to close (the worker went away), then closes the
    /// window as its close button does. Should the event loop not end
    /// within a few seconds, the process ends anyway.
    fn exit_when_stdin_closes(proxy: &EventLoopProxy<User>) {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
        let _ = proxy.send_event(User::Close);
        std::thread::sleep(std::time::Duration::from_secs(5));
        std::process::exit(0);
    }

    /// Resizes the window to `new`, `anchor` staying put: in the monitor's
    /// pixels, so the edge that stays does not move by a rounding.
    fn resize(window: &Window, new: Size, anchor: window_size::Anchor) {
        let k = window.scale_factor();
        let old = window.inner_size();
        let size: PhysicalSize<u32> = LogicalSize::new(new.width, new.height).to_physical(k);
        if let Ok(at) = window.outer_position() {
            let px = |w: u32, h: u32| Size { width: f64::from(w), height: f64::from(h) };
            let (x, y) =
                window_size::moved((f64::from(at.x), f64::from(at.y)), px(old.width, old.height), px(size.width, size.height), anchor);
            #[allow(clippy::cast_possible_truncation)] // whole pixels on a monitor
            let to = PhysicalPosition::new(x as i32, y as i32);
            if to != at {
                window.set_outer_position(to);
            }
        }
        window.set_inner_size(size);
    }

    /// `http://127.0.0.1:<port>` from the page URL; only loopback pages.
    fn page_origin(url: &str) -> Option<String> {
        let rest = url.strip_prefix("http://")?;
        let host = rest.split('/').next()?;
        let name = host.rsplit_once(':').map_or(host, |(h, _)| h);
        matches!(name, "127.0.0.1" | "localhost").then(|| format!("http://{host}/"))
    }
}
