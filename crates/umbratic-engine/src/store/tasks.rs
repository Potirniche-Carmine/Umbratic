use std::collections::HashMap;

use rusqlite::{params, Connection, Row};

use crate::model::{Author, Seat, Task, TaskLanding, TaskStatus};

use super::{col_opt_str, exec, failed, now, parse_task_id, query_all, query_opt, task_status_code, task_status_from_code, Result, Store, StoredTask};

macro_rules! task_select {
    ($tail:literal) => {
        concat!(
            "select id, handle, title, status, writes, request, author_id, author_speed, replies, root_seq, created_at, updated_at, ",
            "session, worktree, base, reviews, channel_id, land_from, land_to, landing, resumes_at, seat, skills from tasks ",
            $tail
        )
    };
}

struct NewTask<'a> {
    channel_id: &'a str,
    handle: &'a str,
    title: &'a str,
    status: TaskStatus,
    writes: bool,
    request: &'a str,
    author: &'a Author,
    root_seq: i64,
    skills: &'a [String],
}

impl Store {
    fn task_row(&self, db: &Connection, row: &Row) -> rusqlite::Result<StoredTask> {
        let id_num: i64 = row.get(0)?;
        let author = self.author_by_id(db, row.get(6)?, row.get(7)?)?;
        Ok(StoredTask {
            task: Task {
                id: id_num.to_string(),
                channel_id: row.get(16)?,
                handle: row.get(1)?,
                title: row.get(2)?,
                status: task_status_from_code(row.get(3)?),
                writes: row.get(4)?,
                request: row.get(5)?,
                author,
                replies: row.get(8)?,
                root_seq: row.get(9)?,
                landing: col_opt_str(row, 19)?.and_then(|raw| serde_json::from_str(raw).ok()),
                resumes_at: row.get(20)?,
                created_at: row.get(10)?,
                updated_at: row.get(11)?,
            },
            session: row.get(12)?,
            worktree: row.get(13)?,
            base: row.get(14)?,
            reviews: row.get(15)?,
            land_from: row.get(17)?,
            land_to: row.get(18)?,
            seat: col_opt_str(row, 21)?.and_then(|raw| serde_json::from_str(raw).ok()),
            skills: col_opt_str(row, 22)?.and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default(),
        })
    }

    fn exec_task(&self, id: &str, invalidate: bool, f: impl FnOnce(&Connection, i64) -> Result<usize>) -> Result<()> {
        let Some(tid) = parse_task_id(id) else { return Ok(()) };
        let db = self.lock();
        f(&db, tid)?;
        if invalidate {
            self.invalidate_snapshot();
        }
        Ok(())
    }

    /// Keeps a new task of a channel, numbered after its last one.
    #[expect(clippy::too_many_arguments, reason = "public signature kept for concurrent engine.rs callers")]
    pub fn add_task(
        &self,
        channel_id: &str,
        handle: &str,
        title: &str,
        writes: bool,
        request: &str,
        author: &Author,
        root_seq: i64,
        skills: &[String],
    ) -> Result<StoredTask> {
        self.create_task(&NewTask { channel_id, handle, title, status: TaskStatus::Working, writes, request, author, root_seq, skills })
    }

    /// Keeps a new queued task waiting for a free worker seat.
    #[expect(clippy::too_many_arguments, reason = "public signature kept for concurrent engine.rs callers")]
    pub fn add_queued_task(
        &self,
        channel_id: &str,
        handle: &str,
        title: &str,
        writes: bool,
        request: &str,
        author: &Author,
        root_seq: i64,
        skills: &[String],
    ) -> Result<StoredTask> {
        self.create_task(&NewTask { channel_id, handle, title, status: TaskStatus::Queued, writes, request, author, root_seq, skills })
    }

    fn create_task(&self, t: &NewTask<'_>) -> Result<StoredTask> {
        let skills_json = (!t.skills.is_empty()).then(|| serde_json::to_string(t.skills).unwrap_or_default());
        let at = now();
        let db = self.lock();
        let tx = db.unchecked_transaction().map_err(failed)?;
        let author_id = self.resolve_author_in_tx(&tx, t.author)?;
        let number: i64 =
            query_opt(&tx, "update channels set last_task_id = last_task_id + 1 where id = ?1 returning last_task_id", [t.channel_id], |r| r.get(0))?
                .ok_or_else(|| "That channel no longer exists.".to_owned())?;
        exec(
            &tx,
            "insert into tasks (channel_id, id, handle, title, status, writes, request, author_id, author_speed, root_seq, skills, created_at, updated_at)
             values (?1, ?2, ?3, ?4, ?12, ?5, ?6, ?7, ?8, ?9, ?11, ?10, ?10)",
            params![
                t.channel_id,
                number,
                t.handle,
                t.title,
                t.writes,
                t.request,
                author_id,
                t.author.speed,
                t.root_seq,
                at,
                skills_json,
                task_status_code(t.status)
            ],
        )?;
        tx.commit().map_err(failed)?;
        Ok(StoredTask {
            task: Task {
                id: number.to_string(),
                channel_id: t.channel_id.to_owned(),
                handle: t.handle.to_owned(),
                title: t.title.to_owned(),
                status: t.status,
                writes: t.writes,
                request: t.request.to_owned(),
                author: t.author.clone(),
                replies: 0,
                root_seq: t.root_seq,
                landing: None,
                resumes_at: None,
                created_at: at,
                updated_at: at,
            },
            session: None,
            worktree: None,
            base: None,
            reviews: 0,
            land_from: None,
            land_to: None,
            seat: None,
            skills: t.skills.to_vec(),
        })
    }

    /// Assigns a queued task to the worker seat that picked it up and marks it working.
    pub fn assign_task_worker(&self, channel_id: &str, id: &str, handle: &str, author: &Author) -> Result<()> {
        self.exec_task(id, true, |db, tid| {
            let tx = db.unchecked_transaction().map_err(failed)?;
            let author_id = self.resolve_author_in_tx(&tx, author)?;
            let n = exec(
                &tx,
                "update tasks set handle = ?3, author_id = ?4, author_speed = ?5, status = 0, updated_at = ?6 where channel_id = ?1 and id = ?2",
                params![channel_id, tid, handle, author_id, author.speed, now()],
            )?;
            tx.commit().map_err(failed)?;
            Ok(n)
        })
    }

    pub(super) fn tasks_in(&self, db: &Connection, channel_id: &str) -> Result<Vec<StoredTask>> {
        query_all(db, task_select!("where channel_id = ?1 order by id"), [channel_id], |r| self.task_row(db, r))
    }

    /// Every task of a channel, oldest first.
    pub fn tasks(&self, channel_id: &str) -> Result<Vec<StoredTask>> {
        self.with_reader(|db| self.tasks_in(db, channel_id))
    }

    pub(super) fn paused_task_channels_in(db: &Connection) -> Result<HashMap<String, i64>> {
        // Literal `status in (0, 5, 6, 7)` lets SQLite satisfy this with a covering seek on `tasks_by_status`.
        let rows = query_all(
            db,
            "select channel_id, min(coalesce(resumes_at, 0)) from tasks where status = 5 and status in (0, 5, 6, 7) group by channel_id",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok(rows.into_iter().collect())
    }

    /// Every channel that has a task paused at a usage limit, with when the first of them may go on.
    pub fn paused_task_channels(&self) -> Result<HashMap<String, i64>> {
        self.with_reader(Self::paused_task_channels_in)
    }

    pub fn task(&self, channel_id: &str, id: &str) -> Result<Option<StoredTask>> {
        let Some(tid) = parse_task_id(id) else { return Ok(None) };
        self.with_reader(|db| query_opt(db, task_select!("where channel_id = ?1 and id = ?2"), params![channel_id, tid], |r| self.task_row(db, r)))
    }

    /// Slim variant of `board_tasks` returning only the fields sent to the Board UI, avoiding selecting and parsing
    /// internal columns (`session`, `worktree`, `base`, `reviews`, `land_from`, `land_to`, `seat`, `skills`).
    pub fn board_tasks_view(&self, since: i64, most: usize) -> Result<Vec<Task>> {
        Ok(self.board_tasks(since, most)?.into_iter().map(|s| s.task).collect())
    }

    /// What the Board shows, in every channel, newest change first: every task that is not over, and those over since
    /// `since`, in milliseconds since 1970. At most `most` of each.
    pub fn board_tasks(&self, since: i64, most: usize) -> Result<Vec<StoredTask>> {
        self.with_reader(|db| {
            let mut out =
                query_all(db, task_select!("where status in (0, 1, 5, 6, 7) order by updated_at desc limit ?1"), [most as i64], |r| self.task_row(db, r))?;
            out.extend(query_all(
                db,
                task_select!("where status in (2, 3, 4) and updated_at >= ?2 order by updated_at desc limit ?1"),
                params![most as i64, since],
                |r| self.task_row(db, r),
            )?);
            Ok(out)
        })
    }

    /// Every paused task, in every channel: what goes on at its time, also after a restart.
    pub fn paused_tasks(&self) -> Result<Vec<StoredTask>> {
        self.with_reader(|db| query_all(db, task_select!("where status = 5 and status in (0, 5, 6, 7)"), [], |r| self.task_row(db, r)))
    }

    pub fn set_task_status(&self, channel_id: &str, id: &str, status: TaskStatus) -> Result<()> {
        // Clear a stale blocked landing when the task moves on (working, reviewing, or ended) so a later
        // question for the lead is not mistaken for needing the person. Leave applied/pushed/undone intact.
        let sql = if matches!(status, TaskStatus::Waiting | TaskStatus::Paused) {
            "update tasks set status = ?3, resumes_at = null, updated_at = ?4 where channel_id = ?1 and id = ?2"
        } else {
            "update tasks set status = ?3, resumes_at = null, landing = case when json_extract(landing, '$.status') = 'blocked' then null else landing end, updated_at = ?4 where channel_id = ?1 and id = ?2"
        };
        self.exec_task(id, true, |db, tid| exec(db, sql, params![channel_id, tid, task_status_code(status), now()]))
    }

    /// Pauses a task until `resumes_at`, in milliseconds since 1970.
    pub fn pause_task(&self, channel_id: &str, id: &str, resumes_at: i64) -> Result<()> {
        self.exec_task(id, true, |db, tid| {
            exec(
                db,
                "update tasks set status = 5, resumes_at = ?3, updated_at = ?4 where channel_id = ?1 and id = ?2",
                params![channel_id, tid, resumes_at, now()],
            )
        })
    }

    /// Moves a task's worker onto `seat`, as `author`; `None` puts it back on its handle's seat.
    pub fn set_task_seat(&self, channel_id: &str, id: &str, seat: Option<&Seat>, author: &Author) -> Result<()> {
        let seat = seat.map(serde_json::to_string).transpose().map_err(|e| e.to_string())?;
        self.exec_task(id, true, |db, tid| {
            let tx = db.unchecked_transaction().map_err(failed)?;
            let author_id = self.resolve_author_in_tx(&tx, author)?;
            let n = exec(
                &tx,
                "update tasks set seat = ?3, author_id = ?4, author_speed = ?5, updated_at = ?6 where channel_id = ?1 and id = ?2",
                params![channel_id, tid, seat, author_id, author.speed, now()],
            )?;
            tx.commit().map_err(failed)?;
            Ok(n)
        })
    }

    /// Keeps the CLI session a task's worker continues.
    pub fn set_task_session(&self, channel_id: &str, id: &str, session: Option<&str>) -> Result<()> {
        self.exec_task(id, false, |db, tid| exec(db, "update tasks set session = ?3 where channel_id = ?1 and id = ?2", params![channel_id, tid, session]))
    }

    /// Keeps the worktree a writing task works in, and the commit its diff is taken against.
    pub fn set_task_worktree(&self, channel_id: &str, id: &str, worktree: Option<&str>, base: Option<&str>) -> Result<()> {
        self.exec_task(id, false, |db, tid| {
            exec(db, "update tasks set worktree = ?3, base = ?4 where channel_id = ?1 and id = ?2", params![channel_id, tid, worktree, base])
        })
    }

    pub fn set_task_reviews(&self, channel_id: &str, id: &str, reviews: u32) -> Result<()> {
        self.exec_task(id, false, |db, tid| exec(db, "update tasks set reviews = ?3 where channel_id = ?1 and id = ?2", params![channel_id, tid, reviews]))
    }

    /// Keeps where a writing task's work stands in the channel's worktree: `from` only the first time it is given.
    pub fn set_task_land_range(&self, channel_id: &str, id: &str, from: &str, to: &str) -> Result<()> {
        self.exec_task(id, false, |db, tid| {
            exec(db, "update tasks set land_from = coalesce(land_from, ?3), land_to = ?4 where channel_id = ?1 and id = ?2", params![channel_id, tid, from, to])
        })
    }

    /// Keeps where a task's changes went.
    pub fn set_task_landing(&self, channel_id: &str, id: &str, landing: Option<&TaskLanding>) -> Result<()> {
        let raw = landing.map(serde_json::to_string).transpose().map_err(|e| e.to_string())?;
        self.exec_task(id, false, |db, tid| {
            exec(db, "update tasks set landing = ?3, updated_at = ?4 where channel_id = ?1 and id = ?2", params![channel_id, tid, raw, now()])
        })
    }

    /// Points a task at the message of the main conversation its thread hangs from.
    pub fn set_task_root(&self, channel_id: &str, id: &str, root_seq: i64) -> Result<()> {
        self.exec_task(id, false, |db, tid| exec(db, "update tasks set root_seq = ?3 where channel_id = ?1 and id = ?2", params![channel_id, tid, root_seq]))
    }
}
