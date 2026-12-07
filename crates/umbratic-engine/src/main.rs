//! `umbratic-engine [--port <n>] [--web <folder>] [--owned]`
//!
//! Prints one line when it is listening, `{"url": "ws://127.0.0.1:<port>/ws", "key": "<64 hex digits>"}`, which is
//! how the app that started it finds it and gets the key everything on that socket is sealed with (`link.rs`).
//! `--owned` is that app's: the engine ends when its stdin closes, so it never outlives the app. `--web` serves the
//! browser preview of the interface from a folder and says which address to open.

use std::path::PathBuf;
use std::process::ExitCode;

use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;
use umbratic_engine::engine::Engine;
use umbratic_engine::link::Key;
use umbratic_engine::{providers, server};

/// Where Umbratic keeps its data: `UMBRATIC_HOME`, or the system's place for an app's own files.
fn data_folder() -> PathBuf {
    if let Some(chosen) = std::env::var_os("UMBRATIC_HOME").filter(|chosen| !chosen.is_empty()) {
        return PathBuf::from(chosen);
    }
    let home = providers::home();
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/Umbratic")
    } else if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or(home).join("Umbratic")
    } else {
        std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".local/share")).join("umbratic")
    }
}

async fn run() -> Result<(), String> {
    let mut arguments = std::env::args().skip(1);
    let (mut port, mut web, mut owned) = (0u16, None, false);
    while let Some(argument) = arguments.next() {
        let mut value = || arguments.next().ok_or(format!("{argument} needs a value."));
        match argument.as_str() {
            "--port" => port = value()?.parse().map_err(|_| "--port takes a number.".to_owned())?,
            "--web" => web = Some(PathBuf::from(value()?)),
            "--owned" => owned = true,
            _ => return Err(format!("Unknown option {argument}. Options: --port <n>, --web <folder>, --owned.")),
        }
    }
    let key = Key::new();
    let engine = Engine::start(&data_folder(), owned)?;
    let listener = TcpListener::bind(("127.0.0.1", port)).await.map_err(|error| format!("Port {port} on this computer cannot be used: {error}."))?;
    let port = listener.local_addr().map_err(|error| error.to_string())?.port();
    println!("{}", serde_json::json!({"url": format!("ws://127.0.0.1:{port}/ws"), "key": key.hex(), "theme": engine.initial_theme()}));
    if web.is_some() {
        eprintln!("Umbratic is at http://127.0.0.1:{port}/#{}", key.hex());
    }
    // The app that started the engine has its address at once; finding the CLIs takes a moment longer, and asking
    // for their newest versions longer still.
    tokio::spawn(engine.clone().keep_looking_for_updates());

    let closed = async {
        let mut stdin = tokio::io::stdin();
        let mut ignored = [0u8; 256];
        while owned && matches!(stdin.read(&mut ignored).await, Ok(read) if read > 0) {}
        if !owned {
            std::future::pending::<()>().await;
        }
    };
    tokio::select! {
        served = server::serve(engine, listener, key, web) => served.map_err(|error| error.to_string())?,
        _ = closed => {}
        _ = tokio::signal::ctrl_c() => {}
        _ = terminated() => {}
    }
    Ok(())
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

#[tokio::main]
async fn main() -> ExitCode {
    let ended = run().await;
    // Whatever the teams' CLIs were doing ends with the engine.
    providers::stop_all();
    match ended {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
