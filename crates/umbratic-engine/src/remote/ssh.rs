//! Servers this computer reaches over SSH (`docs/remote.md`, Servers over SSH): no pairing, the person's own SSH does
//! the signing in and the encryption. To open one, this engine runs `scripts/install-linux.sh --server` there through
//! the person's `ssh`, which installs this version of Umbratic when it is not the one there, starts the server's engine
//! unless it runs, and prints its address and key. A tunnel (`ssh -L`) then brings that engine's port to one on this
//! computer, and the window talks to it as it talks to this computer's engine. The server's engine keeps running when
//! the tunnel closes, so its agents go on working; a tunnel that drops is opened again on the same port.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::process::{Child, Command};
use tokio::task::JoinHandle;

use super::held;

/// What the server runs, sent to it on standard input: nothing needs to be on the server beforehand but bash and curl.
const SETUP: &str = include_str!("../../../../scripts/install-linux.sh");
/// The longest a setup may take: a first one downloads Umbratic.
const SETUP_TIME: Duration = Duration::from_secs(300);
/// The longest a tunnel may take to be up.
const TUNNEL_TIME: Duration = Duration::from_secs(20);

/// How the window reaches a server's engine: the tunnel's end on this computer, and the engine's key.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct Reached {
    pub url: String,
    pub key: String,
}

/// The servers open now, by environment id, each with the task that keeps its tunnel up (and closes it when dropped).
#[derive(Default)]
pub struct Servers {
    open: Mutex<HashMap<String, (Reached, JoinHandle<()>)>>,
}

impl Servers {
    /// Opens the server at `destination` for the environment `id`, or answers how it is reached if it is open.
    pub async fn open(&self, id: &str, destination: &str) -> Result<Reached, String> {
        if let Some((reached, task)) = held(&self.open).get(id) {
            if !task.is_finished() {
                return Ok(reached.clone());
            }
        }
        let (remote, key) = setup(destination).await?;
        let local = free_port().await?;
        let child = tunnel(destination, local, remote).await?;
        let reached = Reached { url: format!("ws://127.0.0.1:{local}/ws"), key };
        let task = tokio::spawn(keep_up(destination.to_owned(), local, child));
        if let Some((_, earlier)) = held(&self.open).insert(id.to_owned(), (reached.clone(), task)) {
            earlier.abort();
        }
        Ok(reached)
    }

    /// Closes the tunnel to the server of environment `id`. Its engine, and its agents, go on there.
    pub fn close(&self, id: &str) {
        if let Some((_, task)) = held(&self.open).remove(id) {
            task.abort();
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

/// The name an environment gets when none is given: the host, without the user or port.
pub fn host_name(destination: &str) -> String {
    let rest = destination.strip_prefix("ssh://").unwrap_or(destination);
    let host = rest.rsplit_once('@').map_or(rest, |(_, host)| host);
    host.split(':').next().unwrap_or(host).to_owned()
}

/// `ssh` as this engine runs it: never asking anything (no window to ask in), trusting a server the first time as
/// `ssh` does in a terminal, and refusing one whose key changed.
fn ssh() -> Command {
    let mut command = Command::new("ssh");
    command.args(["-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=accept-new", "-o", "ConnectTimeout=15", "-o", "ServerAliveInterval=15", "-o", "ServerAliveCountMax=3"]);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    command.kill_on_drop(true);
    command
}

/// Runs the setup on the server: its engine's port there, and its key.
async fn setup(destination: &str) -> Result<(u16, String), String> {
    let version = format!("v{}", env!("CARGO_PKG_VERSION"));
    let mut command = ssh();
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
    let value: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
    let url = value["url"].as_str()?;
    let port = url.strip_prefix("ws://127.0.0.1:")?.strip_suffix("/ws")?.parse().ok()?;
    let key = value["key"].as_str().filter(|key| key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_hexdigit()))?;
    Some((port, key.to_owned()))
}

/// A port on this computer no one listens on.
async fn free_port() -> Result<u16, String> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.map_err(|error| error.to_string())?;
    listener.local_addr().map(|address| address.port()).map_err(|error| error.to_string())
}

/// Opens the tunnel from `local` on this computer to the engine on `remote` there, once `ssh` listens on `local`.
async fn tunnel(destination: &str, local: u16, remote: u16) -> Result<Child, String> {
    let mut command = ssh();
    command.args(["-N", "-o", "ExitOnForwardFailure=yes", "-L", &format!("127.0.0.1:{local}:127.0.0.1:{remote}"), "--", destination]);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(|error| format!("Could not run ssh: {error}."))?;
    let deadline = tokio::time::Instant::now() + TUNNEL_TIME;
    loop {
        if let Ok(Some(_)) = child.try_wait() {
            let mut said = String::new();
            if let Some(mut stderr) = child.stderr.take() {
                let _ = tokio::io::AsyncReadExt::read_to_string(&mut stderr, &mut said).await;
            }
            let last = said.lines().map(str::trim).filter(|line| !line.is_empty()).last().unwrap_or("it closed");
            return Err(format!("The SSH tunnel to {} closed: {last}", host_name(destination)));
        }
        if tokio::net::TcpStream::connect(("127.0.0.1", local)).await.is_ok() {
            return Ok(child);
        }
        if tokio::time::Instant::now() > deadline {
            return Err(format!("The SSH tunnel to {} took too long to open.", host_name(destination)));
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

/// Keeps the tunnel up: when it closes (sleep, a network change, the server restarting), sets the server up again,
/// which starts its engine if it stopped, and opens the tunnel on the same port, waiting longer after each failure.
async fn keep_up(destination: String, local: u16, mut child: Child) {
    let mut wait = Duration::from_secs(1);
    loop {
        let _ = child.wait().await;
        loop {
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(Duration::from_secs(30));
            let Ok((remote, _)) = setup(&destination).await else { continue };
            match tunnel(&destination, local, remote).await {
                Ok(next) => {
                    child = next;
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
}
