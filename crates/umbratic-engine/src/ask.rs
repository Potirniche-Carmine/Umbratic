//! What a CLI asks the person through a hook of its own (`umbratic-engine --ask`).
//!
//! Codex has no person at its terminal in a turn of Umbratic's, but where it would ask one it first runs a command
//! it is told, its `PermissionRequest` hook, and takes the command's answer. That command is this program: it hands
//! what it was written to the turn that started the CLI, over a door on `127.0.0.1` the turn opened for it, and
//! prints what the person answered. The CLI's environment says where the door is (`ENV`).

use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio::task::{JoinHandle, JoinSet};

use crate::providers::{Asked, Heard};

/// Env var saying where a turn's door is, and the word that opens it: `<port>:<word>`.
pub const ENV: &str = "UMBRATIC_ASK";

/// The most a hook is written, or writes.
const MOST: u64 = 2 * 1024 * 1024;

/// Entrypoint for `umbratic-engine --ask`: its exit code. Whatever keeps the person from being asked is a no, which
/// a hook says by ending with 2 and the reason on stderr.
pub async fn run_hook() -> u8 {
    let mut written = String::new();
    let asked = match tokio::io::stdin().take(MOST).read_to_string(&mut written).await {
        Ok(_) => asks(std::env::var(ENV).ok().as_deref(), &written).await,
        Err(error) => Err(error.to_string()),
    };
    match asked {
        Ok(said) => {
            println!("{said}");
            0
        }
        Err(_) => {
            eprintln!("Umbratic could not ask the person, so this is not allowed.");
            2
        }
    }
}

/// Asks at the door `told` names, and waits for the answer: what the hook is to print.
async fn asks(told: Option<&str>, written: &str) -> Result<String, String> {
    let (port, word) = told.and_then(|told| told.split_once(':')).ok_or("No door.")?;
    let port: u16 = port.parse().map_err(|_| "No door.")?;
    // One line, however the CLI wrote it.
    let event: Value = serde_json::from_str(written).map_err(|error| error.to_string())?;
    let stream = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(("127.0.0.1", port)))
        .await
        .map_err(|_| "The door did not open.")?
        .map_err(|error| error.to_string())?;
    let (read, mut write) = stream.into_split();
    write.write_all(format!("{word}\n{event}\n").as_bytes()).await.map_err(|error| error.to_string())?;
    let mut said = String::new();
    BufReader::new(read.take(MOST)).read_line(&mut said).await.map_err(|error| error.to_string())?;
    // The turn is over, unanswered.
    if said.trim().is_empty() {
        return Err("No answer.".to_owned());
    }
    Ok(said.trim().to_owned())
}

/// A turn's door: open as long as the turn runs.
pub struct Door {
    port: u16,
    word: String,
    listening: JoinHandle<()>,
}

impl Door {
    /// Opens a door. What is asked at it is told `to`, and so is a question whose hook went away unanswered.
    pub async fn open(to: mpsc::UnboundedSender<Heard>) -> Result<Door, String> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.map_err(|error| format!("The CLI could not be given a way to ask: {error}."))?;
        let port = listener.local_addr().map_err(|error| format!("The CLI could not be given a way to ask: {error}."))?.port();
        let word = crate::link::fresh_token();
        let known = word.clone();
        let listening = tokio::spawn(async move {
            // Those asking go when the door does.
            let mut asking = JoinSet::new();
            loop {
                let Ok((stream, _)) = listener.accept().await else { break };
                asking.spawn(asked(stream, known.clone(), to.clone()));
            }
        });
        Ok(Door { port, word, listening })
    }

    /// What the CLI's environment says of the door (`ENV`).
    pub fn told(&self) -> String {
        format!("{}:{}", self.port, self.word)
    }
}

impl Drop for Door {
    fn drop(&mut self) {
        self.listening.abort();
    }
}

/// One hook at the door: its question is told, and it is written the answer. Closed without one when the turn ends.
async fn asked(stream: TcpStream, word: String, to: mpsc::UnboundedSender<Heard>) {
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read.take(MOST)).lines();
    let Ok(Some(given)) = lines.next_line().await else { return };
    if !crate::mcp::ct_eq(given.as_bytes(), word.as_bytes()) {
        return;
    }
    let Ok(Some(line)) = lines.next_line().await else { return };
    let Ok(event) = serde_json::from_str::<Value>(&line) else { return };
    let (answer, answered) = oneshot::channel();
    let Some(asked) = Asked::by_codex(&event, answer) else { return };
    let id = asked.id.clone();
    if to.send(Heard::Asks(Box::new(asked))).is_err() {
        return;
    }
    tokio::select! {
        allow = answered => {
            if let Ok(allow) = allow {
                let _ = write.write_all(format!("{}\n", codex_said(allow)).as_bytes()).await;
            }
        }
        // The CLI stopped its hook: it asks no longer.
        _ = lines.next_line() => {
            let _ = to.send(Heard::Unasked(id));
        }
    }
}

/// The person's answer as Codex reads it from its hook.
fn codex_said(allow: bool) -> Value {
    let decision = if allow { json!({"behavior": "allow"}) } else { json!({"behavior": "deny", "message": "The person did not allow it."}) };
    json!({"hookSpecificOutput": {"hookEventName": "PermissionRequest", "decision": decision}})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn question() -> String {
        json!({"hook_event_name": "PermissionRequest", "tool_name": "Bash", "tool_input": {"command": "git push", "description": "Allow pushing to origin?"}})
            .to_string()
    }

    #[tokio::test]
    async fn a_hook_asks_and_prints_the_answer() {
        let (to, mut heard) = mpsc::unbounded_channel();
        let door = Door::open(to).await.unwrap();
        for allow in [true, false] {
            let told = door.told();
            let hook = tokio::spawn(async move { asks(Some(&told), &question()).await });
            let Some(Heard::Asks(asked)) = heard.recv().await else { panic!("nothing was asked") };
            assert_eq!((asked.tool.as_str(), asked.detail.as_str()), ("Bash", "git push"));
            assert!(asked.answer(allow, None));
            let said: Value = serde_json::from_str(&hook.await.unwrap().unwrap()).unwrap();
            assert_eq!(said["hookSpecificOutput"]["decision"]["behavior"], if allow { "allow" } else { "deny" });
        }
    }

    #[tokio::test]
    async fn a_question_ends_with_its_turn_or_its_hook() {
        let (to, mut heard) = mpsc::unbounded_channel();
        let door = Door::open(to).await.unwrap();
        // The turn ends: the question is let go, and the hook has no answer.
        let told = door.told();
        let hook = tokio::spawn(async move { asks(Some(&told), &question()).await });
        let Some(Heard::Asks(asked)) = heard.recv().await else { panic!("nothing was asked") };
        drop(asked);
        assert!(hook.await.unwrap().is_err());
        // The hook goes away: the question is over.
        let told = door.told();
        let hook = tokio::spawn(async move { asks(Some(&told), &question()).await });
        let Some(Heard::Asks(asked)) = heard.recv().await else { panic!("nothing was asked") };
        hook.abort();
        let Some(Heard::Unasked(id)) = heard.recv().await else { panic!("the question stayed") };
        assert_eq!(id, asked.id);
        assert!(!asked.answer(true, None));
    }

    #[tokio::test]
    async fn the_door_opens_to_its_word_only() {
        let (to, mut heard) = mpsc::unbounded_channel();
        let door = Door::open(to).await.unwrap();
        let wrong = format!("{}:not-the-word", door.port);
        assert!(asks(Some(&wrong), &question()).await.is_err());
        assert!(asks(None, &question()).await.is_err());
        assert!(asks(Some(&door.told()), "not json").await.is_err());
        assert!(heard.try_recv().is_err());
    }
}
