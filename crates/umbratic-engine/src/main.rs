#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! `umbratic-engine [--port <n>] [--web <folder>] [--owned] [--server]`, and `--mcp-bridge` and `--ask`, which a CLI starts.
//!
//! Prints one line when it is listening, `{"url": "ws://127.0.0.1:<port>/ws", "key": "<64 hex digits>"}`, which is
//! how the app that started it finds it and gets the key everything on that socket is sealed with (`link.rs`).
//! `--owned` is that app's: the engine ends when its stdin closes, so it never outlives the app. `--web` serves the
//! browser preview of the interface from a folder and says which address to open.
//!
//! The app may choose the key itself, as 64 hex digits in `UMBRATIC_ENGINE_KEY` (in the environment, not on the
//! command line, where other people on the computer could read it): when the engine stops unexpectedly, the app starts
//! it again with that key and the same `--port`, and the interface's own reconnect finds it there.

use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;
use umbratic_engine::engine::Engine;
use umbratic_engine::link::Key;
use umbratic_engine::logging::{self, Level};
use umbratic_engine::{ask, mcp, providers, remote, server};

/// How long an engine waits for the one before it to let go of the data folder.
const HANDOVER: Duration = Duration::from_secs(5);

/// Where Umbratic keeps its data: `UMBRATIC_HOME`, or the system's place for an app's own files.
/// Debug builds default to `Umbratic-Dev` so development and testing never touch the live database.
/// `UMBRATIC_HOME` is taken out of the environment, so a build of Umbratic that an agent runs does not inherit it and
/// open the data of the Umbratic the agent works in.
fn data_folder() -> PathBuf {
    let chosen = std::env::var_os("UMBRATIC_HOME");
    std::env::remove_var("UMBRATIC_HOME");
    if let Some(chosen) = chosen.filter(|chosen| !chosen.is_empty()) {
        return PathBuf::from(chosen);
    }
    let name = if cfg!(debug_assertions) { "Umbratic-Dev" } else { "Umbratic" };
    let home = providers::home();
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support").join(name)
    } else if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or(home).join(name)
    } else {
        let linux_name = if cfg!(debug_assertions) { "umbratic-dev" } else { "umbratic" };
        std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|data| data.is_absolute()).unwrap_or_else(|| home.join(".local/share")).join(linux_name)
    }
}

/// Keeps the data folder to one engine: a second one would take the first one's work for left over from a crash, and
/// mark it failed. An engine started in place of one that is just ending waits for it. Held until the process ends.
fn only_engine(data: &Path) -> Result<Option<File>, String> {
    std::fs::create_dir_all(data).map_err(|error| format!("The data folder {} could not be made: {error}.", data.display()))?;
    let lock = data.join("engine.lock");
    let file = File::options().create(true).truncate(false).write(true).open(&lock).map_err(|error| format!("{} could not be opened: {error}.", lock.display()))?;
    let until = Instant::now() + HANDOVER;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(TryLockError::WouldBlock) if Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
            Err(TryLockError::WouldBlock) => return Err(format!("Umbratic is already running with the data folder {}.", data.display())),
            // A disk that cannot lock files, as some network ones.
            Err(TryLockError::Error(error)) => {
                umbratic_engine::log_warn!("main", "could not lock {}: {error}", lock.display());
                return Ok(None);
            }
        }
    }
}

/// The key the app chose, taken out of the environment so no CLI the engine starts inherits it; a new one if none.
fn chosen_key() -> Result<Key, String> {
    let Some(chosen) = std::env::var_os("UMBRATIC_ENGINE_KEY") else { return Ok(Key::new()) };
    std::env::remove_var("UMBRATIC_ENGINE_KEY");
    chosen.to_str().and_then(Key::from_hex).ok_or_else(|| "UMBRATIC_ENGINE_KEY is not 64 hex digits.".to_owned())
}

async fn run(key: Result<Key, String>, data: PathBuf) -> Result<(), String> {
    if std::env::args().nth(1).as_deref() == Some("--mcp-bridge") {
        return mcp::run_bridge().await;
    }
    if std::env::args().nth(1).as_deref() == Some("--mcp-computer") {
        return mcp::run_computer_bridge().await;
    }
    let mut arguments = std::env::args().skip(1);
    let (mut port, mut web, mut owned) = (0u16, None, false);
    let (mut log_level, mut log_file): (Option<Level>, Option<PathBuf>) = (None, None);
    while let Some(argument) = arguments.next() {
        let mut value = || arguments.next().ok_or(format!("{argument} needs a value."));
        match argument.as_str() {
            "--port" => port = value()?.parse().map_err(|_| "--port takes a number.".to_owned())?,
            "--web" => web = Some(PathBuf::from(value()?)),
            "--owned" => owned = true,
            "--server" => {}
            "--verbose" | "-v" => log_level = Some(Level::Debug),
            "--log-level" => {
                let raw = value()?;
                log_level = Some(Level::parse(&raw).ok_or_else(|| {
                    format!("Unknown log level {raw}. Use off, error, warn, info, debug, or trace.")
                })?);
            }
            "--log-file" => log_file = Some(PathBuf::from(value()?)),
            "--mcp-bridge" => return mcp::run_bridge().await,
            "--mcp-computer" => return mcp::run_computer_bridge().await,
            _ => {
                return Err(format!(
                    "Unknown option {argument}. Options: --port <n>, --web <folder>, --owned, --server, --verbose, --log-level <level>, --log-file <path>, --mcp-bridge, --mcp-computer."
                ))
            }
        }
    }
    logging::init(log_level, log_file, &data);
    let key = key?;
    let _only = only_engine(&data)?;
    let engine = Engine::start(&data, owned)?;
    // An install that starts afresh opens on a channel of its own.
    if let Err(error) = engine.add_first_channel() {
        umbratic_engine::log_warn!("main", "could not make the first channel: {error}");
    }
    let listener = TcpListener::bind(("127.0.0.1", port)).await.map_err(|error| format!("Port {port} on this computer cannot be used: {error}."))?;
    let port = listener.local_addr().map_err(|error| error.to_string())?.port();
    umbratic_engine::log_info!("main", "listening on 127.0.0.1:{port} (owned={owned})");
    println!("{}", serde_json::json!({"url": format!("ws://127.0.0.1:{port}/ws"), "key": key.hex(), "theme": engine.initial_theme(), "version": env!("CARGO_PKG_VERSION")}));
    // Only for a person who started it: an app (the Linux one runs it `--owned --web`) may keep what it prints in a log.
    if web.is_some() && !owned {
        eprintln!("Umbratic is at http://127.0.0.1:{port}/#{}", key.hex());
    }
    // Only now, with the address out, do folders left by removed channels or an earlier version go.
    // Detached: the sweep goes on by itself, and nothing waits for it.
    drop(engine.clean_up_in_background());
    // The app that started the engine has its address at once; finding the CLIs takes a moment longer, and asking
    // for their newest versions longer still.
    let background = tokio::spawn(engine.clone().keep_looking_for_updates());
    let archive_sweeper = tokio::spawn(engine.clone().keep_sweeping_archives());

    let closed = async {
        if owned {
            wait_stdin_closed().await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    let result = tokio::select! {
        served = server::serve(engine.clone(), listener, key, web) => served.map_err(|error| error.to_string()),
        _ = closed => Ok(()),
        _ = tokio::signal::ctrl_c() => Ok(()),
        _ = terminated() => Ok(()),
    };
    background.abort();
    archive_sweeper.abort();
    let _ = background.await;
    let _ = archive_sweeper.await;
    // Flush WAL and run PRAGMA optimize cleanly before exit so updates and restarts always start from a clean DB.
    engine.shutdown();
    result
}

#[cfg(unix)]
async fn wait_stdin_closed() {
    use tokio::io::unix::AsyncFd;
    // Wait on pipe stdin directly via epoll/kqueue instead of occupying a blocking thread pool worker.
    let flags = unsafe { libc::fcntl(libc::STDIN_FILENO, libc::F_GETFL) };
    if flags >= 0 && unsafe { libc::fcntl(libc::STDIN_FILENO, libc::F_SETFL, flags | libc::O_NONBLOCK) } == 0 {
        // SAFETY: `STDIN_FILENO` stays valid and open for the lifetime of this task and nothing else reads or closes it.
        if let Ok(fd) = unsafe { AsyncFd::register_with_interest(libc::STDIN_FILENO, tokio::io::Interest::READABLE) } {
            let mut buf = [0u8; 256];
            loop {
                let Ok(mut guard) = fd.readable().await else { return };
                loop {
                    let read = unsafe { libc::read(libc::STDIN_FILENO, buf.as_mut_ptr().cast(), buf.len()) };
                    if read == 0 {
                        return;
                    }
                    if read < 0 {
                        let err = std::io::Error::last_os_error();
                        if err.kind() == std::io::ErrorKind::WouldBlock {
                            guard.clear_ready();
                            break;
                        }
                        if err.kind() == std::io::ErrorKind::Interrupted {
                            continue;
                        }
                        return;
                    }
                }
            }
        }
    }
    let mut stdin = tokio::io::stdin();
    let mut ignored = [0u8; 256];
    while matches!(stdin.read(&mut ignored).await, Ok(read) if read > 0) {}
}

#[cfg(not(unix))]
async fn wait_stdin_closed() {
    let mut stdin = tokio::io::stdin();
    let mut ignored = [0u8; 256];
    while matches!(stdin.read(&mut ignored).await, Ok(read) if read > 0) {}
}

#[cfg(unix)]
async fn terminated() {
    use tokio::signal::unix::{signal, SignalKind};
    match signal(SignalKind::terminate()) {
        Ok(mut asked) => drop(asked.recv().await),
        Err(_) => std::future::pending().await,
    }
}

#[cfg(not(unix))]
async fn terminated() {
    std::future::pending().await
}

#[cfg(all(windows, not(debug_assertions)))]
fn attach_parent_console_if_interactive() {
    // Release builds use the Windows GUI subsystem so launching the engine from Umbratic.exe (or from a CLI as
    // `--mcp-bridge` / `--ask`) never allocates or flashes a console window. When run directly in a terminal without
    // redirected stdout (e.g. `--web`), attach to the parent console so its output still appears there.
    let owned_or_helper = std::env::args().skip(1).any(|arg| matches!(arg.as_str(), "--owned" | "--mcp-bridge" | "--ask"));
    if owned_or_helper {
        return;
    }
    const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(which: u32) -> isize;
        fn AttachConsole(pid: u32) -> i32;
    }
    // SAFETY: standard Win32 handle query and optional console attach before any worker threads start.
    unsafe {
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        if out == 0 || out == -1 {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

fn main() -> ExitCode {
    #[cfg(all(windows, not(debug_assertions)))]
    attach_parent_console_if_interactive();
    // A CLI's hook, which asks the person for it (`ask.rs`): what it ends with is its answer too.
    // `ssh`'s SSH_ASKPASS, for a server over SSH (`remote/ssh.rs`): it gives the question as the one argument.
    if let Some(told) = std::env::var(remote::ssh::ASK_ENV).ok().filter(|told| !told.is_empty()) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("Failed to start Tokio runtime");
        return ExitCode::from(runtime.block_on(remote::ssh::run_askpass(&told)));
    }
    let first_arg = std::env::args().nth(1);
    if first_arg.as_deref() == Some("--ask") {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("Failed to start Tokio runtime");
        return ExitCode::from(runtime.block_on(ask::run_hook()));
    }
    // Each CLI's MCP stdio bridge is a tiny single-client relay: avoid spawning 2-8 worker threads per CLI.
    if first_arg.as_deref() == Some("--mcp-bridge") {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("Failed to start Tokio runtime");
        return match runtime.block_on(mcp::run_bridge()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }
    // Read before any other thread starts, as changing the environment is only safe then.
    let key = chosen_key();
    let data = data_folder();
    let server_mode = std::env::args().skip(1).any(|arg| arg == "--server");
    let low_mem = server_mode || umbratic_engine::store::low_memory();
    if server_mode {
        umbratic_engine::store::set_low_memory(true);
    }
    let available = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    let mut runtime_builder = tokio::runtime::Builder::new_multi_thread();
    if low_mem {
        runtime_builder.worker_threads(available.clamp(1, 2)).max_blocking_threads(8);
    } else {
        runtime_builder.worker_threads(available.clamp(2, 4));
    }
    let runtime = runtime_builder
        .enable_all()
        .build()
        .expect("Failed to start Tokio runtime");
    let ended = runtime.block_on(run(key, data));
    // Whatever the teams' CLIs were doing ends with the engine.
    providers::stop_all();
    match ended {
        Ok(()) => std::process::exit(0),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}
