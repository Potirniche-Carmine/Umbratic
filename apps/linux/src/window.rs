//! The one window: its size kept in `window.json` in the data folder, one per data folder, links and folders opened
//! by the system, and a few requests from the interface through `window.ipc` (`packages/app/src/host.ts`). Closing it
//! hides it while the tray shows Umbratic's icon, and quits where there is no tray or the engine never started.

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tao::dpi::{LogicalPosition, LogicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::unix::{EventLoopWindowTargetExtUnix, WindowExtUnix};
use tao::window::{Window, WindowBuilder};
use webkit2gtk::WebViewExt;
use wry::{NewWindowResponse, WebContext, WebViewBuilder, WebViewBuilderExtUnix, WebViewExtUnix};

use crate::engine::{data_folder, Answer, Engine};
use crate::install;
use crate::tray::Tray;

const MINIMUM: LogicalSize<f64> = LogicalSize::new(720.0, 480.0);
const FIRST: LogicalSize<f64> = LogicalSize::new(1280.0, 820.0);

pub enum Asked {
    /// Another launch of Umbratic on the same data folder, or the tray: this window comes forward.
    Focus,
    /// Quit, from the tray.
    Quit,
    /// A hidden window is shown if no tray has Umbratic's icon to open it from.
    LookForTray,
    /// An answer to a request of the interface, as the script that hands it over.
    Answer(String),
    /// An update is in place: quit, and start the new version.
    Restart,
    /// Try again, on the page that says the engine did not start.
    Retry,
    /// How that went.
    Started(Result<Answer, String>),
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
    let exe = install::executable();
    // Started at login: in the tray, without the window.
    let hidden = std::env::args().any(|argument| argument == "--hidden");
    let door = data.join("umbratic.sock");
    if let Ok(mut running) = UnixStream::connect(&door) {
        if !hidden {
            let _ = running.write_all(b"focus\n");
        }
        return;
    }
    let _ = std::fs::remove_file(&door);
    let listener = UnixListener::bind(&door).ok();

    let event_loop = EventLoopBuilder::<Asked>::with_user_event().build();
    if let Some(listener) = listener {
        let proxy = event_loop.create_proxy();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                if stream.read(&mut [0u8; 16]).is_ok_and(|read| read > 0) {
                    let _ = proxy.send_event(Asked::Focus);
                }
            }
        });
    }

    let engine = Engine::new(data.clone());
    let started = engine.start(0);
    let dark = matches!(&started, Ok(answer) if answer.theme.as_deref() == Some("dark"));

    let saved = Saved::read(&data);
    let mut builder = WindowBuilder::new()
        .with_title("Umbratic")
        // An engine that did not start is said in the window, also at login.
        .with_visible(!hidden || started.is_err())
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

    // The engine's port, 0 until it has started.
    let port = Arc::new(AtomicU16::new(started.as_ref().map_or(0, |answer| answer.port)));
    // What WebKit keeps goes in the data folder too, not in a place every build of Umbratic shares.
    let mut context = WebContext::new(Some(data.join("webview")));
    let mut webview = WebViewBuilder::new_with_web_context(&mut context)
        .with_devtools(cfg!(debug_assertions))
        .with_navigation_handler({
            let port = port.clone();
            move |url| {
                if url.starts_with(&format!("http://127.0.0.1:{}/", port.load(Ordering::SeqCst))) || url.starts_with("about:") {
                    return true;
                }
                // A page in the file viewer's frame, which has no origin (`HtmlPreview` in DocumentViews.tsx).
                if url.starts_with("data:text/html;charset=utf-8,")
                    || url.starts_with(&format!("blob:http://127.0.0.1:{}/", port.load(Ordering::SeqCst)))
                {
                    return true;
                }
                open_outside(&url);
                false
            }
        })
        .with_new_window_req_handler(|url, _| {
            open_outside(&url);
            NewWindowResponse::Deny
        })
        .with_ipc_handler({
            let (window, exe, engine, port) = (event_loop.create_proxy(), exe.clone(), engine.clone(), port.clone());
            move |request| asked(request.body(), &window, &exe, |key| port.load(Ordering::SeqCst) == 0 || engine.has_key(key))
        });
    if dark {
        webview = webview.with_background_color((0x1c, 0x1c, 0x1e, 0xff));
    }
    webview = match &started {
        Ok(answer) => webview.with_url(engine.page(answer.port)),
        Err(error) => webview.with_html(not_started(error)),
    };
    let vbox = window.default_vbox().expect("tao gives its window a box");
    let webview = webview.build_gtk(vbox).expect("Umbratic could not show its interface");
    // The process that draws the page can end on its own, out of memory for one, and leaves an empty window: the page
    // is loaded again, but not over and over.
    let (pages, at, last) = (engine.clone(), port.clone(), std::cell::Cell::new(None::<Instant>));
    webview.webview().connect_web_process_terminated(move |view, reason| {
        eprintln!("Umbratic: the page's process ended ({reason:?}).");
        let port = at.load(Ordering::SeqCst);
        if port != 0 && last.replace(Some(Instant::now())).is_none_or(|last| last.elapsed() > Duration::from_secs(10)) {
            view.load_uri(&pages.page(port));
        }
    });
    let proxy = event_loop.create_proxy();
    let tray = Tray::new(event_loop.create_proxy());

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        let quit = || {
            if window.is_visible() {
                Saved::write(&data, &window);
                window.set_visible(false);
            }
            keep_awake(false);
            engine.stop();
            let _ = std::fs::remove_file(&door);
        };
        match event {
            Event::UserEvent(Asked::Focus) => {
                window.set_visible(true);
                window.set_minimized(false);
                window.set_focus();
            }
            Event::UserEvent(Asked::LookForTray) => {
                if !tray.shown() && !window.is_visible() {
                    window.set_visible(true);
                }
            }
            Event::UserEvent(Asked::Answer(script)) => {
                let _ = webview.evaluate_script(&script);
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } if tray.shown() && port.load(Ordering::SeqCst) != 0 => {
                Saved::write(&data, &window);
                window.set_visible(false);
            }
            Event::UserEvent(Asked::Retry) => {
                let (engine, proxy) = (engine.clone(), proxy.clone());
                std::thread::spawn(move || proxy.send_event(Asked::Started(engine.start(0))).is_ok());
            }
            Event::UserEvent(Asked::Started(result)) => {
                let _ = match result {
                    Ok(answer) => {
                        port.store(answer.port, Ordering::SeqCst);
                        webview.load_url(&engine.page(answer.port))
                    }
                    Err(error) => webview.load_html(&not_started(&error)),
                };
            }
            Event::UserEvent(end @ (Asked::Quit | Asked::Restart)) => {
                quit();
                if matches!(end, Asked::Restart) {
                    // In this process's place, so what started Umbratic (a session's scope) still holds it.
                    let error = Command::new(&exe).exec();
                    eprintln!("Umbratic could not start again: {error}.");
                }
                *control_flow = ControlFlow::Exit;
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                quit();
                *control_flow = ControlFlow::Exit;
            }
            _ => {}
        }
    });
}

/// The page shown while there is no engine: why, and Try again.
fn not_started(error: &str) -> String {
    format!(
        "<!doctype html><meta charset=\"utf-8\"><meta name=\"color-scheme\" content=\"light dark\">\
         <body style=\"font: 15px system-ui, sans-serif; margin: 48px\"><p>{}</p>\
         <button style=\"font: inherit; padding: 6px 14px\" onclick=\"this.disabled = true; window.ipc.postMessage('{{&quot;retry&quot;: true}}')\">Try again</button></body>",
        error.replace('&', "&amp;").replace('<', "&lt;")
    )
}

/// Whether the desktop is a tiling Wayland compositor, which draws no title bars.
fn tiling() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .any(|desktop| matches!(desktop.to_ascii_lowercase().as_str(), "hyprland" | "sway" | "niri" | "river"))
}

/// Starts a helper that is not waited for here: a thread does, so none is left behind as a dead process.
fn start(command: &mut Command) {
    if let Ok(mut child) = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
        std::thread::spawn(move || child.wait());
    }
}

/// The files the interface may open in the person's own app: documents, never something that would run.
const DOCUMENTS: [&str; 23] = [
    "pdf", "doc", "docx", "odt", "rtf", "ppt", "pptx", "odp", "xls", "xlsx", "ods", "csv", "tsv", "txt", "md", "html", "htm", "png", "jpg", "jpeg",
    "gif", "webp", "zip",
];

fn open_document(path: &str) {
    let file = Path::new(path);
    let known = file.extension().is_some_and(|kind| DOCUMENTS.contains(&kind.to_string_lossy().to_ascii_lowercase().as_str()));
    if file.is_absolute() && file.is_file() && known {
        start(Command::new("xdg-open").arg(file));
    }
}

/// Opens a link of the interface in the person's browser, or a folder in their file manager.
fn open_outside(target: &str) {
    let link = ["https://", "http://", "mailto:"].iter().any(|scheme| target.starts_with(scheme));
    let folder = target.starts_with('/') && Path::new(target).is_dir();
    if !(link || folder) {
        return;
    }
    start(Command::new("xdg-open").arg(target));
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

/// A request of the interface: `{"open": "<folder>"}`, `{"openDocument": "<file>"}`,
/// `{"notify": {"title": …, "body": …, "sound": …}}` or `{"keepAwake": true}`; or one with an `id`, which is answered
/// (`answer`): `{"id": 1, "openAtLogin": true | false | null}`, null only asking, or `{"id": 1, "update": true}`.
fn asked(body: &str, window: &EventLoopProxy<Asked>, exe: &Path, trusted: impl Fn(&str) -> bool) {
    let Ok(asked) = serde_json::from_str::<Value>(body) else { return };
    // Every frame can send one, also an agent's page: only the interface has the key. Before there is an engine the
    // window shows Umbratic's own page alone, which has none.
    if !trusted(asked.get("key").and_then(Value::as_str).unwrap_or_default()) {
        return;
    }
    if let Some(id) = asked.get("id").and_then(Value::as_u64) {
        if let Some(wanted) = asked.get("openAtLogin") {
            let entry = install::login_entry();
            let set = match wanted.as_bool() {
                Some(on) => install::open_at_login(&entry, exe, on).map_err(|error| format!("Could not change whether Umbratic opens at login: {error}.")),
                None => Ok(()),
            };
            // A development build is not one to open at login.
            answer(window, id, set.map(|()| if cfg!(debug_assertions) { Value::Null } else { json!(install::opens_at_login(&entry)) }));
        } else if asked.get("update").is_some() {
            let (window, exe) = (window.clone(), exe.to_owned());
            std::thread::spawn(move || match install::update(&exe) {
                Ok(true) => {
                    let _ = window.send_event(Asked::Restart);
                }
                Ok(false) => answer(&window, id, Ok(json!("current"))),
                Err(why) => answer(&window, id, Err(why)),
            });
        }
        return;
    }
    if asked.get("retry").is_some() {
        let _ = window.send_event(Asked::Retry);
    }
    if let Some(file) = asked.get("openDocument").and_then(Value::as_str) {
        open_document(file);
    }
    if let Some(awake) = asked.get("keepAwake").and_then(Value::as_bool) {
        keep_awake(awake);
    }
    if let Some(folder) = asked.get("open").and_then(Value::as_str) {
        open_outside(folder);
    }
    if let Some(notice) = asked.get("notify") {
        let text = |name: &str| notice.get(name).and_then(Value::as_str).unwrap_or_default().to_owned();
        // Settings › Notifications › Notification sound off asks the daemon to keep it quiet.
        let quiet = notice.get("sound").and_then(Value::as_bool) == Some(false);
        let mut args = vec!["--app-name=Umbratic".to_owned(), "--icon=umbratic".to_owned()];
        if quiet {
            args.push("--hint=boolean:suppress-sound:true".to_owned());
        }
        args.extend(["--".to_owned(), text("title"), text("body")]);
        start(Command::new("notify-send").args(&args));
    }
}

/// Answers request `id` of the interface, which waits for it in `umbraticAnswer`.
fn answer(window: &EventLoopProxy<Asked>, id: u64, said: Result<Value, String>) {
    let said = match said {
        Ok(result) => json!({"id": id, "result": result}),
        Err(error) => json!({"id": id, "error": error}),
    };
    let _ = window.send_event(Asked::Answer(format!("window.umbraticAnswer?.({said})")));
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
