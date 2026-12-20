//! The one window: its size kept in `window.json` in the data folder, one per data folder, links and folders opened
//! by the system, and a few requests from the interface through `window.ipc` (`packages/app/src/host.ts`).

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

use serde_json::{json, Value};
use tao::dpi::{LogicalPosition, LogicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::platform::unix::{EventLoopWindowTargetExtUnix, WindowExtUnix};
use tao::window::{Window, WindowBuilder};
use wry::{NewWindowResponse, WebViewBuilder, WebViewBuilderExtUnix};

use crate::engine::{data_folder, Engine};

const MINIMUM: LogicalSize<f64> = LogicalSize::new(720.0, 480.0);
const FIRST: LogicalSize<f64> = LogicalSize::new(1280.0, 820.0);

enum Asked {
    /// Another launch of Umbratic on the same data folder: this window comes forward instead.
    Focus,
}

pub fn run() {
    // WebKitGTK draws nothing on some NVIDIA drivers with its DMA-BUF renderer.
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() && Path::new("/proc/driver/nvidia/version").exists() {
        std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }
    let data = data_folder();
    if let Err(error) = std::fs::create_dir_all(&data) {
        eprintln!("Umbratic cannot use its data folder {}: {error}.", data.display());
        std::process::exit(1);
    }
    let door = data.join("umbratic.sock");
    if let Ok(mut running) = UnixStream::connect(&door) {
        let _ = running.write_all(b"focus\n");
        return;
    }
    let _ = std::fs::remove_file(&door);
    let listener = UnixListener::bind(&door).ok();

    let event_loop = EventLoopBuilder::<Asked>::with_user_event().build();
    if let Some(listener) = listener {
        let proxy = event_loop.create_proxy();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let _ = stream.read(&mut [0u8; 16]);
                let _ = proxy.send_event(Asked::Focus);
            }
        });
    }

    let engine = Engine::new(data.clone());
    let started = engine.start(0);
    let dark = matches!(&started, Ok(answer) if answer.theme.as_deref() == Some("dark"));

    let saved = Saved::read(&data);
    let mut builder = WindowBuilder::new()
        .with_title("Umbratic")
        .with_min_inner_size(MINIMUM)
        .with_inner_size(saved.as_ref().map_or(FIRST, |saved| saved.size))
        // A tiling compositor draws no title bars, so the one GTK would draw is left out.
        .with_decorations(!tiling());
    if let Some(at) = saved.as_ref().and_then(|saved| saved.at).filter(|at| on_a_screen(&event_loop, *at)) {
        if !event_loop.is_wayland() {
            builder = builder.with_position(at);
        }
    }
    let window = builder.build(&event_loop).expect("Umbratic could not open its window");

    let port = started.as_ref().map(|answer| answer.port).unwrap_or(0);
    let origin = format!("http://127.0.0.1:{port}/");
    let mut webview = WebViewBuilder::new()
        .with_devtools(cfg!(debug_assertions))
        .with_navigation_handler(move |url| {
            if url.starts_with(&origin) || url.starts_with("about:") {
                return true;
            }
            open_outside(&url);
            false
        })
        .with_new_window_req_handler(|url, _| {
            open_outside(&url);
            NewWindowResponse::Deny
        })
        .with_ipc_handler(|request| asked(request.body()));
    if dark {
        webview = webview.with_background_color((0x1c, 0x1c, 0x1e, 0xff));
    }
    webview = match &started {
        Ok(answer) => webview.with_url(engine.page(answer.port)),
        Err(error) => webview.with_html(format!(
            "<!doctype html><body style=\"font: 15px system-ui, sans-serif; margin: 48px; color: #444\">{}</body>",
            error.replace('&', "&amp;").replace('<', "&lt;")
        )),
    };
    let vbox = window.default_vbox().expect("tao gives its window a box");
    let webview = webview.build_gtk(vbox).expect("Umbratic could not show its interface");

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        let _ = &webview;
        match event {
            Event::UserEvent(Asked::Focus) => {
                window.set_visible(true);
                window.set_minimized(false);
                window.set_focus();
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                Saved::write(&data, &window);
                window.set_visible(false);
                keep_awake(false);
                engine.stop();
                let _ = std::fs::remove_file(&door);
                *control_flow = ControlFlow::Exit;
            }
            _ => {}
        }
    });
}

/// Whether the desktop is a tiling Wayland compositor, which draws no title bars.
fn tiling() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .any(|desktop| matches!(desktop.to_ascii_lowercase().as_str(), "hyprland" | "sway" | "niri" | "river"))
}

/// Opens a link of the interface in the person's browser, or a folder in their file manager.
fn open_outside(target: &str) {
    let link = ["https://", "http://", "mailto:"].iter().any(|scheme| target.starts_with(scheme));
    let folder = target.starts_with('/') && Path::new(target).is_dir();
    if !(link || folder) {
        return;
    }
    let _ = Command::new("xdg-open").arg(target).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
}

/// The lock that keeps the computer and its screen awake while it is held (Settings › General › Keep computer awake).
static AWAKE: Mutex<Option<Child>> = Mutex::new(None);

/// Takes or lets go of systemd's lock on idling and sleeping. What holds it reads a pipe from this process until it
/// closes, so the lock goes when it is let go of, and with Umbratic even when it does not quit cleanly.
fn keep_awake(awake: bool) {
    let mut held = AWAKE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if !awake {
        if let Some(mut lock) = held.take() {
            drop(lock.stdin.take());
            let _ = lock.wait();
        }
        return;
    }
    if held.as_mut().is_some_and(|lock| matches!(lock.try_wait(), Ok(None))) {
        return;
    }
    *held = Command::new("systemd-inhibit")
        .args(["--what=idle:sleep", "--who=Umbratic", "--why=Keep computer awake", "--mode=block", "cat"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok();
}

/// A request of the interface: `{"open": "<folder>"}`, `{"notify": {"title": …, "body": …, "sound": …}}` or
/// `{"keepAwake": true}`.
fn asked(body: &str) {
    let Ok(asked) = serde_json::from_str::<Value>(body) else { return };
    if let Some(awake) = asked.get("keepAwake").and_then(Value::as_bool) {
        keep_awake(awake);
    }
    if let Some(folder) = asked.get("open").and_then(Value::as_str) {
        open_outside(folder);
    }
    if let Some(notice) = asked.get("notify") {
        let text = |name: &str| notice.get(name).and_then(Value::as_str).unwrap_or_default().to_owned();
        // Settings › General › Notification sound off asks the daemon to keep it quiet.
        let quiet = notice.get("sound").and_then(Value::as_bool) == Some(false);
        let mut args = vec!["--app-name=Umbratic".to_owned(), "--icon=umbratic".to_owned()];
        if quiet {
            args.push("--hint=boolean:suppress-sound:true".to_owned());
        }
        args.extend(["--".to_owned(), text("title"), text("body")]);
        let _ = Command::new("notify-send")
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

/// The window's size, and where it was where the system says (X11; Wayland does not).
struct Saved {
    size: LogicalSize<f64>,
    at: Option<LogicalPosition<f64>>,
}

impl Saved {
    fn file(data: &Path) -> PathBuf {
        data.join("window.json")
    }

    fn read(data: &Path) -> Option<Saved> {
        let saved: Value = serde_json::from_slice(&std::fs::read(Self::file(data)).ok()?).ok()?;
        let number = |name: &str| saved.get(name).and_then(Value::as_f64).filter(|value| value.is_finite());
        let size = LogicalSize::new(number("width")?, number("height")?);
        if size.width < MINIMUM.width || size.height < MINIMUM.height || size.width > 100_000.0 || size.height > 100_000.0 {
            return None;
        }
        let at = number("x").zip(number("y")).map(|(x, y)| LogicalPosition::new(x, y));
        Some(Saved { size, at })
    }

    /// Written whole, then moved into place.
    fn write(data: &Path, window: &Window) {
        if window.is_maximized() || window.fullscreen().is_some() {
            return;
        }
        let scale = window.scale_factor();
        let size: LogicalSize<f64> = window.inner_size().to_logical(scale);
        let mut saved = json!({"width": size.width, "height": size.height});
        if let Ok(at) = window.outer_position() {
            let at: LogicalPosition<f64> = at.to_logical(scale);
            saved["x"] = json!(at.x);
            saved["y"] = json!(at.y);
        }
        let file = Self::file(data);
        let next = file.with_extension("json.new");
        if std::fs::write(&next, saved.to_string()).is_ok() {
            let _ = std::fs::rename(&next, &file);
        }
    }
}

/// A saved place is used only when the window's top lands on a screen, so it can always be reached and moved.
fn on_a_screen<T>(event_loop: &tao::event_loop::EventLoop<T>, at: LogicalPosition<f64>) -> bool {
    event_loop.available_monitors().any(|monitor| {
        let scale = monitor.scale_factor();
        let origin: LogicalPosition<f64> = monitor.position().to_logical(scale);
        let size: LogicalSize<f64> = monitor.size().to_logical(scale);
        let (x, y) = (at.x + 100.0, at.y + 10.0);
        x >= origin.x && x < origin.x + size.width && y >= origin.y && y < origin.y + size.height
    })
}
