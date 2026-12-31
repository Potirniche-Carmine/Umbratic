//! Engine start-up, shutdown, working marker, CLI path readiness, and repository locks.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{broadcast, Notify};

use super::steps::StepWriter;
use super::{held, Answer, Clock, Engine, CONNECTED_PROVIDERS, NEW_CHAT, PROVIDERS_CACHE};
use crate::model::{Provider, ProviderId};
use crate::providers::{self, Paths};
use crate::store::Store;

/// Closes the data folder to the computer's other accounts.
fn only_mine(folder: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    let _ = folder;
}

impl Engine {
    /// Opens the data folder. `ask_shell` is for a start from an app, whose PATH is bare.
    pub fn start(data: &Path, ask_shell: bool) -> Answer<Arc<Engine>> {
        Self::start_with_clock(data, ask_shell, Arc::new(crate::store::now))
    }

    /// Opens the data folder, with automations run by `clock`.
    pub fn start_with_clock(data: &Path, ask_shell: bool, clock: Clock) -> Answer<Arc<Engine>> {
        std::fs::create_dir_all(data).map_err(|error| format!("The data folder {} could not be made: {error}.", data.display()))?;
        only_mine(data);
        let _ = std::fs::write(data.join("engine.version"), format!("{}\n", env!("CARGO_PKG_VERSION")));
        let store = Store::open(&data.join("umbratic.sqlite"))?;
        let approvals = store.approvals()?;
        let connected_providers: HashSet<ProviderId> = store.setting(CONNECTED_PROVIDERS)?.and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default();
        let mut cached_providers: Vec<Provider> = store.setting(PROVIDERS_CACHE)?.and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default();
        for provider in &mut cached_providers {
            (provider.busy, provider.link, provider.needs_code, provider.sign_in_code, provider.error) = (None, None, false, None, None);
        }
        let events = broadcast::channel(4096).0;
        let (steps, steps_rx) = StepWriter::new();
        let engine = Arc::new(Engine {
            data_dir: data.to_path_buf(),
            data_display: data.display().to_string(),
            home: providers::home().display().to_string(),
            store,
            ask_shell,
            paths: tokio::sync::OnceCell::new(),
            providers: Mutex::new(cached_providers),
            connected_providers: Mutex::new(connected_providers),
            newest: Mutex::default(),
            events: events.clone(),
            publishing: Mutex::default(),
            step_watchers: Arc::new(Mutex::default()),
            runs: Mutex::default(),
            workers: Mutex::default(),
            reviews: Mutex::default(),
            team_changed: Notify::new(),
            asks: Mutex::default(),
            approvals: Mutex::new(approvals),
            later: Mutex::default(),
            asked_since: Mutex::default(),
            baselines: Mutex::default(),
            activity: Mutex::default(),
            turns: Mutex::default(),
            jobs: Mutex::default(),
            asked: Mutex::default(),
            extensions: Mutex::default(),
            contexts: Mutex::default(),
            observed_windows: Mutex::default(),
            handoffs: Mutex::default(),
            // Tests keep their browsers in their own data folder, so nothing they do reaches the person's cache.
            playwright_browsers: if cfg!(test) { data.join("ms-playwright") } else { providers::playwright_browsers() },
            browser_cache: Mutex::default(),
            app_update: Mutex::default(),
            chromium: Mutex::default(),
            bridge_port: tokio::sync::OnceCell::new(),
            bridge_grants: Mutex::default(),
            computer_grants: Mutex::default(),
            extension_locks: Mutex::default(),
            merge_locks: Mutex::default(),
            repo_locks: Mutex::default(),
            clock,
            automations_changed: Arc::new(Notify::new()),
            firing: Mutex::new(()),
            local: crate::local::Local::new(data.join("local"), crate::local::offered()),
            dictation: crate::dictation::Dictation::default(),
            fed: crate::dictation::Fed::default(),
            browsers: crate::browser::Browsers::default(),
            previews: Arc::new(crate::previews::Previews::new()),
            computers: crate::computer::Computers::default(),
            shells: crate::shell::Shells::default(),
            remote: crate::remote::Remote::new(data),
            environments: crate::remote::environments::Environments::new(data),
            servers: crate::remote::ssh::Servers::new(events),
            working_marked: AtomicBool::new(false),
            steps,
            streams: Mutex::default(),
            open_write_seq: AtomicU64::new(0),
            archived_opened: Mutex::default(),
        });
        StepWriter::spawn(&engine, steps_rx);
        engine.mark_working(engine.is_working());

        fn on_engine<T>(engine: &Arc<Engine>, cb: fn(&Engine, T)) -> impl Fn(T) {
            let weak = Arc::downgrade(engine);
            move |arg| {
                if let Some(engine) = weak.upgrade() {
                    cb(&engine, arg);
                }
            }
        }
        engine.browsers.when_changed(on_engine(&engine, |e, list: Vec<_>| e.browsers_changed(&list)));
        engine.browsers.when_frame(on_engine(&engine, |e, frame| e.emit_browser_frame(&frame)));
        engine.computers.when_changed(on_engine(&engine, |e, list: Vec<_>| e.computers_changed(&list)));
        engine.computers.when_frame(on_engine(&engine, |e, frame| e.emit_computer_frame(&frame)));
        engine.local.when_changed(on_engine(&engine, |e, ready_changed| e.local_changed(ready_changed)));

        if let Ok(settings) = engine.settings() {
            engine.local.configure(&settings.local_models);
        }
        crate::local::share(engine.local.clone());
        // Warm CLI detection in the background immediately and push a fresh snapshot once live detection finishes;
        // also resume anything that was paused at a usage limit when Umbratic closed.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let paused = engine.clone();
            runtime.spawn(async move {
                paused.ready().await;
                paused.changed();
                paused.wake_paused();
            });
            runtime.spawn(Self::keep_time(Arc::downgrade(&engine)));
            engine.remote.attach(Arc::downgrade(&engine));
        }
        Ok(engine)
    }

    /// Removes orphaned image, worktree and scratch folders on a blocking thread so startup never stalls.
    /// `main.rs` calls it once the engine listens and has printed its address line.
    pub fn clean_up_in_background(self: &Arc<Self>) -> tokio::task::JoinHandle<usize> {
        let engine = self.clone();
        tokio::task::spawn_blocking(move || {
            let cleaned = engine.store.cleanup_orphans();
            if cleaned > 0 {
                crate::log_info!("engine", "removed {cleaned} orphaned attachment/worktree/scratch folder(s) after startup");
            }
            cleaned
        })
    }

    /// Gives a fresh install its first `Default` project without a folder and one empty chat named `New chat`.
    pub fn add_first_channel(&self) -> Answer<()> {
        if let Some((project, chat)) = self.store.add_first_channel("Default", NEW_CHAT)? {
            crate::log_info!("engine", "made the first project {} and chat {}", project.id, chat.id);
        }
        Ok(())
    }

    /// Reads raw bytes and MIME type of a stored image inside Umbratic's `images/` folder.
    pub(crate) fn read_image_bytes(&self, path: &str, max_px: Option<u32>) -> Answer<(Arc<Vec<u8>>, &'static str)> {
        self.store.read_image_bytes(path, max_px)
    }

    /// Reads raw bytes and MIME type of an artifact preview inside Umbratic's `artifacts/` folder.
    pub async fn read_preview_bytes(&self, path: &str, dark: bool) -> Option<(Vec<u8>, &'static str)> {
        let candidate = Path::new(path);
        if !crate::artifacts::holds(&self.data_dir, candidate) {
            return None;
        }
        self.previews.render_bytes(&self.data_dir, candidate, dark).await
    }

    /// Gracefully flushes queued agent steps, SQLite WAL, and runs `PRAGMA optimize` before process exit or restart.
    pub fn shutdown(&self) {
        self.flush_steps_sync(Duration::from_secs(2));
        self.steps.close();
        self.browsers.shutdown();
        self.computers.shutdown();
        self.shells.shutdown();
        let _ = std::fs::remove_file(self.data_dir.join("engine.working"));
        let _ = std::fs::remove_file(self.data_dir.join("engine.version"));
        self.store.close_cleanly();
    }

    /// Whether any lead run, worker, or review is currently running in this engine.
    pub fn is_working(&self) -> bool {
        !held(&self.runs).is_empty() || !held(&self.workers).is_empty() || !held(&self.reviews).is_empty()
    }

    fn mark_working(&self, working: bool) {
        self.working_marked.store(working, Ordering::Release);
        let path = self.data_dir.join("engine.working");
        if working {
            let _ = std::fs::write(&path, "working\n");
        } else {
            let _ = std::fs::remove_file(&path);
        }
    }

    pub(super) fn sync_working_marker(&self) {
        let working = self.is_working();
        if self.working_marked.swap(working, Ordering::AcqRel) != working {
            self.mark_working(working);
        }
    }

    /// Looks for the CLIs, once. What a window asks meanwhile waits here so the first snapshot is true.
    pub async fn ready(&self) -> &Paths {
        self.paths
            .get_or_init(|| async {
                let paths = Paths::resolve(self.ask_shell).await;
                self.look_for_providers(&paths).await;
                paths
            })
            .await
    }

    pub(super) fn paths(&self) -> &Paths {
        self.paths.get().expect("every request waits for `ready`")
    }

    pub(super) fn merge_lock(&self, ws_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        held(&self.merge_locks).entry(ws_id.to_owned()).or_default().clone()
    }

    pub(super) fn repo_lock(&self, path: &Path) -> Arc<tokio::sync::Mutex<()>> {
        let key = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        held(&self.repo_locks).entry(key).or_default().clone()
    }

    pub(super) async fn repo_lock_for_folder(&self, paths: &Paths, folder: &Path) -> Arc<tokio::sync::Mutex<()>> {
        let root = if folder.is_dir() {
            paths
                .git(folder, &["rev-parse", "--show-toplevel"])
                .await
                .ok()
                .filter(|out| out.success)
                .map(|out| PathBuf::from(out.stdout.trim()))
                .filter(|path| path.is_dir())
        } else {
            None
        };
        self.repo_lock(root.as_deref().unwrap_or(folder))
    }
}
