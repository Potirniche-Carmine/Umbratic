//! What runs on this computer: the CLIs, local models, dictation, commands, browsers and windows.

use std::path::PathBuf;
use std::sync::Arc;

use serde::Deserialize;
use serde_json::json;

use super::super::{held, Answer, Engine};
use super::{reply, Reply};
use crate::model::{Busy, ExtensionAction, ExtensionKind, ProviderId};
use crate::providers::{self, extensions};
use crate::{store, worktrees};

/// The longest dictation taken at once: whole from a phone of an older Umbratic, and piece by piece.
const MOST_RECORDING: usize = 16 * 1024 * 1024;
const MOST_PIECE: usize = 3 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(tag = "verb", content = "params", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub(super) enum Providers {
    Refresh { updates: Option<bool> },
    Install { provider: ProviderId },
    Update { provider: ProviderId },
    SignIn { provider: ProviderId },
    SignOut { provider: ProviderId },
    SubmitCode { provider: ProviderId, code: String },
    Cancel { provider: ProviderId },
    Limits { provider: ProviderId },
    Extensions { provider: ProviderId, refresh: Option<bool> },
    Extend { provider: ProviderId, kind: ExtensionKind, action: ExtensionAction, name: String, target: Option<String> },
    Plugins { provider: ProviderId, query: String, most: usize },
}

#[derive(Deserialize)]
#[serde(tag = "verb", content = "params", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub(super) enum Local {
    List {},
    Import { path: PathBuf },
    Download { id: String },
    Cancel { id: String },
    Remove { id: String },
    Unload { id: Option<String> },
    CheckEngine {},
    UpdateEngine {},
    ResetEngine {},
}

#[derive(Deserialize)]
#[serde(tag = "verb", content = "params", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub(super) enum Dictation {
    Download {},
    Remove {},
    Start {},
    Stop { id: u64 },
    Devices {},
    Transcribe { audio: String },
    Feed { id: Option<u64>, audio: String, end: Option<bool> },
}

#[derive(Deserialize)]
#[serde(tag = "verb", content = "params", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub(super) enum Shell {
    Run { channel_id: String, command: String, lang: Option<String> },
    Write { id: String, text: String },
    Stop { id: String },
}

/// `browser.watch` and `computer.watch` are the socket's own (`server.rs`).
#[derive(Deserialize)]
#[serde(tag = "verb", content = "params", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub(super) enum Browser {
    List {},
    Download {},
}

/// Sound a phone sent, held to `most` bytes.
fn sound(audio: &str, most: usize) -> Answer<Vec<u8>> {
    if audio.len() / 4 * 3 > most + 3 {
        return Err("Recording is too long to transcribe.".to_owned());
    }
    store::decode_base64(audio).map_err(|_| "Recording could not be decoded.".to_owned())
}

impl Engine {
    pub(super) async fn answer_providers(self: &Arc<Self>, request: Providers) -> Reply {
        let paths = self.ready().await;
        match request {
            Providers::Refresh { updates } => {
                // A CLI that is not found may be in a place a terminal has just added to the PATH.
                if held(&self.providers).iter().any(|provider| !provider.installed) {
                    paths.look_again().await;
                }
                *held(&self.browser_cache) = None;
                self.look_for_providers(paths).await;
                if updates == Some(true) {
                    self.look_for_updates(paths).await;
                }
                let snapshot = self.snapshot()?;
                self.emit_snapshot(&snapshot);
                reply(snapshot)
            }
            Providers::Install { provider } => reply(self.tend(provider, Busy::Installing)?),
            Providers::Update { provider } => reply(self.tend(provider, Busy::Updating)?),
            Providers::SignIn { provider } => reply(self.sign_in(provider)?),
            Providers::SignOut { provider } => reply(self.tend(provider, Busy::SigningOut)?),
            Providers::SubmitCode { provider, code } => reply(self.submit_code(provider, &code)?),
            Providers::Cancel { provider } => {
                let job = held(&self.jobs).end(provider);
                if let Some(job) = job {
                    // What the job started ends with it: its command is stopped as it is dropped.
                    job.abort();
                    let _ = job.await;
                }
                self.found(providers::detect(provider, paths).await);
                reply(())
            }
            Providers::Limits { provider } => {
                self.ask_limits(provider);
                reply(())
            }
            Providers::Extensions { provider, refresh: Some(true) } => reply(self.extensions_refresh(provider, paths).await?),
            Providers::Extensions { provider, .. } => reply(self.extensions_cached(provider, paths).await?),
            Providers::Extend { provider, kind, action, name, target } => {
                let changed = extensions::change(provider, paths, kind, action, &name, target.as_deref()).await;
                held(&self.extensions).entry(provider).or_default().changes += 1;
                changed?;
                reply(self.list(provider, paths, true).await?)
            }
            Providers::Plugins { provider, query, most } => {
                if held(&self.extensions).get(&provider).is_none_or(|kept| kept.listed.is_none()) {
                    self.extensions_cached(provider, paths).await?;
                }
                let kept = held(&self.extensions);
                let plugins = kept.get(&provider).and_then(|kept| kept.listed.as_ref()).map(|listed| listed.plugins.as_slice());
                reply(extensions::search(plugins.unwrap_or_default(), &query, most))
            }
        }
    }

    pub(super) async fn answer_local(self: &Arc<Self>, request: Local) -> Reply {
        if !matches!(request, Local::List {}) {
            self.ready().await;
        }
        match request {
            // The folder is looked at again: a model put there by hand is listed.
            Local::List {} => {
                self.blocking(|engine| {
                    engine.local.rescan();
                    Ok(())
                })
                .await?;
            }
            Local::Import { path } => drop(self.local.import(&path)?),
            Local::Download { id } => self.local.download(&id)?,
            Local::Cancel { id } => self.local.cancel(&id),
            Local::Remove { id } => self.local.remove(&id).await?,
            Local::Unload { id } => match id.filter(|id| !id.is_empty()) {
                Some(id) => self.local.unload(&id).await?,
                None => self.local.unload_engine().await?,
            },
            Local::CheckEngine {} => self.local.check_engine(),
            Local::UpdateEngine {} => self.local.update_engine()?,
            Local::ResetEngine {} => self.local.reset_engine().await?,
        }
        reply(self.local.list())
    }

    pub(super) async fn answer_dictation(self: &Arc<Self>, request: Dictation) -> Reply {
        match request {
            Dictation::Download {} => {
                self.local.dictation_download()?;
                reply(self.local.list())
            }
            Dictation::Remove {} => {
                self.dictation.stop(None).await;
                self.local.dictation_remove().await;
                reply(self.local.list())
            }
            Dictation::Start {} => {
                let device = self.settings()?.dictation_device;
                let (told, listening) = (Arc::downgrade(self), Arc::downgrade(self));
                let tell = move |dictated| {
                    if let Some(engine) = told.upgrade() {
                        engine.dictated(&dictated);
                    }
                };
                let heard = move || listening.upgrade().is_some_and(|engine| engine.events.receiver_count() > 0);
                reply(json!({"id": self.dictation.start(self.local.clone(), device, tell, heard).await?}))
            }
            Dictation::Stop { id } => reply(json!({"text": self.dictation.stop(Some(id)).await})),
            Dictation::Devices {} => self.reading(|_| Ok(crate::dictation::devices())).await,
            Dictation::Transcribe { audio } => {
                let wav = sound(&audio, MOST_RECORDING)?;
                let local = self.local.clone();
                let text = crate::dictation::transcribe_whole(&wav, move |piece| {
                    let local = local.clone();
                    async move { local.transcribe(&piece).await }
                });
                reply(json!({"text": text.await?}))
            }
            Dictation::Feed { id, audio, end } => {
                let pcm = sound(&audio, MOST_PIECE)?;
                reply(self.fed.feed(self.local.clone(), id, &pcm, end == Some(true)).await?)
            }
        }
    }

    pub(super) async fn answer_shell(self: &Arc<Self>, request: Shell) -> Reply {
        match request {
            Shell::Run { channel_id, command, lang } => {
                let stored = self.store.channel(&channel_id)?;
                let mut cwd = self.folder_of(&stored);
                if Self::isolated(&stored) && worktrees::team_dir(&self.data_dir, &stored.id).is_dir() {
                    cwd = worktrees::existing_team_cwd(self.ready().await, &self.data_dir, &cwd, &stored.id).await.unwrap_or(cwd);
                }
                let told = Arc::downgrade(self);
                let id = self.shells.run(&cwd, &command, lang.as_deref(), move |payload| {
                    if let Some(engine) = told.upgrade() {
                        engine.emit("shell", &payload);
                    }
                })?;
                reply(json!({"id": id}))
            }
            Shell::Write { id, text } => reply(self.shells.write(&id, &text)?),
            Shell::Stop { id } => {
                self.shells.stop(&id);
                reply(())
            }
        }
    }

    pub(super) async fn answer_browser(self: &Arc<Self>, request: Browser) -> Reply {
        match request {
            Browser::List {} => reply(self.browsers.list()),
            Browser::Download {} => {
                self.ready().await;
                self.download_chromium();
                reply(())
            }
        }
    }

}
