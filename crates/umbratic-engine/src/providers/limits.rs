//! Typed serde parsers and probes for CLI models, accounts, usage limits, and OpenCode discovery.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::de::{DeserializeOwned, IgnoredAny};
use serde::{Deserialize, Deserializer};
use serde_json::{json, Value};

fn null_default<'de, D: Deserializer<'de>, T: Default + DeserializeOwned>(d: D) -> Result<T, D::Error> {
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

use super::cli::{cli, is_auth_error, plain, seconds_of, strip_ansi, version_in};
use super::run::{converse, replied, Paths, QUICK};
use crate::model::{Account, Limit, Model, ProviderId, DEFAULT};

/// Whether the OpenCode installed is OpenCode 1 (`opencode-ai`), which takes some things differently from OpenCode 2
/// (`@opencode/cli`), the one its installer now puts in place. As it last said its version; OpenCode 2 until then.
pub(crate) static OPENCODE_V1: AtomicBool = AtomicBool::new(false);

/// Whether `opencode --version` says OpenCode 1: OpenCode 2 prints "opencode v2.5.1", OpenCode 1 the bare "1.19.6".
pub(crate) fn opencode_v1_said(text: &str) -> bool {
    let clean = strip_ansi(text);
    let line = clean.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    version_in(line).and_then(|v| v.split('.').next()?.parse::<u64>().ok()).is_some_and(|major| major < 2)
}

/// Asks OpenCode which one it is, and keeps the answer for its turns.
async fn opencode_version(paths: &Paths, program: &Path) -> bool {
    if let Some((_, text)) = paths.output(program, &["--version"], QUICK).await {
        OPENCODE_V1.store(opencode_v1_said(&text), Ordering::Relaxed);
    }
    OPENCODE_V1.load(Ordering::Relaxed)
}

// ---------------------------------------------------------------------------
// Models
// ---------------------------------------------------------------------------

// It prints who it is signed in as before it asks for its models, so what it printed counts even when the
// asking failed. Retry once if the first call timed out (for example right after waking from sleep). That
// list has the models' ids alone: their names and the efforts each takes it tells a program that embeds it.
async fn grok_models_probe(paths: &Paths, program: &Path) -> Option<Vec<Model>> {
    let req = [json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": 1, "clientCapabilities": {}}})];
    let (output, replies) = tokio::join!(paths.output(program, &["models"], QUICK), converse(paths, program, &["agent", "--no-leader", "stdio"], &req));
    let output = match output {
        Some(out) => Some(out),
        None => paths.output(program, &["models"], QUICK).await,
    };
    let mut listed = grok_models(&output?.1)?;
    if let Some(said) = replied(&replies, 0) {
        grok_told(&mut listed, said);
    }
    Some(listed)
}

pub(crate) async fn models(id: ProviderId, paths: &Paths, program: &Path) -> Option<Vec<Model>> {
    match id {
        // Claude Code has no command that lists its models: it says them to a program that embeds it, in its answer
        // to the first thing such a program asks. A session that is sent no message, so no turn starts.
        ProviderId::Claude => {
            let args =
                ["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--no-session-persistence", "--strict-mcp-config"];
            let req = [json!({"type": "control_request", "request_id": "models", "request": {"subtype": "initialize"}})];
            replied(&converse(paths, program, &args, &req).await, 0).and_then(claude_models)
        }
        ProviderId::Codex => {
            let mut catalog = paths.output(program, &["debug", "models"], QUICK).await;
            if !catalog.as_ref().is_some_and(|(ok, _)| *ok) {
                catalog = paths.output(program, &["debug", "models", "--bundled"], QUICK).await;
            }
            codex_models(&serde_json::from_str(&catalog?.1).ok()?)
        }
        ProviderId::Antigravity => {
            let (ok, text) = paths.output(program, &["models"], QUICK).await?;
            let listed = agy_models(&text);
            (ok && !listed.is_empty()).then_some(listed)
        }
        ProviderId::Grok => grok_models_probe(paths, program).await,
        ProviderId::OpenCode => {
            let v1 = opencode_version(paths, program).await;
            opencode_models_v1(paths, program, v1).await.map(|(m, _)| m)
        }
    }
}

#[derive(Deserialize)]
struct ClaudeModelsReply {
    models: Vec<ClaudeModelEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeModelEntry {
    #[serde(default)]
    value: Option<String>,
    #[serde(default)]
    resolved_model: Option<String>,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default, deserialize_with = "null_default")]
    supported_effort_levels: Vec<String>,
    #[serde(default, deserialize_with = "null_default")]
    supports_fast_mode: bool,
}

/// The models in Claude Code's answer to `initialize`, which are those its own model picker offers the account:
/// each by the value the CLI takes for it, with the name and the efforts the CLI gives it. Its entry for "whatever
/// the default is" gives way to the model it stands for, which goes first, as the other CLIs list theirs.
pub(crate) fn claude_models(said: &Value) -> Option<Vec<Model>> {
    let reply: ClaudeModelsReply = serde_json::from_value(said.clone()).ok()?;
    let entries: Vec<&ClaudeModelEntry> = reply.models.iter().filter(|e| e.value.as_deref().is_some_and(|v| !v.is_empty())).collect();
    let to_model = |e: &ClaudeModelEntry| {
        let id = e.value.as_deref().unwrap_or_default();
        let name = e.display_name.as_deref().filter(|s| !s.is_empty()).unwrap_or(id);
        // "Opus 5.5 · Best for everyday, complex tasks": what it says of a model opens with the model's whole name.
        let whole = e.description.as_deref().and_then(|d| d.split_once(" · ")).map(|(w, _)| w.trim());
        Model {
            id: id.to_owned(),
            label: whole.filter(|w| w.starts_with(name)).unwrap_or(name).to_owned(),
            efforts: e.supported_effort_levels.iter().filter(|ef| plain(ef)).cloned().collect(),
            context_window: None,
            fast: e.supports_fast_mode,
            default: false,
            local: false,
        }
    };
    let default = entries.iter().position(|e| e.value.as_deref() == Some(DEFAULT));
    let stands_for = default.and_then(|i| entries[i].resolved_model.as_deref());
    let same = entries.iter().position(|e| e.value.as_deref() != Some(DEFAULT) && stands_for.is_some() && e.resolved_model.as_deref() == stands_for);
    // Listed under no name of its own, the default stays as the entry that names it.
    let first = same.or(default);
    let rest = entries.iter().enumerate().filter(|(i, e)| Some(*i) != first && (same.is_none() || e.value.as_deref() != Some(DEFAULT)));
    // The entry for the default says which model it is: that one is marked so.
    let models: Vec<Model> =
        first.map(|i| Model { default: default.is_some(), ..to_model(entries[i]) }).into_iter().chain(rest.map(|(_, e)| to_model(e))).collect();
    (!models.is_empty()).then_some(models)
}

#[derive(Deserialize)]
struct CodexCatalog {
    models: Vec<CodexModelEntry>,
}

#[derive(Deserialize)]
struct CodexModelEntry {
    slug: Option<String>,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    visibility: Option<String>,
    #[serde(default)]
    context_window: Option<u64>,
    #[serde(default, deserialize_with = "null_default")]
    supported_reasoning_levels: Vec<CodexEffort>,
    #[serde(default, deserialize_with = "null_default")]
    service_tiers: Vec<CodexTier>,
    #[serde(default, deserialize_with = "null_default")]
    additional_speed_tiers: Vec<String>,
}

#[derive(Deserialize)]
struct CodexEffort {
    #[serde(default)]
    effort: Option<String>,
}

#[derive(Deserialize)]
struct CodexTier {
    #[serde(default)]
    id: Option<String>,
}

/// The models in `codex debug models`, as its own model picker lists them. A model with a fast mode has a
/// `priority` service tier, or, as earlier versions say it, a `fast` speed tier.
pub(crate) fn codex_models(catalog: &Value) -> Option<Vec<Model>> {
    let parsed: CodexCatalog = serde_json::from_value(catalog.clone()).ok()?;
    let models = parsed
        .models
        .into_iter()
        .filter(|e| e.visibility.as_deref().is_none_or(|v| v == "list"))
        .filter_map(|e| {
            let slug = e.slug?;
            let fast = e.service_tiers.iter().any(|t| t.id.as_deref() == Some("priority")) || e.additional_speed_tiers.iter().any(|t| t == "fast");
            Some(Model {
                label: e.display_name.unwrap_or_else(|| slug.clone()),
                id: slug,
                efforts: e.supported_reasoning_levels.into_iter().filter_map(|l| l.effort).filter(|ef| plain(ef)).collect(),
                context_window: e.context_window.filter(|&n| n > 0),
                fast,
                default: false,
                local: false,
            })
        })
        .collect();
    Some(models)
}

/// What `grok models` prints: a line on how it is signed in, then its models, each after a `-`, or after a `*` for
/// its default, which comes first here. None when it is not signed in. It does not say what a model is called or
/// which efforts it takes: `grok_told` has those.
pub(crate) fn grok_models(text: &str) -> Option<Vec<Model>> {
    let clean = strip_ansi(text);
    let lines: Vec<&str> = clean.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if lines.is_empty() || lines.iter().any(|l| is_auth_error(l)) {
        return None;
    }
    let confirmed_auth = lines.iter().any(|l| {
        let lower = l.to_ascii_lowercase();
        lower.starts_with("you are logged in") || lower.starts_with("you are using ")
    });
    let named = |line: &str, mark: &str| line.strip_prefix(mark)?.split_whitespace().next().map(str::to_owned);
    let mut listed: Vec<(bool, String)> =
        lines.iter().skip(1).filter_map(|l| named(l, "* ").map(|id| (false, id)).or_else(|| named(l, "- ").map(|id| (true, id)))).collect();
    if !confirmed_auth && listed.is_empty() {
        return None;
    }
    listed.sort_by_key(|(after, _)| *after);
    Some(
        listed
            .into_iter()
            .map(|(after, id)| Model { label: id.clone(), id, efforts: Vec::new(), context_window: None, fast: false, default: !after, local: false })
            .collect(),
    )
}

#[derive(Deserialize)]
struct GrokInitMeta {
    #[serde(rename = "_meta")]
    meta: Option<GrokModelStateWrap>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GrokModelStateWrap {
    model_state: Option<GrokModelState>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GrokModelState {
    #[serde(default, deserialize_with = "null_default")]
    available_models: Vec<GrokAvailableModel>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GrokAvailableModel {
    model_id: Option<String>,
    name: Option<String>,
    #[serde(rename = "_meta")]
    meta: Option<GrokEffortMeta>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GrokEffortMeta {
    #[serde(default, deserialize_with = "null_default")]
    reasoning_efforts: Vec<GrokEffortItem>,
}

#[derive(Deserialize)]
struct GrokEffortItem {
    value: Option<String>,
}

/// What Grok Build tells of its models in its answer to the first request of a program that embeds it: the name of
/// each and the efforts it takes, as its own model picker has them. It lists the efforts strongest first; they are
/// kept weakest first, as the other CLIs list theirs.
pub(crate) fn grok_told(listed: &mut [Model], said: &Value) {
    let Ok(parsed) = serde_json::from_value::<GrokInitMeta>(said.clone()) else { return };
    let Some(told) = parsed.meta.and_then(|m| m.model_state).map(|s| s.available_models) else { return };
    for model in listed {
        let Some(entry) = told.iter().find(|e| e.model_id.as_deref() == Some(model.id.as_str())) else { continue };
        if let Some(name) = entry.name.as_deref().filter(|n| !n.is_empty()) {
            model.label = name.to_owned();
        }
        if let Some(meta) = &entry.meta {
            model.efforts = meta.reasoning_efforts.iter().rev().filter_map(|e| e.value.as_deref()).filter(|ef| plain(ef)).map(str::to_owned).collect();
        }
    }
}

/// Parses `agy models` into base models with separate reasoning efforts. Slugs like `gemini-4-neon-high`
/// ("Gemini 4 Neon (High)") collapse into one model (`gemini-4-neon`, "Gemini 4 Neon") whose efforts are
/// passed via `--effort`, matching Claude, Codex and Grok Build.
pub(crate) fn agy_models(text: &str) -> Vec<Model> {
    const ORDER: [(&str, &str); 5] = [("low", "Low"), ("medium", "Medium"), ("high", "High"), ("xhigh", "XHigh"), ("max", "Max")];
    let mut models: Vec<Model> = Vec::new();
    for line in text.lines() {
        let Some((slug, raw_label)) = line.trim().split_once(char::is_whitespace) else { continue };
        if !slug.contains('-') || !slug.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '.')) {
            continue;
        }
        let label = raw_label.trim();
        let split =
            ORDER.iter().find_map(|(effort, tag)| Some((slug.strip_suffix(&format!("-{effort}"))?, label.strip_suffix(&format!(" ({tag})"))?, *effort)));
        if let Some((base_id, base_label, effort)) = split {
            if let Some(existing) = models.iter_mut().find(|m| m.id == base_id) {
                if !existing.efforts.iter().any(|item| item == effort) {
                    existing.efforts.push(effort.to_owned());
                }
            } else {
                models.push(Model {
                    id: base_id.to_owned(),
                    label: base_label.to_owned(),
                    efforts: vec![effort.to_owned()],
                    context_window: None,
                    fast: false,
                    default: false,
                    local: false,
                });
            }
        } else {
            models.push(Model {
                id: slug.to_owned(),
                label: label.to_owned(),
                efforts: Vec::new(),
                context_window: None,
                fast: false,
                default: false,
                local: false,
            });
        }
    }
    for model in &mut models {
        model.efforts.sort_by_key(|ef| ORDER.iter().position(|(name, _)| name == ef).unwrap_or(ORDER.len()));
    }
    models
}

// ---------------------------------------------------------------------------
// OpenCode models & connections
// ---------------------------------------------------------------------------

/// The models OpenCode lists, when it lists any, and whether a provider of the person's is connected in it: without
/// one it still runs its maker's free hosted models. Without `--standalone`, OpenCode 2 starts a background service
/// for a command and leaves it running; OpenCode 1 has no such service and no such flag. `opencode models` gives the
/// ids alone: OpenCode 2 tells the efforts each takes (its variants) and its context to a program asking its server,
/// OpenCode 1 under each id with `--verbose`.
pub(crate) async fn opencode_models_v1(paths: &Paths, program: &Path, v1: bool) -> Option<(Vec<Model>, bool)> {
    if v1 {
        let (ok, text) = paths.output(program, &["models", "--verbose"], QUICK).await?;
        if !ok {
            return None;
        }
        let models: Vec<Model> = opencode_listed(&text).iter().map(|(id, said)| opencode_model(id, said.as_ref())).collect();
        let own = opencode_own(&models, &[]);
        return Some((opencode_allowed(models, &[]), own));
    }
    let (listed, connected, told) = tokio::join!(
        paths.output(program, &["models", "--standalone"], QUICK),
        paths.output(program, &["auth", "list", "--format", "json", "--standalone"], QUICK),
        paths.output(program, &["api", "GET", "/api/model", "--standalone"], QUICK),
    );
    let (ok, text) = listed?;
    if !ok {
        return None;
    }
    let told = told.and_then(|(_, text)| serde_json::from_str::<Value>(text.trim()).ok());
    let told: &[Value] = told.as_ref().and_then(|s| s.as_array().or(s["data"].as_array()).or(s["items"].as_array())).map_or(&[], Vec::as_slice);
    let said = |id: &str| {
        told.iter()
            .find(|m| m["providerID"].as_str().zip(m["id"].as_str()).is_some_and(|(p, m)| id.strip_prefix(p).and_then(|r| r.strip_prefix('/')) == Some(m)))
    };
    let models: Vec<Model> = opencode_listed(&text).iter().map(|(id, _)| opencode_model(id, said(id))).collect();
    let connected = connected.map(|(_, text)| opencode_connections(&text)).unwrap_or_default();
    let own = opencode_own(&models, &connected);
    Some((opencode_allowed(models, &connected), own))
}

/// The `provider/model` lines of `opencode models`, each with the JSON OpenCode 1's `--verbose` prints under it.
pub(crate) fn opencode_listed(text: &str) -> Vec<(String, Option<Value>)> {
    let clean = strip_ansi(text);
    let mut listed: Vec<(String, Option<Value>)> = Vec::new();
    let mut block: Option<String> = None;
    for line in clean.lines() {
        if let Some(buf) = &mut block {
            buf.push_str(line);
            buf.push('\n');
            if line.trim_end() == "}" {
                if let Some(last) = listed.last_mut() {
                    last.1 = serde_json::from_str::<Value>(buf).ok();
                }
                block = None;
            }
            continue;
        }
        let word = line.trim();
        if word.starts_with('{') {
            if word.ends_with('}') {
                if let Some(last) = listed.last_mut() {
                    last.1 = serde_json::from_str::<Value>(word).ok();
                }
            } else {
                block = Some(format!("{line}\n"));
            }
        } else if word.contains('/') && !word.starts_with('/') && !word.contains(char::is_whitespace) {
            listed.push((word.to_owned(), None));
        }
    }
    listed
}

#[derive(Deserialize)]
struct OpenCodeModelInfo {
    #[serde(default)]
    variants: Option<OpenCodeVariants>,
    #[serde(default)]
    limit: Option<OpenCodeModelLimit>,
}

#[derive(Deserialize)]
struct OpenCodeModelLimit {
    #[serde(default)]
    context: Option<u64>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum OpenCodeVariants {
    List(Vec<OpenCodeVariantItem>),
    Map(HashMap<String, IgnoredAny>),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum OpenCodeVariantItem {
    Obj { id: String },
    Str(String),
    Other(IgnoredAny),
}

/// A model as OpenCode lists it: named by its `provider/model` line, which is what `--model` takes. OpenCode 2 tells
/// its variants as a list, OpenCode 1 as an object by name.
pub(crate) fn opencode_model(id: &str, said: Option<&Value>) -> Model {
    const ORDER: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];
    let parsed = said.and_then(|v| serde_json::from_value::<OpenCodeModelInfo>(v.clone()).ok());
    let mut efforts: Vec<String> = match parsed.as_ref().and_then(|p| p.variants.as_ref()) {
        Some(OpenCodeVariants::List(list)) => list
            .iter()
            .filter_map(|item| match item {
                OpenCodeVariantItem::Obj { id } => Some(id.clone()),
                OpenCodeVariantItem::Str(s) => Some(s.clone()),
                OpenCodeVariantItem::Other(_) => None,
            })
            .collect(),
        Some(OpenCodeVariants::Map(map)) => map.keys().cloned().collect(),
        None => Vec::new(),
    };
    efforts.retain(|ef| plain(ef));
    efforts.sort_by_key(|ef| ORDER.iter().position(|k| k == ef).unwrap_or(ORDER.len()));
    efforts.dedup();
    Model {
        id: id.to_owned(),
        label: id.to_owned(),
        efforts,
        context_window: parsed.and_then(|p| p.limit).and_then(|l| l.context).filter(|&w| w > 0),
        fast: false,
        default: false,
        local: false,
    }
}

#[derive(Deserialize)]
struct OpenCodeAuthProvider {
    id: Option<String>,
    #[serde(default)]
    status: Option<OpenCodeAuthStatus>,
    #[serde(default, deserialize_with = "null_default")]
    connections: Vec<OpenCodeAuthConn>,
}

#[derive(Deserialize)]
struct OpenCodeAuthConn {
    #[serde(default)]
    status: Option<OpenCodeAuthStatus>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum OpenCodeAuthStatus {
    Str(String),
    Obj { status: Option<String> },
    Other(IgnoredAny),
}

impl OpenCodeAuthStatus {
    fn needs_auth(&self) -> bool {
        match self {
            Self::Str(s) => s == "needs_auth",
            Self::Obj { status } => status.as_deref() == Some("needs_auth"),
            Self::Other(_) => false,
        }
    }
}

/// The providers `opencode auth list --format json` says are connected and need nothing more of the person.
pub(crate) fn opencode_connections(text: &str) -> Vec<String> {
    let clean = strip_ansi(text);
    let json = clean.find('[').map_or("", |at| &clean[at..]);
    let Ok(listed) = serde_json::from_str::<Vec<OpenCodeAuthProvider>>(json.trim()) else { return Vec::new() };
    listed
        .into_iter()
        .filter(|e| !e.status.as_ref().is_some_and(OpenCodeAuthStatus::needs_auth))
        .filter(|e| e.connections.iter().any(|c| !c.status.as_ref().is_some_and(OpenCodeAuthStatus::needs_auth)))
        .filter_map(|e| e.id.filter(|id| !id.is_empty()))
        .collect()
}

/// The models OpenCode's maker hosts for free whether or not anything is connected: no sign the person connected a
/// provider.
fn opencode_free(id: &str) -> bool {
    id.starts_with("opencode/") || id.starts_with("opencode-go/")
}

fn opencode_matches(model: &Model, connected: &[String]) -> bool {
    !opencode_free(&model.id) || connected.iter().any(|p| model.id.strip_prefix(p).is_some_and(|r| r.starts_with('/')))
}

/// Whether the person has connected a provider of their own in OpenCode: a model of a provider other than its free
/// ones, or one of a provider `auth list` says is connected. A connection that runs no model listed, such as a
/// connector's sign-in, is not one.
pub(crate) fn opencode_own(models: &[Model], connected: &[String]) -> bool {
    models.iter().any(|m| opencode_matches(m, connected))
}

/// Drops OpenCode's built-in `opencode/*` and `opencode-go/*` models unless the user is actually signed into that
/// provider, while keeping any custom/local providers configured in OpenCode (such as `ollama/*` or `mirai/*`).
pub(crate) fn opencode_allowed(models: Vec<Model>, connected: &[String]) -> Vec<Model> {
    models.into_iter().filter(|m| opencode_matches(m, connected)).collect()
}

// ---------------------------------------------------------------------------
// Accounts & Limits
// ---------------------------------------------------------------------------

/// Asks a CLI about the account it is signed in with: who that is and on which plan, and how much of its usage
/// limits is used. The CLI says it with its own commands and over the protocol it has for programs that embed it,
/// asking its maker with its own sign-in. Each is None when the CLI cannot say.
pub async fn account(id: ProviderId, paths: &Paths) -> (Option<Account>, Option<Vec<Limit>>) {
    let Some(program) = paths.find(cli(id).cli) else { return (None, None) };
    let client = json!({"name": "umbratic", "title": "Umbratic", "version": env!("CARGO_PKG_VERSION")});
    match id {
        // A session that is sent no message: only the question a usage meter asks, which starts no turn.
        ProviderId::Claude => {
            let args =
                ["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--no-session-persistence", "--strict-mcp-config"];
            let req = [json!({"type": "control_request", "request_id": "limits", "request": {"subtype": "get_usage", "skip_behaviors": true}})];
            let (status, replies) = tokio::join!(paths.output(&program, &["auth", "status"], QUICK), converse(paths, &program, &args, &req));
            let status = status.and_then(|(_, text)| serde_json::from_str::<Value>(&text).ok());
            let usage = replied(&replies, 0);
            (claude_account(status.as_ref(), usage), usage.and_then(claude_usage))
        }
        // The limits first: a Codex from before it said who is signed in still says those.
        ProviderId::Codex => {
            let reqs = [
                json!({"method": "initialize", "id": 0, "params": {"clientInfo": client}}),
                json!({"method": "initialized", "params": {}}),
                json!({"method": "account/rateLimits/read", "id": 1}),
                json!({"method": "account/read", "id": 2, "params": {"refreshToken": false}}),
            ];
            let replies = converse(paths, &program, &["app-server"], &reqs).await;
            (replied(&replies, 2).and_then(codex_account), replied(&replies, 1).and_then(codex_limits))
        }
        ProviderId::Grok => {
            let reqs = [
                json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": 1, "clientCapabilities": {}, "clientInfo": client}}),
                json!({"jsonrpc": "2.0", "id": 1, "method": "_x.ai/billing", "params": {}}),
            ];
            let (listed, replies) =
                tokio::join!(paths.output(&program, &["models"], QUICK), converse(paths, &program, &["agent", "--no-leader", "stdio"], &reqs));
            let billing = replied(&replies, 1);
            (grok_account(listed.as_ref().map(|(_, t)| t.as_str()), billing), billing.and_then(grok_limits))
        }
        // It says how much is used, and nothing of whose account it is.
        ProviderId::Antigravity => {
            let said = paths
                .run_cmd((&program, &["usage", "--json"]), (Some(&std::env::temp_dir()), &[]), Some(QUICK), false)
                .await
                .ok()
                .filter(|out| out.success)
                .and_then(|out| serde_json::from_str::<Value>(&out.stdout).ok());
            (None, said.as_ref().and_then(antigravity_limits))
        }
        ProviderId::OpenCode => (None, None),
    }
}

/// A plan as a CLI spells it, as a name: "max" is "Max", "self_serve_business" is "Self serve business".
pub(crate) fn plan_name(plan: &str) -> Option<String> {
    let words = plan.trim().replace('_', " ");
    let mut letters = words.chars();
    let first = letters.next()?;
    Some(first.to_uppercase().chain(letters).collect())
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ClaudeAuthStatus {
    #[serde(default)]
    auth_method: Option<String>,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    subscription_type: Option<String>,
}

#[derive(Deserialize, Default)]
struct ClaudeUsagePlan {
    #[serde(default)]
    subscription_type: Option<String>,
}

/// What Claude Code says of its account: `claude auth status` has the e-mail and, not always, the plan, which its
/// answer about usage has too.
pub(crate) fn claude_account(status: Option<&Value>, usage: Option<&Value>) -> Option<Account> {
    let st = status.and_then(|v| serde_json::from_value::<ClaudeAuthStatus>(v.clone()).ok()).unwrap_or_default();
    let us = usage.and_then(|v| serde_json::from_value::<ClaudeUsagePlan>(v.clone()).ok()).unwrap_or_default();
    let key = st.auth_method.as_deref().is_some_and(|m| m.starts_with("api_key"));
    let name = st.email.filter(|s| !s.is_empty()).or_else(|| key.then(|| "API key".to_owned()));
    let plan = st.subscription_type.filter(|s| !s.is_empty()).or_else(|| us.subscription_type.filter(|s| !s.is_empty())).and_then(|p| plan_name(&p));
    (name.is_some() || plan.is_some()).then_some(Account { name, plan })
}

#[derive(Deserialize)]
struct CodexAccountReply {
    account: Option<CodexAccountKind>,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum CodexAccountKind {
    #[serde(rename = "chatgpt")]
    Chatgpt {
        #[serde(default)]
        email: Option<String>,
        #[serde(default, rename = "planType")]
        plan_type: Option<String>,
    },
    #[serde(rename = "apiKey")]
    ApiKey,
    #[serde(other)]
    Other,
}

/// The reply of Codex's `account/read`: a ChatGPT account with its e-mail and plan, or an API key.
pub(crate) fn codex_account(said: &Value) -> Option<Account> {
    let parsed: CodexAccountReply = serde_json::from_value(said.clone()).ok()?;
    match parsed.account? {
        CodexAccountKind::Chatgpt { email, plan_type } => {
            let plan = plan_type.as_deref().filter(|p| *p != "unknown").and_then(plan_name);
            (email.is_some() || plan.is_some()).then_some(Account { name: email, plan })
        }
        CodexAccountKind::ApiKey => Some(Account { name: Some("API key".to_owned()), plan: None }),
        CodexAccountKind::Other => None,
    }
}

#[derive(Deserialize, Default)]
struct GrokBilling {
    #[serde(default, alias = "subscriptionTier")]
    subscription_tier: Option<String>,
    #[serde(default)]
    config: Option<GrokBillingConfig>,
    #[serde(default)]
    result: Option<Box<GrokBilling>>,
}

#[derive(Deserialize)]
struct GrokBillingConfig {
    #[serde(default, alias = "creditUsagePercent", alias = "credit_usage_percent")]
    credit_usage_percent: Option<f64>,
    #[serde(default, alias = "currentPeriod", alias = "current_period")]
    current_period: Option<GrokBillingPeriod>,
}

#[derive(Deserialize)]
struct GrokBillingPeriod {
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    end: Option<String>,
}

/// What Grok Build says of its account: the first line of `grok models` names what it is signed in with, and its
/// billing reply the plan.
pub(crate) fn grok_account(listed: Option<&str>, billing: Option<&Value>) -> Option<Account> {
    let line = listed.and_then(|t| t.lines().map(str::trim).find(|l| !l.is_empty()));
    let name = line.and_then(|l| l.strip_prefix("You are logged in with ")).map(|w| w.trim_end_matches('.').to_owned()).filter(|w| !w.is_empty());
    let plan = billing
        .and_then(|v| serde_json::from_value::<GrokBilling>(v.clone()).ok())
        .and_then(|b| b.subscription_tier.or_else(|| b.result.and_then(|r| r.subscription_tier)))
        .filter(|p| !p.is_empty());
    (name.is_some() || plan.is_some()).then_some(Account { name, plan })
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ClaudeRateLimitInfo {
    #[serde(default)]
    rate_limit_type: Option<String>,
    #[serde(default)]
    utilization: Option<f64>,
    #[serde(default)]
    resets_at: Option<i64>,
    #[serde(default)]
    unified_windows: Option<ClaudeUnifiedWindows>,
}

#[derive(Deserialize, Default)]
struct ClaudeUnifiedWindows {
    #[serde(default)]
    five_hour: Option<ClaudeFractionWindow>,
    #[serde(default)]
    seven_day: Option<ClaudeFractionWindow>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeFractionWindow {
    utilization: Option<f64>,
    #[serde(default)]
    resets_at: Option<i64>,
}

impl ClaudeFractionWindow {
    // A fraction, kept to a tenth of a percent.
    fn to_limit(&self, minutes: u32) -> Option<Limit> {
        Some(Limit { minutes, used: (self.utilization? * 1000.0).round() / 10.0, resets_at: self.resets_at, label: None })
    }
}

/// What Claude Code says of the account's limits as a turn goes: each window with the fraction of it that is used
/// and when it starts over. A Claude Code from before it named every window names the one that limits it now.
pub(crate) fn claude_limits(said: &Value) -> Option<Vec<Limit>> {
    let info: ClaudeRateLimitInfo = serde_json::from_value(said.clone()).ok()?;
    let mut limits: Vec<Limit> = info
        .unified_windows
        .as_ref()
        .into_iter()
        .flat_map(|w| [(300, &w.five_hour), (10_080, &w.seven_day)])
        .filter_map(|(mins, win)| win.as_ref()?.to_limit(mins))
        .collect();
    if limits.is_empty() {
        let mins = match info.rate_limit_type.as_deref()? {
            "five_hour" => 300,
            "seven_day" => 10_080,
            _ => return None,
        };
        limits.extend(ClaudeFractionWindow { utilization: info.utilization, resets_at: info.resets_at }.to_limit(mins));
    }
    (!limits.is_empty()).then_some(limits)
}

#[derive(Deserialize)]
struct ClaudeUsageReply {
    rate_limits_available: Option<bool>,
    #[serde(default)]
    rate_limits: Option<ClaudeUsageWindows>,
    #[serde(default, deserialize_with = "null_default")]
    model_scoped: Vec<ClaudeUsageWindow>,
    #[serde(default, deserialize_with = "null_default")]
    limits: Vec<ClaudeWeeklyLimitEntry>,
}

#[derive(Deserialize, Default)]
struct ClaudeUsageWindows {
    #[serde(default)]
    five_hour: Option<ClaudeUsageWindow>,
    #[serde(default)]
    seven_day: Option<ClaudeUsageWindow>,
    #[serde(default)]
    seven_day_opus: Option<ClaudeUsageWindow>,
    #[serde(default)]
    seven_day_sonnet: Option<ClaudeUsageWindow>,
    #[serde(default, deserialize_with = "null_default")]
    model_scoped: Vec<ClaudeUsageWindow>,
    #[serde(default, deserialize_with = "null_default")]
    limits: Vec<ClaudeWeeklyLimitEntry>,
}

#[derive(Deserialize)]
struct ClaudeUsageWindow {
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    utilization: Option<f64>,
    #[serde(default)]
    utilization_precise: Option<f64>,
    #[serde(default)]
    resets_at: Option<String>,
}

#[derive(Deserialize)]
struct ClaudeWeeklyLimitEntry {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    scope: Option<ClaudeLimitScope>,
    #[serde(default)]
    percent: Option<f64>,
    #[serde(default)]
    percent_precise: Option<f64>,
    #[serde(default)]
    resets_at: Option<String>,
}

#[derive(Deserialize)]
struct ClaudeLimitScope {
    #[serde(default)]
    model: Option<ClaudeScopeModel>,
}

#[derive(Deserialize)]
struct ClaudeScopeModel {
    #[serde(default)]
    display_name: Option<String>,
}

fn pick_used(whole: Option<f64>, finer: Option<f64>) -> Option<f64> {
    // The finer number is for showing; it can stay just under 100 on an account that has reached the limit.
    if whole.is_some_and(|w| w >= 100.0) {
        whole
    } else {
        finer.or(whole)
    }
}

/// What Claude Code answers when asked for its usage: the plan's windows plus any model-scoped weekly buckets
/// (such as Fable), each with the percentage used and reset timestamp.
pub(crate) fn claude_usage(said: &Value) -> Option<Vec<Limit>> {
    let parsed: ClaudeUsageReply = serde_json::from_value(said.clone()).ok()?;
    parsed.rate_limits_available?;
    let rl = parsed.rate_limits.unwrap_or_default();
    let to_limit = |minutes: u32, w: &ClaudeUsageWindow| {
        Some(Limit { minutes, used: pick_used(w.utilization, w.utilization_precise)?, resets_at: w.resets_at.as_deref().and_then(seconds_of), label: None })
    };
    let mut out: Vec<Limit> = [(300, &rl.five_hour), (10_080, &rl.seven_day)].into_iter().filter_map(|(m, w)| to_limit(m, w.as_ref()?)).collect();
    let mut seen_scoped: HashSet<String> = HashSet::new();
    let mut push_scoped = |display_name: &str, used: f64, resets_at: Option<&str>| {
        let name = display_name.trim();
        if !name.is_empty() && seen_scoped.insert(name.to_ascii_lowercase()) {
            out.push(Limit { minutes: 10_080, used, resets_at: resets_at.and_then(seconds_of), label: Some(format!("{name} weekly limit")) });
        }
    };
    for item in rl.model_scoped.iter().chain(&parsed.model_scoped) {
        if let (Some(name), Some(used)) = (item.display_name.as_deref(), pick_used(item.utilization, item.utilization_precise)) {
            push_scoped(name, used, item.resets_at.as_deref());
        }
    }
    for item in rl.limits.iter().chain(&parsed.limits) {
        if item.kind.as_deref() != Some("weekly_scoped") {
            continue;
        }
        let name = item.scope.as_ref().and_then(|s| s.model.as_ref()).and_then(|m| m.display_name.as_deref());
        if let (Some(name), Some(used)) = (name, pick_used(item.percent, item.percent_precise)) {
            push_scoped(name, used, item.resets_at.as_deref());
        }
    }
    for (win, name) in [(&rl.seven_day_opus, "Opus"), (&rl.seven_day_sonnet, "Sonnet")] {
        if let Some(w) = win {
            if let Some(used) = pick_used(w.utilization, w.utilization_precise) {
                push_scoped(name, used, w.resets_at.as_deref());
            }
        }
    }
    Some(out)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CodexLimitsReply {
    #[serde(default)]
    rate_limits: Option<CodexRateLimits>,
    #[serde(default)]
    rate_limits_by_limit_id: Option<HashMap<String, CodexRateLimits>>,
}

#[derive(Deserialize)]
struct CodexRateLimits {
    #[serde(default)]
    primary: Option<CodexLimitWindow>,
    #[serde(default)]
    secondary: Option<CodexLimitWindow>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CodexLimitWindow {
    window_duration_mins: Option<i64>,
    used_percent: Option<f64>,
    #[serde(default)]
    resets_at: Option<i64>,
}

/// The reply of Codex's `account/rateLimits/read`: up to two windows, each with its length.
pub(crate) fn codex_limits(said: &Value) -> Option<Vec<Limit>> {
    let parsed: CodexLimitsReply = serde_json::from_value(said.clone()).ok()?;
    let rl = parsed.rate_limits.or_else(|| parsed.rate_limits_by_limit_id.and_then(|mut map| map.remove("codex").or_else(|| map.into_values().next())))?;
    let mut limits: Vec<Limit> = [rl.primary, rl.secondary]
        .into_iter()
        .flatten()
        .filter_map(|w| Some(Limit { minutes: u32::try_from(w.window_duration_mins?).ok()?, used: w.used_percent?, resets_at: w.resets_at, label: None }))
        .collect();
    limits.sort_by_key(|l| l.minutes);
    Some(limits)
}

#[derive(Deserialize)]
struct AgyUsageReply {
    command: AgyUsageCommand,
}

#[derive(Deserialize)]
struct AgyUsageCommand {
    data: AgyUsageData,
}

#[derive(Deserialize)]
struct AgyUsageData {
    groups: Vec<AgyUsageGroup>,
}

#[derive(Deserialize)]
struct AgyUsageGroup {
    #[serde(default, deserialize_with = "null_default")]
    name: String,
    #[serde(default, deserialize_with = "null_default")]
    buckets: Vec<AgyUsageBucket>,
}

#[derive(Deserialize)]
struct AgyUsageBucket {
    #[serde(default)]
    window: Option<String>,
    #[serde(default)]
    remaining_fraction: Option<f64>,
    #[serde(default)]
    reset_time: Option<String>,
}

/// The reply of Antigravity's `agy usage --json`: groups of models, each with five-hour and weekly buckets saying
/// what fraction remains. Only the Gemini groups count, since Antigravity's seats run on its Gemini models: the
/// Claude and GPT models it also offers have their own pool, which says nothing of a Gemini seat's limit. Keeps the
/// most-used bucket for each window across the Gemini groups.
pub(crate) fn antigravity_limits(said: &Value) -> Option<Vec<Limit>> {
    let parsed: AgyUsageReply = serde_json::from_value(said.clone()).ok()?;
    let mut by_window: Vec<Limit> = Vec::new();
    for bucket in parsed.command.data.groups.into_iter().filter(|g| g.name.to_lowercase().contains("gemini")).flat_map(|g| g.buckets) {
        let minutes = match bucket.window.as_deref() {
            Some("5h") => 300,
            Some("weekly") => 10_080,
            _ => continue,
        };
        let Some(remaining) = bucket.remaining_fraction else { continue };
        let used = (((1.0 - remaining) * 1000.0).round() / 10.0).clamp(0.0, 100.0);
        // Unused pools report the Unix epoch as their reset time.
        let resets_at = bucket.reset_time.as_deref().and_then(seconds_of).filter(|&s| s > 0);
        if let Some(existing) = by_window.iter_mut().find(|l| l.minutes == minutes) {
            if used > existing.used || (used == existing.used && existing.resets_at.is_none() && resets_at.is_some()) {
                (existing.used, existing.resets_at) = (used, resets_at);
            }
        } else {
            by_window.push(Limit { minutes, used, resets_at, label: None });
        }
    }
    by_window.sort_by_key(|l| l.minutes);
    Some(by_window)
}

/// The reply of Grok Build's billing request: one period, a week or a month, and how much of its allowance is used.
pub(crate) fn grok_limits(said: &Value) -> Option<Vec<Limit>> {
    let parsed: GrokBilling = serde_json::from_value(said.clone()).ok()?;
    let config = parsed.config.or_else(|| parsed.result.and_then(|r| r.config))?;
    let period = config.current_period.as_ref();
    // A percentage of zero is left out of the reply, so a period without one has nothing used yet.
    let used = match config.credit_usage_percent {
        Some(used) => used,
        None if period.is_some() => 0.0,
        None => return None,
    };
    let minutes = if period.and_then(|p| p.kind.as_deref()).is_some_and(|k| k.contains("MONTH")) { 43_200 } else { 10_080 };
    Some(vec![Limit { minutes, used, resets_at: period.and_then(|p| p.end.as_deref()).and_then(seconds_of), label: None }])
}

// ---------------------------------------------------------------------------
// Newest version check
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct VersionManifest {
    version: Option<String>,
}

/// Asks the CLI's maker which version is the newest. None when it cannot be asked or the answer is not a version.
pub async fn newest(id: ProviderId, paths: &Paths) -> Option<String> {
    let curl = paths.find("curl")?;
    let (ok, text) = paths.output(&curl, &["-fsSL", "--max-time", "20", &cli(id).newest_url()], Duration::from_secs(25)).await?;
    let text = text.trim();
    let said = match serde_json::from_str::<VersionManifest>(text) {
        Ok(manifest) => manifest.version?,
        // Anything longer is a page that says something went wrong.
        _ if text.len() <= 32 => text.to_owned(),
        _ => return None,
    };
    version_in(&said).filter(|v| ok && said.starts_with(v.as_str()))
}
