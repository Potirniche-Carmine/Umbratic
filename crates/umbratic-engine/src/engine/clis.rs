//! CLI detection, updates, usage limits, install/update/sign-out jobs, and extensions cache.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use tokio::sync::{mpsc, Notify};
use tokio::task::JoinHandle;

use super::{held, Answer, Engine, CONNECTED_PROVIDERS, PROVIDERS_CACHE, STILL_BUSY};
use crate::model::{Busy, Extensions, Limit, Provider, ProviderId};
use crate::providers::{self, extensions, Paths};

/// How often the engine looks for newer versions of the CLIs while it runs.
const LOOK_FOR_UPDATES: Duration = Duration::from_secs(10 * 60 * 60);
/// How often the engine refreshes each CLI's plugins, connectors and skills in the background.
const REFRESH_EVERY: Duration = Duration::from_secs(5 * 60 * 60);
/// How quickly a transient plugin listing error is retried instead of staying cached for `REFRESH_EVERY`.
const ERROR_RETRY_EVERY: Duration = Duration::from_secs(30);
/// Minimum interval between manual extensions refreshes for one CLI.
const REFRESH_COOLDOWN: Duration = Duration::from_secs(8);
/// The least time between two askings of one CLI for its limits.
const ASK_LIMITS: Duration = Duration::from_secs(60);

/// What a CLI last listed beyond its own tools, asked for behind the windows so that its page has it at once.
#[derive(Default)]
pub(super) struct Kept {
    /// What its page shows, and every plugin its marketplaces offer, for a search to look through.
    pub(super) listed: Option<extensions::Listed>,
    /// When `listed` was last populated.
    pub(super) listed_at: Option<Instant>,
    /// When the CLI last brought its marketplaces up to date.
    pub(super) refreshed: Option<Instant>,
    /// When a manual refresh was last triggered.
    pub(super) manual_at: Option<Instant>,
    /// It is being asked again behind its page.
    pub(super) asking: bool,
    /// Notified when an in-flight `asking` finishes so callers coalesce instead of spawning duplicate CLI scans.
    pub(super) done: Arc<Notify>,
    /// How many changes were made to it. What was asked before the last of them is out of date.
    pub(super) changes: u64,
}

#[derive(Clone, Copy)]
struct Scan {
    id: ProviderId,
    refresh: bool,
    changes: u64,
    emit: bool,
}

/// Clears `asking` and wakes coalesced waiters even if an async extensions scan is cancelled or errors.
struct AskingGuard<'a> {
    extensions: &'a Mutex<HashMap<ProviderId, Kept>>,
    id: ProviderId,
    active: bool,
}

impl AskingGuard<'_> {
    fn finish<R>(mut self, update: impl FnOnce(&mut Kept) -> R) -> R {
        self.active = false;
        let mut map = held(self.extensions);
        let kept = map.entry(self.id).or_default();
        let out = update(kept);
        kept.asking = false;
        kept.done.notify_waiters();
        out
    }
}

impl Drop for AskingGuard<'_> {
    fn drop(&mut self) {
        if self.active {
            let mut map = held(self.extensions);
            let kept = map.entry(self.id).or_default();
            kept.asking = false;
            kept.done.notify_waiters();
        }
    }
}

/// What the engine is doing with each CLI: installing it, updating it, or waiting for its sign-in. One at a time.
#[derive(Default)]
pub(super) struct Jobs {
    pub(super) running: HashMap<ProviderId, JoinHandle<()>>,
    /// Stdin channels for active sign-in commands that ask for an authentication code.
    pub(super) sign_in_inputs: HashMap<ProviderId, mpsc::UnboundedSender<String>>,
    /// How many jobs have started or ended for each CLI.
    pub(super) changes: HashMap<ProviderId, u64>,
}

impl Jobs {
    pub(super) fn busy(&self, id: ProviderId) -> bool {
        self.running.get(&id).is_some_and(|job| !job.is_finished())
    }

    pub(super) fn start(&mut self, id: ProviderId, job: JoinHandle<()>) {
        *self.changes.entry(id).or_default() += 1;
        self.running.insert(id, job);
    }

    pub(super) fn end(&mut self, id: ProviderId) -> Option<JoinHandle<()>> {
        *self.changes.entry(id).or_default() += 1;
        self.sign_in_inputs.remove(&id);
        self.running.remove(&id)
    }
}

/// The newer version of a CLI, when its maker's newest is later than the one installed.
fn newer(provider: &Provider, newest: &HashMap<ProviderId, String>) -> Option<String> {
    let (installed, newest) = (provider.version.as_ref()?, newest.get(&provider.id)?);
    // A version the CLI printed without a number in it cannot be compared.
    providers::version_in(installed)?;
    providers::later(newest, installed).then(|| newest.clone())
}

fn ttl_of(kept: &Kept) -> Duration {
    if kept.listed.as_ref().is_some_and(|listed| listed.shown.plugins_error.is_some()) {
        ERROR_RETRY_EVERY
    } else {
        REFRESH_EVERY
    }
}

/// Never replace a previously valid plugin catalogue with an empty timeout error.
fn should_keep_prev(kept: &Kept, listed: &extensions::Listed) -> bool {
    listed.shown.plugins_error.is_some()
        && listed.plugins.is_empty()
        && kept.listed.as_ref().is_some_and(|prev| prev.shown.plugins_error.is_none() && !prev.plugins.is_empty())
}

fn sort_limits(limits: &mut [Limit]) {
    limits.sort_by(|a, b| (a.label.is_some(), a.minutes, a.label.as_deref()).cmp(&(b.label.is_some(), b.minutes, b.label.as_deref())));
}

fn merge_detected(mut found: Provider, known: &[Provider], jobs: &Jobs, changes: &HashMap<ProviderId, u64>, newest: &HashMap<ProviderId, String>) -> Provider {
    if let Some(before) = known.iter().find(|before| before.id == found.id) {
        if jobs.busy(found.id) || jobs.changes.get(&found.id) != changes.get(&found.id) {
            return before.clone();
        }
        if (before.installed, before.connection.signed_in, &before.version) == (found.installed, found.connection.signed_in, &found.version) {
            found.error = before.error.clone();
        }
        if found.connection.signed_in {
            found.limits = before.limits.clone();
            found.account = before.account.clone();
            found.limited_until = before.limited_until;
        }
    }
    found.newer = newer(&found, newest);
    found
}

fn cacheable_provider(provider: &Provider) -> Provider {
    let mut clean = provider.clone();
    (clean.busy, clean.link, clean.needs_code, clean.sign_in_code, clean.error, clean.limited_until) = (None, None, false, None, None, None);
    clean.limits.clear();
    clean
}

impl Engine {
    /// Preloads each CLI's limits and extensions and periodically looks for newer CLI versions and marketplace updates.
    pub async fn keep_looking_for_updates(self: Arc<Self>) {
        let paths = self.ready().await;
        for id in ProviderId::ALL {
            self.ask_limits(id);
        }
        let mut last_updates: Option<Instant> = None;
        loop {
            let look = self.settings().is_ok_and(|settings| settings.check_updates);
            for id in ProviderId::ALL {
                self.renew_one(id, look).await;
            }
            if look && last_updates.is_none_or(|when| when.elapsed() >= LOOK_FOR_UPDATES) {
                self.look_for_updates(paths).await;
                last_updates = Some(Instant::now());
            }
            tokio::time::sleep(REFRESH_EVERY).await;
        }
    }

    /// Returns cached extensions immediately when fresh, coalesces onto an in-flight preload, or lists once.
    pub(super) async fn extensions_cached(self: &Arc<Self>, id: ProviderId, paths: &Paths) -> Answer<Extensions> {
        enum Action {
            Cached(Extensions, bool),
            Wait(Arc<Notify>),
            Fetch(u64),
        }
        loop {
            let action = {
                let mut map = held(&self.extensions);
                let kept = map.entry(id).or_default();
                if let Some(listed) = &kept.listed {
                    let stale = kept.listed_at.is_none_or(|when| when.elapsed() >= ttl_of(kept));
                    Action::Cached(listed.shown.clone(), stale)
                } else if kept.asking {
                    Action::Wait(kept.done.clone())
                } else {
                    kept.asking = true;
                    Action::Fetch(kept.changes)
                }
            };
            match action {
                Action::Cached(shown, stale) => {
                    if stale {
                        self.renew(id);
                    }
                    return Ok(shown);
                }
                Action::Wait(done) => {
                    let notified = done.notified();
                    tokio::pin!(notified);
                    notified.as_mut().enable();
                    if held(&self.extensions).get(&id).is_some_and(|kept| kept.listed.is_none() && kept.asking) {
                        notified.await;
                    }
                }
                Action::Fetch(changes) => {
                    let guard = AskingGuard { extensions: &self.extensions, id, active: true };
                    return self.scan_extensions(paths, Some(guard), Scan { id, refresh: false, changes, emit: false }).await;
                }
            }
        }
    }

    fn renew(self: &Arc<Self>, id: ProviderId) {
        let engine = self.clone();
        tokio::spawn(async move { engine.renew_one(id, false).await });
    }

    /// Runs one serialized `extensions::list` scan, stores the result when still current (preserving a valid plugin
    /// catalogue over an empty error), clears `asking`, and optionally emits the `extensions` event.
    async fn scan_extensions(&self, paths: &Paths, guard: Option<AskingGuard<'_>>, scan: Scan) -> Answer<Extensions> {
        let lock = held(&self.extension_locks).entry(scan.id).or_default().clone();
        let _scan = lock.lock().await;
        let listed = match extensions::list(scan.id, paths, scan.refresh).await {
            Ok(listed) => listed,
            Err(error) => {
                if let Some(guard) = guard {
                    guard.finish(|_| {});
                }
                return Err(error);
            }
        };
        let (shown, updated) = self.commit_extensions(guard, scan, listed);
        if scan.emit && updated {
            self.emit("extensions", &shown);
        }
        Ok(shown)
    }

    fn commit_extensions(&self, guard: Option<AskingGuard<'_>>, scan: Scan, listed: extensions::Listed) -> (Extensions, bool) {
        let now = Instant::now();
        let mut shown = listed.shown.clone();
        let mut updated = false;
        let apply = |kept: &mut Kept| {
            if scan.refresh && listed.shown.plugins_error.is_none() {
                kept.refreshed = Some(now);
            }
            if kept.changes != scan.changes {
                if let Some(newer) = kept.listed.as_ref().filter(|_| !scan.emit) {
                    shown = newer.shown.clone();
                }
                return;
            }
            if should_keep_prev(kept, &listed) {
                if let Some(prev) = kept.listed.as_ref() {
                    shown = prev.shown.clone();
                }
            } else {
                kept.listed = Some(listed);
                kept.listed_at = Some(now);
                updated = true;
            }
        };
        if let Some(guard) = guard {
            guard.finish(apply);
        } else {
            let mut map = held(&self.extensions);
            let kept = map.entry(scan.id).or_default();
            apply(kept);
            if updated {
                kept.done.notify_waiters();
            }
        }
        (shown, updated)
    }

    /// Refreshes a CLI's extensions (updating marketplaces), throttled by `REFRESH_COOLDOWN` when cached data exists.
    pub(super) async fn extensions_refresh(&self, id: ProviderId, paths: &Paths) -> Answer<Extensions> {
        let (changes, claim_asking) = {
            let mut map = held(&self.extensions);
            let kept = map.entry(id).or_default();
            if kept.manual_at.is_some_and(|when| when.elapsed() < REFRESH_COOLDOWN) {
                if let Some(listed) = &kept.listed {
                    return Ok(listed.shown.clone());
                }
            }
            kept.manual_at = Some(Instant::now());
            kept.changes += 1;
            let claim = !std::mem::replace(&mut kept.asking, true);
            (kept.changes, claim)
        };
        let guard = claim_asking.then(|| AskingGuard { extensions: &self.extensions, id, active: true });
        self.scan_extensions(paths, guard, Scan { id, refresh: true, changes, emit: true }).await
    }

    /// Asks a CLI now for its plugins, connectors and skills, updating the cache when `changed` or empty.
    pub(super) async fn list(&self, id: ProviderId, paths: &Paths, changed: bool) -> Answer<Extensions> {
        let lock = held(&self.extension_locks).entry(id).or_default().clone();
        let _scan = lock.lock().await;
        let listed = extensions::list(id, paths, false).await?;
        let now = Instant::now();
        let mut map = held(&self.extensions);
        let kept = map.entry(id).or_default();
        if changed || kept.listed.is_none() {
            kept.listed = Some(listed);
            kept.listed_at = Some(now);
        }
        Ok(kept.listed.as_ref().expect("just inserted").shown.clone())
    }

    async fn renew_one(&self, id: ProviderId, refresh: bool) {
        if !held(&self.providers).iter().any(|known| known.id == id && known.installed) {
            return;
        }
        let (refresh, changes) = {
            let mut map = held(&self.extensions);
            let kept = map.entry(id).or_default();
            let had_error = kept.listed.as_ref().is_some_and(|listed| listed.shown.plugins_error.is_some());
            if !refresh && kept.listed.is_some() && kept.listed_at.is_some_and(|when| when.elapsed() < ttl_of(kept)) {
                return;
            }
            if refresh && !had_error && kept.refreshed.is_some_and(|when| when.elapsed() < REFRESH_EVERY) {
                return;
            }
            if std::mem::replace(&mut kept.asking, true) {
                return;
            }
            (refresh && kept.refreshed.is_none_or(|when| when.elapsed() >= REFRESH_EVERY), kept.changes)
        };
        let guard = AskingGuard { extensions: &self.extensions, id, active: true };
        let _ = self.scan_extensions(self.paths(), Some(guard), Scan { id, refresh, changes, emit: true }).await;
    }

    /// Records any currently signed-in CLIs in SQLite and stamps `was_connected` on each provider.
    fn sync_connected_history(&self, providers: &mut [Provider]) {
        let to_save = {
            let mut set = held(&self.connected_providers);
            let mut added = false;
            for provider in providers.iter_mut() {
                if provider.connection.signed_in && set.insert(provider.id) {
                    added = true;
                }
                provider.connection.was_connected = provider.connection.signed_in || set.contains(&provider.id);
            }
            added.then(|| {
                let mut list: Vec<ProviderId> = set.iter().copied().collect();
                list.sort_by_key(|id| id.as_str());
                serde_json::to_string(&list).ok()
            })
        };
        if let Some(Some(serialized)) = to_save {
            let _ = self.store.set_setting(CONNECTED_PROVIDERS, &serialized);
        }
    }

    pub(super) async fn look_for_providers(&self, paths: &Paths) {
        let changes = held(&self.jobs).changes.clone();
        // Each on the heap: five of these futures side by side exceed a worker thread's stack in debug builds.
        let found = join_all(ProviderId::ALL.map(|id| Box::pin(providers::detect(id, paths)))).await;
        let cacheable = {
            let jobs = held(&self.jobs);
            let newest = held(&self.newest);
            let mut known = held(&self.providers);
            let mut next: Vec<Provider> = found.into_iter().map(|p| merge_detected(p, &known, &jobs, &changes, &newest)).collect();
            self.sync_connected_history(&mut next);
            let cacheable: Vec<Provider> = next.iter().map(cacheable_provider).collect();
            *known = next;
            cacheable
        };
        if let Ok(raw) = serde_json::to_string(&cacheable) {
            let _ = self.store.set_setting(PROVIDERS_CACHE, &raw);
        }
    }

    pub(super) async fn look_for_updates(&self, paths: &Paths) {
        let installed: Vec<ProviderId> = held(&self.providers).iter().filter(|p| p.installed).map(|p| p.id).collect();
        let said = join_all(installed.iter().map(|id| providers::newest(*id, paths))).await;
        {
            let mut newest = held(&self.newest);
            newest.extend(installed.into_iter().zip(said).filter_map(|(id, version)| Some((id, version?))));
            for known in held(&self.providers).iter_mut() {
                known.newer = newer(known, &newest);
            }
        }
        self.changed();
    }

    /// Replaces what is known of one CLI and tells the windows.
    pub(super) fn found(&self, mut provider: Provider) {
        provider.newer = newer(&provider, &held(&self.newest));
        self.sync_connected_history(std::slice::from_mut(&mut provider));
        self.provider(provider.id, |known| {
            if provider.connection.signed_in {
                provider.limits = std::mem::take(&mut known.limits);
                provider.account = known.account.take();
                provider.limited_until = known.limited_until;
            }
            *known = provider;
        });
    }

    /// Keeps what a CLI said of its limits, shortest window first, and shows it.
    pub(super) fn limits(&self, id: ProviderId, mut limits: Vec<Limit>, whole: bool) {
        let Some(known) = held(&self.providers).iter().find(|k| k.id == id && k.connection.signed_in).map(|k| k.limits.clone()) else { return };
        if !whole {
            let extra: Vec<Limit> = known
                .iter()
                .filter(|kept| limits.iter().all(|said| (said.minutes, said.label.as_deref()) != (kept.minutes, kept.label.as_deref())))
                .cloned()
                .collect();
            limits.extend(extra);
        }
        sort_limits(&mut limits);
        if known != limits {
            self.provider(id, |known| known.limits = limits);
        }
    }

    /// Asks a CLI for its account and its limits, at most once a minute.
    pub(super) fn ask_limits(self: &Arc<Self>, id: ProviderId) {
        if !providers::tells_limits(id) || !held(&self.providers).iter().any(|k| k.id == id && k.connection.signed_in) {
            return;
        }
        let wait = {
            let mut asked = held(&self.asked);
            let (last, waiting) = asked.entry(id).or_default();
            if std::mem::replace(waiting, true) {
                return;
            }
            last.map_or(Duration::ZERO, |last| ASK_LIMITS.saturating_sub(last.elapsed()))
        };
        let engine = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            engine.read_limits(id).await;
        });
    }

    pub(super) async fn read_limits(&self, id: ProviderId) {
        held(&self.asked).insert(id, (Some(Instant::now()), false));
        let (account, mut limits) = providers::account(id, self.paths()).await;
        if let Some(next_limits) = limits.as_mut() {
            sort_limits(next_limits);
        }
        let changed = {
            let mut providers = held(&self.providers);
            let Some(known) = providers.iter_mut().find(|k| k.id == id && k.connection.signed_in) else { return };
            let mut changed = false;
            if let Some(next_limits) = limits.filter(|next| known.limits != *next) {
                known.limits = next_limits;
                changed = true;
            }
            if account.is_some() && known.account != account {
                known.account = account;
                changed = true;
            }
            changed
        };
        if changed {
            self.changed();
        }
    }

    pub(super) fn provider(&self, id: ProviderId, change: impl FnOnce(&mut Provider)) {
        if let Some(known) = held(&self.providers).iter_mut().find(|known| known.id == id) {
            change(known);
        }
        self.changed();
    }

    /// Installs a CLI, brings it up to date, or signs it out, then looks at it again.
    pub(super) fn tend(self: &Arc<Self>, id: ProviderId, busy: Busy) -> Answer<()> {
        let mut jobs = held(&self.jobs);
        if jobs.busy(id) {
            return Err(STILL_BUSY.to_owned());
        }
        self.provider(id, |known| {
            (known.busy, known.link, known.needs_code, known.sign_in_code, known.error) = (Some(busy), None, false, None, None);
        });
        let engine = self.clone();
        let job = tokio::spawn(async move {
            let paths = engine.paths();
            let done = match busy {
                Busy::Installing => providers::install(id, paths).await,
                Busy::SigningOut => providers::sign_out(id, paths).await,
                Busy::Updating | Busy::SigningIn => providers::update(id, paths).await,
            };
            // An installer may have put the CLI in a place it has just added to the person's PATH.
            paths.look_again().await;
            let mut found = providers::detect(id, paths).await;
            found.error = match done {
                Err(why) => Some(why),
                Ok(()) if !found.installed => Some(format!("The installer ended, but `{}` is still not on this computer.", found.cli)),
                Ok(()) if busy == Busy::SigningOut && found.connection.signed_in => Some(format!("{} says it is still signed in.", found.name)),
                Ok(()) => None,
            };
            if busy == Busy::SigningOut {
                held(&engine.asked).remove(&id);
            }
            held(&engine.jobs).end(id);
            engine.found(found);
        });
        jobs.start(id, job);
        Ok(())
    }
}
