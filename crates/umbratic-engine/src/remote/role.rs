//! What a phone may do and hear (`docs/remote.md`, What a phone may do). Everything is refused unless it is listed
//! here: methods, the params of each, events, and the fields of a snapshot and of a CLI in it. Something the engine
//! gains later reaches a phone only once it is added here, and the tests below fail until it is decided on.

use std::sync::Arc;

use serde_json::{json, Map, Value};

use crate::engine::Engine;
use crate::remote::noise::MOST_FROM_COMPUTER;

/// The answer to anything a phone, or another computer paired as one, may not do.
pub const REFUSED: &str = "Not available from another device.";

/// The methods a phone may call, and the params each may carry. A param not named is dropped before the engine sees it.
const METHODS: &[(&str, &[&str])] = &[
    ("snapshot", &["fast"]),
    ("board", &[]),
    ("automations.list", &[]),
    ("automations.set", &["id", "title", "prompt", "schedule", "model", "paused"]),
    ("automations.remove", &["id"]),
    ("automations.run", &["id"]),
    ("skills.list", &[]),
    ("skills.get", &["name"]),
    ("projects.create", &["name", "folder"]),
    ("projects.update", &["id", "name", "notes"]),
    ("projects.remove", &["id"]),
    ("channels.open", &["id", "includeLast", "afterSeq", "limit"]),
    ("channels.earlier", &["id", "beforeSeq", "limit"]),
    ("channels.read", &["id"]),
    ("channels.create", &["projectId"]),
    ("channels.rename", &["id", "name"]),
    ("channels.autoContinue", &["id", "on"]),
    ("channels.continue", &["id"]),
    ("channels.remove", &["id"]),
    // Where a chat's branch stands, for Commit and push, Create PR and Merge and push, which send a message.
    ("channels.git", &["id"]),
    ("team.set", &["channelId", "lead", "workers", "reviewer", "review", "access"]),
    ("providers.limits", &["provider"]),
    ("steps", &["channelId", "runId", "handle", "limit", "beforeId"]),
    ("steps.watch", &["targets"]),
    ("streams.watch", &["channelId", "delta"]),
    ("dms.create", &["projectId", "provider", "model", "effort", "fast"]),
    ("dms.setModel", &["id", "provider", "model", "effort", "fast"]),
    ("dms.setEffort", &["id", "effort", "fast"]),
    ("dms.archive", &["ids"]),
    ("dms.unarchive", &["ids"]),
    ("send", &["channelId", "body", "images", "threadId", "queue"]),
    ("send.now", &["channelId"]),
    ("send.cancel", &["channelId", "messageId"]),
    ("stop", &["channelId", "taskId"]),
    // A phone answers once; `always` is dropped so it never keeps a rule.
    ("channels.allow", &["channelId", "id", "allow", "answers"]),
    ("images.read", &["path", "maxPx"]),
    ("artifacts.list", &["projectId"]),
    ("artifacts.read", &["path"]),
    ("artifacts.preview", &["path", "dark"]),
    // Of an artifact only, whose chat does not matter.
    ("files.page", &["path", "page", "width"]),
    ("files.part", &["path", "offset"]),
    ("tasks.diff", &["channelId", "taskId"]),
    ("dictation.transcribe", &["audio"]),
    ("dictation.feed", &["id", "audio", "end"]),
    // Only what the phone's Settings shows of the computer and the effort last chosen for a model:
    // nothing that reaches files, CLIs or the network.
    ("settings.set", &["userName", "queueMessages", "suggestReplies", "keepAwake", "boardWorkers", "boardHours", "autoArchiveHours", "efforts", "dmModels"]),
];

/// The events a phone hears.
const EVENTS: &[&str] =
    &["snapshot", "settings", "channel", "message", "messageremoved", "activity", "context", "step", "task", "automations", "artifacts", "skills", "stream"];

/// The fields of a snapshot a phone is sent as they are, and those it is sent empty.
const SNAPSHOT_KEPT: &[&str] = &[
    "providers",
    "looked",
    "projects",
    "channels",
    "team",
    "current",
    "settings",
    "browser",
    "dictation",
    "recovered",
    "freshStart",
    "home",
    "data",
    "version",
];
const SNAPSHOT_EMPTIED: &[&str] = &["drafts", "draftImages"];
/// The fields of a CLI in a snapshot a phone is sent as they are, and those it is sent empty: its sign-in link and
/// code, and its account.
const PROVIDER_KEPT: &[&str] = &[
    "id",
    "name",
    "agent",
    "cli",
    "installed",
    "version",
    "newer",
    "signedIn",
    "freeOnly",
    "wasConnected",
    "models",
    "install",
    "signIn",
    "canSignIn",
    "canSignOut",
    "planLink",
    "busy",
    "needsCode",
    "error",
    "limits",
    "tellsLimits",
    "goal",
    "limitedUntil",
];
const PROVIDER_EMPTIED: &[&str] = &["link", "signInCode", "account"];

/// Methods reserved for a window on this computer itself (and a desktop reaching a server over SSH, which connects to
/// the engine's WebSocket door as `Role::Window` in `server.rs`): never allowed from another paired computer or phone.
const COMPUTER_BLOCKED_PREFIXES: &[&str] = &["remote.", "environments."];
const COMPUTER_BLOCKED: &[&str] = &["dictation.start", "dictation.stop", "dictation.devices", "feedback.send", "updates.report", "app.reset"];
/// Events that stay on the host computer alone.
const COMPUTER_BLOCKED_EVENTS: &[&str] = &["remote", "environments", "serverprompt", "dictation", "updateasked"];

/// Whether a phone hears events named `name`.
pub fn phone_allows_event(name: &str) -> bool {
    EVENTS.contains(&name)
}

/// Whether a paired desktop computer hears events named `name`.
pub fn computer_allows_event(name: &str) -> bool {
    !COMPUTER_BLOCKED_EVENTS.contains(&name)
}

/// Whether a phone may call `method` at all.
pub fn allowed(method: &str) -> bool {
    METHODS.iter().any(|(name, _)| *name == method)
}

/// Whether another paired desktop computer (`Role::Computer`) may call `method`: full desktop management
/// (CLIs/install/sign-in, channels, folders, team, settings, git, local models), keeping only pairing/remote/mic
/// controls local to the host computer.
pub fn computer_allowed(method: &str) -> bool {
    !method.is_empty() && !COMPUTER_BLOCKED_PREFIXES.iter().any(|prefix| method.starts_with(prefix)) && !COMPUTER_BLOCKED.contains(&method)
}

/// Params a paired desktop computer's request is run with: opening a channel never changes the active chat on the host's
/// own window.
pub fn computer_narrow(method: &str, params: &Value) -> Value {
    if method == "channels.open" {
        if let Some(mut map) = params.as_object().cloned() {
            map.insert("setCurrent".to_owned(), Value::Bool(false));
            return Value::Object(map);
        }
    }
    params.clone()
}

/// An answer as a paired desktop computer is sent it: bounded by `MOST_FROM_COMPUTER` without redacting CLI sign-in
/// details that a desktop peer needs to connect or manage runners remotely.
pub fn computer_answer(wire: String) -> String {
    if wire.len() <= MOST_FROM_COMPUTER {
        return wire;
    }
    let id = serde_json::from_str::<Value>(&wire).map(|answer| answer["id"].clone()).unwrap_or(Value::Null);
    json!({"id": id, "ok": false, "error": "That answer is too long to send to another device."}).to_string()
}

/// A refusal as the answer to a request.
pub fn refusal(id: &Value) -> String {
    json!({"id": id, "ok": false, "error": REFUSED}).to_string()
}

/// The params a phone's request is run with: only those listed for its method, and narrowed as the page says.
/// An error is the answer to give instead of running it.
pub async fn narrow(engine: &Arc<Engine>, method: &str, params: &Value) -> Result<Value, String> {
    let Some((_, names)) = METHODS.iter().find(|(name, _)| *name == method) else { return Err(REFUSED.to_owned()) };
    let mut kept = Map::new();
    for name in *names {
        if let Some(value) = params.get(*name).filter(|value| !value.is_null()) {
            kept.insert((*name).to_owned(), value.clone());
        }
    }
    match method {
        // Never made the chat open on the computer.
        "channels.open" => {
            kept.insert("setCurrent".to_owned(), Value::Bool(false));
        }
        // Only a folder that a project or chat already has.
        "projects.create" => {
            if let Some(folder) = kept.get("folder") {
                let folder = folder.as_str().ok_or(REFUSED)?;
                let snapshot = engine.call("snapshot", &json!({"fast": true})).await?;
                let in_projects =
                    snapshot["projects"].as_array().is_some_and(|projects| projects.iter().any(|project| project["folder"].as_str() == Some(folder)));
                let in_channels =
                    snapshot["channels"].as_array().is_some_and(|channels| channels.iter().any(|channel| channel["folder"].as_str() == Some(folder)));
                if !in_projects && !in_channels {
                    return Err(REFUSED.to_owned());
                }
            }
        }
        // A null model is the chat's team, not a param left out.
        "automations.set" if params.get("model").is_some_and(Value::is_null) => {
            kept.insert("model".to_owned(), Value::Null);
        }
        // No file of the computer's but one kept as an artifact.
        "files.page" | "files.part" => {
            if !kept.get("path").and_then(Value::as_str).is_some_and(|path| engine.holds_artifact(path)) {
                return Err(REFUSED.to_owned());
            }
            kept.insert("channelId".to_owned(), json!(""));
        }
        // Nothing but the settings listed: a change of none of them is no change.
        "settings.set" => {
            if kept.is_empty() {
                return Err(REFUSED.to_owned());
            }
        }
        // Images only as `data:` URLs: a path would have the engine read a file of the computer's.
        "send" => {
            if let Some(images) = kept.get_mut("images") {
                let images = images.as_array_mut().ok_or(REFUSED)?;
                for image in images.iter_mut() {
                    let uri = image["uri"].as_str().ok_or(REFUSED)?;
                    if !uri.trim_start().starts_with("data:") {
                        return Err(REFUSED.to_owned());
                    }
                    let mut only = Map::new();
                    only.insert("uri".to_owned(), Value::String(uri.to_owned()));
                    if let Some(media) = image.get("mediaType").filter(|media| media.is_string()) {
                        only.insert("mediaType".to_owned(), media.clone());
                    }
                    *image = Value::Object(only);
                }
            }
        }
        _ => {}
    }
    Ok(Value::Object(kept))
}

/// An answer as a phone is sent it: a snapshot redacted, and one longer than the computer may send replaced with
/// an error.
pub fn answer(method: &str, wire: String) -> String {
    let wire = if method == "snapshot" {
        match serde_json::from_str::<Value>(&wire) {
            Ok(mut answer) => {
                if answer["ok"] == true {
                    answer["result"] = redact_snapshot(&answer["result"]);
                }
                answer.to_string()
            }
            Err(_) => return json!({"id": null, "ok": false, "error": "That answer could not be read."}).to_string(),
        }
    } else {
        wire
    };
    if wire.len() <= MOST_FROM_COMPUTER {
        return wire;
    }
    let id = serde_json::from_str::<Value>(&wire).map(|answer| answer["id"].clone()).unwrap_or(Value::Null);
    json!({"id": id, "ok": false, "error": "That answer is too long to send to a phone."}).to_string()
}

/// The name of the event a line carries, as the engine writes it: `{"event":"<name>",…`.
fn event_name(line: &str) -> Option<&str> {
    line.strip_prefix("{\"event\":\"")?.split('"').next()
}

/// An event as a phone hears it, with the subject that pacing keeps only the newest of; `None` for one it does not hear.
pub fn event(line: &str) -> Option<(String, Option<String>)> {
    let name = event_name(line)?;
    if !EVENTS.contains(&name) {
        return None;
    }
    if !matches!(name, "snapshot" | "stream" | "activity" | "channel" | "context") {
        return Some((line.to_owned(), None));
    }
    let mut parsed: Value = serde_json::from_str(line).ok()?;
    let data = &parsed["data"];
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let subject = match name {
        "snapshot" => "snapshot".to_owned(),
        "stream" | "activity" => format!("{name}\n{}\n{}", text(&data["channelId"]), text(&data["handle"])),
        "channel" => format!("channel\n{}", text(&data["id"])),
        _ => format!("context\n{}", text(&data["channelId"])),
    };
    if name == "snapshot" {
        parsed["data"] = redact_snapshot(&parsed["data"]);
        return Some((parsed.to_string(), Some(subject)));
    }
    Some((line.to_owned(), Some(subject)))
}

/// A snapshot with only the fields decided on: a CLI's sign-in link, code and account, and unsent drafts, are
/// emptied, and a field no one has decided on is left out.
pub fn redact_snapshot(snapshot: &Value) -> Value {
    let mut out = Map::new();
    for name in SNAPSHOT_KEPT {
        if let Some(value) = snapshot.get(*name) {
            out.insert((*name).to_owned(), value.clone());
        }
    }
    for name in SNAPSHOT_EMPTIED {
        out.insert((*name).to_owned(), if *name == "drafts" { json!({}) } else { json!([]) });
    }
    if let Some(providers) = snapshot["providers"].as_array() {
        let providers = providers
            .iter()
            .map(|provider| {
                let mut kept = Map::new();
                for name in PROVIDER_KEPT {
                    if let Some(value) = provider.get(*name) {
                        kept.insert((*name).to_owned(), value.clone());
                    }
                }
                for name in PROVIDER_EMPTIED {
                    kept.insert((*name).to_owned(), Value::Null);
                }
                Value::Object(kept)
            })
            .collect();
        out.insert("providers".to_owned(), Value::Array(providers));
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::*;
    use std::collections::{BTreeMap, BTreeSet};

    fn provider() -> Provider {
        // Every field is named: a field added to `Provider` stops this from compiling until it is decided on below.
        Provider {
            id: ProviderId::Claude,
            name: "Claude Code".into(),
            agent: "Claude".into(),
            cli: "claude".into(),
            installed: true,
            version: Some("1".into()),
            newer: None,
            connection: ProviderConnection { signed_in: false, free_only: false, was_connected: true },
            models: Vec::new(),
            install: "install".into(),
            sign_in: "claude".into(),
            capabilities: ProviderCapabilities { can_sign_in: true, can_sign_out: true, tells_limits: true },
            account: Some(Account { name: Some("ada@example.com".into()), plan: Some("Max".into()) }),
            plan_link: None,
            busy: Some(Busy::SigningIn),
            link: Some("https://claude.ai/oauth?code=secret".into()),
            needs_code: true,
            sign_in_code: Some("ABCD-EFGH".into()),
            error: None,
            limits: Vec::new(),
            goal: None,
            limited_until: None,
        }
    }

    fn snapshot() -> Snapshot {
        Snapshot {
            providers: vec![provider()],
            looked: true,
            projects: Vec::new(),
            channels: Vec::new(),
            team: Team { agents: Vec::new(), access: Access::Auto },
            current: None,
            settings: Settings::default(),
            browser: BrowserState { current: Browser::Chromium, installed: Vec::new(), downloaded: false, download: Download::default(), megabytes: 0 },
            dictation: true,
            drafts: BTreeMap::from([("c1".to_owned(), "my unsent password idea".to_owned())]),
            draft_images: vec!["c1".to_owned()],
            startup: Startup { recovered: false, fresh_start: false },
            home: "/Users/ada".into(),
            data: "/Users/ada/data".into(),
            version: "0.3.0".into(),
        }
    }

    fn keys(value: &Value) -> BTreeSet<String> {
        value.as_object().unwrap().keys().cloned().collect()
    }

    fn decided(kept: &[&str], emptied: &[&str]) -> BTreeSet<String> {
        kept.iter().chain(emptied).map(|name| (*name).to_owned()).collect()
    }

    /// Every field of a snapshot and of a CLI is decided on: a new one fails here until it is listed as kept or
    /// emptied for phones.
    #[test]
    fn every_field_is_decided_on() {
        let whole = serde_json::to_value(snapshot()).unwrap();
        assert_eq!(keys(&whole), decided(SNAPSHOT_KEPT, SNAPSHOT_EMPTIED));
        assert_eq!(keys(&whole["providers"][0]), decided(PROVIDER_KEPT, PROVIDER_EMPTIED));
    }

    #[test]
    fn a_phone_is_sent_no_sign_in_account_or_draft() {
        let whole = serde_json::to_value(snapshot()).unwrap();
        let redacted = redact_snapshot(&whole);
        let text = redacted.to_string();
        for secret in ["oauth?code=secret", "ABCD-EFGH", "ada@example.com", "unsent password"] {
            assert!(!text.contains(secret), "{secret}");
        }
        assert_eq!(redacted["drafts"], json!({}));
        assert_eq!(redacted["draftImages"], json!([]));
        assert_eq!(redacted["dictation"], json!(true));
        assert_eq!(redacted["providers"][0]["busy"], "signingIn");
        assert_eq!(keys(&redacted), keys(&whole));
        // A field nobody decided on is left out.
        let mut more = whole.clone();
        more["newThing"] = json!("x");
        more["providers"][0]["token"] = json!("y");
        let redacted = redact_snapshot(&more);
        assert!(redacted.get("newThing").is_none() && redacted["providers"][0].get("token").is_none());

        let sent = format!(r#"{{"event":"snapshot","data":{whole}}}"#);
        let (line, subject) = event(&sent).unwrap();
        assert!(!line.contains("ABCD-EFGH") && !line.contains("unsent password"));
        assert_eq!(subject.as_deref(), Some("snapshot"));
        let answer = answer("snapshot", json!({"id": 3, "ok": true, "result": serde_json::to_value(snapshot()).unwrap()}).to_string());
        assert!(!answer.contains("ABCD-EFGH") && answer.contains("\"id\":3"));
    }

    #[test]
    fn a_phone_hears_only_its_events() {
        // As the engine writes them: the event's name first.
        let line = |name: &str, data: Value| format!(r#"{{"event":"{name}","data":{data}}}"#);
        for name in ["extensions", "local", "dictation", "browsers", "browserframe", "computers", "computerframe", "shell", "remote", "somethingNew"] {
            assert!(event(&line(name, json!({}))).is_none(), "{name}");
        }
        assert!(event(&line("settings", json!({"userName": "Ada"}))).is_some());
        assert!(event(&line("skills", json!([{"name": "triage-bug", "description": "Triage a bug"}]))).is_some());
        let message = line("message", json!({"id": "m"}));
        assert_eq!(event(&message), Some((message.clone(), None)));
        assert!(event(&line("cleared", json!({"channelId": "c"}))).is_none());
        let stream = event(&line("stream", json!({"channelId": "c", "handle": "lead", "text": "hi"}))).unwrap();
        assert_eq!(stream.1.as_deref(), Some("stream\nc\nlead"));
        assert_eq!(event(&line("context", json!({"channelId": "c"}))).unwrap().1.as_deref(), Some("context\nc"));
        assert_eq!(event(&line("channel", json!({"id": "c"}))).unwrap().1.as_deref(), Some("channel\nc"));
        assert!(event("not json").is_none());
    }

    #[test]
    fn what_is_held_back_is_refused() {
        for method in [
            "providers.signIn",
            "providers.install",
            "browse",
            "files.read",
            "artifacts.remove",
            "tasks.apply",
            "tasks.push",
            "channels.clear",
            "local.download",
            "dictation.start",
            "remote.get",
            "remote.set",
            "remote.tailscale",
            "remote.relay",
            "remote.forget",
            "remote.pair",
            "remote.revoke",
            "browser.watch",
            "computer.watch",
            "shell.run",
            "shell.write",
            "shell.stop",
            "channels.setFolder",
            "skills.read",
            "skills.save",
            "skills.remove",
        ] {
            assert!(!allowed(method), "{method}");
        }
        assert!(
            allowed("team.set")
                && allowed("providers.limits")
                && allowed("projects.create")
                && allowed("projects.update")
                && allowed("projects.remove")
                && allowed("channels.create")
                && allowed("channels.rename")
                && allowed("channels.remove")
                && allowed("dms.create")
                && allowed("dms.setModel")
                && allowed("dms.archive")
                && allowed("dms.unarchive")
        );
        assert!(!allowed("projects.reorder") && !allowed("dms.open") && !allowed("dms.newSession") && !allowed("dms.past"));
        assert!(
            allowed("dms.setEffort")
                && allowed("send")
                && allowed("channels.allow")
                && allowed("steps.watch")
                && allowed("streams.watch")
                && allowed("channels.git")
                && allowed("skills.list")
                && allowed("skills.get")
                && allowed("automations.set")
                && allowed("automations.remove")
                && allowed("automations.run")
        );
        // A phone dictates with the computer's model, sending what its own microphone heard, never opening the computer's.
        assert!(allowed("dictation.feed") && allowed("dictation.transcribe") && !allowed("dictation.devices"));
        assert_eq!(serde_json::from_str::<Value>(&refusal(&json!(4))).unwrap(), json!({"id": 4, "ok": false, "error": "Not available from another device."}));
        let long = format!(r#"{{"id":9,"ok":true,"result":"{}"}}"#, "x".repeat(MOST_FROM_COMPUTER));
        assert_eq!(
            serde_json::from_str::<Value>(&answer("tasks.diff", long)).unwrap(),
            json!({"id": 9, "ok": false, "error": "That answer is too long to send to a phone."})
        );
    }

    /// A phone looks at artifacts, and reaches no other file through them.
    #[tokio::test]
    async fn a_phone_reads_artifacts_and_no_other_file() {
        let data = tempfile::tempdir().unwrap();
        let engine = Engine::start(data.path(), false).unwrap();
        let file = |path: &str| {
            let path = data.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "x").unwrap();
            path.display().to_string()
        };
        let (kept, other) = (file("artifacts/p/a/Film.mp4"), file("images/c/film.mp4"));
        let asked = |path: &str| json!({"channelId": "c", "path": path, "offset": 0});
        assert_eq!(narrow(&engine, "files.part", &asked(&kept)).await, Ok(json!({"channelId": "", "path": kept, "offset": 0})));
        for method in ["files.part", "files.page"] {
            assert_eq!(narrow(&engine, method, &asked(&other)).await, Err(REFUSED.to_owned()));
        }
        assert!(allowed("artifacts.list") && allowed("artifacts.read") && allowed("artifacts.preview"));
        assert!(engine.call("artifacts.read", &json!({"path": other})).await.is_err());
    }

    /// A phone answers what an agent's CLI asks, its questions too, with what the person chose — never Always.
    #[tokio::test]
    async fn a_phone_answers_questions() {
        let data = tempfile::tempdir().unwrap();
        let engine = Engine::start(data.path(), false).unwrap();
        let params = json!({"channelId": "c", "id": "q-1", "allow": true, "always": true, "answers": {"Which one?": "B"}, "other": 1});
        assert_eq!(narrow(&engine, "channels.allow", &params).await, Ok(json!({"channelId": "c", "id": "q-1", "allow": true, "answers": {"Which one?": "B"}})));
        assert!(!allowed("approvals.list") && !allowed("approvals.remove"));
        assert_eq!(narrow(&engine, "approvals.list", &json!({})).await, Err(REFUSED.to_owned()));
        assert_eq!(narrow(&engine, "approvals.remove", &json!({"id": "a1"})).await, Err(REFUSED.to_owned()));
        assert!(event(r#"{"event":"approvals","data":null}"#).is_none());
        assert!(computer_allowed("approvals.list") && computer_allowed("approvals.remove"));
        assert!(computer_allows_event("approvals"));
    }

    /// The other computers this one reaches are its own interface's: a device never lists, changes or hears of them.
    #[tokio::test]
    async fn other_computers_are_kept_from_a_device() {
        for method in
            ["environments.list", "environments.add", "environments.update", "environments.remove", "environments.resolve", "environments.serverUpdate"]
        {
            assert!(!allowed(method), "{method}");
            assert!(!computer_allowed(method), "{method}");
        }
        let data = tempfile::tempdir().unwrap();
        let engine = Engine::start(data.path(), false).unwrap();
        assert_eq!(narrow(&engine, "environments.list", &json!({})).await, Err(REFUSED.to_owned()));
        let line = format!(r#"{{"event":"environments","data":{}}}"#, json!([{"id": "a", "name": "Mini PC", "pairing": {"deviceKey": "secret"}}]));
        assert!(event(&line).is_none());
        assert!(!computer_allows_event("environments"));
        assert!(!SNAPSHOT_KEPT.contains(&"environments") && !SNAPSHOT_EMPTIED.contains(&"environments"));
    }

    /// A paired desktop computer manages CLIs, channels, team, settings, git and local models, while pairing and mic
    /// controls stay local to the host.
    #[test]
    fn a_paired_computer_manages_runners_and_channels_but_not_pairing() {
        for ok in [
            "providers.install",
            "providers.signIn",
            "providers.submitCode",
            "channels.create",
            "team.set",
            "settings.set",
            "browse",
            "files.read",
            "files.page",
            "tasks.apply",
            "local.download",
            "dictation.feed",
            "updates.get",
            "updates.ask",
            "shell.run",
            "shell.write",
            "shell.stop",
            "skills.list",
            "skills.get",
            "skills.save",
            "skills.remove",
        ] {
            assert!(computer_allowed(ok), "{ok}");
        }
        for denied in [
            "remote.get",
            "remote.set",
            "remote.tailscale",
            "remote.relay",
            "remote.forget",
            "remote.pair",
            "remote.revoke",
            "environments.list",
            "environments.add",
            "dictation.start",
            "dictation.stop",
            "feedback.send",
            "updates.report",
        ] {
            assert!(!computer_allowed(denied), "{denied}");
        }
        assert_eq!(computer_narrow("channels.open", &json!({"id": "c", "setCurrent": true})), json!({"id": "c", "setCurrent": false}));
        assert!(!computer_allows_event("remote"));
        assert!(!computer_allows_event("dictation"));
        assert!(computer_allows_event("local"));
        assert!(!computer_allows_event("updateasked"));
        assert!(computer_allows_event("updatestate"));
    }

    #[tokio::test]
    async fn params_are_narrowed() {
        let data = tempfile::tempdir().unwrap();
        let engine = Engine::start(data.path(), false).unwrap();
        let opened = narrow(&engine, "channels.open", &json!({"id": "c", "setCurrent": true, "limit": 5, "other": 1})).await.unwrap();
        assert_eq!(opened, json!({"id": "c", "limit": 5, "setCurrent": false}));
        // A folder no project or chat has, and an image by its path, are refused.
        assert_eq!(narrow(&engine, "projects.create", &json!({"name": "bad", "folder": "/etc"})).await, Err(REFUSED.to_owned()));
        assert!(narrow(&engine, "projects.create", &json!({"name": "scratch", "folder": null})).await.is_ok());
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path().display().to_string();
        engine.call("projects.create", &json!({"name": "web", "folder": folder})).await.unwrap();
        assert!(narrow(&engine, "projects.create", &json!({"name": "web2", "folder": folder})).await.is_ok());
        // projects.update from a phone only allows id and name.
        assert_eq!(
            narrow(&engine, "projects.update", &json!({"id": "p1", "name": "Renamed", "folder": "/etc", "picture": "/etc/passwd"})).await,
            Ok(json!({"id": "p1", "name": "Renamed"}))
        );
        // An automation handed back to the team says so with null; one only paused says nothing of its model.
        assert_eq!(narrow(&engine, "automations.set", &json!({"id": "a", "model": null, "channelId": "c"})).await, Ok(json!({"id": "a", "model": null})));
        assert_eq!(narrow(&engine, "automations.set", &json!({"id": "a", "paused": true})).await, Ok(json!({"id": "a", "paused": true})));
        let path = json!({"channelId": "c", "body": "hi", "images": [{"uri": "/Users/ada/.ssh/id_ed25519"}]});
        assert_eq!(narrow(&engine, "send", &path).await, Err(REFUSED.to_owned()));
        let file = json!({"channelId": "c", "body": "hi", "images": [{"uri": "file:///etc/passwd"}]});
        assert_eq!(narrow(&engine, "send", &file).await, Err(REFUSED.to_owned()));
        let data_url = json!({"channelId": "c", "body": "hi", "images": [{"uri": "data:image/png;base64,AA==", "path": "/x"}]});
        assert_eq!(narrow(&engine, "send", &data_url).await.unwrap()["images"], json!([{"uri": "data:image/png;base64,AA=="}]));
        assert_eq!(narrow(&engine, "settings.set", &json!({})).await, Err(REFUSED.to_owned()));
        // Only the settings the phone shows: browser access, local models' internet and the like are dropped.
        let asked = json!({"userName": "Ada", "keepAwake": "working", "efforts": {"claude/opus": "high"}, "browser": {"claude": true}, "localInternet": true, "copyIgnored": ["id_rsa"]});
        assert_eq!(narrow(&engine, "settings.set", &asked).await, Ok(json!({"userName": "Ada", "keepAwake": "working", "efforts": {"claude/opus": "high"}})));
        assert_eq!(narrow(&engine, "settings.set", &json!({"localInternet": true})).await, Err(REFUSED.to_owned()));
        assert_eq!(
            narrow(&engine, "images.read", &json!({"path": "/tmp/a.png", "maxPx": 1280, "extra": 1})).await,
            Ok(json!({"path": "/tmp/a.png", "maxPx": 1280}))
        );
    }
}
