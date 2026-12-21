//! Umbratic on Linux: one window showing the interface, as the engine serves it to a browser.
//!
//! `umbratic` starts `umbratic-engine --owned --web <folder>` from beside its own executable (`/proc/self/exe`, links
//! followed), reads the engine's one line, and opens `http://127.0.0.1:<port>/#<key>` in a WebKitGTK window. The
//! engine goes when Umbratic quits: it ends when its standard input does (`--owned`). Closing the window leaves both in
//! the system tray (`tray.rs`); `--hidden`, as at login, starts there. Development builds take the
//! engine and the page from `UMBRATIC_ENGINE` and `UMBRATIC_WEB` instead (`scripts/run-linux.sh`).

#[cfg(target_os = "linux")]
mod engine;
#[cfg(target_os = "linux")]
mod install;
#[cfg(target_os = "linux")]
mod tray;
#[cfg(target_os = "linux")]
mod window;

#[cfg(target_os = "linux")]
fn main() {
    window::run();
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("This is Umbratic's Linux app; macOS and Windows have their own.");
    std::process::exit(1);
}
