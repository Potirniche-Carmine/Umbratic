//! Files, artifacts, skills and kept pictures.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use serde_json::json;

use super::super::{find_file, held, Answer, Engine, WorkspaceFile};
use super::{reply, Reply};
use crate::model::{ClaudeArtifact, FilePart, FileView, Found};
use crate::providers::extensions;
use crate::{artifacts, documents, finder, previews, skills};

#[derive(Deserialize)]
#[serde(tag = "verb", content = "params", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub(super) enum Files {
    Read { channel_id: String, path: String },
    Page { channel_id: String, path: String, page: usize, width: u32 },
    Part { channel_id: String, path: String, offset: u64 },
    Find { channel_id: String, query: String, most: usize, kind: Option<finder::FindKind> },
}

#[derive(Deserialize)]
#[serde(tag = "verb", content = "params", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub(super) enum Artifacts {
    List { project_id: String },
    Read { path: String },
    Preview { path: PathBuf, dark: bool },
    Remove { project_id: String, id: String },
    Claude { refresh: bool },
    ClaudeRead { url: String, version: String },
    ClaudePreview { url: String, version: String, dark: bool },
}

#[derive(Deserialize)]
#[serde(tag = "verb", content = "params", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub(super) enum Skills {
    List {},
    Get { name: String },
    Save { name: String, description: String, body: String },
    Remove { name: String },
    Read { path: String },
}

impl Engine {
    pub(super) async fn answer_files(self: &Arc<Self>, request: Files) -> Reply {
        match request {
            Files::Read { channel_id, path } => {
                if artifacts::holds(&self.data_dir, Path::new(&path)) {
                    return reply(self.artifact_file(Path::new(&path)).await?);
                }
                let file = self.channel_file(&channel_id, &path).await?;
                let Some(kind) = documents::kind(&file.path) else {
                    return self.reading(move |_| file.text()).await;
                };
                let shown = documents::view(kind, &file.path, file.size, &self.documents_dir()).await;
                reply(FileView { document: Some(shown), ..file.empty(true) })
            }
            Files::Page { channel_id, path, page, width } => {
                let file = self.shown_file(&channel_id, &path).await?;
                let kind = documents::kind(&file.path).ok_or("This file has no pages to show.")?;
                reply(documents::page(kind, &file.path, file.size, &self.documents_dir(), (page, width)).await?)
            }
            Files::Part { channel_id, path, offset } => {
                let file = self.channel_file(&channel_id, &path).await?;
                if documents::kind(&file.path) != Some(documents::Kind::Video) {
                    return Err("This file is not a video.".to_owned());
                }
                self.reading(move |_| crate::videos::part(&file.path, offset).map(|bytes| FilePart { data: crate::store::encode_base64(&bytes) })).await
            }
            Files::Find { channel_id, query, most, kind } => {
                let stored = self.store.channel(&channel_id)?;
                let extra: Vec<PathBuf> = stored.extra_folders.iter().map(PathBuf::from).collect();
                // A chat without a folder of the person's works in a scratch folder, with nothing to find.
                if stored.folder.is_none() && extra.is_empty() {
                    return reply(Vec::<Found>::new());
                }
                let paths = self.ready().await;
                reply(finder::find(paths, (stored.folder.as_deref().map(Path::new), &extra), &query, kind, most.min(100)).await)
            }
        }
    }

    /// The file on screen: an artifact's, or one of the chat's.
    async fn shown_file(self: &Arc<Self>, channel_id: &str, path: &str) -> Answer<WorkspaceFile> {
        if artifacts::holds(&self.data_dir, Path::new(path)) {
            find_file(&self.data_dir.join("artifacts"), path)
        } else {
            self.channel_file(channel_id, path).await
        }
    }

    pub(super) async fn answer_artifacts(self: &Arc<Self>, request: Artifacts) -> Reply {
        match request {
            Artifacts::List { project_id } => {
                let items = self.blocking(move |engine| Ok(artifacts::list(&engine.data_dir, &project_id))).await?;
                previews::warm_project(self.previews.clone(), self.data_dir.clone(), items.clone(), self.preview_themes());
                reply(items)
            }
            Artifacts::Read { path } => reply(self.artifact_file(Path::new(&path)).await?),
            Artifacts::Preview { path, dark } => {
                if !artifacts::holds(&self.data_dir, &path) {
                    return reply(());
                }
                reply(self.previews.render(&self.data_dir, &path, dark).await)
            }
            Artifacts::Remove { project_id, id } => {
                artifacts::remove(&self.data_dir, &project_id, &id)?;
                self.emit("artifacts", &json!({"projectId": project_id}));
                reply(())
            }
            Artifacts::Claude { refresh } => {
                let listed = artifacts::claude(self.ready().await, &self.data_dir, refresh).await?;
                if refresh {
                    self.warm_previews(listed.items.clone());
                }
                reply(listed)
            }
            Artifacts::ClaudeRead { url, version } => {
                let file = artifacts::claude_read(self.ready().await, &self.data_dir, &url, &version).await?;
                reply(self.artifact_file(&file).await?)
            }
            Artifacts::ClaudePreview { url, version, dark } => reply(self.claude_preview(&url, &version, dark).await?),
        }
    }

    /// Draws the pictures of the newest pages ahead of being asked.
    fn warm_previews(self: &Arc<Self>, items: Vec<ClaudeArtifact>) {
        let engine = self.clone();
        previews::warm_claude(self.previews.clone(), self.data_dir.clone(), items, self.preview_themes(), move |url, version| {
            let engine = engine.clone();
            async move { artifacts::claude_read(engine.paths(), &engine.data_dir, &url, &version).await }
        });
    }

    /// Reading a page takes a little of the person's Claude plan: only the newest are read for their picture.
    async fn claude_preview(&self, url: &str, version: &str, dark: bool) -> Answer<Option<String>> {
        let paths = self.ready().await;
        if !artifacts::claude_has_version(&self.data_dir, url, version) {
            let listed = artifacts::claude(paths, &self.data_dir, false).await?;
            if !previews::newest_pages(listed.items).iter().any(|item| item.url == url) {
                return Ok(None);
            }
        }
        match artifacts::claude_read(paths, &self.data_dir, url, version).await {
            Ok(file) => Ok(self.previews.render(&self.data_dir, &file, dark).await),
            Err(error) => {
                crate::log_debug!("previews", "claude artifact preview failed for {url}: {error}");
                Ok(None)
            }
        }
    }

    fn preview_themes(&self) -> Vec<bool> {
        previews::themes_for(self.settings().map(|settings| settings.theme).unwrap_or_default()).to_vec()
    }

    pub(super) async fn answer_skills(self: &Arc<Self>, request: Skills) -> Reply {
        match request {
            Skills::List {} => self.reading(|engine| Ok(skills::list(&engine.skills_folder()))).await,
            Skills::Get { name } => self.reading(move |engine| skills::get(&engine.skills_folder(), &name)).await,
            Skills::Save { name, description, body } => {
                let saved = self.reading(move |engine| skills::save(&engine.skills_folder(), &name, &description, &body)).await?;
                self.skills_changed();
                Ok(saved)
            }
            Skills::Remove { name } => {
                let removed = self.blocking(move |engine| skills::remove(&engine.skills_folder(), &name)).await?;
                if removed {
                    self.skills_changed();
                }
                reply(removed)
            }
            Skills::Read { path } => {
                let allowed: Vec<String> = held(&self.extensions)
                    .values()
                    .filter_map(|kept| kept.listed.as_ref())
                    .flat_map(|listed| listed.shown.skills.iter().filter_map(|skill| skill.path.clone()))
                    .collect();
                self.reading(move |_| extensions::read_skill(&path, &allowed)).await
            }
        }
    }
}
