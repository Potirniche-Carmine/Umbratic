//! What a window asks of the engine. A method is `area.verb`; each area has one enum of its requests, whose variants
//! are the verbs and whose fields are the params, and one function that answers them.
//! `packages/app/src/protocol.ts` says the same for the interface.

mod chats;
mod computer;
mod files;
mod workspace;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;

use super::{held, Answer, Engine};

/// An answer as the JSON it is sent as: a long chat is written once, and never held as a tree of values.
type Reply = Answer<String>;

fn reply<T: Serialize>(value: T) -> Reply {
    serde_json::to_string(&value).map_err(|error| error.to_string())
}

/// The request `verb` names among those of an area.
fn read<T: DeserializeOwned>(verb: &str, params: &Value) -> Answer<T> {
    let params = if params.is_null() { json!({}) } else { params.clone() };
    serde_json::from_value(json!({"verb": verb, "params": params})).map_err(|error| format!("The engine cannot read that request: {error}."))
}

/// A field where null says something else than leaving it out.
fn said<'de, T: Deserialize<'de>, D: Deserializer<'de>>(value: D) -> Result<Option<T>, D::Error> {
    T::deserialize(value).map(Some)
}

/// Methods that never read a packed chat's rows, so they leave it packed.
const LEAVES_PACKED: &[&str] = &[
    "dms.archive",
    "channels.remove",
    "channels.setDraft",
    "channels.setDraftImages",
    "channels.draftImages",
    "channels.git",
    "channels.rename",
    "channels.autoContinue",
    "dms.setModel",
    "dms.setEffort",
    "dms.setWorkspace",
    "projects.update",
    "projects.remove",
    "projects.reorder",
    "automations.remove",
    "automations.set",
    "dictation.stop",
];
/// Methods that show a chat: the sweep waits before it packs one read this way again.
const SHOWS_CHAT: &[&str] = &["channels.open", "channels.earlier", "steps"];

impl Engine {
    /// Answers one request with the frame a socket is sent.
    pub async fn call_wire(self: &Arc<Self>, id: &Value, method: &str, params: &Value) -> String {
        match self.reply_to(method, params).await {
            Ok(result) => format!(r#"{{"id":{id},"ok":true,"result":{result}}}"#),
            Err(error) => json!({"id": id, "ok": false, "error": error}).to_string(),
        }
    }

    /// Answers one request with its result as a value.
    pub async fn call(self: &Arc<Self>, method: &str, params: &Value) -> Answer {
        serde_json::from_str(&self.reply_to(method, params).await?).map_err(|error| error.to_string())
    }

    async fn reply_to(self: &Arc<Self>, method: &str, params: &Value) -> Reply {
        self.unpack_named(method, params).await?;
        let (area, verb) = method.split_once('.').unwrap_or(("", method));
        match area {
            "channels" => Box::pin(self.answer_channels(read(verb, params)?)).await,
            "dms" => self.answer_dms(read(verb, params)?).await,
            "tasks" => Box::pin(self.answer_tasks(read(verb, params)?)).await,
            "projects" => Box::pin(self.answer_projects(read(verb, params)?)).await,
            "automations" => self.answer_automations(read(verb, params)?).await,
            "approvals" => self.answer_approvals(read(verb, params)?),
            "skills" => self.answer_skills(read(verb, params)?).await,
            "artifacts" => Box::pin(self.answer_artifacts(read(verb, params)?)).await,
            "files" => Box::pin(self.answer_files(read(verb, params)?)).await,
            "providers" => Box::pin(self.answer_providers(read(verb, params)?)).await,
            "local" => self.answer_local(read(verb, params)?).await,
            "dictation" => Box::pin(self.answer_dictation(read(verb, params)?)).await,
            "shell" => self.answer_shell(read(verb, params)?).await,
            "browser" => self.answer_browser(read(verb, params)?).await,
            "updates" => self.answer_updates(read(verb, params)?),
            // For the window on this computer alone (`remote::role`).
            "remote" => reply(Box::pin(self.remote.call(method, params)).await?),
            "environments" => match verb {
                "add" | "update" | "remove" => reply(self.change_environments(method, params)?),
                _ => Box::pin(self.answer_environments(read(verb, params)?)).await,
            },
            _ => Box::pin(self.answer_alone(read(method, params)?)).await,
        }
    }

    /// Runs what reads or writes the disk off the threads that answer sockets.
    pub(super) async fn blocking<T: Send + 'static>(self: &Arc<Self>, work: impl FnOnce(&Arc<Engine>) -> Answer<T> + Send + 'static) -> Answer<T> {
        let engine = self.clone();
        tokio::task::spawn_blocking(move || work(&engine)).await.map_err(|error| format!("Umbratic could not read or write its data: {error}."))?
    }

    /// `blocking`, with the result written as JSON there too.
    async fn reading<T: Serialize>(self: &Arc<Self>, work: impl FnOnce(&Arc<Engine>) -> Answer<T> + Send + 'static) -> Reply {
        self.blocking(move |engine| reply(work(engine)?)).await
    }

    /// Unpacks the archived chats a request names before its rows are read.
    async fn unpack_named(self: &Arc<Self>, method: &str, params: &Value) -> Answer<()> {
        if LEAVES_PACKED.contains(&method) {
            return Ok(());
        }
        let named = [&params["channelId"], &params["id"]].into_iter().chain(params["ids"].as_array().into_iter().flatten());
        let named: Vec<String> = named.filter_map(Value::as_str).map(str::to_owned).collect();
        let packed: Vec<String> = named.iter().filter(|id| self.store.is_packed(id)).cloned().collect();
        if !packed.is_empty() {
            self.blocking(move |engine| packed.iter().try_for_each(|id| engine.store.unpack_channel(id).map(drop))).await?;
        }
        if SHOWS_CHAT.contains(&method) {
            for id in named {
                if self.store.channel(&id).is_ok_and(|chat| chat.archived) {
                    held(&self.archived_opened).insert(id, crate::store::now());
                }
            }
        }
        Ok(())
    }
}
