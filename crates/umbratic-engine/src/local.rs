//! Local models: open models that run on this computer, through OpenCode, with nothing leaving it while they run.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::Notify;

mod catalog;
mod dictation;
mod install;
mod scan;
mod server;
#[cfg(all(test, unix))]
mod tests;

pub use catalog::{
    chosen, chosen_with, contexts, default_context, fit, has, kvs, llama_models, llama_release, needs, offered, offered_contexts, room, splash_models,
    splash_release, strata_models, strata_release, strata_runs, support, Adapter, Catalog, Entry, File, Release, Source, DEFAULT_CONTEXT, DEFAULT_KV,
    DEFAULT_LARGE_CONTEXT,
};
pub use scan::{graphics_memory, id_from};
pub use server::Lease;

use crate::gguf;
use crate::model::{
    LocalEngine, LocalEngineState, LocalFit, LocalModel, LocalModelSettings, LocalModels, LocalRun, LocalState, LocalStep, LocalSupport, Model, Provider,
    ProviderId,
};
use crate::providers;

use catalog::{engine_spec, kept_release, later, version, STRATA_OWN, STRATA_SMALLEST_CARD};
use install::{on_disk, size_of, Step};
use scan::{list_devices, llama_server, scan, splash_efforts, split_part, unique, Brought, Prepared};
use server::Serving;

/// The provider OpenCode is told the local models are of: a model is `umbratic/<id>` among OpenCode's.
pub const PROVIDER: &str = "umbratic";
/// How long a server is kept running without a turn (15 minutes, keeping KV cache warm across coding turns).
pub const IDLE: Duration = Duration::from_secs(15 * 60);
/// How long a model may take to load: a model of 36 GB read from a slow disk takes minutes.
const LOAD_LIMIT: Duration = Duration::from_secs(30 * 60);
/// How long a server is given to stop by itself before it is made to.
const STOP_GRACE: Duration = Duration::from_secs(10);
/// How long a download may get no further before it is stopped and started again: a request the network left
/// hanging otherwise holds it for half an hour.
const STALL: Duration = Duration::from_secs(3 * 60);
/// How many times in a row a download may be started again without getting any further before it fails.
const STALL_RESTARTS: u32 = 3;
const GIB: u64 = 1 << 30;
/// The reasoning efforts both engines take in a request, least first. A model whose own efforts are not known, one
/// the person brought or any that llama.cpp runs, is offered them all: Splash reads one its chat template does not tell
/// apart as the nearest it does, and so does llama.cpp, but for those the template refuses (`Lease::provider`).
const EFFORTS: [&str; 6] = ["none", "low", "medium", "high", "xhigh", "max"];
/// The efforts Strata's server takes as a request's `reasoning_effort`.
const STRATA_EFFORTS: [&str; 4] = ["none", "low", "medium", "high"];
/// Where the engines' makers publish their releases.
const GITHUB: &str = "https://api.github.com";
/// The engine's own place among the downloads while it is brought up to date: how far it is, and why it failed.
const ENGINE: &str = ".engine";
/// In the root: the release the person brought the engine up to.
const CHOSEN: &str = "engine.json";
const READY: &str = ".ready";
const SERVER: &str = "server.json";
/// What the server running now printed, from its start.
const SERVER_LOG: &str = "server.log";
/// In a model's folder while Splash installs it: the installer's process.
const INSTALLER: &str = "installer.json";

/// How a download stands.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Progress {
    pub(super) done: u64,
    pub(super) total: u64,
    pub(super) step: Option<LocalStep>,
}

enum ModelLife {
    Absent { done: u64, total: u64 },
    Downloading { step: Option<LocalStep>, done: u64, total: u64 },
    Ready { size: u64 },
    Failed { done: u64, total: u64, error: String },
}

enum RunState {
    Unloaded,
    Loaded,
    InUse,
}

struct ListCtx<'a> {
    engine: LocalEngine,
    support: &'a LocalSupport,
    state: &'a State,
}

impl ListCtx<'_> {
    fn model(&self, entry: &Entry, life: ModelLife, imported: bool) -> LocalModel {
        let settings = self.state.settings.get(&entry.id);
        let (context, kv) = chosen_with(entry, self.engine, self.support, settings);
        let needed = needs(entry, self.engine, context, kv);
        let (state, done, total, step, error) = match life {
            ModelLife::Absent { done, total } => (LocalState::Absent, done, total, None, None),
            ModelLife::Downloading { step, done, total } => (LocalState::Downloading, done, total, step, None),
            ModelLife::Ready { size } => (LocalState::Ready, size, size, None, None),
            ModelLife::Failed { done, total, error } => (LocalState::Failed, done, total, None, Some(error)),
        };
        let (loaded, in_use) = match self.state.run_state(&entry.id) {
            RunState::Unloaded => (false, false),
            RunState::Loaded => (true, false),
            RunState::InUse => (true, true),
        };
        LocalModel {
            id: entry.id.clone(),
            name: entry.name.clone(),
            model: format!("{PROVIDER}/{}", entry.id),
            size: entry.size,
            imported,
            detail: match &entry.source {
                Source::Brought { detail, .. } => detail.clone(),
                Source::Splash { .. } | Source::Gguf { .. } | Source::Strata { .. } => None,
            },
            needs: needed,
            fit: fit(entry, self.engine, self.support, needed),
            context,
            max_context: entry.context,
            contexts: offered_contexts(entry),
            kv,
            kvs: kvs(entry),
            output: entry.output.min(context / 4),
            state,
            done,
            total,
            step,
            error,
            run: LocalRun { loaded, in_use },
            subagents: settings.and_then(|s| s.subagents).unwrap_or(true),
        }
    }
}

enum Job {
    Running {
        progress: Progress,
        task: Option<tokio::task::AbortHandle>,
        /// When the interface was last told how it goes.
        told: Option<Instant>,
        /// A file being brought into the models folder: its name and size, listed until it is there.
        import: Option<(String, u64)>,
        /// Stops a copy, which runs on a thread of its own.
        stop: Arc<std::sync::atomic::AtomicBool>,
    },
    Failed {
        error: String,
        /// A file that did not come into the models folder: its name and size.
        lost: Option<(String, u64)>,
    },
}

#[derive(Default)]
struct State {
    jobs: HashMap<String, Job>,
    serving: Option<Serving>,
    /// The models brought into the models folder, as last looked at (`scan`).
    brought: Vec<Brought>,
    /// The memory of the graphics card llama.cpp runs on, once it listed the devices (`--list-devices`).
    graphics: Option<u64>,
    /// How each model runs, as set in Settings.
    settings: std::collections::BTreeMap<String, LocalModelSettings>,
    /// The release the person brought the engine up to (`engine.json`), used while it is later than the catalog's.
    chosen: Option<Release>,
    /// The newest release the engine's makers publish, once they were asked (`check_engine`).
    newest: Option<Release>,
    /// They are being asked now.
    checking: bool,
    /// Where they are asked, when not GitHub.
    published: Option<String>,
}

impl State {
    fn is_running(&self, id: &str) -> bool {
        matches!(self.jobs.get(id), Some(Job::Running { .. }))
    }
    fn any_running(&self) -> bool {
        self.jobs.values().any(|j| matches!(j, Job::Running { .. }))
    }
    fn running_progress(&self, id: &str) -> Option<Progress> {
        match self.jobs.get(id) {
            Some(Job::Running { progress, .. }) => Some(*progress),
            _ => None,
        }
    }
    fn failed_error(&self, id: &str) -> Option<String> {
        match self.jobs.get(id) {
            Some(Job::Failed { error, .. }) => Some(error.clone()),
            _ => None,
        }
    }
    fn run_state(&self, id: &str) -> RunState {
        match self.serving.as_ref().filter(|s| s.id == id) {
            None => RunState::Unloaded,
            Some(s) if s.users > 0 => RunState::InUse,
            Some(_) => RunState::Loaded,
        }
    }
}

type Told = Box<dyn Fn(bool) + Send + Sync>;

pub struct Local {
    root: PathBuf,
    catalog: Option<Catalog>,
    support: LocalSupport,
    idle: Duration,
    /// How long a download may get no further (`STALL`).
    stall: Duration,
    state: Mutex<State>,
    /// One turn at a time decides which server runs, and starts it.
    starting: tokio::sync::Mutex<()>,
    /// Told when a turn stops using the server.
    freed: Notify,
    /// The engine is fetched once, whichever download needs it first.
    fetching_engine: tokio::sync::Mutex<()>,
    /// Told when what `list` says changed: with true when a model became ready or was removed.
    told: OnceLock<Told>,
    /// What takes dictation on this computer; none where llama.cpp is not published.
    listens: Option<dictation::Listens>,
    /// The server that transcribes, while it runs. Held while it starts, so that one does.
    listening: tokio::sync::Mutex<Option<dictation::Listening>>,
}

/// The local models of this run of the engine, which OpenCode's turns and its listing reach.
static SHARED: RwLock<Option<Arc<Local>>> = RwLock::new(None);

/// The local models the engine set up, once it has.
pub fn shared() -> Option<Arc<Local>> {
    SHARED.read().unwrap_or_else(|p| p.into_inner()).clone()
}

/// Makes `local` the one OpenCode's turns and listing reach.
pub fn share(local: Arc<Local>) {
    *SHARED.write().unwrap_or_else(|p| p.into_inner()) = Some(local);
}

/// The model of a turn's `model` when it names a local one: "umbratic/qwen4-35b-a3b".
pub fn named(model: &str) -> Option<&str> {
    model.strip_prefix(PROVIDER)?.strip_prefix('/').filter(|id| !id.is_empty())
}

/// Whether OpenCode has `session` among those it keeps in Umbratic's data folder for local models (the `data` folder
/// of `sandbox::private_folders`). OpenCode takes a session it does not have as a new one, empty, so a chat whose
/// session is elsewhere (begun before these folders were) would go on without its brief. Its store is read as it is
/// today; one that cannot be read that way is taken to have it.
pub fn opencode_keeps(data: &Path, session: &str) -> bool {
    let store = data.join("opencode").join("data").join("opencode").join("opencode.db");
    if !store.is_file() {
        return false;
    }
    let Ok(db) = rusqlite::Connection::open_with_flags(&store, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX) else {
        return true;
    };
    let mut known = false;
    for table in ["session_v2", "session"] {
        match db.query_row(&format!("SELECT 1 FROM {table} WHERE id = ?1"), [session], |_| Ok(())) {
            Ok(()) => return true,
            Err(rusqlite::Error::QueryReturnedNoRows) => known = true,
            Err(_) => {}
        }
    }
    !known
}

/// Lists the local models that are ready among OpenCode's, in place of those listed before, once OpenCode is
/// installed: it runs them.
pub fn list_in(provider: &mut Provider) {
    if provider.id != ProviderId::OpenCode {
        return;
    }
    let ready = if provider.installed { shared().map(|l| l.ready_models()).unwrap_or_default() } else { Vec::new() };
    list_ready(provider, ready);
}

fn list_ready(provider: &mut Provider, ready: Vec<Model>) {
    provider.models.retain(|m| !m.local);
    provider.models.extend(ready);
}

impl Local {
    pub fn new(root: PathBuf, catalog: Option<Catalog>) -> Arc<Local> {
        Self::with_idle(root, catalog, IDLE)
    }
    pub fn with_idle(root: PathBuf, catalog: Option<Catalog>, idle: Duration) -> Arc<Local> {
        Self::with_limits(root, catalog, idle, STALL)
    }
    fn with_limits(root: PathBuf, catalog: Option<Catalog>, idle: Duration, stall: Duration) -> Arc<Local> {
        Self::made(root, catalog, idle, stall, dictation::offered())
    }

    fn made(root: PathBuf, catalog: Option<Catalog>, idle: Duration, stall: Duration, listens: Option<dictation::Listens>) -> Arc<Local> {
        let support = support(catalog.as_ref());
        let local = Arc::new(Local {
            root,
            catalog,
            support,
            idle,
            stall,
            state: Mutex::default(),
            starting: tokio::sync::Mutex::new(()),
            freed: Notify::new(),
            fetching_engine: tokio::sync::Mutex::new(()),
            told: OnceLock::new(),
            listens,
            listening: tokio::sync::Mutex::new(None),
        });
        local.keeps_chosen();
        // Before any server of this run starts, so that its record is not taken for one left behind.
        local.tidy();
        local.rescan();
        local.lists_devices();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(Self::keep_stopping_idle(Arc::downgrade(&local)));
            local.brings_engine_along();
        }
        local
    }

    pub fn when_changed(&self, told: impl Fn(bool) + Send + Sync + 'static) {
        let _ = self.told.set(Box::new(told));
    }
    fn tell(&self, ready_changed: bool) {
        if let Some(told) = self.told.get() {
            told(ready_changed);
        }
    }
    fn held(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// As an entry the engine runs: its weights are its files, its context what its header says.
    fn entry(&self, id: &str) -> Option<Entry> {
        let engine = self.catalog.as_ref().map(|c| c.engine);
        self.catalog.as_ref()?.models.iter().find(|e| e.id == id).cloned().or_else(|| self.held().brought.iter().find(|b| b.id == id).map(|b| b.entry(engine)))
    }

    /// The release of the engine in use: the one the person brought it up to while that is later than the one
    /// Umbratic comes with, else that one.
    fn release(&self) -> Option<Release> {
        let tested = &self.catalog.as_ref()?.release;
        Some(self.held().chosen.clone().filter(|c| later(version(c), version(tested))).unwrap_or_else(|| tested.clone()))
    }

    fn engine_dir(&self) -> Option<PathBuf> {
        Some(self.root.join("engines").join(self.release()?.name))
    }
    fn engine_ready(&self) -> bool {
        self.engine_dir().is_some_and(|d| d.join(READY).is_file())
    }
    /// The folder all models are in.
    pub fn models_dir(&self) -> PathBuf {
        self.root.join("models")
    }
    fn model_dir(&self, id: &str) -> PathBuf {
        self.models_dir().join(id)
    }
    /// The HOME Splash runs the brought models with, inside the models folder: it keeps what Splash prepares of them,
    /// and their draft models.
    fn brought_home(&self) -> PathBuf {
        self.models_dir().join(".splash")
    }

    /// Whether a model is here to run: one Umbratic offers once downloaded, one brought once Splash did not refuse it.
    fn model_ready(&self, id: &str) -> bool {
        if self.catalog.as_ref().is_some_and(|c| c.models.iter().any(|e| e.id == id)) {
            return self.model_dir(id).join(READY).is_file();
        }
        if self.catalog.as_ref().is_some_and(|c| !engine_spec(c.engine).supports_brought) {
            return false;
        }
        let state = self.held();
        // One still coming in, or being made ready, is not yet.
        !state.is_running(id)
            && state
                .brought
                .iter()
                .find(|b| b.id == id)
                .is_some_and(|b| b.header.is_ok() && !matches!(b.prepared, Some(Prepared::Refused(_) | Prepared::Wants(_))))
    }

    /// Takes how each model runs, as set in Settings. Says whether that changed.
    pub fn configure(&self, settings: &std::collections::BTreeMap<String, LocalModelSettings>) -> bool {
        let mut state = self.held();
        let changed = &state.settings != settings;
        state.settings = settings.clone();
        changed
    }

    fn settings_of(&self, id: &str) -> Option<LocalModelSettings> {
        self.held().settings.get(id).copied()
    }
    /// Whether the local model `id` is allowed to spawn subagents in direct messages (defaults to `true`).
    pub fn subagents_allowed(&self, id: &str) -> bool {
        self.settings_of(id).and_then(|s| s.subagents).unwrap_or(true)
    }

    /// Looks at the models folder again, for files the person put there or took away. Tells what changed.
    pub fn rescan(&self) {
        let taken: Vec<String> = self.catalog.as_ref().map(|c| c.models.iter().map(|e| e.id.clone()).collect()).unwrap_or_default();
        let before = self.held().brought.clone();
        let now = scan(&self.models_dir(), &taken, &before);
        let changed = now.iter().map(|b| (&b.id, &b.files, &b.stamp)).ne(before.iter().map(|b| (&b.id, &b.files, &b.stamp)));
        self.held().brought = now;
        if changed {
            self.tell(true);
        }
    }

    /// The reasoning efforts a model takes, least first. One Splash installed has those Splash recorded as it did, by
    /// what the model's own chat template makes of them, with "none" first where the model thinks unasked and none
    /// turns that off: empty until it is installed, and where its template tells no efforts apart. One the person
    /// brought, and any that llama.cpp runs, has them all (`EFFORTS`).
    pub fn efforts(&self, entry: &Entry) -> Vec<String> {
        match &entry.source {
            Source::Splash { model, .. } => splash_efforts(&self.model_dir(&entry.id).join("home"), model),
            Source::Brought { .. } | Source::Gguf { .. } => EFFORTS.iter().map(|e| (*e).to_owned()).collect(),
            Source::Strata { .. } => STRATA_EFFORTS.iter().map(|e| (*e).to_owned()).collect(),
        }
    }

    /// The models that are ready, as OpenCode lists them.
    pub fn ready_models(&self) -> Vec<Model> {
        let Some(catalog) = &self.catalog else { return Vec::new() };
        if !self.engine_ready() {
            return Vec::new();
        }
        let support = self.support_now();
        let brought: Vec<Entry> = self.held().brought.iter().map(|b| b.entry(Some(catalog.engine))).collect();
        catalog
            .models
            .iter()
            .chain(&brought)
            .filter(|e| self.model_ready(&e.id))
            .map(|e| Model {
                id: format!("{PROVIDER}/{}", e.id),
                label: e.name.clone(),
                efforts: self.efforts(e),
                context_window: Some(chosen_with(e, catalog.engine, &support, self.settings_of(&e.id).as_ref()).0),
                fast: false,
                default: false,
                local: true,
            })
            .collect()
    }

    /// Whether this computer can run local models, with what it has for them now.
    fn support_now(&self) -> LocalSupport {
        let mut s = self.support.clone();
        // What llama.cpp lists is what it runs on; until it is here, or when it lists none, what Windows says.
        s.graphics = self.held().graphics.filter(|&g| g > 0).unwrap_or(s.graphics);
        s
    }

    pub(super) fn spawn_job<F, Fut>(self: &Arc<Self>, id: &str, progress: Progress, import: Option<(String, u64)>, run: F)
    where
        F: FnOnce(Arc<Local>, Arc<std::sync::atomic::AtomicBool>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<(), String>> + Send + 'static,
    {
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.held().jobs.insert(id.to_owned(), Job::Running { progress, task: None, told: None, import, stop: stop.clone() });
        let (local, task_id) = (self.clone(), id.to_owned());
        let task = tokio::spawn(async move {
            let done = run(local.clone(), stop).await;
            local.finished(&task_id, done);
        });
        if let Some(Job::Running { task: slot, .. }) = self.held().jobs.get_mut(id) {
            *slot = Some(task.abort_handle());
        }
        // The list says the model is loaded.
        self.tell(false);
    }

    async fn stop_serving(&self, only_id: Option<&str>, busy_err: impl FnOnce(&str) -> String) -> Result<bool, String> {
        let _deciding = self.starting.lock().await;
        let process = {
            let mut state = self.held();
            match &state.serving {
                Some(s) if only_id.is_none_or(|id| s.id == id) && s.users > 0 => return Err(busy_err(&s.id)),
                Some(s) if only_id.is_none_or(|id| s.id == id) => state.serving.take().and_then(|mut s| s.process.take()),
                _ => None,
            }
        };
        if let Some(process) = process {
            self.stopped(process).await;
            return Ok(true);
        }
        Ok(false)
    }

    pub fn list(&self) -> LocalModels {
        let (engine_ready, support, folder, dictation) =
            (self.engine_ready(), self.support_now(), self.models_dir().to_string_lossy().into_owned(), self.dictation());
        let Some(catalog) = &self.catalog else {
            return LocalModels { support, folder, engine_ready: false, engine_size: 0, engine: None, models: Vec::new(), dictation };
        };
        let engine = catalog.engine;
        let state = self.held();
        let ctx = ListCtx { engine, support: &support, state: &state };
        let mut models: Vec<LocalModel> = catalog
            .models
            .iter()
            .map(|entry| {
                let life = match state.jobs.get(&entry.id) {
                    Some(Job::Running { progress, .. }) => ModelLife::Downloading { step: progress.step, done: progress.done, total: progress.total },
                    _ if engine_ready && self.model_dir(&entry.id).join(READY).is_file() => ModelLife::Ready { size: entry.size },
                    Some(Job::Failed { error, .. }) => {
                        ModelLife::Failed { done: on_disk(&self.model_dir(&entry.id)).min(entry.size), total: entry.size, error: error.clone() }
                    }
                    None => ModelLife::Absent { done: on_disk(&self.model_dir(&entry.id)).min(entry.size), total: entry.size },
                };
                ctx.model(entry, life, false)
            })
            .collect();
        for brought in &state.brought {
            let entry = brought.entry(Some(engine));
            let refused = match (&brought.header, &brought.prepared) {
                _ if !engine_spec(engine).supports_brought => Some(STRATA_OWN.to_owned()),
                (Err(why), _) | (_, Some(Prepared::Refused(why))) => Some(why.clone()),
                _ => state.failed_error(&entry.id),
            };
            let life = match (state.running_progress(&entry.id), refused) {
                (Some(p), _) => ModelLife::Downloading { step: p.step, done: p.done, total: p.total },
                (None, Some(error)) => ModelLife::Failed { done: entry.size, total: entry.size, error },
                // Wanting the engine or its draft, Download fetches it.
                (None, None) if !engine_ready || matches!(brought.prepared, Some(Prepared::Wants(_))) => ModelLife::Absent { done: 0, total: entry.size },
                (None, None) => ModelLife::Ready { size: entry.size },
            };
            models.push(ctx.model(&entry, life, true));
        }
        // A file still on its way into the folder, or one that failed before it arrived.
        for (id, job) in &state.jobs {
            if models.iter().any(|m| &m.id == id) {
                continue;
            }
            let (name, size, life) = match job {
                Job::Running { progress, import: Some((n, sz)), .. } => {
                    (n, *sz, ModelLife::Downloading { step: progress.step, done: progress.done, total: progress.total })
                }
                Job::Failed { error, lost: Some((n, sz)) } => (n, *sz, ModelLife::Failed { done: 0, total: *sz, error: error.clone() }),
                Job::Running { import: None, .. } | Job::Failed { lost: None, .. } => continue,
            };
            let entry = Brought { id: id.clone(), name: name.clone(), files: Vec::new(), size, header: Err(String::new()), prepared: None, stamp: Vec::new() }
                .entry(Some(engine));
            models.push(ctx.model(&entry, life, true));
        }
        let chosen = state.chosen.clone().filter(|c| later(version(c), version(&catalog.release)));
        let release = chosen.as_ref().unwrap_or(&catalog.release);
        let updating = state.running_progress(ENGINE);
        let engine_state = LocalEngineState {
            version: version(release).to_owned(),
            tested: version(&catalog.release).to_owned(),
            latest: state.newest.as_ref().map(|n| version(n).to_owned()),
            newer: state.newest.as_ref().is_some_and(|n| later(version(n), version(release))),
            checking: state.checking,
            updating: updating.is_some(),
            done: updating.map_or(0, |p| p.done),
            total: updating.map_or(0, |p| p.total),
            error: state.failed_error(ENGINE),
        };
        LocalModels { support, folder, engine_ready, engine_size: release.size, engine: Some(engine_state), models, dictation }
    }

    /// Starts downloading a model, and the engine first if it is not here yet; for a brought one, the engine and the
    /// draft Splash runs it with when they are not here. How it goes is told as it goes.
    pub fn download(self: &Arc<Self>, id: &str) -> Result<(), String> {
        let entry = self.entry(id).ok_or("Umbratic does not offer that model.")?;
        if let Some(reason) = &self.support.reason {
            return Err(reason.clone());
        }
        let engine = self.catalog.as_ref().map(|c| c.engine).ok_or("This computer has no engine for local models.")?;
        let brought = matches!(entry.source, Source::Brought { .. });
        if brought && !engine_spec(engine).supports_brought {
            return Err(STRATA_OWN.to_owned());
        }
        let support = self.support_now();
        let (context, kv) = chosen_with(&entry, engine, &support, self.settings_of(id).as_ref());
        let needed = needs(&entry, engine, context, kv);
        if !brought && fit(&entry, engine, &support, needed) == LocalFit::None {
            if engine == LocalEngine::Strata {
                return Err(format!("{} needs a graphics card with at least {} GB of memory.", entry.name, STRATA_SMALLEST_CARD / GIB));
            }
            return Err(format!(
                "{} needs {} GB of memory; this computer has {} GB for models.",
                entry.name,
                needed.div_ceil(GIB),
                has(engine, &support) / GIB
            ));
        }
        if self.engine_ready() && self.model_ready(id) {
            return Ok(());
        }
        {
            let state = self.held();
            if state.is_running(id) {
                return Ok(());
            }
            if state.is_running(ENGINE) {
                return Err(format!("The engine is being updated. Download {} once it is done.", entry.name));
            }
        }
        let total = if brought { 0 } else { entry.size };
        self.spawn_job(id, Progress { done: 0, total, step: Some(LocalStep::Model) }, None, move |local, _| async move {
            let done = if brought { local.fetch_for_brought(&entry).await } else { local.fetch(&entry).await };
            local.lists_devices();
            done
        });
        Ok(())
    }

    /// Takes up the release the person brought the engine up to (`engine.json`), until Umbratic comes with one as new:
    /// then it is forgotten, with its folder.
    fn keeps_chosen(&self) {
        let (Some(catalog), Some(kept)) = (&self.catalog, kept_release(&self.root)) else { return };
        if kept.name.split('-').next() == catalog.release.name.split('-').next() && later(version(&kept), version(&catalog.release)) {
            self.held().chosen = Some(kept);
            return;
        }
        let _ = std::fs::remove_file(self.root.join(CHOSEN));
        if kept.name != catalog.release.name {
            let engines = self.root.join("engines");
            crate::store::remove_own_folder(&engines, &engines.join(&kept.name));
        }
    }

    /// Fetches the engine Umbratic now comes with when a model here ran on an earlier one, so that the model stays
    /// ready, told as an update of the engine is; the earlier one's folder goes once it is here. Not for Strata, whose
    /// setup brings its engine along with its Control (`bring_engine`).
    fn brings_engine_along(self: &Arc<Self>) {
        let (Some(catalog), Some(release)) = (&self.catalog, self.release()) else { return };
        let downloaded = catalog.models.iter().any(|e| self.model_dir(&e.id).join(READY).is_file()) || !self.held().brought.is_empty();
        if catalog.engine == LocalEngine::Strata || !downloaded || self.engine_ready() {
            return;
        }
        let size = release.size;
        self.spawn_job(ENGINE, Progress { done: 0, total: size, step: Some(LocalStep::Engine) }, None, move |local, _| async move {
            let done = local.run_steps(ENGINE, &[Step::EnsureEngine { release: release.clone(), total: size }]).await;
            if done.is_ok() {
                let engines = local.root.join("engines");
                let kind = release.name.split('-').next().unwrap_or_default().to_owned() + "-";
                let old: Vec<PathBuf> = std::fs::read_dir(&engines)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter(|e| {
                        let n = e.file_name().to_string_lossy().into_owned();
                        n.starts_with(&kind) && n != release.name
                    })
                    .map(|e| e.path())
                    .collect();
                for path in old {
                    crate::store::remove_own_folder(&engines, &path);
                }
            }
            done
        });
    }

    /// Asks the engine's makers for their newest release, on a task of its own. What they say, or why they could not
    /// be asked, is told.
    pub fn check_engine(self: &Arc<Self>) {
        let Some(catalog) = &self.catalog else { return };
        let engine = catalog.engine;
        let from = {
            let mut state = self.held();
            if state.checking {
                return;
            }
            state.checking = true;
            if matches!(state.jobs.get(ENGINE), Some(Job::Failed { .. })) {
                state.jobs.remove(ENGINE);
            }
            state.published.clone().unwrap_or_else(|| GITHUB.to_owned())
        };
        self.tell(false);
        let local = self.clone();
        tokio::spawn(async move {
            let newest = local.newest_release(engine, &from).await;
            {
                let mut state = local.held();
                state.checking = false;
                match newest {
                    Ok(release) => state.newest = Some(release),
                    Err(why) => {
                        crate::log_warn!("local", "the engine's newest release was not found: {why}");
                        state.jobs.insert(ENGINE.to_owned(), Job::Failed { error: why, lost: None });
                    }
                }
            }
            local.tell(false);
        });
    }

    /// Brings the engine up to the newest release its makers publish (`check_engine`): fetched, checked against the
    /// SHA-256 they say of it, and unpacked beside the one in use, which stays in use until the new one is there.
    /// Told as it goes like a download. Refused while a model downloads, which may be using the engine, or answers.
    pub fn update_engine(self: &Arc<Self>) -> Result<(), String> {
        let engine = self.catalog.as_ref().map(|c| c.engine).ok_or("This computer has no engine for local models.")?;
        let now = self.release().ok_or("This computer has no engine for local models.")?;
        let newest = {
            let state = self.held();
            let Some(newest) = state.newest.clone().filter(|n| later(version(n), version(&now))) else { return Ok(()) };
            if state.is_running(ENGINE) {
                return Ok(());
            }
            if state.any_running() {
                return Err("A model is downloading. Update the engine once it is done.".to_owned());
            }
            if state.serving.as_ref().is_some_and(|s| s.users > 0) {
                return Err("A local model is answering in a chat. Update the engine once it is done.".to_owned());
            }
            newest
        };
        self.spawn_job(ENGINE, Progress { done: 0, total: newest.size, step: Some(LocalStep::Engine) }, None, move |local, _| async move {
            local.bring_engine(engine, &newest).await
        });
        Ok(())
    }

    /// Goes back to the release Umbratic comes with.
    pub async fn reset_engine(&self) -> Result<(), String> {
        if self.held().any_running() {
            return Err("A download is running. Go back once it is done.".to_owned());
        }
        self.use_engine(None).await?;
        self.held().jobs.remove(ENGINE);
        self.tell(true);
        Ok(())
    }

    /// Changes the release in use to one that is here, or back to the one Umbratic comes with: the server is stopped,
    /// as the next is started by the other release, and the release left is removed unless Umbratic comes with it.
    /// Refused while a turn uses the server.
    pub(super) async fn use_engine(&self, release: Option<&Release>) -> Result<(), String> {
        self.stop_serving(None, |_| "A local model is answering in a chat. Try again once it is done.".to_owned()).await?;
        let before = self.held().chosen.clone();
        let kept = self.root.join(CHOSEN);
        match release {
            Some(release) => {
                let text = serde_json::to_string(release).map_err(|e| format!("The engine could not be kept: {e}."))?;
                std::fs::write(&kept, text).map_err(|e| format!("The engine could not be kept: {e}."))?;
            }
            None => {
                let _ = std::fs::remove_file(&kept);
            }
        }
        self.held().chosen = release.cloned();
        let tested = self.catalog.as_ref().map(|c| c.release.name.as_str());
        if let Some(before) = before.filter(|b| Some(b.name.as_str()) != tested && Some(&b.name) != release.map(|r| &r.name)) {
            let engines = self.root.join("engines");
            crate::store::remove_own_folder(&engines, &engines.join(&before.name));
        }
        Ok(())
    }

    /// Stops a download, or a file being brought in. What a download fetched stays, and the next goes on from it; a
    /// file's copy is thrown away.
    pub fn cancel(&self, id: &str) {
        let running = {
            let mut s = self.held();
            if s.is_running(id) {
                s.jobs.remove(id)
            } else {
                None
            }
        };
        if let Some(Job::Running { stop, task, .. }) = running {
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            if let Some(task) = task {
                task.abort();
            }
        }
        self.tell(false);
    }

    /// Removes a model from this computer, stopping its download or its server: one Umbratic offers with its folder,
    /// one brought with its files. Refused while a turn uses it.
    pub async fn remove(&self, id: &str) -> Result<(), String> {
        if matches!(self.held().jobs.get(id), Some(Job::Failed { lost: Some(_), .. })) {
            self.held().jobs.remove(id);
            self.tell(false);
            return Ok(());
        }
        let entry = self.entry(id).ok_or("Umbratic does not offer that model.")?;
        let name = entry.name.clone();
        self.cancel(id);
        self.stop_serving(Some(id), |_| format!("{name} is answering in a chat. Remove it once it is done.")).await?;
        let models = self.models_dir();
        match &entry.source {
            Source::Brought { files, .. } => {
                for file in files {
                    // Only a file of the models folder itself.
                    if file.parent() == Some(models.as_path()) {
                        std::fs::remove_file(file).map_err(|e| format!("{} could not be deleted: {e}.", file.display()))?;
                    }
                }
                self.rescan();
            }
            Source::Splash { .. } | Source::Gguf { .. } | Source::Strata { .. } => crate::store::remove_own_folder(&models, &self.model_dir(id)),
        }
        self.held().jobs.remove(id);
        self.tell(true);
        Ok(())
    }

    /// Stops the server of a model that is loaded, which gives its memory back. One that is answering is left: its
    /// turn would fail. A model that is not loaded is as asked already.
    pub async fn unload(&self, id: &str) -> Result<(), String> {
        let name = self.entry(id).map_or_else(|| id.to_owned(), |e| e.name);
        if self.stop_serving(Some(id), |_| format!("{name} is answering in a chat. Unload it once it is done, or stop the agent first.")).await? {
            crate::log_info!("local", "unloading the model as asked");
            self.tell(false);
        }
        Ok(())
    }

    /// Stops the running inference engine (Splash / llama.cpp) and any loaded dictation server, freeing their memory.
    /// Refuses while a chat turn is actively using the loaded model.
    pub async fn unload_engine(&self) -> Result<(), String> {
        let stopped_model = self
            .stop_serving(None, |id| {
                let name = self.entry(id).map_or_else(|| id.to_owned(), |e| e.name);
                format!("{name} is answering in a chat. Unload it once it is done, or stop the agent first.")
            })
            .await?;
        if stopped_model {
            crate::log_info!("local", "unloading the inference engine as asked");
        }
        if stopped_model || self.unload_dictation().await {
            self.tell(false);
        }
        Ok(())
    }

    /// Brings the GGUF file at `from` into the models folder, with the other parts of a split model beside it: a
    /// clone where both are on one APFS volume, which takes no time and no room, else a copy, told as it goes like a
    /// download and stopped with `cancel`. On a Mac Splash then says whether it runs it. Says the id it has; refuses a
    /// file that is no model at once.
    pub fn import(self: &Arc<Self>, from: &Path) -> Result<String, String> {
        if let Some(reason) = &self.support.reason {
            return Err(reason.clone());
        }
        let engine = self.catalog.as_ref().map(|c| c.engine).ok_or("This computer has no engine for local models.")?;
        if !engine_spec(engine).supports_brought {
            return Err(STRATA_OWN.to_owned());
        }
        let name = from.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if !name.to_ascii_lowercase().ends_with(".gguf") {
            return Err("Choose a model's GGUF file: its name ends in .gguf.".to_owned());
        }
        let header = gguf::read(from)?;
        if header.kind.as_deref() == Some("mmproj") || header.architecture == "clip" {
            return Err("It is a vision projector, a part of a model, not a model.".to_owned());
        }
        let folder = from.parent().unwrap_or(Path::new(""));
        let (key, files) = match split_part(&name) {
            Some((prefix, _, count)) => {
                let ext = &name[name.len() - ".gguf".len()..];
                (prefix.to_owned(), (1..=count).map(|i| folder.join(format!("{prefix}-{i:05}-of-{count:05}{ext}"))).collect())
            }
            None => (name[..name.len() - ".gguf".len()].to_owned(), vec![from.to_owned()]),
        };
        if let Some(i) = files.iter().position(|f| !f.is_file()) {
            return Err(format!("Part {} of {} is not beside it.", i + 1, files.len()));
        }
        let models = self.models_dir();
        std::fs::create_dir_all(&models).map_err(|e| format!("The models folder could not be made: {e}."))?;
        if std::fs::canonicalize(folder).ok().zip(std::fs::canonicalize(&models).ok()).is_some_and(|(a, b)| a == b) {
            return Err("It is in the models folder already.".to_owned());
        }
        if files.iter().any(|f| f.file_name().is_some_and(|n| models.join(n).exists())) {
            return Err("A model of that name is in the models folder already.".to_owned());
        }
        let size: u64 = files.iter().map(|f| size_of(f)).sum();
        let display = header.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or(key.clone());
        let id = {
            let state = self.held();
            let mut taken: Vec<String> = self.catalog.as_ref().map(|c| c.models.iter().map(|e| e.id.clone()).collect()).unwrap_or_default();
            taken.extend(state.brought.iter().map(|b| b.id.clone()));
            taken.extend(state.jobs.iter().filter(|(_, j)| matches!(j, Job::Running { .. })).map(|(k, _)| k.clone()));
            unique(id_from(&key), &taken)
        };
        let task_id = id.clone();
        self.spawn_job(&id, Progress { done: 0, total: size, step: Some(LocalStep::Importing) }, Some((display, size)), move |local, stop| async move {
            local.bring(&task_id, &files, stop, size).await?;
            local.rescan();
            if engine == LocalEngine::Splash && local.engine_ready() {
                local.progress(&task_id, Progress { done: size, total: size, step: Some(LocalStep::Checking) });
                local.prepare_brought(&task_id).await.map(|_| ())
            } else {
                Ok(())
            }
        });
        Ok(id)
    }

    /// Asks llama.cpp for the graphics cards it runs on and their memory, once its engine is here, on a thread of its
    /// own; what it finds is told.
    fn lists_devices(self: &Arc<Self>) {
        let Some(catalog) = &self.catalog else { return };
        if catalog.engine != LocalEngine::Llamacpp || !self.engine_ready() || self.held().graphics.is_some() {
            return;
        }
        let Some(server) = self.engine_dir().and_then(|d| llama_server(&d)) else { return };
        let env = self.environment(None, false);
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        let local = self.clone();
        runtime.spawn(async move {
            let graphics = list_devices(&server, &env).await;
            local.held().graphics = Some(graphics);
            local.tell(false);
        });
    }

    fn finished(&self, id: &str, done: Result<(), String>) {
        let (ours, ok, err_msg) = {
            let mut state = self.held();
            let running = if state.is_running(id) { state.jobs.remove(id) } else { None };
            match (running, done) {
                (Some(Job::Running { import, .. }), Err(why)) => {
                    // A file that did not come into the folder is listed with why, until it is taken away.
                    let lost = import.filter(|_| !state.brought.iter().any(|b| b.id == id));
                    state.jobs.insert(id.to_owned(), Job::Failed { error: why.clone(), lost });
                    (true, false, Some(why))
                }
                (Some(Job::Running { .. }), Ok(())) => (true, true, None),
                (Some(Job::Failed { .. }) | None, _) => (false, false, None),
            }
        };
        // A download that was cancelled is over already.
        if ours {
            if let Some(why) = err_msg {
                crate::log_warn!("local", "download of {id} failed: {why}");
            }
            self.tell(ok);
        }
    }

    /// Says how a download goes: to the interface at most twice a second, and always for a new step.
    fn progress(&self, id: &str, next: Progress) {
        let tell = {
            let mut state = self.held();
            let Some(Job::Running { progress, told, .. }) = state.jobs.get_mut(id) else { return };
            let due = progress.step != next.step || told.is_none_or(|t| t.elapsed() >= Duration::from_millis(500));
            *progress = next;
            if due {
                *told = Some(Instant::now());
            }
            due
        };
        if tell {
            self.tell(false);
        }
    }

    /// The server of `id`, started if it is not running, for one turn, with the settings chosen for the model now.
    /// While the server loads, or waits for the turns of another model or of other settings to end, `note` says so.
    pub async fn lease(self: &Arc<Self>, id: &str, mut note: impl FnMut(&str)) -> Result<Lease, String> {
        let entry = self.entry(id).ok_or_else(|| format!("{PROVIDER}/{id} is not a model Umbratic offers on this computer."))?;
        let brought = matches!(entry.source, Source::Brought { .. });
        let arriving = self.held().is_running(id);
        if brought
            && !arriving
            && self.engine_ready()
            && self.catalog.as_ref().is_some_and(|c| c.engine == LocalEngine::Splash)
            && self.held().brought.iter().find(|b| b.id == id).and_then(|b| b.prepared.clone()).is_none()
        {
            note("Loading the model");
            self.prepare_brought(id).await?;
        }
        if !self.engine_ready() || !self.model_ready(id) {
            let why = self.held().brought.iter().find(|k| k.id == id).and_then(|k| match (&k.header, &k.prepared) {
                (Err(why), _) | (_, Some(Prepared::Refused(why))) => Some(why.clone()),
                _ => None,
            });
            return Err(why.unwrap_or_else(|| format!("{} is not downloaded. Download it in Settings first.", entry.name)));
        }
        let engine = self.catalog.as_ref().map(|c| c.engine).unwrap_or(LocalEngine::Llamacpp);
        let support = self.support_now();
        let _deciding = self.starting.lock().await;
        let mut said_waiting = false;
        loop {
            let asked = chosen_with(&entry, engine, &support, self.settings_of(id).as_ref());
            let freed = self.freed.notified();
            tokio::pin!(freed);
            freed.as_mut().enable();
            let efforts = self.efforts(&entry);
            let (waiting, replaced) = {
                let mut state = self.held();
                let alive = state.serving.as_mut().and_then(|s| s.process.as_mut()).is_some_and(|p| matches!(p.child.try_wait(), Ok(None)));
                match state.serving.as_mut() {
                    Some(s) if s.id == id && s.asked == asked && alive => {
                        s.users += 1;
                        let lease = Lease::new(self.clone(), &entry, s, efforts);
                        drop(state);
                        self.tell(false);
                        return Ok(lease);
                    }
                    // Another model, or this one with other settings, waits for its turns to end.
                    Some(s) if s.users > 0 && (s.id != id || s.asked != asked) => (true, None),
                    Some(_) => (false, state.serving.take().and_then(|mut s| s.process.take())),
                    None => (false, None),
                }
            };
            if waiting {
                if !said_waiting {
                    note("Waiting for the model");
                    said_waiting = true;
                }
                freed.await;
                continue;
            }
            if let Some(process) = replaced {
                self.stopped(process).await;
                self.tell(false);
            }
            note("Loading the model");
            let serving = self.start(&entry, asked).await?;
            let lease = Lease::new(self.clone(), &entry, self.held().serving.insert(serving), efforts);
            self.tell(false);
            return Ok(lease);
        }
    }

    /// Which model is being served now, on which port, and how many turns use it.
    pub fn serving(&self) -> Option<(String, u16, usize)> {
        self.held().serving.as_ref().map(|s| (s.id.clone(), s.port, s.users))
    }

    /// Clears what a run of the engine that did not end cleanly left: an unpacking cut short, and a server of its own
    /// still running.
    fn tidy(&self) {
        let engines = self.root.join("engines");
        for entry in std::fs::read_dir(&engines).into_iter().flatten().flatten() {
            if entry.file_name().to_string_lossy().ends_with(".tmp") {
                crate::store::remove_own_folder(&engines, &entry.path());
            }
        }
        self.stop_left(&self.root.join(SERVER), "a model server");
        self.stop_left(&self.dictation_dir().join(SERVER), "dictation's server");
        for model in std::fs::read_dir(self.root.join("models")).into_iter().flatten().flatten() {
            let name = model.file_name().to_string_lossy().into_owned();
            // A file whose bringing in was cut short.
            if name.starts_with('.') && name.ends_with(".part") && model.path().is_file() {
                let _ = std::fs::remove_file(model.path());
                continue;
            }
            self.stop_left(&model.path().join(INSTALLER), "a model's installer");
        }
    }

    /// Stops the process a record names, when it runs one of this folder's engines, and removes the record.
    fn stop_left(&self, record: &Path, what: &str) {
        let left = std::fs::read_to_string(record).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|s| s["pid"].as_u64());
        if let Some(pid) = left.and_then(|p| u32::try_from(p).ok()) {
            let ours = self.root.join("engines").to_string_lossy().into_owned();
            if providers::command_line(pid).is_some_and(|line| line.contains(&ours)) {
                crate::log_info!("local", "stopping {what} an earlier run left");
                providers::stop_left(pid);
            }
        }
        let _ = std::fs::remove_file(record);
    }
}
