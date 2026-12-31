//! Starting, polling, querying, and leasing local inference servers (Splash, llama.cpp, Strata, and dictation).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::model::LocalEngine;
use crate::providers::{self, Process};

use super::catalog::{engine_spec, Entry, Source};
use super::install::tail;
use super::scan::{llama_server, Prepared};
use super::{Local, EFFORTS, IDLE, LOAD_LIMIT, PROVIDER, SERVER, SERVER_LOG, STOP_GRACE};

/// The server running now, and the turns that use it.
pub(super) struct Serving {
    pub(super) id: String,
    pub(super) port: u16,
    /// What it was started with: the context asked for and the KV cache's bits. Another choice starts it again.
    pub(super) asked: (u64, u8),
    pub(super) context: u64,
    pub(super) output: u64,
    /// The efforts its chat template refuses, which llama.cpp answers with an error.
    pub(super) rejected: Vec<String>,
    pub(super) users: usize,
    pub(super) last: Instant,
    pub(super) process: Option<Process>,
}

#[derive(Default)]
pub(super) struct LiveSpeed {
    pub(super) offset: u64,
    pub(super) tokens: f64,
    pub(super) seconds: f64,
    pub(super) last: Option<f64>,
}

/// What a turn holds while it runs on a local model: the server it talks to, kept running until the turn ends.
pub struct Lease {
    pub(super) local: Arc<Local>,
    pub id: String,
    pub name: String,
    pub port: u16,
    pub context: u64,
    pub output: u64,
    /// The reasoning efforts its server takes (`Local::efforts`), which OpenCode is told as the model's variants.
    pub efforts: Vec<String>,
    /// Those of them its chat template refuses: each is sent as the nearest it takes.
    pub rejected: Vec<String>,
    /// How far the server's log had got when the turn began: what follows is of this turn.
    pub(super) mark: u64,
    pub(super) live: Mutex<LiveSpeed>,
}

impl Lease {
    pub(super) fn new(local: Arc<Local>, entry: &Entry, serving: &Serving, efforts: Vec<String>) -> Lease {
        let mark = std::fs::metadata(local.root.join(SERVER_LOG)).map_or(0, |log| log.len());
        Lease {
            local,
            id: entry.id.clone(),
            name: entry.name.clone(),
            port: serving.port,
            context: serving.context,
            output: serving.output,
            efforts,
            rejected: serving.rejected.clone(),
            mark,
            live: Mutex::new(LiveSpeed { offset: mark, ..LiveSpeed::default() }),
        }
    }

    /// What OpenCode is told of the model's server, as its configuration's provider of this name: OpenCode 2 and
    /// OpenCode 1 each in their own shape. No key: the server takes none. Each effort is a variant that sends it
    /// as the request's `reasoning_effort`: OpenCode 2 lists variants, OpenCode 1 keeps them by name.
    pub fn provider(&self, v1: bool) -> Value {
        let url = format!("http://127.0.0.1:{}/v1", self.port);
        let mut model = json!({"name": self.name, "limit": {"context": self.context, "output": self.output}});
        if !self.efforts.is_empty() {
            // An effort the template refuses is sent as the nearest it takes, or not at all.
            let sent = |effort: &String| match taken(effort, &self.rejected) {
                Some(e) => json!({"reasoningEffort": e}),
                None => json!({}),
            };
            model["variants"] = if v1 {
                self.efforts.iter().map(|e| (e.clone(), sent(e))).collect::<serde_json::Map<String, Value>>().into()
            } else {
                self.efforts.iter().map(|e| json!({"id": e, "settings": sent(e)})).collect::<Vec<Value>>().into()
            };
            if v1 {
                model["reasoning"] = json!(true);
            }
        }
        let models = json!({ self.id.clone(): model });
        if v1 {
            json!({"name": "Umbratic", "npm": "@ai-sdk/openai-compatible", "options": {"baseURL": url}, "models": models})
        } else {
            json!({"name": "Umbratic", "package": "@opencode/ai/providers/openai-compatible", "settings": {"baseURL": url}, "models": models})
        }
    }

    /// The tokens a second the model wrote this turn's answers at, as its server said of each in its log.
    pub fn speed(&self) -> Option<f64> {
        use std::io::{Read, Seek, SeekFrom};
        let mut log = std::fs::File::open(self.local.root.join(SERVER_LOG)).ok()?;
        log.seek(SeekFrom::Start(self.mark)).ok()?;
        let mut said = Vec::new();
        log.read_to_end(&mut said).ok()?;
        speed_said(&String::from_utf8_lossy(&said))
    }

    /// Incrementally reads newly flushed complete lines from `server.log` since `mark`, updating and returning the
    /// cumulative tokens/sec rate rounded to 0.1 without re-reading earlier log lines.
    pub fn live_speed(&self) -> Option<f64> {
        use std::io::{Read, Seek, SeekFrom};
        let mut state = self.live.lock().unwrap_or_else(|p| p.into_inner());
        let mut log = std::fs::File::open(self.local.root.join(SERVER_LOG)).ok()?;
        if log.metadata().ok()?.len() > state.offset {
            log.seek(SeekFrom::Start(state.offset)).ok()?;
            let mut buf = Vec::new();
            log.read_to_end(&mut buf).ok()?;
            if let Some(last_nl) = buf.iter().rposition(|&b| b == b'\n') {
                let text = String::from_utf8_lossy(&buf[..=last_nl]);
                let s = &mut *state;
                accumulate_speed(&text, &mut s.tokens, &mut s.seconds);
                s.offset += (last_nl + 1) as u64;
                if s.tokens > 0.0 && s.seconds > 0.0 {
                    s.last = Some((s.tokens / s.seconds * 10.0).round() / 10.0);
                }
            }
        }
        state.last
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        {
            let mut state = self.local.held();
            if let Some(s) = state.serving.as_mut().filter(|s| s.id == self.id && s.port == self.port) {
                s.users = s.users.saturating_sub(1);
                s.last = Instant::now();
            }
        }
        self.local.freed.notify_waiters();
        // The list says whether a turn uses the model.
        self.local.tell(false);
    }
}

/// The effort sent for `effort` to a server whose chat template refuses `rejected`: itself when it is taken, else the
/// nearest that is, a lesser one first. None, which turns thinking off, stands in for no other and no other for it.
pub(super) fn taken<'a>(effort: &'a str, rejected: &[String]) -> Option<&'a str> {
    let refused = |e: &str| rejected.iter().any(|r| r == e);
    if !refused(effort) {
        return Some(effort);
    }
    let levels = &EFFORTS[1..];
    let at = levels.iter().position(|&l| l == effort)?;
    levels[..at].iter().rev().chain(&levels[at + 1..]).find(|l| !refused(l)).copied()
}

fn parse_speed_line(line: &str) -> Option<(f64, f64)> {
    let number = |text: &str| text.trim().replace(',', "").parse::<f64>().ok();
    if line.contains("Done · ") {
        let rate = line.split(" · ").find_map(|p| p.trim().strip_suffix(" tok/s").and_then(number))?;
        let written = line.split(" · ").find_map(|p| p.trim().strip_prefix("output ").and_then(number))?;
        (rate > 0.0).then_some((written, written / rate))
    } else if let Some(rest) = line.trim_start().strip_prefix("eval time =") {
        let (took, rest) = rest.split_once(" ms /")?;
        let written = rest.split_once(" tokens")?.0;
        Some((number(written)?, number(took)? / 1000.0))
    } else {
        None
    }
}

fn accumulate_speed(log: &str, tokens: &mut f64, seconds: &mut f64) {
    for (w, t) in log.lines().filter_map(parse_speed_line) {
        *tokens += w;
        *seconds += t;
    }
}

/// The tokens a second a server's log says it wrote at, over every answer in `log`: the tokens of all of them by the
/// time they all took. Splash ends each with "Done · … · output 103 · … · 91.7 tok/s · …"; llama.cpp with
/// "eval time = 1234.56 ms / 100 tokens (…)", under a line of the same shape for the prompt it read.
pub(super) fn speed_said(log: &str) -> Option<f64> {
    let (mut tokens, mut seconds) = (0.0, 0.0);
    accumulate_speed(log, &mut tokens, &mut seconds);
    (tokens > 0.0 && seconds > 0.0).then(|| (tokens / seconds * 10.0).round() / 10.0)
}

/// What `splash serve` is given for a model: always on loopback, without vision, offline.
pub(super) fn splash_arguments(model: &str, revision: Option<&str>, port: u16) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["-s", "-u", "install/launcher.py", "serve", "--model", model].iter().map(OsString::from).collect();
    if let Some(rev) = revision {
        args.extend(["--revision".into(), rev.into()]);
    }
    args.extend(["--language-only", "--host", "127.0.0.1", "--port"].iter().map(OsString::from));
    args.extend([port.to_string().into(), "--offline".into()]);
    args
}

/// What Splash is told of the context and the KV cache: `--max-context` in tokens, `--kv-format` int8, bf16 or nvfp4.
pub(super) fn splash_settings(context: u64, kv: u8) -> Vec<OsString> {
    let fmt = match kv {
        16 => "bf16",
        4 => "nvfp4",
        _ => "int8",
    };
    ["--max-context".into(), context.to_string().into(), "--kv-format".into(), fmt.into()].into()
}

/// What `splash serve` is given for a GGUF the person brought: the file, an id of Umbratic's own in the form Splash
/// takes (`umbratic/<id>`), the draft found for it, and the same loopback, offline start as the models it offers.
pub(super) fn splash_brought_arguments(file: &Path, id: &str, draft: Option<&Path>, port: u16, (context, kv): (u64, u8)) -> Vec<OsString> {
    let mut args: Vec<OsString> = ["-s", "-u", "install/launcher.py", "serve", "--model-dir"].iter().map(OsString::from).collect();
    args.extend([file.as_os_str().to_owned(), "--model".into(), format!("{PROVIDER}/{id}").into()]);
    if let Some(draft) = draft {
        args.extend(["--draft-model".into(), draft.as_os_str().to_owned()]);
    }
    args.extend(["--language-only", "--host", "127.0.0.1", "--port"].iter().map(OsString::from));
    args.extend([port.to_string().into(), "--offline".into(), "--served-model-name".into(), id.into()]);
    args.extend(splash_settings(context, kv));
    args
}

/// What llama-server is given: the model's first file, its id, loopback, offline, the context, and the KV cache's
/// type for K and V, f16, q8_0 or q4_0. A quantized V cache needs flash attention, which is named on then rather than
/// left for llama.cpp to decide. Where each layer goes is left to it: named no layers, it fills the graphics card and
/// keeps in main memory what the card has no room for, a model's experts first (its `--fit`), which is what `fit`
/// counts on.
pub(super) fn llama_arguments(file: &Path, id: &str, port: u16, context: u64, kv: u8) -> Vec<OsString> {
    let cache = match kv {
        16 => "f16",
        4 => "q4_0",
        _ => "q8_0",
    };
    let mut args: Vec<OsString> = vec![
        "-m".into(),
        file.as_os_str().to_owned(),
        "--alias".into(),
        id.into(),
        "--jinja".into(),
        "--host".into(),
        "127.0.0.1".into(),
        "--port".into(),
        port.to_string().into(),
        "-c".into(),
        context.to_string().into(),
        "--cache-type-k".into(),
        cache.into(),
        "--cache-type-v".into(),
        cache.into(),
    ];
    if kv != 16 {
        args.extend(["--flash-attn".into(), "on".into()]);
    }
    args.push("--offline".into());
    args
}

/// What Strata's server is given: the configuration its setup wrote, loopback, the port, offline. The context and the
/// rest of how the model runs are in that configuration.
pub(super) fn strata_arguments(config: &Path, port: u16) -> Vec<OsString> {
    ["serve/server.py", "--engine", "strata", "--config"]
        .iter()
        .map(OsString::from)
        .chain([config.as_os_str().to_owned(), "--host".into(), "127.0.0.1".into(), "--port".into(), port.to_string().into(), "--offline".into()])
        .collect()
}

/// What Strata's Control is told to bring the engine for this computer's graphics card up to what it runs with,
/// itself left as it is: Umbratic brings Control up to date.
pub(super) fn strata_update_arguments() -> Vec<OsString> {
    ["strata.py", "update", "--output", "jsonl", "--no-control", "--want-engine", "--yes"].iter().map(OsString::from).collect()
}

/// Strata Control's Python: inside its folder, where Strata's builds keep it on Windows and elsewhere.
pub(super) fn strata_python(control: &Path) -> PathBuf {
    if cfg!(windows) {
        control.join("python").join("python.exe")
    } else {
        control.join("python/bin/python3")
    }
}

/// The configuration Strata's setup wrote for a model into its folder: "strata-qwen4-35b-a3b-balanced.json".
pub(super) fn strata_config(model_dir: &Path) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(model_dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name().map(|n| n.to_string_lossy()).is_some_and(|n| n.starts_with("strata-") && n.ends_with(".json") && n != "strata-run.json")
        })
        .collect();
    found.sort();
    found.into_iter().next()
}

/// Applies the chosen `context` to Strata's run configuration when it differs from what setup wrote, saving a thin
/// `strata-run.json` beside the original config so setup's file stays intact.
pub(super) fn strata_run_config(config: &Path, context: u64) -> PathBuf {
    let Ok(mut json) = std::fs::read_to_string(config).ok().and_then(|r| serde_json::from_str::<Value>(&r).ok()).ok_or(()) else {
        return config.to_path_buf();
    };
    let wanted = context.to_string();
    let mut changed = false;
    if let Some(args) = json.get_mut("args").and_then(Value::as_array_mut) {
        for idx in 0..args.len().saturating_sub(1) {
            if matches!(args[idx].as_str(), Some("--context" | "--max-context" | "-c")) && args[idx + 1].as_str() != Some(wanted.as_str()) {
                args[idx + 1] = Value::String(wanted.clone());
                changed = true;
            }
        }
    }
    for key in ["context", "max_context"] {
        if let Some(slot) = json.get_mut(key).filter(|s| s.as_u64().is_some_and(|cur| cur != context)) {
            *slot = Value::from(context);
            changed = true;
        }
    }
    if !changed {
        return config.to_path_buf();
    }
    let Some(run_path) = config.parent().map(|d| d.join("strata-run.json")) else { return config.to_path_buf() };
    if serde_json::to_string_pretty(&json).ok().and_then(|t| std::fs::write(&run_path, t).ok()).is_some() {
        run_path
    } else {
        config.to_path_buf()
    }
}

/// Whether a server's answer at its ready address says it has loaded: Strata's `/health` answers at once, and says
/// `"loaded": true` once its model is in memory; the others answer only then, with "ready" or "ok".
pub(super) fn loaded(body: &str) -> bool {
    match serde_json::from_str::<Value>(body).ok().and_then(|s| s.get("loaded").and_then(Value::as_bool)) {
        Some(loaded) => loaded,
        None => body.contains("ready") || body.contains("ok"),
    }
}

/// What a server says of itself once it has loaded: the context it serves, and the efforts it refuses. Splash's
/// `/status` says what context this Mac's memory holds, and Splash refuses no effort; llama.cpp's `/props` says the
/// context it made, and which efforts the model's chat template raises on (`chat_template_caps`); Strata's `/health`
/// the context its configuration makes room for.
async fn served(port: u16, engine: LocalEngine) -> (Option<u64>, Vec<String>) {
    let spec = engine_spec(engine);
    let Some(said) = get(port, spec.status_path).await.and_then(|(_, b)| serde_json::from_str::<Value>(&b).ok()) else { return (None, Vec::new()) };
    let context = said.pointer(spec.context_pointer).and_then(Value::as_u64).filter(|&t| t > 0);
    let rejected = said
        .pointer("/chat_template_caps/reasoning_effort_rejected")
        .and_then(Value::as_array)
        .map(|r| r.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        .unwrap_or_default();
    (context, rejected)
}

/// A port on 127.0.0.1 that is free now.
pub(super) fn free_port() -> Result<u16, String> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|e| format!("No port is free on this computer: {e}."))?;
    listener.local_addr().map(|a| a.port()).map_err(|e| e.to_string())
}

/// Asks a server on this computer for `path`: its status and what it answered.
pub(super) async fn get(port: u16, path: &str) -> Option<(u16, String)> {
    let ask = async {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.ok()?;
        stream.write_all(format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").as_bytes()).await.ok()?;
        let mut answer = Vec::new();
        stream.take(1 << 20).read_to_end(&mut answer).await.ok()?;
        let text = String::from_utf8_lossy(&answer).into_owned();
        let status = text.split_whitespace().nth(1)?.parse().ok()?;
        let body = text.split_once("\r\n\r\n").map(|(_, b)| b.to_owned()).unwrap_or_default();
        Some((status, body))
    };
    tokio::time::timeout(Duration::from_secs(5), ask).await.ok()?
}

pub(super) struct StartSpec<'a> {
    pub(super) label: &'a str,
    pub(super) record_dir: &'a Path,
    pub(super) program: &'a Path,
    pub(super) arguments: &'a [OsString],
    pub(super) cwd: Option<&'a Path>,
    pub(super) environment: &'a [(String, OsString)],
    pub(super) ready_path: &'a str,
    pub(super) load_limit: Duration,
    pub(super) poll: Duration,
}

/// Starts a loopback inference server, writes `server.json`, and polls `ready_path` until loaded or failed.
/// Shared by model servers (`Local::start`) and dictation's server (`Local::dictation_start`).
pub(super) async fn start_and_wait(port: u16, spec: &StartSpec<'_>) -> Result<Process, String> {
    let cannot = |e: std::io::Error| format!("{} could not be started: {e}.", spec.label);
    let log_path = spec.record_dir.join(SERVER_LOG);
    let record_path = spec.record_dir.join(SERVER);
    let log = std::fs::File::create(&log_path).map_err(cannot)?;
    let errors = log.try_clone().map_err(cannot)?;
    let mut process =
        providers::start_process(spec.program, spec.arguments, spec.environment, spec.cwd, (Stdio::null(), Stdio::from(log), Stdio::from(errors)))
            .map_err(cannot)?;
    if let Some(pid) = process.id() {
        let _ = std::fs::write(&record_path, json!({"pid": pid}).to_string());
    }
    let started = Instant::now();
    loop {
        if let Ok(Some(status)) = process.child.try_wait() {
            process.stop(STOP_GRACE).await;
            let _ = std::fs::remove_file(&record_path);
            let said = std::fs::read_to_string(&log_path).unwrap_or_default();
            return Err(format!("{} could not start ({status}): {}", spec.label, tail(&said.lines().map(str::to_owned).collect::<Vec<_>>())));
        }
        if get(port, spec.ready_path).await.is_some_and(|(s, b)| s == 200 && loaded(&b)) {
            return Ok(process);
        }
        if started.elapsed() > spec.load_limit {
            process.stop(STOP_GRACE).await;
            let _ = std::fs::remove_file(&record_path);
            return Err(format!("{} took more than {} minutes to load.", spec.label, spec.load_limit.as_secs() / 60));
        }
        tokio::time::sleep(spec.poll).await;
    }
}

/// A server's program, its arguments, its folder, its environment, and the address that answers once it has loaded.
type ServerCommand = (PathBuf, Vec<OsString>, Option<PathBuf>, Vec<(String, OsString)>, LocalEngine);

impl Local {
    /// Strata's own state, kept in Umbratic's folder: the folder it installs its engine to, its settings, its profiles
    /// and its runtime records, and the folders Windows gives a program for its data. `install` is the folder it writes
    /// a model's configuration and log to. Starting and serving never download (`STRATA_NO_ACQUIRE`); only an install or
    /// an update does.
    pub(super) fn strata_environment(&self, install: &Path, download: bool) -> Vec<(String, OsString)> {
        let own = self.root.join("strata");
        let mut env = self.environment(Some(&own.join("home")), download);
        for (key, folder) in [
            ("STRATA_COMPONENTS_DIR", "components"),
            ("STRATA_PROFILE_DIR", "profiles"),
            ("STRATA_RUNTIME_DIR", "runtime"),
            ("LOCALAPPDATA", "local"),
            ("APPDATA", "roaming"),
        ] {
            let _ = std::fs::create_dir_all(own.join(folder));
            env.push((key.into(), own.join(folder).into()));
        }
        env.extend([
            ("STRATA_SETTINGS_FILE".into(), own.join("settings.json").into()),
            ("STRATA_INSTALL_DIR".into(), install.into()),
            ("STRATA_CONTROL_INSTALL".into(), "1".into()),
            ("STRATA_EXIT_WITH_PARENT".into(), "1".into()),
            ("PYTHONIOENCODING".into(), "utf-8".into()),
        ]);
        if !download {
            env.push(("STRATA_NO_ACQUIRE".into(), "1".into()));
        }
        env
    }

    /// The environment of an engine's program: none of the person's, but where the system keeps its temporary files
    /// and, for a download, the proxy it goes through. `home` is the HOME it runs with: Splash keeps all it writes
    /// there.
    pub(super) fn environment(&self, home: Option<&Path>, download: bool) -> Vec<(String, OsString)> {
        let mut kept: Vec<&str> = if cfg!(windows) {
            vec!["SystemRoot", "windir", "SystemDrive", "ComSpec", "PATHEXT", "NUMBER_OF_PROCESSORS", "PROCESSOR_ARCHITECTURE", "LANG"]
        } else {
            vec!["LANG", "LC_ALL", "LC_CTYPE"]
        };
        if download {
            kept.extend(["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy", "NO_PROXY", "no_proxy"]);
        }
        let mut env: Vec<(String, OsString)> = kept.into_iter().filter_map(|k| Some((k.to_owned(), std::env::var_os(k)?))).collect();
        let path = if cfg!(windows) {
            let root = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\Windows"));
            std::env::join_paths([root.join("System32"), root]).unwrap_or_default()
        } else {
            OsString::from("/usr/bin:/bin:/usr/sbin:/sbin")
        };
        env.push(("PATH".into(), path));
        let tmp = self.root.join("tmp");
        let _ = std::fs::create_dir_all(&tmp);
        for key in if cfg!(windows) { ["TEMP", "TMP"].as_slice() } else { ["TMPDIR"].as_slice() } {
            env.push(((*key).into(), tmp.clone().into()));
        }
        if let Some(home) = home {
            for key in ["HOME", "CFFIXED_USER_HOME", "USERPROFILE"] {
                env.push((key.into(), home.into()));
            }
            env.extend(
                [("PYTHONDONTWRITEBYTECODE", "1"), ("PYTHONNOUSERSITE", "1"), ("HF_HUB_DISABLE_TELEMETRY", "1"), ("DO_NOT_TRACK", "1")]
                    .map(|(k, v)| (k.to_owned(), OsString::from(v))),
            );
            if !download {
                env.push(("HF_HUB_OFFLINE".into(), "1".into()));
            }
        }
        env
    }

    /// What starts the server of a model with `asked`, its context and its KV cache's bits, on `port`: the program,
    /// its arguments, its folder, its environment, and the address that answers once it has loaded.
    fn server_command(&self, entry: &Entry, asked: (u64, u8), port: u16) -> Result<ServerCommand, String> {
        let engine = self.engine_dir().ok_or("This computer has no engine for local models.")?;
        let (context, kv) = asked;
        let splash = self.catalog.as_ref().is_some_and(|c| c.engine == LocalEngine::Splash);
        Ok(match &entry.source {
            Source::Strata { .. } => {
                let model_dir = self.model_dir(&entry.id);
                let config = strata_config(&model_dir).ok_or("Strata's configuration of the model is not in its folder. Download it again.")?;
                let config = strata_run_config(&config, context);
                (strata_python(&engine), strata_arguments(&config, port), Some(engine), self.strata_environment(&model_dir, false), LocalEngine::Strata)
            }
            Source::Splash { model, revision } => {
                let mut args = splash_arguments(model, revision.as_deref(), port);
                args.extend(["--served-model-name".into(), entry.id.clone().into()]);
                args.extend(splash_settings(context, kv));
                (
                    engine.join("python/bin/python3"),
                    args,
                    Some(engine),
                    self.environment(Some(&self.model_dir(&entry.id).join("home")), false),
                    LocalEngine::Splash,
                )
            }
            Source::Brought { files, .. } if splash => {
                let first = files.first().ok_or("The model has no files.")?;
                let draft = self.held().brought.iter().find(|b| b.id == entry.id).and_then(|b| match &b.prepared {
                    Some(Prepared::Runs { draft, .. }) => draft.clone(),
                    Some(Prepared::Wants(_) | Prepared::Refused(_)) | None => None,
                });
                let args = splash_brought_arguments(first, &entry.id, draft.as_deref(), port, (context, kv));
                (engine.join("python/bin/python3"), args, Some(engine), self.environment(Some(&self.brought_home()), false), LocalEngine::Splash)
            }
            Source::Gguf { files } => {
                let first = self.model_dir(&entry.id).join(&files.first().ok_or("The model has no files.")?.name);
                let args = llama_arguments(&first, &entry.id, port, context, kv);
                (
                    llama_server(&engine).ok_or("llama-server is not in the engine's folder.")?,
                    args,
                    None,
                    self.environment(Some(&self.model_dir(&entry.id)), false),
                    LocalEngine::Llamacpp,
                )
            }
            Source::Brought { files, .. } => {
                let first = files.first().ok_or("The model has no files.")?;
                let args = llama_arguments(first, &entry.id, port, context, kv);
                (
                    llama_server(&engine).ok_or("llama-server is not in the engine's folder.")?,
                    args,
                    None,
                    self.environment(Some(&self.root.join("tmp")), false),
                    LocalEngine::Llamacpp,
                )
            }
        })
    }

    /// Opens the microphone and starts writing what it hears with the model of `local`, and gives the dictation's
    /// number. `tell` is given the words so far as they come, and all of them when it ends; `listened` says whether
    /// any window is left to tell. One that is going is ended first, which its message box is told.
    pub(super) async fn start(&self, entry: &Entry, asked: (u64, u8)) -> Result<Serving, String> {
        let port = free_port()?;
        let (program, arguments, folder, environment, kind) = self.server_command(entry, asked, port)?;
        let process = start_and_wait(
            port,
            &StartSpec {
                label: &entry.name,
                record_dir: &self.root,
                program: &program,
                arguments: &arguments,
                cwd: folder.as_deref(),
                environment: &environment,
                ready_path: engine_spec(kind).ready_path,
                load_limit: LOAD_LIMIT,
                poll: Duration::from_millis(500),
            },
        )
        .await?;
        // The context the server says it serves, which may be less than was asked: Splash's, as this Mac's memory holds.
        let (served, rejected) = served(port, kind).await;
        let context = served.map_or(asked.0, |s| s.min(asked.0));
        Ok(Serving {
            id: entry.id.clone(),
            port,
            asked,
            context,
            output: entry.output.min(context / 4),
            rejected,
            users: 1,
            last: Instant::now(),
            process: Some(process),
        })
    }

    /// Closes the microphone, and gives all that was said once the last of it is written.
    pub(super) async fn stopped(&self, process: Process) {
        process.stop(STOP_GRACE).await;
        let _ = std::fs::remove_file(self.root.join(SERVER));
    }

    /// Stops the server once it has had no turn for `idle`.
    pub(super) async fn keep_stopping_idle(local: Weak<Local>) {
        let every = local.upgrade().map_or(IDLE, |l| l.idle).min(Duration::from_secs(30)).max(Duration::from_millis(50));
        loop {
            tokio::time::sleep(every).await;
            let Some(local) = local.upgrade() else { return };
            let idle = {
                let mut state = local.held();
                let due = state.serving.as_ref().is_some_and(|s| s.users == 0 && s.last.elapsed() >= local.idle);
                if due {
                    state.serving.take().and_then(|mut s| s.process.take())
                } else {
                    None
                }
            };
            if let Some(process) = idle {
                crate::log_info!("local", "stopping the idle model server");
                local.stopped(process).await;
                local.tell(false);
            }
            local.stop_idle_dictation().await;
        }
    }
}
