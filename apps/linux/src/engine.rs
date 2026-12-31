//! The engine this window runs on: started beside the app, started again if it stops on its own, and stopped with it.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// How long the engine has to print its address; moving older data over at the first start can take a while.
const ANSWER: Duration = Duration::from_secs(30);
/// An engine that stops on its own is started again after 1, 2, 4 … (at most 30) seconds, counting the stops within
/// `STOP_WINDOW`, for as long as Umbratic is open: the interface has no other way to get it back.
const STOP_WINDOW: Duration = Duration::from_secs(180);

/// Where Umbratic keeps its data, as the engine finds it: `UMBRATIC_HOME`, else `$XDG_DATA_HOME/umbratic`
/// (`umbratic-dev` for a debug build, so development never touches the real data).
pub fn data_folder() -> PathBuf {
    if let Some(chosen) = std::env::var_os("UMBRATIC_HOME").filter(|chosen| !chosen.is_empty()) {
        return PathBuf::from(chosen);
    }
    let name = if cfg!(debug_assertions) { "umbratic-dev" } else { "umbratic" };
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
    std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|data| data.is_absolute()).unwrap_or_else(|| home.join(".local/share")).join(name)
}

/// A file that comes with the app: `variable` when set (a development build), else `name` beside the executable.
fn beside_app(variable: &str, name: &str) -> PathBuf {
    if let Some(chosen) = std::env::var_os(variable).filter(|chosen| !chosen.is_empty()) {
        return PathBuf::from(chosen);
    }
    let exe = std::env::current_exe().and_then(|exe| exe.canonicalize()).unwrap_or_default();
    exe.parent().unwrap_or(Path::new(".")).join(name)
}

/// What the engine said when it was listening.
pub struct Answer {
    pub port: u16,
    pub theme: Option<String>,
}

pub struct Engine {
    path: PathBuf,
    web: PathBuf,
    data: PathBuf,
    /// The key every engine of this launch answers on, chosen here so one started again keeps it: with it and the
    /// same port, the interface's own reconnect finds the new engine.
    key: String,
    /// The write end of the running engine's standard input, never written to: closing it stops the engine.
    input: Mutex<Option<ChildStdin>>,
    running: Mutex<Option<Child>>,
    stopping: AtomicBool,
}

impl Engine {
    pub fn new(data: PathBuf) -> Arc<Self> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).expect("this computer gives no random numbers");
        Arc::new(Engine {
            path: beside_app("UMBRATIC_ENGINE", "umbratic-engine"),
            web: beside_app("UMBRATIC_WEB", "web"),
            data,
            key: bytes.iter().map(|byte| format!("{byte:02x}")).collect(),
            input: Mutex::new(None),
            running: Mutex::new(None),
            stopping: AtomicBool::new(false),
        })
    }

    /// The page to show: the interface, with this launch's key in the fragment, which is never sent to a server.
    pub fn page(&self, port: u16) -> String {
        format!("http://127.0.0.1:{port}/#{}", self.key)
    }

    /// Whether `key` is this launch's.
    pub fn has_key(&self, key: &str) -> bool {
        key == self.key
    }

    /// Starts the engine on `port` (0: any free port) and waits for its address. Then keeps it running.
    pub fn start(self: &Arc<Self>, port: u16) -> Result<Answer, String> {
        let answer = self.spawn(port)?;
        let engine = self.clone();
        let port = answer.port;
        thread::spawn(move || engine.supervise(port));
        Ok(answer)
    }

    fn spawn(&self, port: u16) -> Result<Answer, String> {
        let mut child = Command::new(&self.path)
            .args(["--owned", "--port", &port.to_string(), "--web"])
            .arg(&self.web)
            .env("UMBRATIC_HOME", &self.data)
            .env("UMBRATIC_ENGINE_KEY", &self.key)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|error| format!("Umbratic could not start its engine at {}: {error}.", self.path.display()))?;
        let output = child.stdout.take().expect("piped");
        // The engine prints one line when it is listening and should print nothing after: what follows is read and
        // dropped, so a stray print can never fill the pipe and stall it.
        let (said, heard) = mpsc::channel();
        thread::spawn(move || {
            let mut output = BufReader::new(output);
            let mut line = String::new();
            let _ = output.read_line(&mut line);
            let _ = said.send(line);
            let _ = std::io::copy(&mut output, &mut std::io::sink());
        });
        let answer = heard.recv_timeout(ANSWER).ok().and_then(|line| parse(&line));
        let Some(answer) = answer else {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Umbratic's engine did not start.".to_owned());
        };
        *self.input.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = child.stdin.take();
        *self.running.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(child);
        Ok(answer)
    }

    /// Waits for the engine to end; one that ends without being asked to is started again on the same port.
    fn supervise(&self, port: u16) {
        let mut stops: Vec<Instant> = Vec::new();
        loop {
            loop {
                let mut running = self.running.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                match running.as_mut().map(Child::try_wait) {
                    Some(Ok(None)) => {}
                    _ => {
                        running.take();
                        break;
                    }
                }
                drop(running);
                thread::sleep(Duration::from_millis(250));
            }
            if self.stopping.load(Ordering::SeqCst) {
                return;
            }
            eprintln!("Umbratic: the engine stopped unexpectedly.");
            stops.retain(|stop| stop.elapsed() < STOP_WINDOW);
            stops.push(Instant::now());
            thread::sleep(Duration::from_secs((1u64 << (stops.len() - 1).min(5)).min(30)));
            if self.stopping.load(Ordering::SeqCst) {
                return;
            }
            if let Err(error) = self.spawn(port) {
                eprintln!("{error}");
            }
        }
    }

    /// Stops the engine and waits for it, at most a few seconds: closing its input lets it save and end by itself.
    pub fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        self.input.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let mut running = self.running.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(child) = running.as_mut() else { return };
            if !matches!(child.try_wait(), Ok(None)) {
                running.take();
                return;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                running.take();
                return;
            }
            drop(running);
            thread::sleep(Duration::from_millis(50));
        }
    }
}

/// The engine's line, `{"url": "ws://127.0.0.1:<port>/ws", "key": …, "theme": …}`.
fn parse(line: &str) -> Option<Answer> {
    let said: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
    let url = said.get("url")?.as_str()?;
    let port = url.strip_prefix("ws://127.0.0.1:")?.strip_suffix("/ws")?.parse().ok()?;
    let theme = said.get("theme").and_then(|theme| theme.as_str()).map(str::to_owned);
    Some(Answer { port, theme })
}
