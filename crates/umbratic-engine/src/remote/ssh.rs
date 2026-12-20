//! Servers this computer reaches over SSH (`docs/remote.md`, Servers over SSH): no pairing, the person's own SSH does
//! the signing in and the encryption. To open one, this engine runs `scripts/install-linux.sh --server` there through
//! the person's `ssh`, which installs this version of Umbratic when it is not the one there, starts the server's engine
//! unless it runs, and prints its address and key. A tunnel (`ssh -L`) then brings that engine's port to one on this
//! computer, and the window talks to it as it talks to this computer's engine. The server's engine keeps running when
//! the tunnel closes, so its agents go on working; a tunnel that drops is opened again on the same port.
//!
//! Whatever `ssh` would ask at a terminal (a password, a key's passphrase, a second factor, whether to trust a server
//! seen for the first time) it asks this engine instead: `SSH_ASKPASS` is this program, which hands the question over
//! a door on `127.0.0.1` (`ASK_ENV` says where, with a word only this engine knows) to the windows, as the event
//! `serverprompt`, and prints what the person answers (`environments.answer`). An answer is kept in memory alone, for
//! that server, so a tunnel that opens again does not ask again, and is forgotten when the person disconnects.

use std::collections::{HashMap, HashSet};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{Child, Command};
use tokio::sync::{broadcast, oneshot, OnceCell};
use tokio::task::JoinHandle;

use super::{b64, held};
use crate::engine::BroadcastEvent;
use crate::model::Environment;

/// What the server runs, sent to it on standard input: nothing needs to be on the server beforehand but bash and curl.
const SETUP: &str = include_str!("../../../../scripts/install-linux.sh");
/// The longest a setup may take: a first one downloads Umbratic, and the person may be typing a password.
const SETUP_TIME: Duration = Duration::from_secs(600);
/// The longest a tunnel may take to be up, the person's answers aside.
const TUNNEL_TIME: Duration = Duration::from_secs(20);
/// The longest a question waits for the person.
const ANSWER_TIME: Duration = Duration::from_secs(300);
/// Env var telling this program, run by `ssh` as its `SSH_ASKPASS`, where to ask: `<port>:<word>:<run>`.
pub const ASK_ENV: &str = "UMBRATIC_SSH_ASK";
/// The longest a question or an answer may be.
const MOST: u64 = 64 * 1024;

/// How the window reaches a server's engine: the tunnel's end on this computer, and the engine's key.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Reached {
    pub url: String,
    pub key: String,
}

/// A server as `ssh` is told to reach it.
#[derive(Clone, Debug)]
struct Target {
    id: String,
    name: String,
    destination: String,
    /// The private key the person chose, if they chose one: offered alone.
    identity: Option<String>,
}

/// The servers open now, by environment id, each with the task that keeps its tunnel up (and closes it when dropped),
/// and the questions `ssh` asks the person.
pub struct Servers {
    open: Mutex<HashMap<String, (Reached, JoinHandle<()>)>>,
    asks: Arc<Asks>,
}

/// The door `ssh` asks through, and what was asked and answered.
struct Asks {
    events: broadcast::Sender<BroadcastEvent>,
    /// The door's port and word, opened on the first question.
    door: OnceCell<(u16, String)>,
    /// Each `ssh` running, by the word in its environment: whose it is, what it asked so far, and whether the person
    /// cancelled, after which it is answered nothing more, at once.
    runs: Mutex<HashMap<String, (Target, HashSet<String>, bool)>>,
    /// The questions waiting for the person, by id.
    waiting: Mutex<HashMap<String, oneshot::Sender<Option<String>>>>,
    /// The answers kept for each server, by environment id and question, until the person disconnects.
    kept: Mutex<HashMap<String, HashMap<String, String>>>,
}

impl Servers {
    /// What tells the windows of a question is the engine's own `events`.
    pub fn new(events: broadcast::Sender<BroadcastEvent>) -> Servers {
        let asks = Asks { events, door: OnceCell::new(), runs: Mutex::default(), waiting: Mutex::default(), kept: Mutex::default() };
        Servers { open: Mutex::default(), asks: Arc::new(asks) }
    }

    /// Opens the server of `environment`, or answers how it is reached if it is open.
    pub async fn open(&self, environment: &Environment) -> Result<Reached, String> {
        let destination = environment.ssh.clone().ok_or("That computer is not a server over SSH.")?;
        if let Some((reached, task)) = held(&self.open).get(&environment.id) {
            if !task.is_finished() {
                return Ok(reached.clone());
            }
        }
        let target = Target { id: environment.id.clone(), name: environment.name.clone(), destination, identity: environment.identity.clone() };
        let (remote, key) = setup(&self.asks, &target).await?;
        let local = free_port().await?;
        let child = tunnel(&self.asks, &target, local, remote).await?;
        let reached = Reached { url: format!("ws://127.0.0.1:{local}/ws"), key };
        let task = tokio::spawn(keep_up(self.asks.clone(), target, local, child));
        if let Some((_, earlier)) = held(&self.open).insert(environment.id.clone(), (reached.clone(), task)) {
            earlier.abort();
        }
        Ok(reached)
    }

    /// Closes the tunnel to the server of environment `id`, and forgets what the person answered for it. Its engine,
    /// and its agents, go on there.
    pub fn close(&self, id: &str) {
        if let Some((_, task)) = held(&self.open).remove(id) {
            task.abort();
        }
        held(&self.asks.kept).remove(id);
    }

    /// The person's answer to question `id`, or None for Cancel: whether it was still waiting.
    pub fn answer(&self, id: &str, answer: Option<String>) -> bool {
        match held(&self.asks.waiting).remove(id) {
            Some(waiting) => waiting.send(answer).is_ok(),
            None => false,
        }
    }
}

impl Drop for Servers {
    fn drop(&mut self) {
        for (_, (_, task)) in held(&self.open).drain() {
            task.abort();
        }
    }
}

/// The kind of question: whether to go on (`confirm`, answered yes or no), or something to type unseen (`secret`).
fn kind(question: &str) -> &'static str {
    if question.contains("(yes/no") { "confirm" } else { "secret" }
}

impl Asks {
    fn tell(&self, data: Value) {
        if self.events.receiver_count() == 0 {
            return;
        }
        let line = json!({"event": "serverprompt", "data": data}).to_string();
        let _ = self.events.send(BroadcastEvent { name: "serverprompt", line: Arc::new(line), channel_id: None, step: None, browser: None });
    }

    /// The door, opened the first time it is needed, and the task answering at it.
    async fn door(self: &Arc<Self>) -> Result<(u16, String), String> {
        let asks = self.clone();
        self.door
            .get_or_try_init(|| async move {
                let listener = TcpListener::bind(("127.0.0.1", 0)).await.map_err(|error| error.to_string())?;
                let port = listener.local_addr().map_err(|error| error.to_string())?.port();
                let mut word = [0u8; 24];
                getrandom::fill(&mut word).expect("the system has no source of random numbers");
                let word = b64(&word);
                let at = word.clone();
                tokio::spawn(async move {
                    while let Ok((stream, _)) = listener.accept().await {
                        tokio::spawn(asks.clone().heard(stream, at.clone()));
                    }
                });
                Ok((port, word))
            })
            .await
            .cloned()
    }

    /// One question from an `ssh`: its word, its run, the question; answered on one line, `{"answer": … | null}`.
    async fn heard(self: Arc<Self>, stream: TcpStream, word: String) {
        let (read, mut write) = stream.into_split();
        let mut lines = BufReader::new(read.take(MOST)).lines();
        let (Ok(Some(given)), Ok(Some(run)), Ok(Some(question))) = (lines.next_line().await, lines.next_line().await, lines.next_line().await) else { return };
        if given != word {
            return;
        }
        let Ok(question) = serde_json::from_str::<String>(&question) else { return };
        let answer = self.ask(&run, &question).await;
        let _ = write.write_all(format!("{}\n", json!({"answer": answer})).as_bytes()).await;
    }

    /// The answer kept for this server if the run has not asked this before (a wrong one is asked again), or the
    /// person's, told to the windows and waited for.
    async fn ask(&self, run: &str, question: &str) -> Option<String> {
        let (target, again) = {
            let mut runs = held(&self.runs);
            let (target, asked, cancelled) = runs.get_mut(run)?;
            if *cancelled {
                return None;
            }
            (target.clone(), !asked.insert(question.to_owned()))
        };
        let secret = kind(question) == "secret";
        if secret && !again {
            if let Some(kept) = held(&self.kept).get(&target.id).and_then(|kept| kept.get(question)) {
                return Some(kept.clone());
            }
        }
        let mut id = [0u8; 12];
        getrandom::fill(&mut id).expect("the system has no source of random numbers");
        let id = b64(&id);
        let (send, wait) = oneshot::channel();
        held(&self.waiting).insert(id.clone(), send);
        self.tell(json!({"id": id, "environment": target.id, "name": target.name, "prompt": question.trim(), "kind": kind(question), "again": again}));
        let answer = tokio::time::timeout(ANSWER_TIME, wait).await.ok().and_then(Result::ok).flatten();
        if held(&self.waiting).remove(&id).is_some() {
            // Not answered in time: the windows close the question.
            self.tell(json!({"id": id, "closed": true}));
        }
        match &answer {
            Some(answer) if secret => {
                held(&self.kept).entry(target.id.clone()).or_default().insert(question.to_owned(), answer.clone());
            }
            Some(_) => {}
            None => {
                if let Some((_, _, cancelled)) = held(&self.runs).get_mut(run) {
                    *cancelled = true;
                }
            }
        }
        answer
    }
}

/// Entrypoint for this program as `ssh`'s `SSH_ASKPASS` (`ASK_ENV` set): asks the engine the question `ssh` gives as
/// its one argument and prints the answer; ends with 1, which `ssh` takes as no answer, when there is none.
pub async fn run_askpass(told: &str) -> u8 {
    let question = std::env::args().nth(1).unwrap_or_default();
    match askpass(told, &question).await {
        Some(answer) => {
            println!("{answer}");
            0
        }
        None => 1,
    }
}

async fn askpass(told: &str, question: &str) -> Option<String> {
    let mut parts = told.splitn(3, ':');
    let (port, word, run) = (parts.next()?.parse::<u16>().ok()?, parts.next()?, parts.next()?);
    let stream = TcpStream::connect(("127.0.0.1", port)).await.ok()?;
    let (read, mut write) = stream.into_split();
    write.write_all(format!("{word}\n{run}\n{}\n", Value::String(question.to_owned())).as_bytes()).await.ok()?;
    let mut said = String::new();
    BufReader::new(read.take(MOST)).read_line(&mut said).await.ok()?;
    let said: Value = serde_json::from_str(said.trim()).ok()?;
    said["answer"].as_str().map(str::to_owned)
}

/// The destination `ssh` is given for what the person typed: `user@host`, `host`, a name from their SSH config, or
/// `user@host:port`; `ssh ` before it is let be. None for anything else, and for anything `ssh` would read as an option.
pub fn destination(given: &str) -> Option<String> {
    let given = given.trim();
    let given = given.strip_prefix("ssh ").map(str::trim).unwrap_or(given);
    let fine = !given.is_empty()
        && given.len() <= 255
        && !given.starts_with('-')
        && given.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-@:".contains(&byte))
        && given.matches('@').count() <= 1
        && !given.ends_with('@');
    if !fine {
        return None;
    }
    match given.rsplit_once(':') {
        None => Some(given.to_owned()),
        Some((host, port)) if !host.is_empty() && !host.ends_with('@') && !host.contains(':') && port.parse::<u16>().is_ok_and(|port| port > 0) => {
            Some(format!("ssh://{host}:{port}"))
        }
        Some(_) => None,
    }
}

/// The private key file the person chose, as `ssh -i` is given it: `~/` is their home folder. None for an empty one.
pub fn identity(given: &str) -> Result<Option<String>, String> {
    let given = given.trim();
    if given.is_empty() {
        return Ok(None);
    }
    let path = match given.strip_prefix("~/") {
        Some(rest) => crate::providers::home().join(rest),
        None => std::path::PathBuf::from(given),
    };
    if !path.is_absolute() || given.contains('\n') {
        return Err("Give the private key as a full path, such as ~/.ssh/id_ed25519.".to_owned());
    }
    if !path.is_file() {
        return Err(format!("There is no key at {}.", path.display()));
    }
    Ok(Some(path.to_string_lossy().into_owned()))
}

/// The name an environment gets when none is given: the host, without the user or port.
pub fn host_name(destination: &str) -> String {
    let rest = destination.strip_prefix("ssh://").unwrap_or(destination);
    let host = rest.rsplit_once('@').map_or(rest, |(_, host)| host);
    host.split(':').next().unwrap_or(host).to_owned()
}

/// `ssh` as this engine runs it for `target`, its questions coming to this engine (`run` names this one), and its
/// key offered alone when the person chose one. A server seen for the first time is asked about, and one whose key
/// changed is refused, as `ssh` does at a terminal.
async fn ssh(asks: &Arc<Asks>, target: &Target, run: &str) -> Result<Command, String> {
    let (port, word) = asks.door().await?;
    let me = std::env::current_exe().map_err(|error| error.to_string())?;
    let mut command = Command::new("ssh");
    command.args(["-o", "ConnectTimeout=15", "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=3", "-o", "LogLevel=ERROR"]);
    if let Some(identity) = &target.identity {
        command.arg("-i").arg(identity).args(["-o", "IdentitiesOnly=yes"]);
    }
    command.env("SSH_ASKPASS", me).env("SSH_ASKPASS_REQUIRE", "force").env(ASK_ENV, format!("{port}:{word}:{run}"));
    // An older ssh asks its SSH_ASKPASS only with a display named.
    if std::env::var_os("DISPLAY").is_none() {
        command.env("DISPLAY", ":0");
    }
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    command.kill_on_drop(true);
    Ok(command)
}

/// A run of `ssh` for `target`, known to the door until it is dropped.
struct Run {
    asks: Arc<Asks>,
    word: String,
}

impl Run {
    fn new(asks: &Arc<Asks>, target: &Target) -> Run {
        let mut word = [0u8; 12];
        getrandom::fill(&mut word).expect("the system has no source of random numbers");
        let word = b64(&word).replace(['+', '/', '='], "");
        held(&asks.runs).insert(word.clone(), (target.clone(), HashSet::new(), false));
        Run { asks: asks.clone(), word }
    }

    /// Whether the person cancelled a question of this run.
    fn cancelled(&self) -> bool {
        held(&self.asks.runs).get(&self.word).is_some_and(|(_, _, cancelled)| *cancelled)
    }
}

/// What a run the person cancelled ends with.
fn cancelled(target: &Target) -> String {
    format!("Connecting to {} was cancelled.", target.name)
}

impl Drop for Run {
    fn drop(&mut self) {
        held(&self.asks.runs).remove(&self.word);
    }
}

/// Runs the setup on the server: its engine's port there, and its key.
async fn setup(asks: &Arc<Asks>, target: &Target) -> Result<(u16, String), String> {
    let version = format!("v{}", env!("CARGO_PKG_VERSION"));
    let run = Run::new(asks, target);
    let destination = target.destination.as_str();
    let mut command = ssh(asks, target, &run.word).await?;
    command.arg("--").arg(destination).args(["bash", "-s", "--", "--server", &version]);
    command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| format!("Could not run ssh: {error}. Install OpenSSH to reach a server."))?;
    if let Some(mut stdin) = child.stdin.take() {
        // A server that ends early closes its side: what it says then is in its output.
        let _ = stdin.write_all(SETUP.as_bytes()).await;
    }
    let output = tokio::time::timeout(SETUP_TIME, child.wait_with_output())
        .await
        .map_err(|_| format!("{} took too long to answer.", host_name(destination)))?
        .map_err(|error| error.to_string())?;
    let said = String::from_utf8_lossy(&output.stderr);
    let last = said.lines().map(str::trim).filter(|line| !line.is_empty()).last().unwrap_or_default();
    if !output.status.success() {
        if run.cancelled() {
            return Err(cancelled(target));
        }
        let host = host_name(destination);
        return Err(match output.status.code() {
            Some(255) => format!("Could not connect to {host} over SSH: {}", if last.is_empty() { "no answer" } else { last }),
            _ if last.is_empty() => format!("{host} could not start Umbratic."),
            _ => last.strip_prefix("Umbratic: ").unwrap_or(last).to_owned(),
        });
    }
    let printed = String::from_utf8_lossy(&output.stdout);
    let line = printed.lines().rev().find(|line| line.trim_start().starts_with('{')).unwrap_or_default();
    address(line).ok_or_else(|| format!("{} did not say where its engine is.", host_name(destination)))
}

/// The port and key in the line the server's engine prints when it starts.
fn address(line: &str) -> Option<(u16, String)> {
    let value: Value = serde_json::from_str(line.trim()).ok()?;
    let url = value["url"].as_str()?;
    let port = url.strip_prefix("ws://127.0.0.1:")?.strip_suffix("/ws")?.parse().ok()?;
    let key = value["key"].as_str().filter(|key| key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_hexdigit()))?;
    Some((port, key.to_owned()))
}

/// A port on this computer no one listens on.
async fn free_port() -> Result<u16, String> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.map_err(|error| error.to_string())?;
    listener.local_addr().map(|address| address.port()).map_err(|error| error.to_string())
}

/// The tunnel from `local` on this computer to the engine on `remote` there, with its run: known to the door while
/// the tunnel is up, as a server may ask again (a second factor).
struct Tunnel {
    child: Child,
    _run: Run,
}

/// Opens the tunnel, once `ssh` listens on `local`.
async fn tunnel(asks: &Arc<Asks>, target: &Target, local: u16, remote: u16) -> Result<Tunnel, String> {
    let run = Run::new(asks, target);
    let mut command = ssh(asks, target, &run.word).await?;
    command.args(["-N", "-o", "ExitOnForwardFailure=yes", "-L", &format!("127.0.0.1:{local}:127.0.0.1:{remote}"), "--", &target.destination]);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| format!("Could not run ssh: {error}."))?;
    let host = host_name(&target.destination);
    let mut deadline = tokio::time::Instant::now() + TUNNEL_TIME;
    loop {
        if let Ok(Some(_)) = child.try_wait() {
            let mut said = String::new();
            if let Some(mut stderr) = child.stderr.take() {
                let _ = stderr.read_to_string(&mut said).await;
            }
            if run.cancelled() {
                return Err(cancelled(target));
            }
            let last = said.lines().map(str::trim).filter(|line| !line.is_empty()).last().unwrap_or("it closed");
            return Err(format!("The SSH tunnel to {host} closed: {last}"));
        }
        if TcpStream::connect(("127.0.0.1", local)).await.is_ok() {
            return Ok(Tunnel { child, _run: run });
        }
        // The person typing does not count against the time.
        if !held(&asks.waiting).is_empty() {
            deadline = tokio::time::Instant::now() + TUNNEL_TIME;
        }
        if tokio::time::Instant::now() > deadline {
            return Err(format!("The SSH tunnel to {host} took too long to open."));
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

/// Keeps the tunnel up: when it closes (sleep, a network change, the server restarting), sets the server up again,
/// which starts its engine if it stopped, and opens the tunnel on the same port, waiting longer after each failure.
async fn keep_up(asks: Arc<Asks>, target: Target, local: u16, mut tunneled: Tunnel) {
    let mut wait = Duration::from_secs(1);
    loop {
        let _ = tunneled.child.wait().await;
        loop {
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(Duration::from_secs(30));
            let Ok((remote, _)) = setup(&asks, &target).await else { continue };
            match tunnel(&asks, &target, local, remote).await {
                Ok(next) => {
                    tunneled = next;
                    wait = Duration::from_secs(1);
                    break;
                }
                Err(why) => crate::log_warn!("remote", "the tunnel to a server did not open again: {why}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_person_types_becomes_a_destination() {
        assert_eq!(destination("carmine@mini-pc").as_deref(), Some("carmine@mini-pc"));
        assert_eq!(destination("  ssh carmine@100.64.1.2 ").as_deref(), Some("carmine@100.64.1.2"));
        assert_eq!(destination("build-box").as_deref(), Some("build-box"));
        assert_eq!(destination("me@server.example.com:2222").as_deref(), Some("ssh://me@server.example.com:2222"));
        for refused in ["", "-oProxyCommand=evil", "me@", "a@b@c", "me@host:", "me@host:0", "me@host:99999", "host;rm -rf", "me@ho st", "a:1:2"] {
            assert_eq!(destination(refused), None, "{refused}");
        }
    }

    #[test]
    fn a_key_is_a_file_given_by_its_full_path() {
        let folder = tempfile::tempdir().unwrap();
        let key = folder.path().join("id_test");
        std::fs::write(&key, "key").unwrap();
        assert_eq!(identity("  ").unwrap(), None);
        assert_eq!(identity(key.to_str().unwrap()).unwrap().as_deref(), key.to_str());
        assert!(identity("id_ed25519").is_err(), "a relative path");
        assert!(identity(folder.path().join("none").to_str().unwrap()).unwrap_err().starts_with("There is no key at"));
        assert!(identity(folder.path().to_str().unwrap()).is_err(), "a folder");
    }

    #[test]
    fn a_server_is_named_after_its_host() {
        assert_eq!(host_name("carmine@mini-pc"), "mini-pc");
        assert_eq!(host_name("ssh://me@server.example.com:2222"), "server.example.com");
        assert_eq!(host_name("build-box"), "build-box");
    }

    #[test]
    fn the_engine_line_gives_its_port_and_key() {
        let key = "ab".repeat(32);
        let line = format!(r#"{{"url":"ws://127.0.0.1:40123/ws","key":"{key}","theme":"dark"}}"#);
        assert_eq!(address(&line), Some((40123, key.clone())));
        assert_eq!(address(&format!(r#"{{"url":"ws://10.0.0.1:40123/ws","key":"{key}"}}"#)), None);
        assert_eq!(address(r#"{"url":"ws://127.0.0.1:40123/ws","key":"short"}"#), None);
        assert_eq!(address("Installed Umbratic 0.3.8."), None);
    }

    #[test]
    fn a_question_is_a_secret_unless_it_asks_yes_or_no() {
        assert_eq!(kind("carmine@mini-pc's password: "), "secret");
        assert_eq!(kind("Enter passphrase for key '/Users/me/.ssh/id_ed25519': "), "secret");
        assert_eq!(kind("Verification code: "), "secret");
        assert_eq!(kind("The authenticity of host 'mini-pc' can't be established.\nED25519 key fingerprint is SHA256:abc.\nAre you sure you want to continue connecting (yes/no/[fingerprint])? "), "confirm");
    }

    /// The door hands a question to the windows, takes the answer, keeps a secret for that server, answers it from
    /// memory for the next run, asks again when a run asks again (a wrong password), and forgets it on Disconnect.
    #[tokio::test]
    async fn questions_go_to_the_windows_and_their_answers_back() {
        let (events, _) = broadcast::channel(16);
        let servers = Servers::new(events.clone());
        let mut heard = events.subscribe();
        let target = Target { id: "server".into(), name: "Mini PC".into(), destination: "me@mini-pc".into(), identity: None };
        let (port, word) = servers.asks.door().await.unwrap();
        let first = Run::new(&servers.asks, &target);
        let told = format!("{port}:{word}:{}", first.word);
        let question = "me@mini-pc's password: ";

        let asking = tokio::spawn({ let told = told.clone(); async move { askpass(&told, question).await } });
        let event: Value = serde_json::from_str(&heard.recv().await.unwrap().line).unwrap();
        assert_eq!((event["data"]["name"].as_str(), event["data"]["kind"].as_str(), event["data"]["again"].as_bool()), (Some("Mini PC"), Some("secret"), Some(false)));
        assert!(servers.answer(event["data"]["id"].as_str().unwrap(), Some("hunter2".into())));
        assert_eq!(asking.await.unwrap().as_deref(), Some("hunter2"));

        // The same run asking again: the answer was wrong, so the person is asked.
        let asking = tokio::spawn({ let told = told.clone(); async move { askpass(&told, question).await } });
        let event: Value = serde_json::from_str(&heard.recv().await.unwrap().line).unwrap();
        assert_eq!(event["data"]["again"].as_bool(), Some(true));
        assert!(servers.answer(event["data"]["id"].as_str().unwrap(), Some("right one".into())));
        assert_eq!(asking.await.unwrap().as_deref(), Some("right one"));
        drop(first);

        // A later run (a tunnel opening again) is answered from memory, without asking.
        let second = Run::new(&servers.asks, &target);
        assert_eq!(askpass(&format!("{port}:{word}:{}", second.word), question).await.as_deref(), Some("right one"));

        // Cancel answers nothing; a wrong word or an unknown run is not answered at all.
        let confirm = "Are you sure you want to continue connecting (yes/no/[fingerprint])? ";
        let told_second = format!("{port}:{word}:{}", second.word);
        let asking = tokio::spawn(async move { askpass(&told_second, confirm).await });
        let event: Value = serde_json::from_str(&heard.recv().await.unwrap().line).unwrap();
        assert_eq!(event["data"]["kind"].as_str(), Some("confirm"));
        assert!(servers.answer(event["data"]["id"].as_str().unwrap(), None));
        assert_eq!(asking.await.unwrap(), None);
        // Once cancelled, the run is answered nothing more, without asking (ssh asks a password three times).
        assert!(second.cancelled());
        assert_eq!(askpass(&format!("{port}:{word}:{}", second.word), "me@mini-pc's password: ").await, None);
        assert!(heard.try_recv().is_err(), "nothing more was asked");
        assert_eq!(askpass(&format!("{port}:wrong:{}", second.word), question).await, None);
        assert_eq!(askpass(&format!("{port}:{word}:nobody"), question).await, None);

        // Disconnect forgets it: the next run asks the person.
        servers.close("server");
        let third = Run::new(&servers.asks, &target);
        let told_third = format!("{port}:{word}:{}", third.word);
        let asking = tokio::spawn(async move { askpass(&told_third, question).await });
        let event: Value = serde_json::from_str(&heard.recv().await.unwrap().line).unwrap();
        assert_eq!(event["data"]["again"].as_bool(), Some(false));
        assert!(servers.answer(event["data"]["id"].as_str().unwrap(), Some("new".into())));
        assert_eq!(asking.await.unwrap().as_deref(), Some("new"));
        assert!(!servers.answer("gone", Some("x".into())));
    }
}
