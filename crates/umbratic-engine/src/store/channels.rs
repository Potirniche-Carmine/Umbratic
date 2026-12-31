use std::collections::{HashMap, HashSet};

use rusqlite::{params, Connection, OptionalExtension, Row};

use crate::model::{Automation, ChannelKind, ImageAttachment, Landing, ProviderId, Seat, TeamSetup, ANSWERS, AUTOMATION, LEAD, USER};

use super::images::{decode_attachment, MAX_DRAFT_IMAGES, MAX_DRAFT_IMAGE_BYTES};
use super::messages::MessageQuery;
use super::schema::FIRST_CHANNEL;
use super::{
    channel_kind_code, channel_kind_from_code, col_opt_str, col_str, encode_base64, exec, failed, now, query_all, query_opt, random_id, remove_own_folder,
    waiting_from_code, OpenChannelWrite, OpenedChannel, Result, SeatState, Store, StoredApproval, StoredChannel, StoredProject, StoredSession,
};

/// A channel with its maintained summary fields (`unread_count`, `waiting`, `question`, `replied_at`) read directly
/// from `channels` without scanning `messages`.
macro_rules! channel_select {
    ($tail:literal) => {
        concat!(
            "select id, kind, name, folder, model, worktree, unread_count, waiting, replied_at, ",
            "draft, branch, base_branch, base_commit, landing, session_boundary_seq, created_at, ",
            "paused_until, paused_by, paused_items, question, has_draft_images, archived, extra_folders, team, automation, ",
            "project_id, auto_continue, suggestion, last_seq, archived_at, unarchived_at from channels ",
            $tail
        )
    };
}

macro_rules! auto_select {
    ($tail:literal) => {
        concat!(
            "select id, channel_id, title, prompt, schedule, skills, model, last_channel_id, next_run, last_run, paused, created_at from automations ",
            $tail
        )
    };
}

fn parse_opt_json<T: serde::de::DeserializeOwned>(row: &Row, idx: usize) -> rusqlite::Result<Option<T>> {
    Ok(col_opt_str(row, idx)?.and_then(|raw| serde_json::from_str(raw).ok()))
}

fn channel_row(row: &Row) -> rusqlite::Result<StoredChannel> {
    Ok(StoredChannel {
        id: row.get(0)?,
        kind: channel_kind_from_code(row.get(1)?),
        name: row.get(2)?,
        folder: row.get(3)?,
        model: parse_opt_json(row, 4)?,
        worktree: row.get(5)?,
        unread: row.get(6)?,
        waiting: row.get::<_, Option<i64>>(7)?.and_then(waiting_from_code),
        replied_at: row.get(8)?,
        draft: row.get(9)?,
        branch: row.get(10)?,
        base_branch: row.get(11)?,
        base_commit: row.get(12)?,
        landing: parse_opt_json(row, 13)?,
        session_boundary_seq: row.get(14)?,
        created_at: row.get(15)?,
        paused_until: row.get(16)?,
        paused_by: parse_opt_json(row, 17)?.unwrap_or_default(),
        paused_items: parse_opt_json(row, 18)?.unwrap_or_default(),
        question: row.get(19)?,
        draft_images: row.get(20)?,
        archived: row.get(21)?,
        extra_folders: serde_json::from_str(col_str(row, 22)?).unwrap_or_default(),
        team: parse_opt_json(row, 23)?,
        automation: row.get(24)?,
        project_id: row.get(25)?,
        auto_continue: row.get(26)?,
        suggestion: row.get(27)?,
        last_seq: row.get(28)?,
        archived_at: row.get(29)?,
        unarchived_at: row.get(30)?,
    })
}

pub(super) struct NewChannel<'a> {
    pub id: String,
    pub project_id: &'a str,
    pub kind: ChannelKind,
    pub name: &'a str,
    pub folder: Option<&'a str>,
    pub model: Option<&'a Seat>,
    pub worktree: bool,
    pub automation: bool,
}

impl Store {
    pub(super) fn channels_in(db: &Connection) -> Result<Vec<StoredChannel>> {
        query_all(db, channel_select!("order by created_at, rowid"), [], channel_row)
    }

    pub fn channels(&self) -> Result<Vec<StoredChannel>> {
        self.with_reader(Self::channels_in)
    }

    pub fn channel(&self, id: &str) -> Result<StoredChannel> {
        self.with_reader(|db| query_opt(db, channel_select!("where id = ?1"), [id], channel_row)?.ok_or_else(|| "That channel no longer exists.".to_owned()))
    }

    /// Runs one channel mutation statement under the writer lock and invalidates the cached snapshot when rows change.
    fn exec_channel(&self, sql: &str, params: impl rusqlite::Params) -> Result<usize> {
        let db = self.lock();
        let changed = db.prepare_cached(sql).map_err(failed)?.execute(params).map_err(failed)?;
        if changed > 0 {
            self.invalidate_snapshot();
        }
        Ok(changed)
    }

    /// Loads messages, tasks (and optionally latest tool steps) for a channel on a WAL reader connection so concurrent
    /// worker writes never stall UI opens; acquires the writer lock in one transaction only if `current` or `read_seq`
    /// actually changes. When `set_current` is false (e.g. opening a secondary split pane), `current` is left untouched.
    #[expect(clippy::fn_params_excessive_bools, reason = "public signature kept for concurrent engine.rs and bench callers")]
    pub fn open_channel(&self, id: &str, current_key: &str, include_last: bool, set_current: bool) -> Result<OpenedChannel> {
        self.open_channel_since(id, current_key, include_last, set_current, None, None)
    }

    /// Incremental and paginated variant of `open_channel`: when `after_seq` is `Some(seq)`, only messages with
    /// `seq > after_seq` are loaded; otherwise when `limit` is `Some(n)`, only the newest `n` messages are loaded
    /// (with `has_more = true` when older rows remain in SQLite).
    #[expect(clippy::too_many_arguments, reason = "public signature kept for concurrent engine.rs callers")]
    #[expect(clippy::fn_params_excessive_bools, reason = "public signature kept for concurrent engine.rs callers")]
    pub fn open_channel_since(
        &self,
        id: &str,
        current_key: &str,
        include_last: bool,
        set_current: bool,
        after_seq: Option<i64>,
        limit: Option<usize>,
    ) -> Result<OpenedChannel> {
        let (mut opened, pending) = self.read_channel_since(id, current_key, include_last, set_current, after_seq, limit)?;
        if let Some(write) = pending {
            let unread_cleared = self.finish_open_channel(current_key, write)?;
            opened.changed = true;
            opened.unread_cleared = unread_cleared;
        }
        Ok(opened)
    }

    /// Read-only phase of `open_channel_since`: executes all queries inside a single WAL read transaction and returns
    /// any deferred `current` / `read_seq` write so the caller can commit it asynchronously without blocking chat switches.
    #[expect(clippy::too_many_arguments, reason = "public signature kept for concurrent engine.rs callers")]
    #[expect(clippy::fn_params_excessive_bools, reason = "public signature kept for concurrent engine.rs callers")]
    pub fn read_channel_since(
        &self,
        id: &str,
        current_key: &str,
        include_last: bool,
        set_current: bool,
        after_seq: Option<i64>,
        limit: Option<usize>,
    ) -> Result<(OpenedChannel, Option<OpenChannelWrite>)> {
        self.ensure_unpacked(id)?;
        let cached_current = set_current.then(|| self.snapshot_read().as_ref().map(|snap| snap.current.clone())).flatten();
        let (read_seq, unread_count, last_seq, messages, has_more, prev_current, last, tasks) = self.with_reader(|db| {
            let tx = db.unchecked_transaction().map_err(failed)?;
            let (read_seq, unread_count, last_seq): (i64, u32, i64) = tx
                .prepare_cached("select read_seq, unread_count, last_seq from channels where id = ?1")
                .map_err(failed)?
                .query_row([id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
                .optional()
                .map_err(failed)?
                .ok_or_else(|| "That channel no longer exists.".to_owned())?;
            let (messages, has_more) = match (after_seq, limit) {
                (Some(since), _) if last_seq <= since => (Vec::new(), false),
                (Some(since), _) => self.query_messages(&tx, id, MessageQuery::After(since))?,
                (None, Some(n)) => self.query_messages(&tx, id, MessageQuery::Tail(n))?,
                (None, None) => self.query_messages(&tx, id, MessageQuery::All)?,
            };
            let prev_current = if !set_current {
                None
            } else if let Some(prev) = cached_current {
                prev
            } else {
                tx.prepare_cached("select value from settings where key = ?1")
                    .map_err(failed)?
                    .query_row([current_key], |row| row.get(0))
                    .optional()
                    .map_err(failed)?
            };
            let last = if include_last { Self::last_steps_in(&tx, id)? } else { Vec::new() };
            let tasks = self.tasks_in(&tx, id)?.into_iter().map(|stored| stored.task).collect();
            Ok((read_seq, unread_count, last_seq, messages, has_more, prev_current, last, tasks))
        })?;
        let max_seq = messages.last().map_or(last_seq, |m| m.seq.max(last_seq));
        let has_unread = unread_count > 0 || messages.iter().any(|m| m.main && ![USER, AUTOMATION, ANSWERS].contains(&m.from.as_str()) && m.seq > read_seq);
        let need_current = set_current && prev_current.as_deref() != Some(id);
        let need_read_seq = max_seq > read_seq || unread_count > 0;
        let pending = (need_current || need_read_seq).then(|| OpenChannelWrite { id: id.to_owned(), need_current, need_read_seq, max_seq, has_unread });
        Ok((OpenedChannel { messages, has_more, last, tasks, changed: false, unread_cleared: false }, pending))
    }

    /// Commits the `current` / `read_seq` update produced by `read_channel_since`. Returns `true` when unread messages were cleared.
    #[expect(clippy::needless_pass_by_value, reason = "public signature kept for concurrent engine.rs callers")]
    pub fn finish_open_channel(&self, current_key: &str, write: OpenChannelWrite) -> Result<bool> {
        if !write.need_current && !write.need_read_seq {
            return Ok(false);
        }
        let db = self.lock();
        let tx = db.unchecked_transaction().map_err(failed)?;
        let mut changed = false;
        let mut remaining_unread: Option<u32> = None;
        if write.need_current {
            tx.prepare_cached("insert into settings (key, value) values (?1, ?2) on conflict (key) do update set value = excluded.value")
                .map_err(failed)?
                .execute(params![current_key, write.id])
                .map_err(failed)?;
            changed = true;
        }
        if write.need_read_seq {
            remaining_unread = tx
                .prepare_cached(
                    "update channels
                     set read_seq = max(read_seq, ?2),
                         unread_count = case when max(read_seq, ?2) >= last_seq then 0
                           else (select count(*) from messages m where m.channel_id = ?1 and m.main = 1 and m.sender not in ('user', 'automation', 'answers') and m.kind not in (6, 7, 8) and m.seq > max(channels.read_seq, ?2))
                         end
                     where id = ?1 returning unread_count",
                )
                .map_err(failed)?
                .query_row(params![write.id, write.max_seq], |row| row.get(0))
                .optional()
                .map_err(failed)?;
            changed |= remaining_unread.is_some();
        }
        tx.commit().map_err(failed)?;
        if changed {
            self.invalidate_snapshot();
        }
        Ok(write.has_unread && remaining_unread.is_some())
    }

    /// Keeps a new chat or direct chat in `project_id`. One with no folder gets its scratch folder.
    #[expect(clippy::too_many_arguments, reason = "public signature kept for concurrent engine.rs callers")]
    pub fn add_channel(
        &self,
        project_id: &str,
        kind: ChannelKind,
        name: &str,
        folder: Option<&str>,
        model: Option<&Seat>,
        worktree: bool,
    ) -> Result<StoredChannel> {
        self.create_channel(NewChannel { id: random_id(8), project_id, kind, name, folder, model, worktree, automation: false })
    }

    /// Adds the direct chat an automation makes for itself, marked as one for good.
    pub fn add_automation_chat(&self, project_id: &str, name: &str, folder: Option<&str>, model: &Seat) -> Result<StoredChannel> {
        self.create_channel(NewChannel {
            id: random_id(8),
            project_id,
            kind: ChannelKind::Dm,
            name,
            folder,
            model: Some(model),
            worktree: false,
            automation: true,
        })
    }

    fn create_channel(&self, spec: NewChannel<'_>) -> Result<StoredChannel> {
        if spec.folder.is_none() {
            std::fs::create_dir_all(self.scratch(&spec.id)).map_err(|error| format!("Could not make a scratch folder: {error}."))?;
        }
        let db = self.lock();
        let inserted = Self::insert_channel(&db, spec)?;
        self.invalidate_snapshot();
        Ok(inserted)
    }

    /// Gives a fresh database its first project (`project_name`, without a folder) holding one empty chat named
    /// `chat_name`. Only once: the mark `Store::open` made with the database is taken in the same transaction, so a
    /// later launch, or one after the person removed the project, adds nothing. A database that was kept as it was has
    /// no mark.
    pub fn add_first_channel(&self, project_name: &str, chat_name: &str) -> Result<Option<(StoredProject, StoredChannel)>> {
        let due: bool = self.with_reader(|db| {
            db.prepare_cached("select exists(select 1 from settings where key = ?1)")
                .map_err(failed)?
                .query_row([FIRST_CHANNEL], |row| row.get(0))
                .map_err(failed)
        })?;
        if !due {
            return Ok(None);
        }
        let db = self.lock();
        let tx = db.unchecked_transaction().map_err(failed)?;
        if exec(&tx, "delete from settings where key = ?1", [FIRST_CHANNEL])? == 0 {
            return Ok(None);
        }
        let pair = self.insert_default_project_and_chat(&tx, project_name, chat_name)?;
        tx.commit().map_err(failed)?;
        self.invalidate_snapshot();
        Ok(Some(pair))
    }

    /// Inserts a new channel's row. The caller holds the writer and drops the cached snapshot once it is kept.
    pub(super) fn insert_channel(db: &Connection, c: NewChannel<'_>) -> Result<StoredChannel> {
        let raw_model = c.model.map(serde_json::to_string).transpose().map_err(|error| error.to_string())?;
        let created_at = now();
        db.prepare_cached(
            "insert into channels (id, project_id, kind, name, folder, model, worktree, automation, created_at) values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )
        .map_err(failed)?
        .execute(params![c.id, c.project_id, channel_kind_code(c.kind), c.name, c.folder, raw_model, c.worktree, c.automation, created_at])
        .map_err(failed)?;
        Ok(StoredChannel {
            id: c.id,
            project_id: c.project_id.to_owned(),
            kind: c.kind,
            name: c.name.to_owned(),
            folder: c.folder.map(str::to_owned),
            model: c.model.cloned(),
            worktree: c.worktree,
            unread: 0,
            waiting: None,
            question: None,
            replied_at: None,
            draft: None,
            draft_images: false,
            branch: None,
            base_branch: None,
            base_commit: None,
            landing: None,
            session_boundary_seq: 0,
            paused_until: None,
            paused_by: Vec::new(),
            paused_items: Vec::new(),
            archived: false,
            archived_at: None,
            unarchived_at: None,
            extra_folders: Vec::new(),
            team: None,
            automation: c.automation,
            auto_continue: true,
            suggestion: None,
            last_seq: 0,
            created_at,
        })
    }

    pub fn rename_channel(&self, id: &str, name: &str) -> Result<()> {
        self.exec_channel("update channels set name = ?2 where id = ?1", params![id, name])?;
        Ok(())
    }

    /// A chat begins with its first message, however long ago it was made and left empty: it is from then, and takes
    /// `name`, when the message gives it one.
    pub fn begin_chat(&self, id: &str, name: Option<&str>) -> Result<()> {
        self.exec_channel("update channels set created_at = ?2, name = coalesce(?3, name) where id = ?1", params![id, now(), name])?;
        Ok(())
    }

    /// Moves a channel to another folder, or to its scratch folder with `None`. What it kept of the folder it worked
    /// in goes: its branch and landing card. Its scratch folder is made on demand.
    pub fn set_channel_folder(&self, id: &str, folder: Option<&str>) -> Result<()> {
        if folder.is_none() {
            std::fs::create_dir_all(self.scratch(id)).map_err(|error| format!("Could not make a scratch folder: {error}."))?;
        }
        let db = self.lock();
        db.prepare_cached("update channels set folder = ?2, branch = null, base_branch = null, base_commit = null, landing = null where id = ?1")
            .map_err(failed)?
            .execute(params![id, folder])
            .map_err(failed)?;
        db.prepare_cached("delete from worktree_seats where channel_id = ?1").map_err(failed)?.execute([id]).map_err(failed)?;
        self.invalidate_snapshot();
        Ok(())
    }

    /// Sets the folders a channel's team may read and change besides the one it works in.
    pub fn set_extra_folders(&self, id: &str, folders: &[String]) -> Result<()> {
        let raw = serde_json::to_string(folders).map_err(|e| e.to_string())?;
        self.exec_channel("update channels set extra_folders = ?2 where id = ?1", params![id, raw])?;
        Ok(())
    }

    /// Sets the model a DM chats with: its effort or fast mode, on the same model.
    pub fn set_channel_model(&self, id: &str, model: &Seat) -> Result<()> {
        let raw = serde_json::to_string(model).map_err(|e| e.to_string())?;
        self.exec_channel("update channels set model = ?2 where id = ?1", params![id, raw])?;
        Ok(())
    }

    /// Sets the team setup (lead, workers, reviewer, review) for one channel.
    pub fn set_channel_team(&self, id: &str, team: &TeamSetup) -> Result<()> {
        let raw = serde_json::to_string(team).map_err(|e| e.to_string())?;
        self.exec_channel("update channels set team = ?2 where id = ?1", params![id, raw])?;
        Ok(())
    }

    /// Sets whether a DM works in a worktree of its own.
    pub fn set_channel_worktree(&self, id: &str, worktree: bool) -> Result<()> {
        self.exec_channel("update channels set worktree = ?2 where id = ?1", params![id, worktree])?;
        Ok(())
    }

    /// Persists the channel's git branch metadata (`branch`, `base_branch`, `base_commit`) once branched.
    pub fn set_channel_git(&self, id: &str, branch: &str, base_branch: &str, base_commit: &str) -> Result<()> {
        self.exec_channel("update channels set branch = ?2, base_branch = ?3, base_commit = ?4 where id = ?1", params![id, branch, base_branch, base_commit])?;
        Ok(())
    }

    /// Persists or clears the channel's end-of-task landing card state.
    pub fn set_channel_landing(&self, id: &str, landing: Option<&Landing>) -> Result<()> {
        let raw = landing.map(serde_json::to_string).transpose().map_err(|e| e.to_string())?;
        self.exec_channel("update channels set landing = ?2 where id = ?1", params![id, raw])?;
        Ok(())
    }

    /// Pauses a channel's lead until `until` at the limits of `by`, with what it reads when it goes on; `None` lets
    /// it go on.
    pub fn set_channel_paused(&self, id: &str, until: Option<i64>, by: &[ProviderId], items: &[(String, bool)]) -> Result<()> {
        let (by_raw, items_raw) = if until.is_some() {
            (Some(serde_json::to_string(by).map_err(|e| e.to_string())?), Some(serde_json::to_string(items).map_err(|e| e.to_string())?))
        } else {
            (None, None)
        };
        self.exec_channel("update channels set paused_until = ?2, paused_by = ?3, paused_items = ?4 where id = ?1", params![id, until, by_raw, items_raw])?;
        Ok(())
    }

    /// Whether what a usage limit paused in a channel goes on by itself once the limit resets.
    pub fn set_auto_continue(&self, id: &str, on: bool) -> Result<()> {
        self.exec_channel("update channels set auto_continue = ?2 where id = ?1", params![id, on])?;
        Ok(())
    }

    /// Keeps the next message that the reply `seq` suggests, unless something was said in the channel since.
    pub fn set_suggestion(&self, id: &str, seq: i64, suggestion: &str) -> Result<()> {
        self.exec_channel("update channels set suggestion = ?3 where id = ?1 and last_seq = ?2", params![id, seq, suggestion])?;
        Ok(())
    }

    pub fn mark_read(&self, id: &str) -> Result<bool> {
        Ok(self.exec_channel("update channels set read_seq = last_seq, unread_count = 0 where id = ?1 and (read_seq < last_seq or unread_count > 0)", [id])?
            > 0)
    }

    /// Archives the given chats of either kind, or with `archived` false brings them back (unpacking any packed
    /// rows first). Returns the ids that changed.
    pub fn set_archived(&self, ids: &[String], archived: bool) -> Result<Vec<String>> {
        self.set_archived_at(ids, archived, now())
    }

    /// `set_archived` with an explicit wall-clock timestamp (ms since 1970).
    pub fn set_archived_at(&self, ids: &[String], archived: bool, at: i64) -> Result<Vec<String>> {
        let db = loop {
            if !archived {
                for id in ids {
                    self.ensure_unpacked(id)?;
                }
            }
            let db = self.lock();
            // One packed in between is unpacked first: a chat in use is never packed.
            if archived || !ids.iter().any(|id| self.is_packed(id)) {
                break db;
            }
        };
        let sql = if archived {
            "update channels set archived = 1, archived_at = ?2 where id = ?1 and archived = 0"
        } else {
            "update channels set archived = 0, archived_at = null, unarchived_at = ?2 where id = ?1 and archived = 1"
        };
        let tx = db.unchecked_transaction().map_err(failed)?;
        let mut changed = Vec::new();
        {
            let mut update = tx.prepare_cached(sql).map_err(failed)?;
            for id in ids {
                if update.execute(params![id, at]).map_err(failed)? > 0 {
                    changed.push(id.clone());
                }
            }
        }
        tx.commit().map_err(failed)?;
        if !changed.is_empty() {
            self.invalidate_snapshot();
        }
        Ok(changed)
    }

    /// Saves or clears a channel's unsent composer draft.
    pub fn set_draft(&self, id: &str, body: &str) -> Result<()> {
        let value = (!body.trim().is_empty()).then_some(body);
        if self.snapshot_read().as_ref().is_some_and(|snap| snap.channels.iter().any(|c| c.id == id && c.draft.as_deref() == value)) {
            return Ok(());
        }
        self.exec_channel("update channels set draft = ?2 where id = ?1", params![id, value])?;
        Ok(())
    }

    /// Keeps the images pasted into a channel's unsent draft, or clears them with none. Each is kept as a `data:` URL,
    /// so a pasted file that goes away later is still there. The cached snapshot only learns whether there are any.
    pub fn set_draft_images(&self, id: &str, attachments: &[ImageAttachment]) -> Result<()> {
        if attachments.len() > MAX_DRAFT_IMAGES {
            return Err(format!("A draft can keep at most {MAX_DRAFT_IMAGES} images."));
        }
        if attachments.is_empty() && self.snapshot_read().as_ref().is_some_and(|s| s.channels.iter().any(|c| c.id == id && !c.draft_images)) {
            return Ok(());
        }
        let mut kept = Vec::with_capacity(attachments.len());
        let mut total = 0usize;
        for attachment in attachments {
            let (bytes, media_type) = decode_attachment(attachment)?;
            if bytes.is_empty() {
                return Err("An image in the draft was empty.".to_owned());
            }
            if !media_type.starts_with("image/") {
                return Err("Only images can be kept with a draft.".to_owned());
            }
            let uri = format!("data:{media_type};base64,{}", encode_base64(&bytes));
            total += uri.len();
            if total > MAX_DRAFT_IMAGE_BYTES {
                return Err("The images in this draft are too large to keep. Remove one and try again.".to_owned());
            }
            kept.push(ImageAttachment { uri, media_type: Some(media_type) });
        }
        let raw = (!kept.is_empty()).then(|| serde_json::to_string(&kept).map_err(|e| e.to_string())).transpose()?;
        let db = self.lock();
        let tx = db.unchecked_transaction().map_err(failed)?;
        match raw {
            Some(data) => {
                tx.prepare_cached(
                    "insert into channel_draft_images (channel_id, data) values (?1, ?2) on conflict (channel_id) do update set data = excluded.data",
                )
                .map_err(failed)?
                .execute(params![id, data])
                .map_err(failed)?;
                tx.prepare_cached("update channels set has_draft_images = 1 where id = ?1").map_err(failed)?.execute([id]).map_err(failed)?;
            }
            None => {
                tx.prepare_cached("delete from channel_draft_images where channel_id = ?1").map_err(failed)?.execute([id]).map_err(failed)?;
                tx.prepare_cached("update channels set has_draft_images = 0 where id = ?1").map_err(failed)?.execute([id]).map_err(failed)?;
            }
        }
        tx.commit().map_err(failed)?;
        self.invalidate_snapshot();
        Ok(())
    }

    /// The images kept with a channel's unsent draft, as `data:` URLs with their media types; none for a channel that
    /// has none or is gone.
    pub fn draft_images(&self, id: &str) -> Result<Vec<ImageAttachment>> {
        self.with_reader(|db| {
            let raw: Option<String> = db
                .prepare_cached("select data from channel_draft_images where channel_id = ?1")
                .map_err(failed)?
                .query_row([id], |row| row.get(0))
                .optional()
                .map_err(failed)?;
            Ok(raw.and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default())
        })
    }

    /// Removes a channel's database rows and own folders immediately and updates the cached snapshot without stalling
    /// on SQLite vacuum/checkpoint. Call `reclaim_removed_channel` on a background blocking thread afterwards.
    pub fn remove_channel_fast(&self, id: &str) -> Result<bool> {
        let deleted = self.exec_channel("delete from channels where id = ?1", [id])?;
        remove_own_folder(&self.images_dir, &self.images_dir.join(id));
        let scratch = self.data_dir.join("scratch");
        remove_own_folder(&scratch, &scratch.join(id));
        remove_own_folder(&self.data_dir.join("automations"), &self.automation_files(id));
        if deleted > 0 {
            self.packed.write().unwrap_or_else(|p| p.into_inner()).remove(id);
        }
        Ok(deleted > 0)
    }

    /// Background SQLite cleanup after `remove_channel_fast` or `remove_project_fast`: incrementally reclaims freed pages without locking out readers.
    pub fn reclaim_removed_channel(&self) {
        let db = self.lock();
        Self::reclaim_freelist(&db, Some(1024));
        let _ = db.execute_batch("pragma optimize; pragma wal_checkpoint(passive);");
    }

    /// Removes a channel with everything kept for it: its messages, steps and sessions, its images and its scratch
    /// folder, and synchronously reclaims freed disk pages.
    pub fn remove_channel(&self, id: &str) -> Result<()> {
        if self.remove_channel_fast(id)? {
            let db = self.lock();
            Self::reclaim_freelist(&db, None);
            let _readers = self.readers.write().unwrap_or_else(|p| p.into_inner());
            let _ = db.execute_batch("pragma wal_checkpoint(truncate);");
        }
        Ok(())
    }

    /// Returns `channel_id -> max(messages.at)` for all non-archived channels that have at least one message.
    /// Uses one point lookup per active channel via `messages_by_channel (channel_id, seq)` instead of scanning all messages.
    pub fn latest_message_times(&self) -> Result<HashMap<String, i64>> {
        self.with_reader(|db| {
            let mut stmt = db
                .prepare_cached(
                    "select c.id, (select m.at from messages m where m.channel_id = c.id order by m.seq desc limit 1) from channels c where c.archived = 0",
                )
                .map_err(failed)?;
            let rows = stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<i64>>(1)?))).map_err(failed)?;
            let mut out = HashMap::new();
            for row in rows {
                let (id, at) = row.map_err(failed)?;
                if let Some(at) = at {
                    out.insert(id, at);
                }
            }
            Ok(out)
        })
    }

    /// Channel ids that have any task currently working (0), paused (5), queued (6), or reviewing (7).
    pub fn open_task_channel_ids(&self) -> Result<HashSet<String>> {
        self.read_id_set("select distinct channel_id from tasks where status in (0, 5, 6, 7)")
    }

    /// Channel ids that own at least one automation (which would cascade-delete with the channel).
    pub fn automation_channel_ids(&self) -> Result<HashSet<String>> {
        self.read_id_set("select distinct channel_id from automations")
    }

    fn read_id_set(&self, sql: &str) -> Result<HashSet<String>> {
        self.with_reader(|db| {
            let mut stmt = db.prepare_cached(sql).map_err(failed)?;
            let rows = stmt.query_map([], |row| row.get(0)).map_err(failed)?;
            rows.collect::<rusqlite::Result<_>>().map_err(failed)
        })
    }

    // ---- Worktree seats

    pub fn seat_state(&self, channel_id: &str, handle: &str) -> Result<Option<(SeatState, Option<String>)>> {
        self.with_reader(|db| {
            db.prepare_cached("select state, last_commit from worktree_seats where channel_id = ?1 and handle = ?2")
                .map_err(failed)?
                .query_row(params![channel_id, handle], |row| Ok((SeatState::from_code(row.get(0)?), row.get(1)?)))
                .optional()
                .map_err(failed)
        })
    }

    pub fn set_seat_state(&self, channel_id: &str, handle: &str, state: SeatState, last_commit: Option<&str>) -> Result<()> {
        self.lock()
            .prepare_cached(
                "insert into worktree_seats (channel_id, handle, state, last_commit) values (?1, ?2, ?3, ?4)
                 on conflict (channel_id, handle) do update set state = excluded.state, last_commit = excluded.last_commit",
            )
            .map_err(failed)?
            .execute(params![channel_id, handle, state.as_code(), last_commit])
            .map_err(failed)?;
        Ok(())
    }

    // ---- Sessions

    pub fn session_info(&self, channel_id: &str, handle: &str, provider: ProviderId) -> Result<Option<StoredSession>> {
        self.with_reader(|db| {
            db.prepare_cached("select session, model, roster from sessions where channel_id = ?1 and handle = ?2 and provider = ?3")
                .map_err(failed)?
                .query_row(params![channel_id, handle, provider.as_str()], |row| {
                    Ok(StoredSession { session: row.get(0)?, model: row.get(1)?, roster: row.get(2)? })
                })
                .optional()
                .map_err(failed)
        })
    }

    /// The CLI session an agent of a channel continues, when it was started by the same provider, and what the
    /// agent was last told of its teammates (`team::roster`), when that is known.
    pub fn session(&self, channel_id: &str, handle: &str, provider: ProviderId) -> Result<Option<(String, Option<String>)>> {
        Ok(self.session_info(channel_id, handle, provider)?.map(|info| (info.session, info.roster)))
    }

    /// Keeps an agent's CLI session, started on `model`, or forgets it with `None`.
    #[expect(clippy::too_many_arguments, reason = "public signature kept for concurrent engine.rs callers")]
    pub fn set_session(&self, channel_id: &str, handle: &str, provider: ProviderId, session: Option<&str>, model: &str, roster: &str) -> Result<()> {
        let db = self.lock();
        match session {
            Some(session) => db
                .prepare_cached(
                    "insert into sessions (channel_id, handle, provider, session, model, roster) values (?1, ?2, ?3, ?4, ?5, ?6)
                     on conflict (channel_id, handle, provider) do update set session = excluded.session, model = excluded.model, roster = excluded.roster",
                )
                .map_err(failed)?
                .execute(params![channel_id, handle, provider.as_str(), session, model, roster]),
            None => db.prepare_cached("delete from sessions where channel_id = ?1 and handle = ?2 and provider = ?3").map_err(failed)?.execute(params![
                channel_id,
                handle,
                provider.as_str()
            ]),
        }
        .map_err(failed)?;
        if handle == LEAD {
            self.invalidate_snapshot();
        }
        Ok(())
    }

    /// Forgets every CLI session of one agent of a channel, on whichever CLI it was.
    pub fn clear_session(&self, channel_id: &str, handle: &str) -> Result<()> {
        let db = self.lock();
        db.prepare_cached("delete from sessions where channel_id = ?1 and handle = ?2")
            .map_err(failed)?
            .execute(params![channel_id, handle])
            .map_err(failed)?;
        if handle == LEAD {
            self.invalidate_snapshot();
        }
        Ok(())
    }

    pub fn has_session(&self, channel_id: &str, handle: &str, provider: ProviderId) -> Result<bool> {
        self.with_reader(|db| {
            db.prepare_cached("select exists(select 1 from sessions where channel_id = ?1 and handle = ?2 and provider = ?3)")
                .map_err(failed)?
                .query_row(params![channel_id, handle, provider.as_str()], |row| row.get(0))
                .map_err(failed)
        })
    }

    /// Removes every agent's saved CLI session for a channel so the next turn starts a fresh conversation.
    pub fn clear_sessions(&self, channel_id: &str) -> Result<()> {
        self.exec_channel("delete from sessions where channel_id = ?1", [channel_id])?;
        Ok(())
    }

    // ---- Approvals & Automations

    /// Maximum kept "Always allow" rules; oldest rows are evicted when exceeded.
    pub const MAX_APPROVALS: usize = 500;

    fn read_approvals(conn: &Connection) -> rusqlite::Result<Vec<StoredApproval>> {
        let mut query =
            conn.prepare_cached("select id, kind, key, project_id, name, detail, icon, created_at from approvals order by created_at desc, rowid desc")?;
        let rows = query.query_map([], |row| {
            Ok(StoredApproval {
                id: row.get(0)?,
                kind: row.get(1)?,
                key: row.get(2)?,
                project_id: row.get(3)?,
                name: row.get(4)?,
                detail: row.get(5)?,
                icon: row.get(6)?,
                created_at: row.get(7)?,
            })
        })?;
        rows.collect()
    }

    /// Every kept "Always allow" rule, newest first.
    pub fn approvals(&self) -> Result<Vec<StoredApproval>> {
        self.with_reader(|db| Self::read_approvals(db).map_err(failed))
    }

    /// Keeps an "Always allow" rule (upserting by `(kind, key, project_id)`), evicts the oldest past
    /// `MAX_APPROVALS`, and returns the full newest-first list.
    #[expect(clippy::too_many_arguments, reason = "public signature kept for concurrent engine.rs callers")]
    pub fn add_approval(
        &self,
        kind: &str,
        key: &str,
        project_id: Option<&str>,
        name: &str,
        detail: Option<&str>,
        icon: Option<&str>,
    ) -> Result<Vec<StoredApproval>> {
        let (id, created_at) = (random_id(8), now());
        let db = self.lock();
        let tx = db.unchecked_transaction().map_err(failed)?;
        tx.prepare_cached(
            "insert into approvals (id, kind, key, project_id, name, detail, icon, created_at) values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             on conflict (kind, key, coalesce(project_id, '')) do update set
               name = excluded.name, detail = excluded.detail, icon = excluded.icon, created_at = excluded.created_at",
        )
        .map_err(failed)?
        .execute(params![id, kind, key, project_id, name, detail, icon, created_at])
        .map_err(failed)?;
        tx.prepare_cached("delete from approvals where id not in (select id from approvals order by created_at desc, rowid desc limit ?1)")
            .map_err(failed)?
            .execute([Self::MAX_APPROVALS as i64])
            .map_err(failed)?;
        let all = Self::read_approvals(&tx).map_err(failed)?;
        tx.commit().map_err(failed)?;
        Ok(all)
    }

    /// Removes one kept "Always allow" rule by id. Returns whether a row was deleted.
    pub fn remove_approval(&self, id: &str) -> Result<bool> {
        let deleted = self.lock().prepare_cached("delete from approvals where id = ?1").map_err(failed)?.execute([id]).map_err(failed)?;
        Ok(deleted > 0)
    }

    fn automation_row(row: &Row) -> rusqlite::Result<Automation> {
        let schedule =
            serde_json::from_str(col_str(row, 4)?).map_err(|e| rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(e)))?;
        Ok(Automation {
            id: row.get(0)?,
            channel_id: row.get(1)?,
            title: row.get(2)?,
            prompt: row.get(3)?,
            schedule,
            skills: serde_json::from_str(col_str(row, 5)?).unwrap_or_default(),
            model: parse_opt_json(row, 6)?,
            last_channel_id: row.get(7)?,
            next_run: row.get(8)?,
            last_run: row.get(9)?,
            paused: row.get(10)?,
            created_at: row.get(11)?,
        })
    }

    /// Every automation, oldest first.
    pub fn automations(&self) -> Result<Vec<Automation>> {
        self.with_reader(|db| query_all(db, auto_select!("order by created_at, rowid"), [], Self::automation_row))
    }

    pub fn automation(&self, id: &str) -> Result<Automation> {
        self.with_reader(|db| query_opt(db, auto_select!("where id = ?1"), [id], Self::automation_row)?.ok_or_else(|| format!("There is no automation {id}.")))
    }

    /// Keeps an automation, new or changed.
    pub fn put_automation(&self, automation: &Automation) -> Result<()> {
        let schedule = serde_json::to_string(&automation.schedule).map_err(|e| e.to_string())?;
        let skills = serde_json::to_string(&automation.skills).map_err(|e| e.to_string())?;
        let model = automation.model.as_ref().map(serde_json::to_string).transpose().map_err(|e| e.to_string())?;
        self.lock()
            .prepare_cached(
                "insert into automations (id, channel_id, title, prompt, schedule, skills, model, last_channel_id, next_run, last_run, paused, created_at)
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 on conflict (id) do update set title = excluded.title, prompt = excluded.prompt, schedule = excluded.schedule,
                   skills = excluded.skills, model = excluded.model, last_channel_id = excluded.last_channel_id,
                   next_run = excluded.next_run, last_run = excluded.last_run, paused = excluded.paused",
            )
            .map_err(failed)?
            .execute(params![
                automation.id,
                automation.channel_id,
                automation.title,
                automation.prompt,
                schedule,
                skills,
                model,
                automation.last_channel_id,
                automation.next_run,
                automation.last_run,
                automation.paused,
                automation.created_at
            ])
            .map_err(failed)?;
        Ok(())
    }

    /// Removes an automation. False when there was none of that id.
    pub fn remove_automation(&self, id: &str) -> Result<bool> {
        let removed = self.lock().prepare_cached("delete from automations where id = ?1").map_err(failed)?.execute([id]).map_err(failed)?;
        Ok(removed > 0)
    }
}
