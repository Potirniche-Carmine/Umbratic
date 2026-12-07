//! What Umbratic keeps between launches: folders, workstreams with their teams, every message, what each agent did
//! in its turns, and each agent's CLI session. One SQLite file in the data folder.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension, Row};

use crate::model::{Author, Folder, Message, MessageKind, ProviderId, Settings, Step, StepKind, TeamChoice, Verdict, LEAD};

const SCHEMA_VERSION: i64 = 2;

struct Inner {
    db: Connection,
    /// Cached snapshot metadata (`folders`, `workstreams`, `settings`, `current`, `lead_sessions`), cleared
    /// synchronously under this mutex on every write to those tables.
    snapshot: Option<Arc<SnapshotData>>,
}

pub struct Store {
    inner: Mutex<Inner>,
}

/// A workstream as stored. The engine adds what it knows live (who is working) before it reaches the interface.
pub struct StoredWorkstream {
    pub id: String,
    pub folder_id: String,
    pub name: String,
    pub team: TeamChoice,
    pub unread: u32,
}

/// Everything `Engine::snapshot` needs from SQLite, loaded under one connection lock.
pub struct SnapshotData {
    pub settings: Settings,
    pub current: Option<String>,
    pub folders: Vec<Folder>,
    pub workstreams: Vec<StoredWorkstream>,
    /// `workstream_id -> provider_str` for workstreams holding a saved lead CLI session.
    pub lead_sessions: HashMap<String, String>,
}

/// Everything `workstreams.open` needs from SQLite, loaded under one connection lock.
pub struct OpenedWorkstream {
    pub messages: Vec<Message>,
    pub last: Vec<Step>,
    /// Whether opening changed `current` or cleared unread messages (and therefore warrants a snapshot broadcast).
    pub changed: bool,
}

/// A message about to be stored: the store gives it its id, place and time.
pub struct Draft<'a> {
    pub workstream_id: &'a str,
    pub run_id: &'a str,
    pub from: &'a str,
    pub to: Vec<String>,
    pub kind: MessageKind,
    pub main: bool,
    pub body: &'a str,
    pub verdict: Option<Verdict>,
    pub author: Option<Author>,
}

type Result<T> = std::result::Result<T, String>;

fn failed(error: rusqlite::Error) -> String {
    format!("Umbratic could not read or write its data: {error}.")
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|elapsed| elapsed.as_millis() as i64).unwrap_or(0)
}

/// A random name for a record or a run.
pub fn random_id(bytes: usize) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut raw = vec![0u8; bytes];
    getrandom::fill(&mut raw).expect("the system has no source of random numbers");
    let mut out = Vec::with_capacity(bytes * 2);
    for byte in raw {
        out.push(HEX[(byte >> 4) as usize]);
        out.push(HEX[(byte & 0x0f) as usize]);
    }
    // SAFETY: every byte pushed comes from the ASCII table `HEX`.
    unsafe { String::from_utf8_unchecked(out) }
}

fn message_kind_str(kind: MessageKind) -> &'static str {
    match kind {
        MessageKind::Message => "message",
        MessageKind::Task => "task",
        MessageKind::Report => "report",
        MessageKind::Review => "review",
        MessageKind::Error => "error",
    }
}

fn message_kind_from_str(text: &str) -> MessageKind {
    match text {
        "task" => MessageKind::Task,
        "report" => MessageKind::Report,
        "review" => MessageKind::Review,
        "error" => MessageKind::Error,
        _ => MessageKind::Message,
    }
}

fn verdict_str(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Pass => "pass",
        Verdict::Fail => "fail",
    }
}

fn verdict_from_str(text: &str) -> Option<Verdict> {
    match text {
        "pass" => Some(Verdict::Pass),
        "fail" => Some(Verdict::Fail),
        _ => None,
    }
}

fn step_kind_str(kind: StepKind) -> &'static str {
    match kind {
        StepKind::Text => "text",
        StepKind::Tool => "tool",
        StepKind::Output => "output",
    }
}

fn step_kind_from_str(text: &str) -> StepKind {
    match text {
        "tool" => StepKind::Tool,
        "output" => StepKind::Output,
        _ => StepKind::Text,
    }
}

/// Fast path for the common single-recipient JSON array (`["lead"]`, `["user"]`, `["reviewer"]`, `["worker-1"]`).
fn parse_recipients(raw: &str) -> Vec<String> {
    if let Some(inner) = raw.strip_prefix("[\"").and_then(|s| s.strip_suffix("\"]")) {
        if !inner.contains('"') && !inner.contains('\\') {
            return vec![inner.to_owned()];
        }
    }
    serde_json::from_str(raw).unwrap_or_default()
}

fn parse_author_cached(raw: Option<String>, cache: &mut Vec<(String, Author)>) -> Option<Author> {
    let raw = raw?;
    if let Some((_, found)) = cache.iter().find(|(key, _)| key == &raw) {
        return Some(found.clone());
    }
    let parsed: Author = serde_json::from_str(&raw).ok()?;
    if cache.len() < 16 {
        cache.push((raw, parsed.clone()));
    }
    Some(parsed)
}

fn map_step_row(workstream_id: &str, row: &Row) -> rusqlite::Result<Step> {
    let kind: String = row.get(4)?;
    Ok(Step {
        id: row.get(0)?,
        workstream_id: workstream_id.to_owned(),
        run_id: row.get(1)?,
        handle: row.get(2)?,
        after: row.get(3)?,
        kind: step_kind_from_str(&kind),
        body: row.get(5)?,
        detail: row.get(6)?,
        at: row.get(7)?,
    })
}

impl Store {
    pub fn open(file: &Path) -> Result<Store> {
        let db = Connection::open(file).map_err(failed)?;
        // Per-connection pragmas: WAL + synchronous=NORMAL is SQLite's recommended durable mode without per-write fsync stalls.
        db.execute_batch(
            "pragma synchronous = normal;
             pragma busy_timeout = 5000;
             pragma foreign_keys = on;
             pragma temp_store = memory;
             pragma cache_size = -16000;",
        )
        .map_err(failed)?;

        let version: i64 = db.query_row("pragma user_version", [], |row| row.get(0)).map_err(failed)?;
        if version < SCHEMA_VERSION {
            if version < 1 {
                db.execute_batch(
                    "pragma journal_mode = wal;
                     create table if not exists folders (id text primary key, name text not null, path text not null, created_at integer not null);
                     create table if not exists workstreams (id text primary key, folder_id text not null references folders(id) on delete cascade,
                       name text not null, team text not null, read_seq integer not null default 0, created_at integer not null);
                     create table if not exists messages (id text primary key, workstream_id text not null references workstreams(id) on delete cascade,
                       run_id text not null, seq integer not null, sender text not null, recipients text not null, kind text not null,
                       main integer not null, body text not null, verdict text, author text, at integer not null);
                     create index if not exists messages_by_workstream on messages (workstream_id, seq);
                     create table if not exists sessions (workstream_id text not null references workstreams(id) on delete cascade,
                       handle text not null, provider text not null, session text not null, primary key (workstream_id, handle));
                     create table if not exists steps (id integer primary key autoincrement,
                       workstream_id text not null references workstreams(id) on delete cascade, run_id text not null, handle text not null,
                       after_seq integer not null, kind text not null, body text not null, detail text, at integer not null);
                     create index if not exists steps_by_agent on steps (workstream_id, run_id, handle, id);
                     create table if not exists settings (key text primary key, value text not null);",
                )
                .map_err(failed)?;
                // An earlier Umbratic kept a `settings (key, payload)` table in the same SQLite file. Move it aside so the
                // current engine gets its own `settings (key, value)` table without losing the old rows.
                let has_setting_value: bool =
                    db.query_row("select count(*) from pragma_table_info('settings') where name = 'value'", [], |row| row.get(0)).map_err(failed)?;
                if !has_setting_value {
                    let has_legacy: bool = db
                        .query_row("select count(*) from sqlite_master where type = 'table' and name = 'legacy_settings'", [], |row| row.get(0))
                        .map_err(failed)?;
                    let sql = if has_legacy {
                        "drop table settings;
                         create table settings (key text primary key, value text not null);"
                    } else {
                        "alter table settings rename to legacy_settings;
                         create table settings (key text primary key, value text not null);"
                    };
                    db.execute_batch(sql).map_err(failed)?;
                }
                // What an agent was last told of its teammates, kept since a session can outlive a change of team.
                let has_roster: bool =
                    db.query_row("select count(*) from pragma_table_info('sessions') where name = 'roster'", [], |row| row.get(0)).map_err(failed)?;
                if !has_roster {
                    db.execute_batch("alter table sessions add column roster text").map_err(failed)?;
                }
                // The lead was the orchestrator and the reviewer was QA, by handle `orchestrator` and `qa`. What was kept
                // under those names is carried over. An agent's CLI session was told the old ones, so the agents of such a
                // workstream start anew: the chat stays, and each is told its team again at its next turn.
                db.execute_batch(
                    r#"delete from sessions where workstream_id in (select workstream_id from sessions where handle in ('orchestrator', 'qa'));
                       update workstreams set team = replace(replace(team, '"orchestrator":', '"lead":'), '"qa":', '"reviewer":') where team like '%"orchestrator":%';
                       update messages set sender = 'lead' where sender = 'orchestrator';
                       update messages set sender = 'reviewer' where sender = 'qa';
                       update messages set recipients = replace(replace(recipients, '"orchestrator"', '"lead"'), '"qa"', '"reviewer"')
                         where recipients like '%"orchestrator"%' or recipients like '%"qa"%';
                       update messages set author = replace(replace(author, '"role":"orchestrator"', '"role":"lead"'), '"role":"qa"', '"role":"reviewer"')
                         where author like '%"role":"orchestrator"%' or author like '%"role":"qa"%';
                       update steps set handle = 'lead' where handle = 'orchestrator';
                       update steps set handle = 'reviewer' where handle = 'qa';
                       update settings set value = replace(value, '"qaRounds":', '"reviewRounds":') where value like '%"qaRounds":%';"#,
                )
                .map_err(failed)?;
            }
            // Partial indexes for O(log N) unread counts on workstreams and latest tool step lookup on open.
            db.execute_batch(
                "create index if not exists messages_unread on messages (workstream_id, seq) where main = 1 and sender <> 'user';
                 create index if not exists steps_last_tool on steps (workstream_id, handle, id desc) where kind = 'tool';
                 pragma user_version = 2;",
            )
            .map_err(failed)?;
        }
        Ok(Store { inner: Mutex::new(Inner { db, snapshot: None }) })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn folders_in(db: &Connection) -> Result<Vec<Folder>> {
        let mut query = db.prepare_cached("select id, name, path from folders order by created_at, rowid").map_err(failed)?;
        let rows = query.query_map([], |row| Ok(Folder { id: row.get(0)?, name: row.get(1)?, path: row.get(2)? })).map_err(failed)?;
        rows.collect::<rusqlite::Result<_>>().map_err(failed)
    }

    pub fn folders(&self) -> Result<Vec<Folder>> {
        Self::folders_in(&self.lock().db)
    }

    pub fn folder(&self, id: &str) -> Result<Folder> {
        let inner = self.lock();
        let mut query = inner.db.prepare_cached("select id, name, path from folders where id = ?1").map_err(failed)?;
        query
            .query_row([id], |row| Ok(Folder { id: row.get(0)?, name: row.get(1)?, path: row.get(2)? }))
            .optional()
            .map_err(failed)?
            .ok_or_else(|| "That folder is no longer in the list.".to_owned())
    }

    pub fn add_folder(&self, name: &str, path: &str) -> Result<Folder> {
        let folder = Folder { id: random_id(8), name: name.to_owned(), path: path.to_owned() };
        let mut inner = self.lock();
        inner
            .db
            .prepare_cached("insert into folders (id, name, path, created_at) values (?1, ?2, ?3, ?4)")
            .map_err(failed)?
            .execute(params![folder.id, folder.name, folder.path, now()])
            .map_err(failed)?;
        inner.snapshot = None;
        Ok(folder)
    }

    pub fn rename_folder(&self, id: &str, name: &str) -> Result<()> {
        let mut inner = self.lock();
        inner.db.prepare_cached("update folders set name = ?2 where id = ?1").map_err(failed)?.execute(params![id, name]).map_err(failed)?;
        inner.snapshot = None;
        Ok(())
    }

    pub fn remove_folder(&self, id: &str) -> Result<()> {
        let mut inner = self.lock();
        inner.db.prepare_cached("delete from folders where id = ?1").map_err(failed)?.execute([id]).map_err(failed)?;
        inner.snapshot = None;
        Ok(())
    }

    const WORKSTREAMS_ALL: &'static str = "select w.id, w.folder_id, w.name, w.team,
        (select count(*) from messages m where m.workstream_id = w.id and m.main = 1 and m.sender <> 'user' and m.seq > w.read_seq)
        from workstreams w order by w.created_at, w.rowid";

    const WORKSTREAM_ONE: &'static str = "select w.id, w.folder_id, w.name, w.team,
        (select count(*) from messages m where m.workstream_id = w.id and m.main = 1 and m.sender <> 'user' and m.seq > w.read_seq)
        from workstreams w where w.id = ?1";

    fn workstream_row(row: &Row) -> rusqlite::Result<(String, String, String, String, u32)> {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
    }

    fn workstream_from((id, folder_id, name, team, unread): (String, String, String, String, u32)) -> Result<StoredWorkstream> {
        let team = serde_json::from_str(&team).map_err(|_| format!("The team of the workstream {name} could not be read."))?;
        Ok(StoredWorkstream { id, folder_id, name, team, unread })
    }

    fn workstreams_in(db: &Connection) -> Result<Vec<StoredWorkstream>> {
        let mut query = db.prepare_cached(Self::WORKSTREAMS_ALL).map_err(failed)?;
        let rows = query.query_map([], Self::workstream_row).map_err(failed)?.collect::<rusqlite::Result<Vec<_>>>().map_err(failed)?;
        rows.into_iter().map(Self::workstream_from).collect()
    }

    pub fn workstreams(&self) -> Result<Vec<StoredWorkstream>> {
        Self::workstreams_in(&self.lock().db)
    }

    pub fn workstream(&self, id: &str) -> Result<StoredWorkstream> {
        let inner = self.lock();
        let mut query = inner.db.prepare_cached(Self::WORKSTREAM_ONE).map_err(failed)?;
        let row = query
            .query_row([id], Self::workstream_row)
            .optional()
            .map_err(failed)?
            .ok_or_else(|| "That workstream no longer exists.".to_owned())?;
        Self::workstream_from(row)
    }

    /// Loads everything `Engine::snapshot` needs in a single lock acquisition, reusing the in-memory copy until
    /// any write invalidates it.
    pub fn snapshot_data(&self, settings_key: &str, current_key: &str) -> Result<Arc<SnapshotData>> {
        let mut inner = self.lock();
        if let Some(cached) = &inner.snapshot {
            return Ok(Arc::clone(cached));
        }
        let mut settings_raw: Option<String> = None;
        let mut current = None;
        {
            let mut query = inner.db.prepare_cached("select key, value from settings where key in (?1, ?2)").map_err(failed)?;
            let mut rows = query.query(params![settings_key, current_key]).map_err(failed)?;
            while let Some(row) = rows.next().map_err(failed)? {
                let key: String = row.get(0).map_err(failed)?;
                let value: String = row.get(1).map_err(failed)?;
                if key == settings_key {
                    settings_raw = Some(value);
                } else if key == current_key {
                    current = Some(value);
                }
            }
        }
        let settings: Settings = settings_raw.as_deref().and_then(|kept| serde_json::from_str(kept).ok()).unwrap_or_default();
        let folders = Self::folders_in(&inner.db)?;
        let workstreams = Self::workstreams_in(&inner.db)?;
        let mut lead_sessions = HashMap::new();
        {
            let mut query = inner.db.prepare_cached("select workstream_id, provider from sessions where handle = ?1").map_err(failed)?;
            let mut rows = query.query([LEAD]).map_err(failed)?;
            while let Some(row) = rows.next().map_err(failed)? {
                lead_sessions.insert(row.get(0).map_err(failed)?, row.get(1).map_err(failed)?);
            }
        }
        let data = Arc::new(SnapshotData { settings, current, folders, workstreams, lead_sessions });
        inner.snapshot = Some(Arc::clone(&data));
        Ok(data)
    }

    /// Loads messages and latest tool steps for a workstream, updating `current` and `read_seq` only when changed.
    pub fn open_workstream(&self, id: &str, current_key: &str) -> Result<OpenedWorkstream> {
        let mut inner = self.lock();
        let read_seq: i64 = inner
            .db
            .prepare_cached("select read_seq from workstreams where id = ?1")
            .map_err(failed)?
            .query_row([id], |row| row.get(0))
            .optional()
            .map_err(failed)?
            .ok_or_else(|| "That workstream no longer exists.".to_owned())?;
        let messages = Self::messages_in(&inner.db, id)?;
        let max_seq = messages.last().map_or(0, |message| message.seq);

        let mut changed = false;
        let prev_current: Option<String> = inner
            .db
            .prepare_cached("select value from settings where key = ?1")
            .map_err(failed)?
            .query_row([current_key], |row| row.get(0))
            .optional()
            .map_err(failed)?;
        if prev_current.as_deref() != Some(id) {
            inner
                .db
                .prepare_cached("insert into settings (key, value) values (?1, ?2) on conflict (key) do update set value = excluded.value")
                .map_err(failed)?
                .execute(params![current_key, id])
                .map_err(failed)?;
            changed = true;
        }
        if max_seq > read_seq {
            inner
                .db
                .prepare_cached("update workstreams set read_seq = ?2 where id = ?1")
                .map_err(failed)?
                .execute(params![id, max_seq])
                .map_err(failed)?;
            changed = true;
        }
        if changed {
            inner.snapshot = None;
        }
        let last = Self::last_steps_in(&inner.db, id)?;
        Ok(OpenedWorkstream { messages, last, changed })
    }

    /// The team of the folder's newest workstream: what a new one starts with.
    pub fn newest_team(&self, folder_id: &str) -> Result<Option<TeamChoice>> {
        let team: Option<String> = self
            .lock()
            .db
            .prepare_cached("select team from workstreams where folder_id = ?1 order by created_at desc, rowid desc limit 1")
            .map_err(failed)?
            .query_row([folder_id], |row| row.get(0))
            .optional()
            .map_err(failed)?;
        Ok(team.and_then(|team| serde_json::from_str(&team).ok()))
    }

    pub fn add_workstream(&self, folder_id: &str, name: &str, team: &TeamChoice) -> Result<String> {
        let id = random_id(8);
        let team = serde_json::to_string(team).map_err(|error| error.to_string())?;
        let mut inner = self.lock();
        inner
            .db
            .prepare_cached("insert into workstreams (id, folder_id, name, team, created_at) values (?1, ?2, ?3, ?4, ?5)")
            .map_err(failed)?
            .execute(params![id, folder_id, name, team, now()])
            .map_err(failed)?;
        inner.snapshot = None;
        Ok(id)
    }

    pub fn rename_workstream(&self, id: &str, name: &str) -> Result<()> {
        let mut inner = self.lock();
        inner.db.prepare_cached("update workstreams set name = ?2 where id = ?1").map_err(failed)?.execute(params![id, name]).map_err(failed)?;
        inner.snapshot = None;
        Ok(())
    }

    pub fn remove_workstream(&self, id: &str) -> Result<()> {
        let mut inner = self.lock();
        inner.db.prepare_cached("delete from workstreams where id = ?1").map_err(failed)?.execute([id]).map_err(failed)?;
        inner.snapshot = None;
        Ok(())
    }

    pub fn set_team(&self, id: &str, team: &TeamChoice) -> Result<()> {
        let team = serde_json::to_string(team).map_err(|error| error.to_string())?;
        let mut inner = self.lock();
        inner.db.prepare_cached("update workstreams set team = ?2 where id = ?1").map_err(failed)?.execute(params![id, team]).map_err(failed)?;
        inner.snapshot = None;
        Ok(())
    }

    pub fn mark_read(&self, id: &str) -> Result<()> {
        let mut inner = self.lock();
        inner
            .db
            .prepare_cached("update workstreams set read_seq = (select coalesce(max(seq), 0) from messages where workstream_id = ?1) where id = ?1")
            .map_err(failed)?
            .execute([id])
            .map_err(failed)?;
        inner.snapshot = None;
        Ok(())
    }

    pub fn post(&self, draft: Draft) -> Result<Message> {
        let mut inner = self.lock();
        let seq: i64 = inner
            .db
            .prepare_cached("select coalesce(max(seq), 0) + 1 from messages where workstream_id = ?1")
            .map_err(failed)?
            .query_row([draft.workstream_id], |row| row.get(0))
            .map_err(failed)?;
        let message = Message {
            id: random_id(8),
            workstream_id: draft.workstream_id.to_owned(),
            run_id: draft.run_id.to_owned(),
            seq,
            from: draft.from.to_owned(),
            to: draft.to,
            kind: draft.kind,
            main: draft.main,
            body: draft.body.to_owned(),
            verdict: draft.verdict,
            author: draft.author,
            at: now(),
        };
        inner
            .db
            .prepare_cached(
                "insert into messages (id, workstream_id, run_id, seq, sender, recipients, kind, main, body, verdict, author, at)
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            )
            .map_err(failed)?
            .execute(params![
                message.id,
                message.workstream_id,
                message.run_id,
                message.seq,
                message.from,
                serde_json::to_string(&message.to).unwrap_or_default(),
                message_kind_str(message.kind),
                message.main,
                message.body,
                message.verdict.map(verdict_str),
                message.author.as_ref().and_then(|author| serde_json::to_string(author).ok()),
                message.at,
            ])
            .map_err(failed)?;
        if message.main && message.from != "user" {
            inner.snapshot = None;
        }
        Ok(message)
    }

    /// The `seq` of a workstream's newest message: 0 before its first.
    pub fn newest(&self, workstream_id: &str) -> Result<i64> {
        self.lock()
            .db
            .prepare_cached("select coalesce(max(seq), 0) from messages where workstream_id = ?1")
            .map_err(failed)?
            .query_row([workstream_id], |row| row.get(0))
            .map_err(failed)
    }

    /// Keeps one thing an agent did in a turn that began after the message with the `seq` `after`.
    #[allow(clippy::too_many_arguments)]
    pub fn add_step(&self, workstream_id: &str, run_id: &str, handle: &str, after: i64, kind: StepKind, body: &str, detail: Option<&str>) -> Result<Step> {
        let inner = self.lock();
        let at = now();
        inner
            .db
            .prepare_cached("insert into steps (workstream_id, run_id, handle, after_seq, kind, body, detail, at) values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)")
            .map_err(failed)?
            .execute(params![workstream_id, run_id, handle, after, step_kind_str(kind), body, detail, at])
            .map_err(failed)?;
        Ok(Step {
            id: inner.db.last_insert_rowid(),
            workstream_id: workstream_id.to_owned(),
            run_id: run_id.to_owned(),
            handle: handle.to_owned(),
            after,
            kind,
            body: body.to_owned(),
            detail: detail.map(str::to_owned),
            at,
        })
    }

    /// Everything one agent did in a run, oldest first.
    pub fn steps(&self, workstream_id: &str, run_id: &str, handle: &str) -> Result<Vec<Step>> {
        let inner = self.lock();
        let mut query = inner
            .db
            .prepare_cached("select id, run_id, handle, after_seq, kind, body, detail, at from steps where workstream_id = ?1 and run_id = ?2 and handle = ?3 order by id")
            .map_err(failed)?;
        let rows = query.query_map(params![workstream_id, run_id, handle], |row| map_step_row(workstream_id, row)).map_err(failed)?;
        rows.collect::<rusqlite::Result<_>>().map_err(failed)
    }

    fn last_steps_in(db: &Connection, workstream_id: &str) -> Result<Vec<Step>> {
        // Uses literal `kind = 'tool'` so SQLite plans this against the partial covering index `steps_last_tool`.
        let mut query = db
            .prepare_cached(
                "select id, run_id, handle, after_seq, kind, body, detail, at from steps
                 where id in (select max(id) from steps where workstream_id = ?1 and kind = 'tool' group by handle)
                 order by id",
            )
            .map_err(failed)?;
        let rows = query.query_map([workstream_id], |row| map_step_row(workstream_id, row)).map_err(failed)?;
        rows.collect::<rusqlite::Result<_>>().map_err(failed)
    }

    /// The last tool each agent of a workstream used, in any run.
    pub fn last_steps(&self, workstream_id: &str) -> Result<Vec<Step>> {
        Self::last_steps_in(&self.lock().db, workstream_id)
    }

    fn messages_in(db: &Connection, workstream_id: &str) -> Result<Vec<Message>> {
        let mut query = db
            .prepare_cached("select id, run_id, seq, sender, recipients, kind, main, body, verdict, author, at from messages where workstream_id = ?1 order by seq")
            .map_err(failed)?;
        let mut author_cache: Vec<(String, Author)> = Vec::with_capacity(8);
        let mut rows = query.query([workstream_id]).map_err(failed)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(failed)? {
            let recipients: String = row.get(4).map_err(failed)?;
            let kind: String = row.get(5).map_err(failed)?;
            let verdict: Option<String> = row.get(8).map_err(failed)?;
            let author: Option<String> = row.get(9).map_err(failed)?;
            out.push(Message {
                id: row.get(0).map_err(failed)?,
                workstream_id: workstream_id.to_owned(),
                run_id: row.get(1).map_err(failed)?,
                seq: row.get(2).map_err(failed)?,
                from: row.get(3).map_err(failed)?,
                to: parse_recipients(&recipients),
                kind: message_kind_from_str(&kind),
                main: row.get(6).map_err(failed)?,
                body: row.get(7).map_err(failed)?,
                verdict: verdict.as_deref().and_then(verdict_from_str),
                author: parse_author_cached(author, &mut author_cache),
                at: row.get(10).map_err(failed)?,
            });
        }
        Ok(out)
    }

    pub fn messages(&self, workstream_id: &str) -> Result<Vec<Message>> {
        Self::messages_in(&self.lock().db, workstream_id)
    }

    /// The CLI session an agent of a workstream continues, when it was started by the same provider, and what the
    /// agent was last told of its teammates (`team::roster`), when that is known.
    pub fn session(&self, workstream_id: &str, handle: &str, provider: ProviderId) -> Result<Option<(String, Option<String>)>> {
        self.lock()
            .db
            .prepare_cached("select session, roster from sessions where workstream_id = ?1 and handle = ?2 and provider = ?3")
            .map_err(failed)?
            .query_row(params![workstream_id, handle, provider.as_str()], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()
            .map_err(failed)
    }

    pub fn set_session(&self, workstream_id: &str, handle: &str, provider: ProviderId, session: Option<&str>, roster: &str) -> Result<()> {
        let mut inner = self.lock();
        match session {
            Some(session) => inner
                .db
                .prepare_cached(
                    "insert into sessions (workstream_id, handle, provider, session, roster) values (?1, ?2, ?3, ?4, ?5)
                     on conflict (workstream_id, handle) do update set provider = excluded.provider, session = excluded.session, roster = excluded.roster",
                )
                .map_err(failed)?
                .execute(params![workstream_id, handle, provider.as_str(), session, roster]),
            None => inner.db.prepare_cached("delete from sessions where workstream_id = ?1 and handle = ?2").map_err(failed)?.execute(params![workstream_id, handle]),
        }
        .map_err(failed)?;
        if handle == LEAD {
            inner.snapshot = None;
        }
        Ok(())
    }

    pub fn has_session(&self, workstream_id: &str, handle: &str, provider: ProviderId) -> Result<bool> {
        self.lock()
            .db
            .prepare_cached("select exists(select 1 from sessions where workstream_id = ?1 and handle = ?2 and provider = ?3)")
            .map_err(failed)?
            .query_row(params![workstream_id, handle, provider.as_str()], |row| row.get(0))
            .map_err(failed)
    }

    /// Removes every agent's saved CLI session for a workstream so the next turn starts a fresh conversation.
    pub fn clear_sessions(&self, workstream_id: &str) -> Result<()> {
        let mut inner = self.lock();
        inner.db.prepare_cached("delete from sessions where workstream_id = ?1").map_err(failed)?.execute([workstream_id]).map_err(failed)?;
        inner.snapshot = None;
        Ok(())
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        self.lock()
            .db
            .prepare_cached("select value from settings where key = ?1")
            .map_err(failed)?
            .query_row([key], |row| row.get(0))
            .optional()
            .map_err(failed)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        let mut inner = self.lock();
        inner
            .db
            .prepare_cached("insert into settings (key, value) values (?1, ?2) on conflict (key) do update set value = excluded.value")
            .map_err(failed)?
            .execute(params![key, value])
            .map_err(failed)?;
        inner.snapshot = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Role, LEAD, REVIEWER};

    /// A workstream kept when the lead was the orchestrator and the reviewer was QA opens under the names they have
    /// now, with its chat and its steps. Its agents' CLI sessions, which were told the old names, are let go.
    #[test]
    fn what_was_kept_under_the_old_names_is_carried_over() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("umbratic.sqlite");
        Store::open(&file)
            .unwrap()
            .lock()
            .db
            .execute_batch(
                r#"pragma user_version = 0;
                   insert into folders values ('f', 'atlas', '/atlas', 1);
                   insert into workstreams (id, folder_id, name, team, created_at) values ('w', 'f', 'Overview',
                     '{"orchestrator":{"provider":"claude","model":"fable","effort":"high"},"workers":[{"provider":"claude","model":"fable","effort":"low"}],"qa":{"provider":"codex","model":"gpt","effort":"high"},"access":"auto"}', 1);
                   insert into workstreams (id, folder_id, name, team, created_at) values ('alone', 'f', 'Alone',
                     '{"orchestrator":{"provider":"claude","model":"fable","effort":"high"},"workers":[],"qa":null,"access":"read"}', 2);
                   insert into messages values ('m1', 'w', 'r', 1, 'user', '["orchestrator"]', 'message', 1, 'Ask @qa.', null, null, 1);
                   insert into messages values ('m2', 'w', 'r', 2, 'qa', '["worker-1"]', 'review', 0, 'VERDICT: PASS', 'pass',
                     '{"name":"Codex","role":"qa","provider":"codex","model":"gpt"}', 2);
                   insert into sessions (workstream_id, handle, provider, session) values ('w', 'orchestrator', 'claude', 's1'), ('w', 'worker-1', 'claude', 's2');
                   insert into steps (workstream_id, run_id, handle, after_seq, kind, body, at) values ('w', 'r', 'qa', 1, 'text', 'Reading.', 1);
                   insert into settings values ('settings', '{"qaRounds":2}');"#,
            )
            .unwrap();

        let store = Store::open(&file).unwrap();
        let team = store.workstream("w").unwrap().team;
        assert_eq!((team.lead.effort.as_str(), team.reviewer.map(|seat| seat.model), team.workers.len()), ("high", Some("gpt".to_owned()), 1));
        assert_eq!(store.workstream("alone").unwrap().team.reviewer, None);
        let messages = store.messages("w").unwrap();
        // What a person or an agent wrote is theirs and stays as it was written.
        assert_eq!((messages[0].to.as_slice(), messages[0].body.as_str()), ([LEAD.to_owned()].as_slice(), "Ask @qa."));
        assert_eq!((messages[1].from.as_str(), messages[1].author.as_ref().map(|author| author.role)), (REVIEWER, Some(Role::Reviewer)));
        assert_eq!(store.steps("w", "r", REVIEWER).unwrap().len(), 1);
        assert_eq!(store.session("w", LEAD, ProviderId::Claude).unwrap(), None);
        assert_eq!(store.session("w", "worker-1", ProviderId::Claude).unwrap(), None);
        assert_eq!(store.setting("settings").unwrap().as_deref(), Some(r#"{"reviewRounds":2}"#));
    }

    /// A database left behind by the earlier Umbratic had `settings (key, payload)` instead of `(key, value)`.
    /// Opening it moves the old table aside instead of failing startup.
    #[test]
    fn opens_over_legacy_settings_table() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("umbratic.sqlite");
        Connection::open(&file)
            .unwrap()
            .execute_batch(
                r#"create table settings (key text primary key not null, payload text not null);
                   insert into settings values ('app', '{"harnessProfile":"engineering"}');"#,
            )
            .unwrap();

        let store = Store::open(&file).unwrap();
        assert_eq!(store.setting("settings").unwrap(), None);
        store.set_setting("settings", r#"{"theme":"dark"}"#).unwrap();
        assert_eq!(store.setting("settings").unwrap().as_deref(), Some(r#"{"theme":"dark"}"#));
        let legacy: String =
            store.lock().db.query_row("select payload from legacy_settings where key = 'app'", [], |row| row.get(0)).unwrap();
        assert_eq!(legacy, r#"{"harnessProfile":"engineering"}"#);
    }
}
