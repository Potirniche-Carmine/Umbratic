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
//! `serverprompt`, and prints what the person answers (`environments.answer`). An answer is kept in memory for that
//! server, so a tunnel that opens again does not ask again, until the person disconnects; a password or passphrase the
//! person asks to remember is kept in the system's store of passwords (`Vault`) until the server is removed.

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
use std::sync::OnceLock;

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
/// What the system's store of passwords files the answers under, one entry a server, by environment id.
const VAULT_SERVICE: &str = "Umbratic SSH";

/// Where the passwords and passphrases the person asked to remember are kept, one entry a server: what each question
/// was answered, by question.
pub trait Vault: Send + Sync {
    /// Whether this computer has a store to keep them in.
    fn works(&self) -> bool;
    fn get(&self, id: &str) -> HashMap<String, String>;
    fn set(&self, id: &str, answers: &HashMap<String, String>);
}

/// The system's own: the Keychain on a Mac, the Credential Manager on Windows, the Secret Service on Linux.
struct Keychain {
    works: OnceLock<bool>,
}

impl Keychain {
    fn entry(id: &str) -> Option<keyring::Entry> {
        keyring::Entry::new(VAULT_SERVICE, id).ok()
    }
}

impl Vault for Keychain {
    fn works(&self) -> bool {
        *self.works.get_or_init(|| Self::entry("umbratic-probe").is_some_and(|entry| matches!(entry.get_password(), Ok(_) | Err(keyring::Error::NoEntry))))
    }

    fn get(&self, id: &str) -> HashMap<String, String> {
        let said = Self::entry(id).and_then(|entry| entry.get_password().ok());
        said.and_then(|said| serde_json::from_str(&said).ok()).unwrap_or_default()
    }

    fn set(&self, id: &str, answers: &HashMap<String, String>) {
        let Some(entry) = Self::entry(id) else { return };
        let done = if answers.is_empty() {
            match entry.delete_credential() {
                Err(keyring::Error::NoEntry) => Ok(()),
                done => done,
            }
        } else {
            entry.set_password(&json!(answers).to_string())
        };
        if let Err(error) = done {
            crate::log_info!("ssh", "the system's store of passwords did not keep a server's: {error}");
        }
    }
}

/// How the window reaches a server's engine: the tunnel's end on this computer, the engine's key, and the version
/// the running server engine reported (when known).
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Reached {
    pub url: String,
    pub key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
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
    /// The servers being opened now, by environment id: dropping one's sender (the person disconnected) gives it up.
    opening: Mutex<HashMap<String, Vec<oneshot::Sender<()>>>>,
    asks: Arc<Asks>,
}

type SshRun = (Target, HashSet<String>, bool);
type AnswerSender = oneshot::Sender<Option<(String, bool)>>;

/// The door `ssh` asks through, and what was asked and answered.
struct Asks {
    events: broadcast::Sender<BroadcastEvent>,
    /// The door's port and word, opened on the first question.
    door: OnceCell<(u16, String)>,
    /// Each `ssh` running, by the word in its environment: whose it is, what it asked so far, and whether the person
    /// cancelled, after which it is answered nothing more, at once.
    runs: Mutex<HashMap<String, SshRun>>,
    /// The questions waiting for the person, by id: what they answered, and whether to remember it.
    waiting: Mutex<HashMap<String, AnswerSender>>,
    /// The answers kept for each server, by environment id and question, until the person disconnects.
    kept: Mutex<HashMap<String, HashMap<String, String>>>,
    /// Those the person asked to remember.
    vault: Arc<dyn Vault>,
    /// The `ssh` run: the person's own, but a stand-in in tests.
    program: String,
}

/// Whether a server's reported version differs from this computer's (ignoring a leading `v` and whitespace).
pub fn version_differs(server: &str, local: &str) -> bool {
    fn normalize(version: &str) -> &str {
        let trimmed = version.trim();
        trimmed.strip_prefix('v').unwrap_or(trimmed)
    }
    let (server, local) = (normalize(server), normalize(local));
    !server.is_empty() && !local.is_empty() && server != local
}

impl Servers {
    /// What tells the windows of a question is the engine's own `events`.
    pub fn new(events: broadcast::Sender<BroadcastEvent>) -> Servers {
        Self::with_vault(events, Arc::new(Keychain { works: OnceLock::new() }))
    }

    fn with_vault(events: broadcast::Sender<BroadcastEvent>, vault: Arc<dyn Vault>) -> Servers {
        let asks =
            Asks { events, door: OnceCell::new(), runs: Mutex::default(), waiting: Mutex::default(), kept: Mutex::default(), vault, program: "ssh".to_owned() };
        Servers { open: Mutex::default(), opening: Mutex::default(), asks: Arc::new(asks) }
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
        self.setup_and_tunnel(&environment.id, target, false).await
    }

    /// Re-runs setup for the server of `environment` at this computer's version (forcing a restart even if agents are
    /// working, since the person confirmed) and opens a fresh tunnel to it, replacing any open one.
    pub async fn update(&self, environment: &Environment) -> Result<Reached, String> {
        let destination = environment.ssh.clone().ok_or("That computer is not a server over SSH.")?;
        let target = Target { id: environment.id.clone(), name: environment.name.clone(), destination, identity: environment.identity.clone() };
        self.setup_and_tunnel(&environment.id, target, true).await
    }

    async fn setup_and_tunnel(&self, id: &str, target: Target, replace: bool) -> Result<Reached, String> {
        let (keep, mut given_up) = oneshot::channel();
        {
            let mut opening = held(&self.opening);
            let waiting = opening.entry(id.to_owned()).or_default();
            waiting.retain(|sender| !sender.is_closed());
            waiting.push(keep);
        }
        let gone = cancelled(&target);
        let opened = async {
            let info = setup(&self.asks, &target, replace).await?;
            let local = free_port().await?;
            let child = tunnel(&self.asks, &target, local, info.port).await?;
            Ok::<_, String>((info, local, child))
        };
        // Given up, `opened` is dropped, which ends its `ssh`.
        let (info, local, child) = tokio::select! {
            opened = opened => opened?,
            _ = &mut given_up => return Err(gone),
        };
        // Held while the tunnel is kept, so a disconnect comes wholly before or after.
        let _opening = held(&self.opening);
        if matches!(given_up.try_recv(), Err(oneshot::error::TryRecvError::Closed)) {
            return Err(gone);
        }
        let reached = Reached { url: format!("ws://127.0.0.1:{local}/ws"), key: info.key, version: info.version };
        let task = tokio::spawn(keep_up(self.asks.clone(), target, local, child));
        if let Some((_, earlier)) = held(&self.open).insert(id.to_owned(), (reached.clone(), task)) {
            earlier.abort();
        }
        Ok(reached)
    }

    /// Closes the tunnel to the server of environment `id`, and forgets what the person answered for it. Its engine,
    /// and its agents, go on there.
    pub fn close(&self, id: &str) {
        held(&self.opening).remove(id);
        if let Some((_, task)) = held(&self.open).remove(id) {
            task.abort();
        }
        held(&self.asks.kept).remove(id);
    }

    /// Closes the server of environment `id`, removed, and forgets what the person asked to remember for it.
    pub fn forget(&self, id: &str) {
        self.close(id);
        let (vault, id) = (self.asks.vault.clone(), id.to_owned());
        tokio::task::spawn_blocking(move || vault.set(&id, &HashMap::new()));
    }

    /// The person's answer to question `id`, or None for Cancel, and whether to remember it: whether it was still
    /// waiting.
    pub fn answer(&self, id: &str, answer: Option<String>, remember: bool) -> bool {
        match held(&self.asks.waiting).remove(id) {
            Some(waiting) => waiting.send(answer.map(|answer| (answer, remember))).is_ok(),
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
    if question.contains("(yes/no") {
        "confirm"
    } else {
        "secret"
    }
}

/// Whether a secret is one to remember: a password or a key's passphrase, not a code that changes each time.
fn rememberable(question: &str) -> bool {
    let question = question.to_lowercase();
    question.contains("password") || question.contains("passphrase")
}

impl Asks {
    fn tell(&self, data: &Value) {
        if self.events.receiver_count() == 0 {
            return;
        }
        let _ = self.events.send(BroadcastEvent::new("serverprompt", data));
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

    /// What the person asked to remember for server `id`, read from the vault away from the engine's tasks.
    async fn remembered(&self, id: &str) -> HashMap<String, String> {
        let (vault, id) = (self.vault.clone(), id.to_owned());
        tokio::task::spawn_blocking(move || vault.get(&id)).await.unwrap_or_default()
    }

    /// Remembers `answer` to `question` for server `id`, or with None forgets it.
    async fn remember(&self, id: &str, question: &str, answer: Option<&str>) {
        let mut answers = self.remembered(id).await;
        let changed = match answer {
            Some(answer) => answers.insert(question.to_owned(), answer.to_owned()).as_deref() != Some(answer),
            None => answers.remove(question).is_some(),
        };
        if changed {
            let (vault, id) = (self.vault.clone(), id.to_owned());
            let _ = tokio::task::spawn_blocking(move || vault.set(&id, &answers)).await;
        }
    }

    /// The answer kept for this server, or remembered, if the run has not asked this before; a wrong one, asked
    /// again, is forgotten and the person asked. Else the person's, told to the windows and waited for.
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
        if secret && again {
            if let Some(kept) = held(&self.kept).get_mut(&target.id) {
                kept.remove(question);
            }
            self.remember(&target.id, question, None).await;
        }
        if secret && !again {
            if let Some(kept) = held(&self.kept).get(&target.id).and_then(|kept| kept.get(question)) {
                return Some(kept.clone());
            }
            if let Some(remembered) = self.remembered(&target.id).await.remove(question) {
                held(&self.kept).entry(target.id.clone()).or_default().insert(question.to_owned(), remembered.clone());
                return Some(remembered);
            }
        }
        let mut id = [0u8; 12];
        getrandom::fill(&mut id).expect("the system has no source of random numbers");
        let id = b64(&id);
        let (send, wait) = oneshot::channel();
        held(&self.waiting).insert(id.clone(), send);
        let vault = self.vault.clone();
        let saves = secret && rememberable(question) && tokio::task::spawn_blocking(move || vault.works()).await.unwrap_or(false);
        self.tell(&json!({"id": id, "environment": target.id, "name": target.name, "prompt": question.trim(), "kind": kind(question), "again": again, "canSave": saves}));
        let answer = tokio::time::timeout(ANSWER_TIME, wait).await.ok().and_then(Result::ok).flatten();
        if held(&self.waiting).remove(&id).is_some() {
            // Not answered in time: the windows close the question.
            self.tell(&json!({"id": id, "closed": true}));
        }
        match answer {
            Some((answer, remember)) if secret => {
                held(&self.kept).entry(target.id.clone()).or_default().insert(question.to_owned(), answer.clone());
                if saves {
                    self.remember(&target.id, question, remember.then_some(answer.as_str())).await;
                }
                Some(answer)
            }
            Some((answer, _)) => Some(answer),
            None => {
                if let Some((_, _, cancelled)) = held(&self.runs).get_mut(run) {
                    *cancelled = true;
                }
                None
            }
        }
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
    ssh_bin(asks, target, run, &asks.program).await
}

async fn ssh_bin(asks: &Arc<Asks>, target: &Target, run: &str, program: &str) -> Result<Command, String> {
    let (port, word) = asks.door().await?;
    let me = std::env::current_exe().map_err(|error| error.to_string())?;
    let mut command = Command::new(program);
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

/// What the server reports when `install-linux.sh --server` prints its engine line.
#[derive(Clone, Debug, PartialEq)]
struct ServerInfo {
    port: u16,
    key: String,
    version: Option<String>,
}

/// Runs the setup on the server: its engine's port there, its key, and its running version when reported.
/// `replace` is true only for an explicit Update after the person confirmed; connect and reconnect keep it false so
/// working agents are never interrupted.
async fn setup(asks: &Arc<Asks>, target: &Target, replace: bool) -> Result<ServerInfo, String> {
    reachable(setup_with(asks, target, &asks.program, replace).await?, &host_name(&target.destination))
}

/// The first version whose engine opens the socket as this one does (`link.rs`).
const SAME_LINK_SINCE: &str = "0.5.4";

/// An engine from before `SAME_LINK_SINCE` is left running only while its agents work, and cannot be talked to: said
/// so, and asked again until it is idle and the setup replaces it (`serverMayAnswer`, `environments.ts`).
fn reachable(info: ServerInfo, host: &str) -> Result<ServerInfo, String> {
    match info.version.as_deref() {
        Some(version) if !crate::providers::later(SAME_LINK_SINCE, version.trim_start_matches('v')) => Ok(info),
        _ => Err(format!("{host} runs an older Umbratic whose agents are still at work. It updates once they finish.")),
    }
}

async fn setup_with(asks: &Arc<Asks>, target: &Target, program: &str, replace: bool) -> Result<ServerInfo, String> {
    let version = format!("v{}", env!("CARGO_PKG_VERSION"));
    let run = Run::new(asks, target);
    let destination = target.destination.as_str();
    let mut command = ssh_bin(asks, target, &run.word, program).await?;
    command.arg("--").arg(destination).args(["bash", "-s", "--", "--server", &version]);
    if replace {
        command.arg("--replace");
    }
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
    let last = said.lines().map(str::trim).rfind(|line| !line.is_empty()).unwrap_or_default();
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

/// The port, key and optional running version in the line the server's engine prints when it starts.
fn address(line: &str) -> Option<ServerInfo> {
    let value: Value = serde_json::from_str(line.trim()).ok()?;
    let url = value["url"].as_str()?;
    let port = url.strip_prefix("ws://127.0.0.1:")?.strip_suffix("/ws")?.parse().ok()?;
    let key = value["key"].as_str().filter(|key| key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_hexdigit()))?;
    let version = value["version"].as_str().map(str::trim).filter(|version| !version.is_empty()).map(str::to_owned);
    Some(ServerInfo { port, key: key.to_owned(), version })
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
            let last = said.lines().map(str::trim).rfind(|line| !line.is_empty()).unwrap_or("it closed");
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
/// It gives up once the person cancels what `ssh` asks, or each try would ask again; connecting again starts over.
async fn keep_up(asks: Arc<Asks>, target: Target, local: u16, mut tunneled: Tunnel) {
    let mut wait = Duration::from_secs(1);
    loop {
        let _ = tunneled.child.wait().await;
        loop {
            super::nap(wait).await;
            wait = (wait * 2).min(Duration::from_secs(15));
            let next = match setup(&asks, &target, false).await {
                Ok(info) => tunnel(&asks, &target, local, info.port).await,
                Err(why) if why == cancelled(&target) => Err(why),
                Err(_) => continue,
            };
            match next {
                Ok(next) => {
                    tunneled = next;
                    wait = Duration::from_secs(1);
                    break;
                }
                Err(why) if why == cancelled(&target) => return,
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
    fn version_differs_ignores_v_prefix_and_empty_versions() {
        assert!(!version_differs("0.3.11", "0.3.11"));
        assert!(!version_differs("v0.3.11", "0.3.11"));
        assert!(!version_differs("0.3.11", "v0.3.11"));
        assert!(!version_differs(" 0.3.11 ", "0.3.11"));
        assert!(version_differs("0.3.10", "0.3.11"));
        assert!(version_differs("v0.3.10", "0.3.11"));
        assert!(version_differs("0.3.12", "0.3.11"));
        assert!(!version_differs("", "0.3.11"));
        assert!(!version_differs("0.3.10", ""));
        assert!(!version_differs("", ""));
    }

    #[tokio::test]
    async fn update_refuses_non_ssh_environment() {
        let (events, _) = broadcast::channel(16);
        let servers = Servers::with_vault(events, Arc::new(Memory::default()));
        let paired = Environment { id: "p1".into(), name: "Mac".into(), pairing: json!({}), ssh: None, identity: None, clis: Vec::new() };
        assert_eq!(servers.update(&paired).await, Err("That computer is not a server over SSH.".to_owned()));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn setup_passes_this_engine_version_and_mode_and_reads_address() {
        use std::os::unix::fs::PermissionsExt;
        let folder = tempfile::tempdir().unwrap();
        let fake_ssh = folder.path().join("fake-ssh");
        let key = "cd".repeat(32);
        let script = format!(
            "#!/usr/bin/env bash\ncat > /dev/null\nprintf '%s\\n' \"$*\" > \"{args}\"\nprintf '{{\"url\":\"ws://127.0.0.1:41234/ws\",\"key\":\"{key}\",\"version\":\"0.3.10\"}}\\n'\n",
            args = folder.path().join("args").display(),
        );
        std::fs::write(&fake_ssh, script).unwrap();
        std::fs::set_permissions(&fake_ssh, std::fs::Permissions::from_mode(0o755)).unwrap();

        let (events, _) = broadcast::channel(16);
        let servers = Servers::with_vault(events, Arc::new(Memory::default()));
        let target = Target { id: "s1".into(), name: "Box".into(), destination: "me@box".into(), identity: None };
        let expected_version = format!("v{}", env!("CARGO_PKG_VERSION"));

        // Automatic connect/reconnect must NOT pass --replace.
        let got = setup_with(&servers.asks, &target, fake_ssh.to_str().unwrap(), false).await.unwrap();
        assert_eq!(got, ServerInfo { port: 41234, key: key.clone(), version: Some("0.3.10".into()) });
        let args = std::fs::read_to_string(folder.path().join("args")).unwrap();
        assert!(args.contains(&format!("--server {expected_version}")), "got args: {args}");
        assert!(!args.contains("--replace"), "connect must not pass --replace, got args: {args}");

        // Explicit update passes --replace.
        let got = setup_with(&servers.asks, &target, fake_ssh.to_str().unwrap(), true).await.unwrap();
        assert_eq!(got, ServerInfo { port: 41234, key, version: Some("0.3.10".into()) });
        let args = std::fs::read_to_string(folder.path().join("args")).unwrap();
        assert!(args.contains(&format!("--server {expected_version} --replace")), "got args: {args}");
    }

    #[test]
    fn a_server_still_working_on_an_older_engine_is_waited_for() {
        let info = |version: Option<&str>| ServerInfo { port: 1, key: "cd".repeat(32), version: version.map(str::to_owned) };
        assert!(reachable(info(Some("0.5.4")), "box").is_ok());
        assert!(reachable(info(Some("v0.6.0")), "box").is_ok());
        for older in [Some("0.5.3"), None] {
            assert_eq!(reachable(info(older), "box").unwrap_err(), "box runs an older Umbratic whose agents are still at work. It updates once they finish.");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn setup_reports_server_failure_line() {
        use std::os::unix::fs::PermissionsExt;
        let folder = tempfile::tempdir().unwrap();
        let fake_ssh = folder.path().join("fake-ssh");
        std::fs::write(&fake_ssh, "#!/usr/bin/env bash\ncat > /dev/null\necho 'Umbratic: Could not get Umbratic v9.9.9 from GitHub.' >&2\nexit 1\n").unwrap();
        std::fs::set_permissions(&fake_ssh, std::fs::Permissions::from_mode(0o755)).unwrap();

        let (events, _) = broadcast::channel(16);
        let servers = Servers::with_vault(events, Arc::new(Memory::default()));
        let target = Target { id: "s1".into(), name: "Box".into(), destination: "me@box".into(), identity: None };
        let err = setup_with(&servers.asks, &target, fake_ssh.to_str().unwrap(), false).await.unwrap_err();
        assert_eq!(err, "Could not get Umbratic v9.9.9 from GitHub.");
    }

    #[test]
    fn the_setup_has_no_carriage_returns_for_bash() {
        // A Windows checkout would give the script CRLF ends, which bash reads as part of each line
        // (`set: pipefail\r: invalid option name`): `.gitattributes` keeps it LF.
        assert!(!SETUP.contains('\r'));
    }

    #[test]
    fn the_engine_line_gives_its_port_key_and_version() {
        let key = "ab".repeat(32);
        let line = format!(r#"{{"url":"ws://127.0.0.1:40123/ws","key":"{key}","theme":"dark","version":"0.3.10"}}"#);
        assert_eq!(address(&line), Some(ServerInfo { port: 40123, key: key.clone(), version: Some("0.3.10".into()) }));
        let without_version = format!(r#"{{"url":"ws://127.0.0.1:40123/ws","key":"{key}","theme":"dark"}}"#);
        assert_eq!(address(&without_version), Some(ServerInfo { port: 40123, key: key.clone(), version: None }));
        let empty_version = format!(r#"{{"url":"ws://127.0.0.1:40123/ws","key":"{key}","version":"  "}}"#);
        assert_eq!(address(&empty_version), Some(ServerInfo { port: 40123, key: key.clone(), version: None }));
        assert_eq!(address(&format!(r#"{{"url":"ws://10.0.0.1:40123/ws","key":"{key}"}}"#)), None);
        assert_eq!(address(r#"{"url":"ws://127.0.0.1:40123/ws","key":"short"}"#), None);
        assert_eq!(address("Installed Umbratic 0.3.8."), None);
    }

    #[test]
    fn a_question_is_a_secret_unless_it_asks_yes_or_no() {
        assert_eq!(kind("carmine@mini-pc's password: "), "secret");
        assert_eq!(kind("Enter passphrase for key '/Users/me/.ssh/id_ed25519': "), "secret");
        assert_eq!(kind("Verification code: "), "secret");
        assert!(rememberable("carmine@mini-pc's password: ") && rememberable("Enter passphrase for key '/Users/me/.ssh/id_ed25519': "));
        assert!(!rememberable("Verification code: "));
        assert_eq!(kind("The authenticity of host 'mini-pc' can't be established.\nED25519 key fingerprint is SHA256:abc.\nAre you sure you want to continue connecting (yes/no/[fingerprint])? "), "confirm");
    }

    /// A vault in memory, in place of the system's store of passwords.
    #[derive(Default)]
    struct Memory(Mutex<HashMap<String, HashMap<String, String>>>);

    impl Vault for Memory {
        fn works(&self) -> bool {
            true
        }
        fn get(&self, id: &str) -> HashMap<String, String> {
            held(&self.0).get(id).cloned().unwrap_or_default()
        }
        fn set(&self, id: &str, answers: &HashMap<String, String>) {
            if answers.is_empty() {
                held(&self.0).remove(id);
            } else {
                held(&self.0).insert(id.to_owned(), answers.clone());
            }
        }
    }

    /// Servers whose `ssh` is a bash script of the test's.
    #[cfg(unix)]
    fn servers_with_ssh(folder: &std::path::Path, script: &str) -> (Servers, broadcast::Receiver<BroadcastEvent>) {
        use std::os::unix::fs::PermissionsExt;
        let fake = folder.join("fake-ssh");
        std::fs::write(&fake, format!("#!/usr/bin/env bash\n{script}\n")).unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (events, heard) = broadcast::channel(16);
        let mut servers = Servers::with_vault(events, Arc::new(Memory::default()));
        Arc::get_mut(&mut servers.asks).unwrap().program = fake.to_str().unwrap().to_owned();
        (servers, heard)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_disconnect_gives_up_a_server_still_being_opened() {
        let folder = tempfile::tempdir().unwrap();
        let started = folder.path().join("started");
        let (servers, _heard) = servers_with_ssh(folder.path(), &format!("touch '{}'\nexec sleep 60", started.display()));
        let servers = Arc::new(servers);
        let server = Environment { id: "s1".into(), name: "Box".into(), pairing: Value::Null, ssh: Some("me@box".into()), identity: None, clis: Vec::new() };
        let opening = tokio::spawn({
            let servers = servers.clone();
            async move { servers.open(&server).await }
        });
        while !started.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        servers.close("s1");
        let ended = tokio::time::timeout(Duration::from_secs(5), opening).await.expect("given up at once").unwrap();
        assert_eq!(ended, Err("Connecting to Box was cancelled.".to_owned()));
        assert!(held(&servers.open).is_empty(), "no tunnel is kept");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_tunnel_is_not_opened_again_after_the_person_cancels_the_question() {
        let folder = tempfile::tempdir().unwrap();
        // Asks at the door as `ssh` would through `SSH_ASKPASS`, and fails as it does with no password.
        let script = r#"IFS=: read -r port word run <<<"$UMBRATIC_SSH_ASK"
exec 3<>"/dev/tcp/127.0.0.1/$port"
printf '%s\n%s\n"password: "\n' "$word" "$run" >&3
read -r said <&3
exit 255"#;
        let (servers, mut heard) = servers_with_ssh(folder.path(), script);
        let target = Target { id: "s1".into(), name: "Box".into(), destination: "me@box".into(), identity: None };
        let dropped = Tunnel { child: Command::new("true").spawn().unwrap(), _run: Run::new(&servers.asks, &target) };
        let keeping = tokio::spawn(keep_up(servers.asks.clone(), target, 9, dropped));
        let event: Value = serde_json::from_str(&heard.recv().await.unwrap().line).unwrap();
        assert!(servers.answer(event["data"]["id"].as_str().unwrap(), None, false));
        tokio::time::timeout(Duration::from_secs(10), keeping).await.expect("it gives up").unwrap();
    }

    /// The door hands a question to the windows, takes the answer, keeps a secret for that server, answers it from
    /// memory for the next run, asks again when a run asks again (a wrong password), and forgets it on Disconnect.
    #[tokio::test]
    async fn questions_go_to_the_windows_and_their_answers_back() {
        let (events, _) = broadcast::channel(16);
        let servers = Servers::with_vault(events.clone(), Arc::new(Memory::default()));
        let mut heard = events.subscribe();
        let target = Target { id: "server".into(), name: "Mini PC".into(), destination: "me@mini-pc".into(), identity: None };
        let (port, word) = servers.asks.door().await.unwrap();
        let first = Run::new(&servers.asks, &target);
        let told = format!("{port}:{word}:{}", first.word);
        let question = "me@mini-pc's password: ";

        let asking = tokio::spawn({
            let told = told.clone();
            async move { askpass(&told, question).await }
        });
        let event: Value = serde_json::from_str(&heard.recv().await.unwrap().line).unwrap();
        assert_eq!(
            (event["data"]["name"].as_str(), event["data"]["kind"].as_str(), event["data"]["again"].as_bool()),
            (Some("Mini PC"), Some("secret"), Some(false))
        );
        assert!(servers.answer(event["data"]["id"].as_str().unwrap(), Some("hunter2".into()), false));
        assert_eq!(asking.await.unwrap().as_deref(), Some("hunter2"));

        // The same run asking again: the answer was wrong, so the person is asked.
        let asking = tokio::spawn({
            let told = told.clone();
            async move { askpass(&told, question).await }
        });
        let event: Value = serde_json::from_str(&heard.recv().await.unwrap().line).unwrap();
        assert_eq!(event["data"]["again"].as_bool(), Some(true));
        assert!(servers.answer(event["data"]["id"].as_str().unwrap(), Some("right one".into()), false));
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
        assert!(servers.answer(event["data"]["id"].as_str().unwrap(), None, false));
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
        assert!(servers.answer(event["data"]["id"].as_str().unwrap(), Some("new".into()), false));
        assert_eq!(asking.await.unwrap().as_deref(), Some("new"));
        assert!(!servers.answer("gone", Some("x".into()), false));
    }

    /// A password the person asks to remember is in the vault: answered from it after Disconnect and on the next start
    /// of the engine, forgotten when it turns out wrong or the server is removed.
    #[tokio::test]
    async fn a_remembered_password_outlasts_disconnect_until_it_is_wrong_or_the_server_goes() {
        let vault = Arc::new(Memory::default());
        let (events, _) = broadcast::channel(16);
        let servers = Servers::with_vault(events.clone(), vault.clone());
        let mut heard = events.subscribe();
        let target = Target { id: "pi".into(), name: "Pi".into(), destination: "me@pi".into(), identity: None };
        let (port, word) = servers.asks.door().await.unwrap();
        let question = "me@pi's password: ";
        let ask = |run: &Run| {
            let told = format!("{port}:{word}:{}", run.word);
            tokio::spawn(async move { askpass(&told, question).await })
        };

        let first = Run::new(&servers.asks, &target);
        let asking = ask(&first);
        let event: Value = serde_json::from_str(&heard.recv().await.unwrap().line).unwrap();
        assert_eq!(event["data"]["canSave"].as_bool(), Some(true));
        assert!(servers.answer(event["data"]["id"].as_str().unwrap(), Some("raspberry".into()), true));
        assert_eq!(asking.await.unwrap().as_deref(), Some("raspberry"));
        drop(first);
        assert_eq!(vault.get("pi").get(question).map(String::as_str), Some("raspberry"));

        // Disconnected, and a new engine with the same vault: answered without asking.
        servers.close("pi");
        let again = Servers::with_vault(events.clone(), vault.clone());
        let (port2, word2) = again.asks.door().await.unwrap();
        let second = Run::new(&again.asks, &target);
        let told = format!("{port2}:{word2}:{}", second.word);
        assert_eq!(askpass(&told, question).await.as_deref(), Some("raspberry"));
        assert!(heard.try_recv().is_err(), "nothing was asked");

        // Wrong (the run asks again): forgotten, and the person asked; not remembered this time.
        let asking = tokio::spawn({
            let told = told.clone();
            async move { askpass(&told, question).await }
        });
        let event: Value = serde_json::from_str(&heard.recv().await.unwrap().line).unwrap();
        assert_eq!(event["data"]["again"].as_bool(), Some(true));
        assert!(vault.get("pi").is_empty());
        assert!(again.answer(event["data"]["id"].as_str().unwrap(), Some("changed".into()), false));
        assert_eq!(asking.await.unwrap().as_deref(), Some("changed"));
        assert!(vault.get("pi").is_empty());

        // Remembered again, then the server removed: gone from the vault.
        drop(second);
        again.close("pi");
        let third = Run::new(&again.asks, &target);
        let asking = tokio::spawn({
            let told = format!("{port2}:{word2}:{}", third.word);
            async move { askpass(&told, question).await }
        });
        let event: Value = serde_json::from_str(&heard.recv().await.unwrap().line).unwrap();
        assert!(again.answer(event["data"]["id"].as_str().unwrap(), Some("changed".into()), true));
        assert_eq!(asking.await.unwrap().as_deref(), Some("changed"));
        assert_eq!(vault.get("pi").len(), 1);
        again.forget("pi");
        until(|| vault.get("pi").is_empty()).await;
    }

    async fn until(done: impl Fn() -> bool) {
        for _ in 0..200 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("timed out");
    }
}
