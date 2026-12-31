use rusqlite::{params, Connection, OptionalExtension, Row};

use super::images::{extension_for_media_type, project_picture};
use super::{col_str, encode_base64, failed, now, random_id, remove_own_folder, Result, Store, StoredProject};

const PROJECTS_ALL: &str =
    "select id, name, folder, extra_folders, seed, picture, created_at, notes from projects order by position is null, position, created_at, rowid";
const PROJECT_ONE: &str = "select id, name, folder, extra_folders, seed, picture, created_at, notes from projects where id = ?1";

fn project_row(row: &Row) -> rusqlite::Result<StoredProject> {
    Ok(StoredProject {
        id: row.get(0)?,
        name: row.get(1)?,
        folder: row.get(2)?,
        extra_folders: serde_json::from_str(col_str(row, 3)?).unwrap_or_default(),
        seed: row.get(4)?,
        picture: row.get(5)?,
        created_at: row.get(6)?,
        notes: row.get(7)?,
    })
}

impl Store {
    pub(super) fn projects_in(db: &Connection) -> Result<Vec<StoredProject>> {
        let mut query = db.prepare_cached(PROJECTS_ALL).map_err(failed)?;
        let rows = query.query_map([], project_row).map_err(failed)?;
        rows.collect::<rusqlite::Result<_>>().map_err(failed)
    }

    pub fn projects(&self) -> Result<Vec<StoredProject>> {
        self.with_reader(Self::projects_in)
    }

    pub fn project(&self, id: &str) -> Result<StoredProject> {
        self.with_reader(|db| {
            db.prepare_cached(PROJECT_ONE)
                .map_err(failed)?
                .query_row([id], project_row)
                .optional()
                .map_err(failed)?
                .ok_or_else(|| "That project no longer exists.".to_owned())
        })
    }

    /// A picture file as a `data:` URL, held to what a project may keep.
    pub fn preview_project_picture(&self, source: &str) -> Result<String> {
        let (bytes, media_type) = project_picture(source)?;
        Ok(format!("data:{media_type};base64,{}", encode_base64(&bytes)))
    }

    /// Validates and copies a project's chosen picture file (PNG, JPEG, GIF or WebP by bytes, at most 5 MB) into
    /// `images/<project_id>/<random>.<ext>`, returning the kept path.
    pub fn save_project_picture(&self, project_id: &str, source: &str) -> Result<String> {
        let (bytes, media_type) = project_picture(source)?;
        let dir = self.images_dir.join(project_id);
        std::fs::create_dir_all(&dir).map_err(|error| format!("Could not keep project picture: {error}."))?;
        let target = dir.join(format!("{}.{}", random_id(8), extension_for_media_type(media_type)));
        std::fs::write(&target, &bytes).map_err(|error| format!("Could not keep project picture: {error}."))?;
        Ok(target.display().to_string())
    }

    /// Removes a previously kept project picture file inside Umbratic's `images/` folder.
    pub fn remove_project_picture(&self, path: &str) {
        let Ok(root) = std::fs::canonicalize(&self.images_dir) else { return };
        let Ok(target) = std::fs::canonicalize(path) else { return };
        if target.starts_with(&root) && target.is_file() {
            let _ = std::fs::remove_file(&target);
        }
    }

    /// Keeps a new project. If `picture_source` is given, it is checked and copied into `images/<project_id>/`.
    #[expect(clippy::too_many_arguments, reason = "public signature kept for concurrent engine.rs callers")]
    pub fn add_project(&self, name: &str, folder: Option<&str>, extra_folders: &[String], seed: &str, picture_source: Option<&str>) -> Result<StoredProject> {
        let id = random_id(8);
        let picture = picture_source.map(|src| self.save_project_picture(&id, src)).transpose()?;
        let raw_extra = serde_json::to_string(extra_folders).map_err(|error| error.to_string())?;
        let created_at = now();
        let db = self.lock();
        if let Err(error) = db
            .prepare_cached("insert into projects (id, name, folder, extra_folders, seed, picture, created_at) values (?1, ?2, ?3, ?4, ?5, ?6, ?7)")
            .map_err(failed)
            .and_then(|mut stmt| stmt.execute(params![id, name, folder, raw_extra, seed, picture, created_at]).map_err(failed))
        {
            if picture.is_some() {
                remove_own_folder(&self.images_dir, &self.images_dir.join(&id));
            }
            return Err(error);
        }
        self.invalidate_snapshot();
        Ok(StoredProject {
            id,
            name: name.to_owned(),
            folder: folder.map(str::to_owned),
            extra_folders: extra_folders.to_vec(),
            seed: seed.to_owned(),
            picture,
            notes: String::new(),
            created_at,
        })
    }

    /// Updates a project's fields (and optionally its notes) in SQLite in one statement.
    #[expect(clippy::too_many_arguments, reason = "public signature kept for concurrent engine.rs callers")]
    pub fn update_project(
        &self,
        id: &str,
        name: &str,
        folder: Option<&str>,
        extra_folders: &[String],
        seed: &str,
        picture: Option<&str>,
        notes: Option<&str>,
    ) -> Result<StoredProject> {
        let raw_extra = serde_json::to_string(extra_folders).map_err(|error| error.to_string())?;
        let db = self.lock();
        let (created_at, notes): (i64, String) = db
            .prepare_cached(
                "update projects set name = ?2, folder = ?3, extra_folders = ?4, seed = ?5, picture = ?6, notes = coalesce(?7, notes)
                 where id = ?1 returning created_at, notes",
            )
            .map_err(failed)?
            .query_row(params![id, name, folder, raw_extra, seed, picture, notes], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()
            .map_err(failed)?
            .ok_or_else(|| "That project no longer exists.".to_owned())?;
        self.invalidate_snapshot();
        Ok(StoredProject {
            id: id.to_owned(),
            name: name.to_owned(),
            folder: folder.map(str::to_owned),
            extra_folders: extra_folders.to_vec(),
            seed: seed.to_owned(),
            picture: picture.map(str::to_owned),
            notes,
            created_at,
        })
    }

    /// Keeps what a project's agents are to follow.
    pub fn set_project_notes(&self, id: &str, notes: &str) -> Result<()> {
        let db = self.lock();
        let updated = db.prepare_cached("update projects set notes = ?2 where id = ?1").map_err(failed)?.execute([id, notes]).map_err(failed)?;
        if updated == 0 {
            return Err("That project no longer exists.".to_owned());
        }
        self.invalidate_snapshot();
        Ok(())
    }

    /// Removes a project and all its cascaded channels in one SQLite delete, updates the cached snapshot, and removes
    /// its `images/<id>` folder along with every deleted channel's own folders (`images`, `scratch`, `automations`).
    pub fn remove_project_fast(&self, id: &str) -> Result<bool> {
        let (deleted, gone_channels) = {
            let db = self.lock();
            let tx = db.unchecked_transaction().map_err(failed)?;
            let gone_channels: Vec<String> = tx
                .prepare_cached("select id from channels where project_id = ?1")
                .map_err(failed)?
                .query_map([id], |row| row.get(0))
                .map_err(failed)?
                .collect::<rusqlite::Result<_>>()
                .map_err(failed)?;
            let deleted = tx.prepare_cached("delete from projects where id = ?1").map_err(failed)?.execute([id]).map_err(failed)?;
            tx.commit().map_err(failed)?;
            if deleted > 0 {
                self.invalidate_snapshot();
            }
            (deleted, gone_channels)
        };
        if deleted > 0 {
            let scratch = self.data_dir.join("scratch");
            let automations = self.data_dir.join("automations");
            for ch_id in &gone_channels {
                remove_own_folder(&self.images_dir, &self.images_dir.join(ch_id));
                remove_own_folder(&scratch, &scratch.join(ch_id));
                remove_own_folder(&automations, &self.automation_files(ch_id));
            }
            remove_own_folder(&self.images_dir, &self.images_dir.join(id));
            crate::artifacts::remove_project(&self.data_dir, id);
        }
        Ok(deleted > 0)
    }

    /// Puts the projects in the order of `ids`. One not named goes after them, by age; an id that is no project's is
    /// passed over.
    pub fn reorder_projects(&self, ids: &[String]) -> Result<()> {
        let db = self.lock();
        let tx = db.unchecked_transaction().map_err(failed)?;
        tx.execute("update projects set position = null where position is not null", []).map_err(failed)?;
        {
            let mut update = tx.prepare_cached("update projects set position = ?2 where id = ?1").map_err(failed)?;
            for (position, id) in ids.iter().enumerate() {
                update.execute(params![id, position as i64]).map_err(failed)?;
            }
        }
        tx.commit().map_err(failed)?;
        self.invalidate_snapshot();
        Ok(())
    }
}
