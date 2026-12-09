//! What Umbratic keeps between launches: folders, workstreams with their teams, every message, what each agent did
//! in its turns, and each agent's CLI session. One SQLite file in the data folder.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Row};

use crate::model::{Author, Folder, ImageAttachment, Landing, Message, MessageImage, MessageKind, ProviderId, Settings, Step, StepKind, TeamChoice, Verdict, Waiting, LEAD};
use crate::team;

const SCHEMA_VERSION: i64 = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeatState {
    Clean,
    Dirty,
}

impl SeatState {
    pub fn as_str(self) -> &'static str {
        match self {
            SeatState::Clean => "clean",
            SeatState::Dirty => "dirty",
        }
    }

    pub fn parse(text: &str) -> Self {
        match text {
            "dirty" => SeatState::Dirty,
            _ => SeatState::Clean,
        }
    }
}

struct Inner {
    db: Connection,
    /// Cached snapshot metadata (`folders`, `workstreams`, `settings`, `current`, `lead_sessions`), cleared
    /// synchronously under this mutex on every write to those tables.
    snapshot: Option<Arc<SnapshotData>>,
}

pub struct Store {
    inner: Mutex<Inner>,
    /// Dedicated read-only SQLite connection in WAL mode so concurrent `add_step` / `post` writes from parallel
    /// workers never block UI reads (`open_workstream`, `steps_page`, `snapshot_data`).
    reader: Mutex<Connection>,
    images_dir: PathBuf,
}

/// A workstream as stored. The engine adds what it knows live (who is working) before it reaches the interface.
#[derive(Clone)]
pub struct StoredWorkstream {
    pub id: String,
    pub folder_id: String,
    pub name: String,
    pub team: TeamChoice,
    pub unread: u32,
    /// What the lead's latest reply to the person waits on them for, until they write back.
    pub waiting: Option<Waiting>,
    /// When the lead last replied to the person.
    pub replied_at: Option<i64>,
    /// Saved unsent composer text for this workstream, if any.
    pub draft: Option<String>,
    /// Persistent git workstream branch (`umbratic/<slug>`), set lazily on first isolated run.
    pub branch: Option<String>,
    /// Starting branch (or detached short SHA) in the user's folder when branched.
    pub base_branch: Option<String>,
    /// Initial commit SHA when the workstream branched.
    pub base_commit: Option<String>,
    /// Pending or completed end-of-task landing summary.
    pub landing: Option<Landing>,
    /// Highest message `seq` before the latest manual `New session` or auto-topic reset.
    pub session_boundary_seq: i64,
    /// The model the kept CLI sessions are for, while a Direct agent sits on another one and was sent nothing there
    /// yet: put back on it, the agent goes on in them, and a message to any other model drops them.
    pub left_model: Option<String>,
}

/// Everything `Engine::snapshot` needs from SQLite, loaded under one connection lock.
#[derive(Clone)]
pub struct SnapshotData {
    pub settings: Settings,
    pub current: Option<String>,
    pub folders: Vec<Folder>,
    pub workstreams: Vec<StoredWorkstream>,
    /// `workstream_id -> set of provider strings` for workstreams holding saved lead CLI sessions.
    pub lead_sessions: HashMap<String, HashSet<String>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredSession {
    pub session: String,
    pub roster: Option<String>,
    pub last_seq: i64,
    /// The `seq` of the last main message an agent wrote before this session began: the chat up to it is what the
    /// session never saw. 0 when it began with the chat, or before this was kept.
    pub since_seq: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredHandoff {
    pub up_to_seq: i64,
    pub summary: String,
    pub from_provider: String,
    pub updated_at: i64,
}

/// Everything `workstreams.open` needs from SQLite, loaded under one connection lock.
pub struct OpenedWorkstream {
    pub messages: Vec<Message>,
    pub last: Vec<Step>,
    /// Whether opening changed `current` or cleared unread messages in SQLite.
    pub changed: bool,
    /// Whether opening actually cleared unread messages for this workstream (and warrants pushing a workstream update).
    pub unread_cleared: bool,
}

/// A workstream with its unread replies, and the lead's latest reply to the person (`r`): its kind and when it was
/// written, and its words while the person has not written since.
macro_rules! workstream_select {
    () => {
        "select w.id, w.folder_id, w.name, w.team,
           (select count(*) from messages m where m.workstream_id = w.id and m.main = 1 and m.sender <> 'user' and m.seq > w.read_seq),
           r.kind, r.at,
           case when exists (select 1 from messages u where u.workstream_id = w.id and u.main = 1 and u.sender = 'user' and u.seq > r.seq)
             then null else r.body end,
           w.draft, w.branch, w.base_branch, w.base_commit, w.landing, w.session_boundary_seq, w.left_model
         from workstreams w left join messages r on r.rowid =
           (select m.rowid from messages m where m.workstream_id = w.id and m.main = 1 and m.sender <> 'user' order by m.seq desc limit 1)"
    };
}

/// A workstream's row as `workstream_select!` reads it.
struct WorkstreamRow {
    id: String,
    folder_id: String,
    name: String,
    team: String,
    unread: u32,
    reply_kind: Option<String>,
    replied_at: Option<i64>,
    /// The latest reply's words, while the person has not written since.
    unanswered: Option<String>,
    draft: Option<String>,
    branch: Option<String>,
    base_branch: Option<String>,
    base_commit: Option<String>,
    landing: Option<String>,
    session_boundary_seq: i64,
    left_model: Option<String>,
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
    pub images: Vec<MessageImage>,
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
        // Per-connection pragmas: WAL + synchronous=NORMAL + compact 4 MiB cache & 8 MiB mmap keeps reads fast and RAM lean.
        db.execute_batch(
            "pragma journal_mode = wal;
             pragma synchronous = normal;
             pragma busy_timeout = 5000;
             pragma foreign_keys = on;
             pragma temp_store = memory;
             pragma cache_size = -4000;
             pragma mmap_size = 8388608;
             pragma journal_size_limit = 8388608;",
        )
        .map_err(failed)?;

        let version: i64 = db.query_row("pragma user_version", [], |row| row.get(0)).map_err(failed)?;
        if version < SCHEMA_VERSION {
            // The earlier Umbratic kept a number of its own in `user_version` of this same file, 5 at the last, and
            // the engine took it for its own: such a database passed the first five steps without them. So every
            // database below 12 goes through them, and each leaves alone what is already there.
            if version < 12 {
                db.execute_batch(
                    "create table if not exists folders (id text primary key, name text not null, path text not null, created_at integer not null);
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
                // Partial indexes for O(log N) unread counts on workstreams and latest tool step lookup on open.
                db.execute_batch(
                    "create index if not exists messages_unread on messages (workstream_id, seq) where main = 1 and sender <> 'user';
                     create index if not exists steps_last_tool on steps (workstream_id, handle, id desc) where kind = 'tool';
                     create index if not exists messages_user_main on messages (workstream_id, seq) where main = 1 and sender = 'user';",
                )
                .map_err(failed)?;
                let has_images: bool =
                    db.query_row("select count(*) from pragma_table_info('messages') where name = 'images'", [], |row| row.get(0)).map_err(failed)?;
                if !has_images {
                    db.execute_batch("alter table messages add column images text").map_err(failed)?;
                }
                let has_draft: bool =
                    db.query_row("select count(*) from pragma_table_info('workstreams') where name = 'draft'", [], |row| row.get(0)).map_err(failed)?;
                if !has_draft {
                    db.execute_batch("alter table workstreams add column draft text").map_err(failed)?;
                }
            }
            if version < 6 {
                let existing_cols: HashSet<String> = {
                    let mut stmt = db.prepare("select name from pragma_table_info('workstreams')").map_err(failed)?;
                    let cols = stmt
                        .query_map([], |row| row.get::<_, String>(0))
                        .map_err(failed)?
                        .collect::<rusqlite::Result<HashSet<String>>>()
                        .map_err(failed)?;
                    cols
                };
                for (col, ty) in [("branch", "text"), ("base_branch", "text"), ("base_commit", "text")] {
                    if !existing_cols.contains(col) {
                        db.execute_batch(&format!("alter table workstreams add column {col} {ty}")).map_err(failed)?;
                    }
                }
                db.execute_batch(
                    "create table if not exists worktree_seats (
                       workstream_id text not null references workstreams(id) on delete cascade,
                       handle text not null,
                       state text not null,
                       last_commit text,
                       primary key (workstream_id, handle)
                     );
                     pragma user_version = 6;",
                )
                .map_err(failed)?;
            }
            if version < 7 {
                let existing_cols: HashSet<String> = {
                    let mut stmt = db.prepare("select name from pragma_table_info('workstreams')").map_err(failed)?;
                    let cols = stmt
                        .query_map([], |row| row.get::<_, String>(0))
                        .map_err(failed)?
                        .collect::<rusqlite::Result<HashSet<String>>>()
                        .map_err(failed)?;
                    cols
                };
                if !existing_cols.contains("landing") {
                    db.execute_batch("alter table workstreams add column landing text").map_err(failed)?;
                }
                db.execute_batch("pragma user_version = 7;").map_err(failed)?;
            }
            if version < 8 {
                let existing_cols: HashSet<String> = {
                    let mut stmt = db.prepare("select name from pragma_table_info('workstreams')").map_err(failed)?;
                    let cols = stmt
                        .query_map([], |row| row.get::<_, String>(0))
                        .map_err(failed)?
                        .collect::<rusqlite::Result<HashSet<String>>>()
                        .map_err(failed)?;
                    cols
                };
                if !existing_cols.contains("session_boundary_seq") {
                    db.execute_batch("alter table workstreams add column session_boundary_seq integer not null default 0")
                        .map_err(failed)?;
                }
                let session_cols: HashSet<String> = {
                    let mut stmt = db.prepare("select name from pragma_table_info('sessions')").map_err(failed)?;
                    let cols = stmt
                        .query_map([], |row| row.get::<_, String>(0))
                        .map_err(failed)?
                        .collect::<rusqlite::Result<HashSet<String>>>()
                        .map_err(failed)?;
                    cols
                };
                if !session_cols.contains("last_seq") {
                    db.execute_batch(
                        "create table sessions_v8 (
                           workstream_id text not null references workstreams(id) on delete cascade,
                           handle text not null,
                           provider text not null,
                           session text not null,
                           roster text,
                           last_seq integer not null default 0,
                           primary key (workstream_id, handle, provider)
                         );
                         insert or replace into sessions_v8 (workstream_id, handle, provider, session, roster, last_seq)
                           select workstream_id, handle, provider, session, roster, 0 from sessions;
                         drop table sessions;
                         alter table sessions_v8 rename to sessions;",
                    )
                    .map_err(failed)?;
                }
                db.execute_batch(
                    "create table if not exists handoffs (
                       workstream_id text primary key references workstreams(id) on delete cascade,
                       up_to_seq integer not null,
                       summary text not null,
                       from_provider text not null,
                       updated_at integer not null
                     );
                     pragma user_version = 8;",
                )
                .map_err(failed)?;
            }
            if version < 9 {
                let has_since: bool =
                    db.query_row("select count(*) from pragma_table_info('sessions') where name = 'since_seq'", [], |row| row.get(0)).map_err(failed)?;
                if !has_since {
                    db.execute_batch("alter table sessions add column since_seq integer not null default 0").map_err(failed)?;
                }
                db.execute_batch("pragma user_version = 9;").map_err(failed)?;
            }
            if version < 10 {
                let has_left: bool =
                    db.query_row("select count(*) from pragma_table_info('workstreams') where name = 'left_model'", [], |row| row.get(0)).map_err(failed)?;
                if !has_left {
                    db.execute_batch("alter table workstreams add column left_model text").map_err(failed)?;
                }
                db.execute_batch("pragma user_version = 10;").map_err(failed)?;
            }
            if version < 11 {
                // A Direct agent works in the folder itself now. A session one began in a copy of the folder knows the
                // copy as its folder, so it starts anew there: the chat stays.
                db.execute_batch(
                    r#"delete from sessions where workstream_id in (select id from workstreams where branch is not null and team like '%"mode":"direct"%');
                       pragma user_version = 11;"#,
                )
                .map_err(failed)?;
            }
            if version < 12 {
                db.execute_batch("pragma user_version = 12;").map_err(failed)?;
            }
        }
        let reader = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(failed)?;
        reader
            .execute_batch(
                "pragma query_only = on;
                 pragma busy_timeout = 5000;
                 pragma temp_store = memory;
                 pragma cache_size = -2000;
                 pragma mmap_size = 8388608;",
            )
            .map_err(failed)?;
        let images_dir = file.parent().unwrap_or_else(|| Path::new(".")).join("images");
        Ok(Store { inner: Mutex::new(Inner { db, snapshot: None }), reader: Mutex::new(reader), images_dir })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn read_lock(&self) -> MutexGuard<'_, Connection> {
        self.reader.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn folders_in(db: &Connection) -> Result<Vec<Folder>> {
        let mut query = db.prepare_cached("select id, name, path from folders order by created_at, rowid").map_err(failed)?;
        let rows = query.query_map([], |row| Ok(Folder { id: row.get(0)?, name: row.get(1)?, path: row.get(2)? })).map_err(failed)?;
        rows.collect::<rusqlite::Result<_>>().map_err(failed)
    }

    pub fn folders(&self) -> Result<Vec<Folder>> {
        Self::folders_in(&self.read_lock())
    }

    pub fn folder(&self, id: &str) -> Result<Folder> {
        let db = self.read_lock();
        let mut query = db.prepare_cached("select id, name, path from folders where id = ?1").map_err(failed)?;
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
        if let Some(cached) = inner.snapshot.as_mut() {
            let snap = Arc::make_mut(cached);
            if let Some(folder) = snap.folders.iter_mut().find(|folder| folder.id == id) {
                folder.name = name.to_owned();
            } else {
                inner.snapshot = None;
            }
        }
        Ok(())
    }

    pub fn remove_folder(&self, id: &str) -> Result<()> {
        let workstream_ids: Vec<String> = {
            let mut inner = self.lock();
            let mut query = inner.db.prepare_cached("select id from workstreams where folder_id = ?1").map_err(failed)?;
            let ids = query.query_map([id], |row| row.get(0)).map_err(failed)?.collect::<rusqlite::Result<Vec<String>>>().map_err(failed)?;
            drop(query);
            inner.db.prepare_cached("delete from folders where id = ?1").map_err(failed)?.execute([id]).map_err(failed)?;
            inner.snapshot = None;
            ids
        };
        for workstream_id in workstream_ids {
            remove_own_folder(&self.images_dir, &self.images_dir.join(workstream_id));
        }
        Ok(())
    }

    const WORKSTREAMS_ALL: &'static str = concat!(workstream_select!(), " order by w.created_at, w.rowid");
    const WORKSTREAM_ONE: &'static str = concat!(workstream_select!(), " where w.id = ?1");

    fn workstream_row(row: &Row) -> rusqlite::Result<WorkstreamRow> {
        Ok(WorkstreamRow {
            id: row.get(0)?,
            folder_id: row.get(1)?,
            name: row.get(2)?,
            team: row.get(3)?,
            unread: row.get(4)?,
            reply_kind: row.get(5)?,
            replied_at: row.get(6)?,
            unanswered: row.get(7)?,
            draft: row.get(8)?,
            branch: row.get(9)?,
            base_branch: row.get(10)?,
            base_commit: row.get(11)?,
            landing: row.get(12)?,
            session_boundary_seq: row.get(13)?,
            left_model: row.get(14)?,
        })
    }

    fn workstream_from(row: WorkstreamRow) -> Result<StoredWorkstream> {
        let WorkstreamRow { id, folder_id, name, team, unread, reply_kind, replied_at, unanswered, draft, branch, base_branch, base_commit, landing, session_boundary_seq, left_model } =
            row;
        let team = serde_json::from_str(&team).map_err(|_| format!("The team of the workstream {name} could not be read."))?;
        // Written back to, a reply waits on nobody: then its words are not read.
        let waiting = reply_kind.zip(unanswered).and_then(|(kind, body)| team::waiting(message_kind_from_str(&kind), &body));
        Ok(StoredWorkstream {
            id,
            folder_id,
            name,
            team,
            unread,
            waiting,
            replied_at,
            draft,
            branch,
            base_branch,
            base_commit,
            landing: landing.and_then(|raw| serde_json::from_str(&raw).ok()),
            session_boundary_seq,
            left_model,
        })
    }

    fn workstreams_in(db: &Connection) -> Result<Vec<StoredWorkstream>> {
        let mut query = db.prepare_cached(Self::WORKSTREAMS_ALL).map_err(failed)?;
        let rows = query.query_map([], Self::workstream_row).map_err(failed)?.collect::<rusqlite::Result<Vec<_>>>().map_err(failed)?;
        rows.into_iter().map(Self::workstream_from).collect()
    }

    pub fn workstreams(&self) -> Result<Vec<StoredWorkstream>> {
        Self::workstreams_in(&self.read_lock())
    }

    pub fn workstream(&self, id: &str) -> Result<StoredWorkstream> {
        let db = self.read_lock();
        let mut query = db.prepare_cached(Self::WORKSTREAM_ONE).map_err(failed)?;
        let row = query
            .query_row([id], Self::workstream_row)
            .optional()
            .map_err(failed)?
            .ok_or_else(|| "That workstream no longer exists.".to_owned())?;
        Self::workstream_from(row)
    }

    /// Reads only a workstream's stored team choice without scanning the messages table.
    pub fn workstream_team(&self, id: &str) -> Result<TeamChoice> {
        let db = self.read_lock();
        let row: Option<(String, String)> = db
            .prepare_cached("select name, team from workstreams where id = ?1")
            .map_err(failed)?
            .query_row([id], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()
            .map_err(failed)?;
        let (name, raw) = row.ok_or_else(|| "That workstream no longer exists.".to_owned())?;
        serde_json::from_str(&raw).map_err(|_| format!("The team of the workstream {name} could not be read."))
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
        let mut lead_sessions: HashMap<String, HashSet<String>> = HashMap::new();
        {
            let mut query = inner.db.prepare_cached("select workstream_id, provider from sessions where handle = ?1").map_err(failed)?;
            let mut rows = query.query([LEAD]).map_err(failed)?;
            while let Some(row) = rows.next().map_err(failed)? {
                let workstream_id: String = row.get(0).map_err(failed)?;
                let provider: String = row.get(1).map_err(failed)?;
                lead_sessions.entry(workstream_id).or_default().insert(provider);
            }
        }
        let data = Arc::new(SnapshotData { settings, current, folders, workstreams, lead_sessions });
        inner.snapshot = Some(Arc::clone(&data));
        Ok(data)
    }

    /// Loads messages (and optionally latest tool steps) for a workstream on the WAL reader connection so concurrent
    /// worker writes never stall UI opens; acquires the writer lock only if `current` or `read_seq` actually changes.
    /// When `set_current` is false (e.g. opening a secondary split pane), `current` in SQLite is left untouched.
    pub fn open_workstream(&self, id: &str, current_key: &str, include_last: bool, set_current: bool) -> Result<OpenedWorkstream> {
        let (read_seq, messages, prev_current, last) = {
            let db = self.read_lock();
            let read_seq: i64 = db
                .prepare_cached("select read_seq from workstreams where id = ?1")
                .map_err(failed)?
                .query_row([id], |row| row.get(0))
                .optional()
                .map_err(failed)?
                .ok_or_else(|| "That workstream no longer exists.".to_owned())?;
            let messages = Self::messages_in(&db, id)?;
            let prev_current: Option<String> = if set_current {
                db.prepare_cached("select value from settings where key = ?1")
                    .map_err(failed)?
                    .query_row([current_key], |row| row.get(0))
                    .optional()
                    .map_err(failed)?
            } else {
                None
            };
            let last = if include_last { Self::last_steps_in(&db, id)? } else { Vec::new() };
            (read_seq, messages, prev_current, last)
        };
        let max_seq = messages.last().map_or(0, |message| message.seq);
        let has_unread = messages.iter().any(|message| message.main && message.from != "user" && message.seq > read_seq);
        let need_current = set_current && prev_current.as_deref() != Some(id);
        let need_read_seq = max_seq > read_seq;
        let mut changed = false;
        if need_current || need_read_seq {
            let mut inner = self.lock();
            if need_current {
                inner
                    .db
                    .prepare_cached("insert into settings (key, value) values (?1, ?2) on conflict (key) do update set value = excluded.value")
                    .map_err(failed)?
                    .execute(params![current_key, id])
                    .map_err(failed)?;
                changed = true;
            }
            if need_read_seq {
                inner
                    .db
                    .prepare_cached("update workstreams set read_seq = max(read_seq, ?2) where id = ?1")
                    .map_err(failed)?
                    .execute(params![id, max_seq])
                    .map_err(failed)?;
                changed = true;
            }
            if changed {
                if let Some(cached) = inner.snapshot.as_mut() {
                    let snap = Arc::make_mut(cached);
                    if need_current {
                        snap.current = Some(id.to_owned());
                    }
                    if need_read_seq {
                        if let Some(ws) = snap.workstreams.iter_mut().find(|ws| ws.id == id) {
                            ws.unread = 0;
                        }
                    }
                }
            }
        }
        Ok(OpenedWorkstream { messages, last, changed, unread_cleared: has_unread && need_read_seq })
    }

    /// The team of the folder's newest workstream: what a new one starts with.
    pub fn newest_team(&self, folder_id: &str) -> Result<Option<TeamChoice>> {
        let team: Option<String> = self
            .read_lock()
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
        if let Some(cached) = inner.snapshot.as_mut() {
            let snap = Arc::make_mut(cached);
            if let Some(ws) = snap.workstreams.iter_mut().find(|ws| ws.id == id) {
                ws.name = name.to_owned();
            } else {
                inner.snapshot = None;
            }
        }
        Ok(())
    }

    pub fn remove_workstream(&self, id: &str) -> Result<()> {
        {
            let mut inner = self.lock();
            inner.db.prepare_cached("delete from workstreams where id = ?1").map_err(failed)?.execute([id]).map_err(failed)?;
            inner.snapshot = None;
        }
        remove_own_folder(&self.images_dir, &self.images_dir.join(id));
        Ok(())
    }

    pub fn set_team(&self, id: &str, team: &TeamChoice) -> Result<()> {
        let serialized = serde_json::to_string(team).map_err(|error| error.to_string())?;
        let mut inner = self.lock();
        inner.db.prepare_cached("update workstreams set team = ?2 where id = ?1").map_err(failed)?.execute(params![id, serialized]).map_err(failed)?;
        if let Some(cached) = inner.snapshot.as_mut() {
            let snap = Arc::make_mut(cached);
            if let Some(ws) = snap.workstreams.iter_mut().find(|ws| ws.id == id) {
                ws.team = team.clone();
            } else {
                inner.snapshot = None;
            }
        }
        Ok(())
    }

    /// Saves or clears a workstream's unsent composer draft, updating the cached snapshot in-place without invalidation.
    pub fn set_draft(&self, id: &str, body: &str) -> Result<()> {
        let value: Option<&str> = (!body.trim().is_empty()).then_some(body);
        let mut inner = self.lock();
        if let Some(cached) = &inner.snapshot {
            if let Some(ws) = cached.workstreams.iter().find(|ws| ws.id == id) {
                if ws.draft.as_deref() == value {
                    return Ok(());
                }
            }
        }
        inner
            .db
            .prepare_cached("update workstreams set draft = ?2 where id = ?1")
            .map_err(failed)?
            .execute(params![id, value])
            .map_err(failed)?;
        if let Some(cached) = inner.snapshot.as_mut() {
            let snap = Arc::make_mut(cached);
            if let Some(ws) = snap.workstreams.iter_mut().find(|ws| ws.id == id) {
                ws.draft = value.map(str::to_owned);
            }
        }
        Ok(())
    }

    /// Persists the workstream's git branch metadata (`branch`, `base_branch`, `base_commit`) once branched.
    pub fn set_workstream_git(&self, id: &str, branch: &str, base_branch: &str, base_commit: &str) -> Result<()> {
        let mut inner = self.lock();
        inner
            .db
            .prepare_cached("update workstreams set branch = ?2, base_branch = ?3, base_commit = ?4 where id = ?1")
            .map_err(failed)?
            .execute(params![id, branch, base_branch, base_commit])
            .map_err(failed)?;
        if let Some(cached) = inner.snapshot.as_mut() {
            let snap = Arc::make_mut(cached);
            if let Some(ws) = snap.workstreams.iter_mut().find(|ws| ws.id == id) {
                ws.branch = Some(branch.to_owned());
                ws.base_branch = Some(base_branch.to_owned());
                ws.base_commit = Some(base_commit.to_owned());
            } else {
                inner.snapshot = None;
            }
        }
        Ok(())
    }

    /// Persists or clears the workstream's end-of-task landing card state.
    pub fn set_workstream_landing(&self, id: &str, landing: Option<&Landing>) -> Result<()> {
        let raw = match landing {
            Some(value) => Some(serde_json::to_string(value).map_err(|error| error.to_string())?),
            None => None,
        };
        let mut inner = self.lock();
        inner
            .db
            .prepare_cached("update workstreams set landing = ?2 where id = ?1")
            .map_err(failed)?
            .execute(params![id, raw])
            .map_err(failed)?;
        if let Some(cached) = inner.snapshot.as_mut() {
            let snap = Arc::make_mut(cached);
            if let Some(ws) = snap.workstreams.iter_mut().find(|ws| ws.id == id) {
                ws.landing = landing.cloned();
            } else {
                inner.snapshot = None;
            }
        }
        Ok(())
    }

    /// Updates the message `seq` boundary marking the start of the active conversation session.
    pub fn set_session_boundary(&self, id: &str, seq: i64) -> Result<()> {
        let mut inner = self.lock();
        inner
            .db
            .prepare_cached("update workstreams set session_boundary_seq = ?2 where id = ?1")
            .map_err(failed)?
            .execute(params![id, seq])
            .map_err(failed)?;
        if let Some(cached) = inner.snapshot.as_mut() {
            let snap = Arc::make_mut(cached);
            if let Some(ws) = snap.workstreams.iter_mut().find(|ws| ws.id == id) {
                ws.session_boundary_seq = seq;
            } else {
                inner.snapshot = None;
            }
        }
        Ok(())
    }

    pub fn handoff(&self, workstream_id: &str) -> Result<Option<StoredHandoff>> {
        self.read_lock()
            .prepare_cached("select up_to_seq, summary, from_provider, updated_at from handoffs where workstream_id = ?1")
            .map_err(failed)?
            .query_row([workstream_id], |row| {
                Ok(StoredHandoff { up_to_seq: row.get(0)?, summary: row.get(1)?, from_provider: row.get(2)?, updated_at: row.get(3)? })
            })
            .optional()
            .map_err(failed)
    }

    pub fn set_handoff(&self, workstream_id: &str, up_to_seq: i64, summary: &str, from_provider: ProviderId) -> Result<()> {
        let inner = self.lock();
        inner
            .db
            .prepare_cached(
                "insert into handoffs (workstream_id, up_to_seq, summary, from_provider, updated_at) values (?1, ?2, ?3, ?4, ?5)
                 on conflict (workstream_id) do update set up_to_seq = excluded.up_to_seq, summary = excluded.summary,
                 from_provider = excluded.from_provider, updated_at = excluded.updated_at",
            )
            .map_err(failed)?
            .execute(params![workstream_id, up_to_seq, summary, from_provider.as_str(), now()])
            .map_err(failed)?;
        Ok(())
    }

    pub fn clear_handoff(&self, workstream_id: &str) -> Result<()> {
        let inner = self.lock();
        inner.db.prepare_cached("delete from handoffs where workstream_id = ?1").map_err(failed)?.execute([workstream_id]).map_err(failed)?;
        Ok(())
    }

    pub fn seat_state(&self, workstream_id: &str, handle: &str) -> Result<Option<(SeatState, Option<String>)>> {
        self.read_lock()
            .prepare_cached("select state, last_commit from worktree_seats where workstream_id = ?1 and handle = ?2")
            .map_err(failed)?
            .query_row(params![workstream_id, handle], |row| {
                let state: String = row.get(0)?;
                let last_commit: Option<String> = row.get(1)?;
                Ok((SeatState::parse(&state), last_commit))
            })
            .optional()
            .map_err(failed)
    }

    pub fn set_seat_state(&self, workstream_id: &str, handle: &str, state: SeatState, last_commit: Option<&str>) -> Result<()> {
        let inner = self.lock();
        inner
            .db
            .prepare_cached(
                "insert into worktree_seats (workstream_id, handle, state, last_commit) values (?1, ?2, ?3, ?4)
                 on conflict (workstream_id, handle) do update set state = excluded.state, last_commit = excluded.last_commit",
            )
            .map_err(failed)?
            .execute(params![workstream_id, handle, state.as_str(), last_commit])
            .map_err(failed)?;
        Ok(())
    }

    pub fn clear_worktree_seats(&self, workstream_id: &str) -> Result<()> {
        let inner = self.lock();
        inner
            .db
            .prepare_cached("delete from worktree_seats where workstream_id = ?1")
            .map_err(failed)?
            .execute([workstream_id])
            .map_err(failed)?;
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
        if let Some(cached) = inner.snapshot.as_mut() {
            let snap = Arc::make_mut(cached);
            if let Some(ws) = snap.workstreams.iter_mut().find(|ws| ws.id == id) {
                ws.unread = 0;
            } else {
                inner.snapshot = None;
            }
        }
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
            images: draft.images,
            verdict: draft.verdict,
            author: draft.author,
            at: now(),
        };
        let images_json = (!message.images.is_empty()).then(|| serde_json::to_string(&message.images).ok()).flatten();
        inner
            .db
            .prepare_cached(
                "insert into messages (id, workstream_id, run_id, seq, sender, recipients, kind, main, body, verdict, author, at, images)
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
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
                images_json,
            ])
            .map_err(failed)?;
        if message.from == "user" {
            inner
                .db
                .prepare_cached("update workstreams set draft = null where id = ?1 and draft is not null")
                .map_err(failed)?
                .execute([&message.workstream_id])
                .map_err(failed)?;
        }
        // A reply changes the unread count and what waits on the person; the person's own message clears that.
        if message.main {
            inner.snapshot = None;
        }
        Ok(message)
    }

    /// The `seq` of a workstream's newest message: 0 before its first.
    pub fn newest(&self, workstream_id: &str) -> Result<i64> {
        self.read_lock()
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
        self.steps_page(workstream_id, run_id, handle, None, None)
    }

    /// Paginated step history for one agent in a run, always returned oldest-first. When `limit` is set, fetches the
    /// newest `limit` steps (or those strictly before `before_id`) via a reverse index seek on `steps_by_agent`.
    pub fn steps_page(&self, workstream_id: &str, run_id: &str, handle: &str, limit: Option<usize>, before_id: Option<i64>) -> Result<Vec<Step>> {
        let db = self.read_lock();
        let Some(limit) = limit else {
            let mut query = db
                .prepare_cached("select id, run_id, handle, after_seq, kind, body, detail, at from steps where workstream_id = ?1 and run_id = ?2 and handle = ?3 order by id")
                .map_err(failed)?;
            let rows = query.query_map(params![workstream_id, run_id, handle], |row| map_step_row(workstream_id, row)).map_err(failed)?;
            return rows.collect::<rusqlite::Result<_>>().map_err(failed);
        };
        let capped = limit.clamp(1, 500) as i64;
        let mut out: Vec<Step> = if let Some(before) = before_id {
            let mut query = db
                .prepare_cached(
                    "select id, run_id, handle, after_seq, kind, body, detail, at from steps
                     where workstream_id = ?1 and run_id = ?2 and handle = ?3 and id < ?4
                     order by id desc limit ?5",
                )
                .map_err(failed)?;
            let rows = query.query_map(params![workstream_id, run_id, handle, before, capped], |row| map_step_row(workstream_id, row)).map_err(failed)?;
            rows.collect::<rusqlite::Result<_>>().map_err(failed)?
        } else {
            let mut query = db
                .prepare_cached(
                    "select id, run_id, handle, after_seq, kind, body, detail, at from steps
                     where workstream_id = ?1 and run_id = ?2 and handle = ?3
                     order by id desc limit ?4",
                )
                .map_err(failed)?;
            let rows = query.query_map(params![workstream_id, run_id, handle, capped], |row| map_step_row(workstream_id, row)).map_err(failed)?;
            rows.collect::<rusqlite::Result<_>>().map_err(failed)?
        };
        out.reverse();
        Ok(out)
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
        Self::last_steps_in(&self.read_lock(), workstream_id)
    }

    fn messages_in(db: &Connection, workstream_id: &str) -> Result<Vec<Message>> {
        let mut query = db
            .prepare_cached("select id, run_id, seq, sender, recipients, kind, main, body, verdict, author, at, images from messages where workstream_id = ?1 order by seq")
            .map_err(failed)?;
        let mut author_cache: Vec<(String, Author)> = Vec::with_capacity(8);
        let mut rows = query.query([workstream_id]).map_err(failed)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(failed)? {
            let recipients: String = row.get(4).map_err(failed)?;
            let kind: String = row.get(5).map_err(failed)?;
            let verdict: Option<String> = row.get(8).map_err(failed)?;
            let author: Option<String> = row.get(9).map_err(failed)?;
            let images: Option<String> = row.get(11).map_err(failed)?;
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
                images: images.and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default(),
                verdict: verdict.as_deref().and_then(verdict_from_str),
                author: parse_author_cached(author, &mut author_cache),
                at: row.get(10).map_err(failed)?,
            });
        }
        Ok(out)
    }

    pub fn messages(&self, workstream_id: &str) -> Result<Vec<Message>> {
        Self::messages_in(&self.read_lock(), workstream_id)
    }

    pub fn latest_main_seq_before(&self, workstream_id: &str, sender: &str, before_seq: i64) -> Result<i64> {
        self.read_lock()
            .prepare_cached("select coalesce(max(seq), 0) from messages where workstream_id = ?1 and main = 1 and sender = ?2 and seq < ?3")
            .map_err(failed)?
            .query_row(params![workstream_id, sender, before_seq], |row| row.get(0))
            .map_err(failed)
    }

    /// The `seq` of the last main message an agent wrote up to `up_to_seq`, or 0: what the person wrote after it is
    /// still to be answered.
    pub fn last_reply_seq(&self, workstream_id: &str, up_to_seq: i64) -> Result<i64> {
        self.read_lock()
            .prepare_cached("select coalesce(max(seq), 0) from messages where workstream_id = ?1 and main = 1 and sender <> 'user' and seq <= ?2")
            .map_err(failed)?
            .query_row(params![workstream_id, up_to_seq], |row| row.get(0))
            .map_err(failed)
    }

    /// Returns up to `limit` newest main-thread messages in `(after_seq, up_to_seq]`, ordered oldest first.
    pub fn main_messages_between(&self, workstream_id: &str, after_seq: i64, up_to_seq: i64, limit: usize) -> Result<Vec<Message>> {
        if limit == 0 || up_to_seq <= after_seq {
            return Ok(Vec::new());
        }
        let db = self.read_lock();
        let mut query = db
            .prepare_cached(
                "select id, run_id, seq, sender, recipients, kind, main, body, verdict, author, at, images
                 from messages where workstream_id = ?1 and main = 1 and seq > ?2 and seq <= ?3
                 order by seq desc limit ?4",
            )
            .map_err(failed)?;
        let mut author_cache: Vec<(String, Author)> = Vec::with_capacity(8);
        let mut rows = query.query(params![workstream_id, after_seq, up_to_seq, limit as i64]).map_err(failed)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(failed)? {
            let recipients: String = row.get(4).map_err(failed)?;
            let kind: String = row.get(5).map_err(failed)?;
            let verdict: Option<String> = row.get(8).map_err(failed)?;
            let author: Option<String> = row.get(9).map_err(failed)?;
            let images: Option<String> = row.get(11).map_err(failed)?;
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
                images: images.and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default(),
                verdict: verdict.as_deref().and_then(verdict_from_str),
                author: parse_author_cached(author, &mut author_cache),
                at: row.get(10).map_err(failed)?,
            });
        }
        out.reverse();
        Ok(out)
    }

    pub fn session_info(&self, workstream_id: &str, handle: &str, provider: ProviderId) -> Result<Option<StoredSession>> {
        self.read_lock()
            .prepare_cached("select session, roster, last_seq, since_seq from sessions where workstream_id = ?1 and handle = ?2 and provider = ?3")
            .map_err(failed)?
            .query_row(params![workstream_id, handle, provider.as_str()], |row| {
                Ok(StoredSession { session: row.get(0)?, roster: row.get(1)?, last_seq: row.get(2)?, since_seq: row.get(3)? })
            })
            .optional()
            .map_err(failed)
    }

    /// The CLI session an agent of a workstream continues, when it was started by the same provider, and what the
    /// agent was last told of its teammates (`team::roster`), when that is known.
    pub fn session(&self, workstream_id: &str, handle: &str, provider: ProviderId) -> Result<Option<(String, Option<String>)>> {
        Ok(self.session_info(workstream_id, handle, provider)?.map(|info| (info.session, info.roster)))
    }

    pub fn set_session_with_seq(
        &self,
        workstream_id: &str,
        handle: &str,
        provider: ProviderId,
        session: Option<&str>,
        roster: &str,
        last_seq: i64,
    ) -> Result<()> {
        let mut inner = self.lock();
        match session {
            Some(session) => inner
                .db
                .prepare_cached(
                    "insert into sessions (workstream_id, handle, provider, session, roster, last_seq) values (?1, ?2, ?3, ?4, ?5, ?6)
                     on conflict (workstream_id, handle, provider) do update set session = excluded.session, roster = excluded.roster, last_seq = excluded.last_seq",
                )
                .map_err(failed)?
                .execute(params![workstream_id, handle, provider.as_str(), session, roster, last_seq]),
            None => inner
                .db
                .prepare_cached("delete from sessions where workstream_id = ?1 and handle = ?2 and provider = ?3")
                .map_err(failed)?
                .execute(params![workstream_id, handle, provider.as_str()]),
        }
        .map_err(failed)?;
        if handle == LEAD {
            if let Some(cached) = inner.snapshot.as_mut() {
                let snap = Arc::make_mut(cached);
                match session {
                    Some(_) => {
                        snap.lead_sessions.entry(workstream_id.to_owned()).or_default().insert(provider.as_str().to_owned());
                    }
                    None => {
                        if let Some(set) = snap.lead_sessions.get_mut(workstream_id) {
                            set.remove(provider.as_str());
                            if set.is_empty() {
                                snap.lead_sessions.remove(workstream_id);
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub fn set_session(&self, workstream_id: &str, handle: &str, provider: ProviderId, session: Option<&str>, roster: &str) -> Result<()> {
        self.set_session_with_seq(workstream_id, handle, provider, session, roster, 0)
    }

    pub fn touch_session_last_seq(&self, workstream_id: &str, handle: &str, provider: ProviderId, seq: i64) -> Result<()> {
        let inner = self.lock();
        inner
            .db
            .prepare_cached("update sessions set last_seq = max(last_seq, ?4) where workstream_id = ?1 and handle = ?2 and provider = ?3")
            .map_err(failed)?
            .execute(params![workstream_id, handle, provider.as_str(), seq])
            .map_err(failed)?;
        Ok(())
    }

    /// Keeps where an agent's session began: the `seq` of the last main message an agent wrote before it.
    pub fn set_session_since(&self, workstream_id: &str, handle: &str, provider: ProviderId, seq: i64) -> Result<()> {
        let inner = self.lock();
        inner
            .db
            .prepare_cached("update sessions set since_seq = ?4 where workstream_id = ?1 and handle = ?2 and provider = ?3")
            .map_err(failed)?
            .execute(params![workstream_id, handle, provider.as_str(), seq])
            .map_err(failed)?;
        Ok(())
    }

    pub fn has_session(&self, workstream_id: &str, handle: &str, provider: ProviderId) -> Result<bool> {
        self.read_lock()
            .prepare_cached("select exists(select 1 from sessions where workstream_id = ?1 and handle = ?2 and provider = ?3)")
            .map_err(failed)?
            .query_row(params![workstream_id, handle, provider.as_str()], |row| row.get(0))
            .map_err(failed)
    }

    /// Removes every agent's saved CLI session for a workstream so the next turn starts a fresh conversation. With no
    /// sessions kept, there is no model they are for either.
    pub fn clear_sessions(&self, workstream_id: &str) -> Result<()> {
        let mut inner = self.lock();
        inner.db.prepare_cached("delete from sessions where workstream_id = ?1").map_err(failed)?.execute([workstream_id]).map_err(failed)?;
        inner.db.prepare_cached("update workstreams set left_model = null where id = ?1").map_err(failed)?.execute([workstream_id]).map_err(failed)?;
        if let Some(cached) = inner.snapshot.as_mut() {
            let snap = Arc::make_mut(cached);
            snap.lead_sessions.remove(workstream_id);
            if let Some(ws) = snap.workstreams.iter_mut().find(|ws| ws.id == workstream_id) {
                ws.left_model = None;
            }
        }
        Ok(())
    }

    /// Keeps the model a workstream's sessions are for while its Direct agent sits on another one, or forgets it.
    pub fn set_left_model(&self, id: &str, model: Option<&str>) -> Result<()> {
        let mut inner = self.lock();
        inner.db.prepare_cached("update workstreams set left_model = ?2 where id = ?1").map_err(failed)?.execute(params![id, model]).map_err(failed)?;
        if let Some(cached) = inner.snapshot.as_mut() {
            let snap = Arc::make_mut(cached);
            if let Some(ws) = snap.workstreams.iter_mut().find(|ws| ws.id == id) {
                ws.left_model = model.map(str::to_owned);
            } else {
                inner.snapshot = None;
            }
        }
        Ok(())
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        self.read_lock()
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
        if let Some(cached) = inner.snapshot.as_mut() {
            if key == "current" {
                Arc::make_mut(cached).current = Some(value.to_owned());
            } else {
                inner.snapshot = None;
            }
        }
        Ok(())
    }

    /// Persists typed `Settings` and patches the cached snapshot in-place without forcing a full SQL rescan.
    pub fn set_settings(&self, key: &str, settings: &Settings) -> Result<()> {
        let serialized = serde_json::to_string(settings).map_err(|error| error.to_string())?;
        let mut inner = self.lock();
        inner
            .db
            .prepare_cached("insert into settings (key, value) values (?1, ?2) on conflict (key) do update set value = excluded.value")
            .map_err(failed)?
            .execute(params![key, serialized])
            .map_err(failed)?;
        if let Some(cached) = inner.snapshot.as_mut() {
            Arc::make_mut(cached).settings = settings.clone();
        }
        Ok(())
    }

    /// Saves attached images inside Umbratic's own data folder under `images/<workstream_id>/`.
    pub fn save_images(&self, workstream_id: &str, attachments: &[ImageAttachment]) -> Result<Vec<MessageImage>> {
        if attachments.is_empty() {
            return Ok(Vec::new());
        }
        let dir = self.images_dir.join(workstream_id);
        std::fs::create_dir_all(&dir).map_err(|error| format!("Could not store image: {error}."))?;
        let mut saved = Vec::with_capacity(attachments.len());
        for attachment in attachments {
            let (mut bytes, mut media_type) = decode_attachment(attachment)?;
            if bytes.is_empty() {
                return Err("An attached image was empty.".to_owned());
            }
            if bytes.len() > 20 << 20 {
                return Err("An attached image is too large.".to_owned());
            }
            if matches!(media_type.as_str(), "image/tiff" | "image/bmp") {
                if let Some(png) = convert_to_png(&dir, &bytes) {
                    bytes = png;
                    media_type = "image/png".to_owned();
                }
            }
            let ext = extension_for_media_type(&media_type);
            let target = dir.join(format!("{}.{ext}", random_id(8)));
            std::fs::write(&target, &bytes).map_err(|error| format!("Could not write image: {error}."))?;
            saved.push(MessageImage { path: target.display().to_string(), media_type });
        }
        Ok(saved)
    }

    /// Reads a stored image inside Umbratic's `images/` folder and returns a `data:` URL.
    pub fn read_image(&self, path: &str) -> Result<String> {
        let root = std::fs::canonicalize(&self.images_dir).map_err(|error| format!("Could not open image: {error}."))?;
        let target = std::fs::canonicalize(path).map_err(|error| format!("Could not open image: {error}."))?;
        if !target.starts_with(&root) {
            return Err("That image is outside Umbratic's data folder.".to_owned());
        }
        let bytes = std::fs::read(&target).map_err(|error| format!("Could not read image: {error}."))?;
        let media_type = media_type_from_path(&target).unwrap_or("image/png");
        Ok(format!("data:{media_type};base64,{}", encode_base64(&bytes)))
    }
}

fn decode_attachment(attachment: &ImageAttachment) -> Result<(Vec<u8>, String)> {
    let uri = attachment.uri.trim();
    if let Some(rest) = uri.strip_prefix("data:") {
        let (header, payload) = rest.split_once(',').ok_or_else(|| "The pasted image data URL is malformed.".to_owned())?;
        let media = header
            .split(';')
            .next()
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .or_else(|| attachment.media_type.clone())
            .unwrap_or_else(|| "image/png".to_owned());
        let bytes = decode_base64(payload)?;
        return Ok((bytes, media));
    }
    let path = if let Some(rest) = uri.strip_prefix("file://localhost") {
        percent_decode(rest)
    } else if let Some(rest) = uri.strip_prefix("file://") {
        percent_decode(rest)
    } else {
        uri.to_owned()
    };
    let bytes = std::fs::read(&path).map_err(|error| format!("Could not read image file {path}: {error}."))?;
    let media_type = attachment
        .media_type
        .as_deref()
        .filter(|m| m.starts_with("image/"))
        .or_else(|| media_type_from_path(Path::new(&path)))
        .or_else(|| media_type_from_bytes(&bytes))
        .unwrap_or("image/png")
        .to_owned();
    Ok((bytes, media_type))
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn media_type_from_path(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "bmp" => Some("image/bmp"),
        "tif" | "tiff" => Some("image/tiff"),
        _ => None,
    }
}

fn media_type_from_bytes(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(b"II\x2a\x00") || bytes.starts_with(b"MM\x00\x2a") {
        Some("image/tiff")
    } else if bytes.starts_with(b"BM") {
        Some("image/bmp")
    } else {
        None
    }
}

/// Converts macOS pasteboard TIFF/BMP screenshots to PNG using built-in `sips` so every CLI and image view accepts them.
#[cfg(target_os = "macos")]
fn convert_to_png(dir: &Path, bytes: &[u8]) -> Option<Vec<u8>> {
    let stamp = random_id(6);
    let src = dir.join(format!(".tmp-{stamp}.img"));
    let dst = dir.join(format!(".tmp-{stamp}.png"));
    std::fs::write(&src, bytes).ok()?;
    let ok = std::process::Command::new("/usr/bin/sips")
        .args(["-s", "format", "png"])
        .arg(&src)
        .arg("--out")
        .arg(&dst)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    let png = if ok { std::fs::read(&dst).ok() } else { None };
    let _ = std::fs::remove_file(&src);
    let _ = std::fs::remove_file(&dst);
    png.filter(|out| !out.is_empty())
}

#[cfg(not(target_os = "macos"))]
fn convert_to_png(_dir: &Path, _bytes: &[u8]) -> Option<Vec<u8>> {
    None
}

fn extension_for_media_type(media_type: &str) -> &'static str {
    match media_type.to_ascii_lowercase().as_str() {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        "image/tiff" => "tiff",
        _ => "png",
    }
}

pub(crate) fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 0x3f) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 0x3f) as usize] as char } else { '=' });
    }
    out
}

pub(crate) fn decode_base64(input: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for byte in input.bytes() {
        if byte.is_ascii_whitespace() || byte == b'=' {
            continue;
        }
        let val = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err("The pasted image data is not valid base64.".to_owned()),
        };
        buf = (buf << 6) | val as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Ok(out)
}

/// Whether `path` is a folder inside `root`: under it by name alone, and not `root` itself. An id that is empty, is
/// `..` or is a whole path of its own joins to somewhere else, and is not.
pub(crate) fn is_inside(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root).is_ok_and(|rest| {
        let mut parts = rest.components().peekable();
        parts.peek().is_some() && parts.all(|part| matches!(part, std::path::Component::Normal(_)))
    })
}

/// Removes a folder of Umbratic's own, with all in it: `path`, inside `root`. Every folder the engine removes goes
/// through here (`scripts/ci/check-architecture.mjs` holds it to that), so whatever led to `path`, nothing outside
/// what Umbratic keeps for itself is removed.
pub(crate) fn remove_own_folder(root: &Path, path: &Path) {
    if is_inside(root, path) {
        let _ = std::fs::remove_dir_all(path);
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
                   insert into messages (id, workstream_id, run_id, seq, sender, recipients, kind, main, body, verdict, author, at) values ('m1', 'w', 'r', 1, 'user', '["orchestrator"]', 'message', 1, 'Ask @qa.', null, null, 1);
                   insert into messages (id, workstream_id, run_id, seq, sender, recipients, kind, main, body, verdict, author, at) values ('m2', 'w', 'r', 2, 'qa', '["worker-1"]', 'review', 0, 'VERDICT: PASS', 'pass',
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

    /// The earlier Umbratic left its own number, 5, in `user_version`. Whether the engine has not opened the file
    /// yet, made its first tables beside the old ones, or already went on from 5 to 11, it opens with all it needs.
    #[test]
    fn the_earlier_umbratics_number_is_not_taken_for_the_engines() {
        let first_tables = "create table folders (id text primary key, name text not null, path text not null, created_at integer not null);
             create table workstreams (id text primary key, folder_id text not null references folders(id) on delete cascade,
               name text not null, team text not null, read_seq integer not null default 0, created_at integer not null);
             create table messages (id text primary key, workstream_id text not null references workstreams(id) on delete cascade,
               run_id text not null, seq integer not null, sender text not null, recipients text not null, kind text not null,
               main integer not null, body text not null, verdict text, author text, at integer not null);
             insert into folders values ('f', 'atlas', '/atlas', 1);
             insert into workstreams (id, folder_id, name, team, created_at) values ('w', 'f', 'Overview',
               '{\"lead\":{\"provider\":\"claude\",\"model\":\"m\",\"effort\":\"default\"},\"workers\":[],\"reviewer\":null,\"access\":\"auto\"}', 1);";
        for (left, kept) in [("pragma user_version = 5;".to_owned(), false), (format!("{first_tables} pragma user_version = 5;"), true)] {
            let folder = tempfile::tempdir().unwrap();
            let file = folder.path().join("umbratic.sqlite");
            Connection::open(&file).unwrap().execute_batch(&format!("create table tasks (id text primary key); {left}")).unwrap();
            // Opened once as before this was mended, the file went from 5 to 11 without the first five steps.
            for number in [5, 11] {
                if kept {
                    Connection::open(&file).unwrap().execute_batch(&format!("pragma user_version = {number};")).unwrap();
                }
                let store = Store::open(&file).unwrap();
                let version: i64 = store.read_lock().query_row("pragma user_version", [], |row| row.get(0)).unwrap();
                assert_eq!(version, SCHEMA_VERSION);
                assert_eq!(store.snapshot_data("settings", "current").unwrap().workstreams.len(), usize::from(kept));
                if kept {
                    store.set_draft("w", "Unsent").unwrap();
                    assert_eq!(store.workstream("w").unwrap().draft.as_deref(), Some("Unsent"));
                    assert!(store.messages("w").unwrap().is_empty());
                }
            }
        }
    }

    #[test]
    fn saves_reads_and_deletes_workstream_images_in_data_folder() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        let folder = store.add_folder("repo", "/tmp/repo").unwrap();
        let team = TeamChoice {
            lead: crate::model::Seat { provider: ProviderId::Claude, model: "m".into(), effort: "default".into() },
            workers: vec![],
            reviewer: None,
            access: crate::model::Access::Read,
            mode: None,
            auto: None,
            customized: false,
        };
        let ws = store.add_workstream(&folder.id, "Shot", &team).unwrap();

        let png_bytes = b"\x89PNG\r\n\x1a\nhello";
        let data_url = format!("data:image/png;base64,{}", encode_base64(png_bytes));
        let saved = store.save_images(&ws, &[ImageAttachment { uri: data_url.clone(), media_type: None }]).unwrap();
        assert_eq!(saved.len(), 1);
        assert!(Path::new(&saved[0].path).starts_with(data.path().join("images").join(&ws)));
        assert_eq!(std::fs::read(&saved[0].path).unwrap(), png_bytes);
        assert_eq!(store.read_image(&saved[0].path).unwrap(), data_url);

        let msg = store
            .post(Draft {
                workstream_id: &ws,
                run_id: "r1",
                from: "user",
                to: vec![LEAD.to_owned()],
                kind: MessageKind::Message,
                main: true,
                body: "",
                images: saved.clone(),
                verdict: None,
                author: None,
            })
            .unwrap();
        assert_eq!(msg.images, saved);
        assert_eq!(store.messages(&ws).unwrap()[0].images, saved);

        store.remove_workstream(&ws).unwrap();
        assert!(!Path::new(&saved[0].path).exists());
        assert!(!data.path().join("images").join(&ws).exists());
    }

    #[test]
    fn steps_page_fetches_tail_and_earlier_pages_in_order_via_index() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        let folder = store.add_folder("repo", "/tmp/repo").unwrap();
        let team = TeamChoice {
            lead: crate::model::Seat { provider: ProviderId::Claude, model: "m".into(), effort: "default".into() },
            workers: vec![],
            reviewer: None,
            access: crate::model::Access::Read,
            mode: None,
            auto: None,
            customized: false,
        };
        let ws = store.add_workstream(&folder.id, "Default", &team).unwrap();
        let mut ids = Vec::new();
        for i in 1..=12 {
            let step = store.add_step(&ws, "r1", "worker-1", 1, StepKind::Tool, &format!("step {i}"), None).unwrap();
            ids.push(step.id);
        }
        // Reader connection sees WAL writes immediately and returns pages oldest-first.
        let all = store.steps(&ws, "r1", "worker-1").unwrap();
        assert_eq!(all.iter().map(|s| s.id).collect::<Vec<_>>(), ids);

        let tail = store.steps_page(&ws, "r1", "worker-1", Some(5), None).unwrap();
        assert_eq!(tail.iter().map(|s| s.id).collect::<Vec<_>>(), ids[7..12]);

        let earlier = store.steps_page(&ws, "r1", "worker-1", Some(5), Some(tail[0].id)).unwrap();
        assert_eq!(earlier.iter().map(|s| s.id).collect::<Vec<_>>(), ids[2..7]);

        let oldest = store.steps_page(&ws, "r1", "worker-1", Some(5), Some(earlier[0].id)).unwrap();
        assert_eq!(oldest.iter().map(|s| s.id).collect::<Vec<_>>(), ids[0..2]);

        // Verify hot queries use covering/partial indexes instead of scanning messages or steps.
        let reader = store.read_lock();
        let plan = |sql: &str| -> Vec<String> {
            let mut stmt = reader.prepare(&format!("explain query plan {sql}")).unwrap();
            stmt.query_map([], |row| row.get::<_, String>(3)).unwrap().map(|r| r.unwrap()).collect()
        };
        let step_plan = plan("select id, run_id, handle, after_seq, kind, body, detail, at from steps where workstream_id = 'w' and run_id = 'r' and handle = 'h' and id < 99 order by id desc limit 40");
        assert!(step_plan.iter().any(|line| line.contains("steps_by_agent")), "{step_plan:?}");
        let msg_plan = plan("select 1 from messages where workstream_id = 'w' and main = 1 and sender = 'user' and seq > 1");
        assert!(msg_plan.iter().any(|line| line.contains("messages_user_main")), "{msg_plan:?}");
    }

    #[test]
    fn schema_contains_only_allowed_tables_and_no_credentials_or_ephemeral_state() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        let reader = store.read_lock();
        let mut stmt = reader.prepare("select name from sqlite_master where type = 'table' order by name").unwrap();
        let tables: Vec<String> = stmt.query_map([], |row| row.get::<_, String>(0)).unwrap().map(|r| r.unwrap()).collect();
        let allowed = ["folders", "handoffs", "messages", "sessions", "settings", "sqlite_sequence", "steps", "workstreams", "worktree_seats"];
        for table in &tables {
            assert!(allowed.contains(&table.as_str()), "Unexpected SQLite table `{table}`; credentials, limits, accounts, and CLI extensions must stay out of SQLite.");
        }
        // Verify no column stores credentials, secrets, limits, accounts, or CLI extensions.
        for table in tables.iter().filter(|name| name.as_str() != "sqlite_sequence") {
            let mut pragma = reader.prepare(&format!("pragma table_info({table})")).unwrap();
            let cols: Vec<String> = pragma.query_map([], |row| row.get::<_, String>(1)).unwrap().map(|r| r.unwrap()).collect();
            for col in cols {
                let lower = col.to_ascii_lowercase();
                for forbidden in ["token", "secret", "password", "credential", "api_key", "apikey", "limit", "plugin", "connector", "skill"] {
                    assert!(!lower.contains(forbidden), "Unexpected column `{table}.{col}` matching `{forbidden}`");
                }
            }
        }
    }

    #[test]
    fn drafts_persist_across_reopen_and_clear_atomically_on_user_post() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        let ws = {
            let store = Store::open(&db_path).unwrap();
            let folder = store.add_folder("repo", "/tmp/repo").unwrap();
            let team = TeamChoice {
                lead: crate::model::Seat { provider: ProviderId::Claude, model: "m".into(), effort: "default".into() },
                workers: vec![],
                reviewer: None,
                access: crate::model::Access::Read,
                mode: None,
                auto: None,
                customized: false,
            };
            let ws = store.add_workstream(&folder.id, "Draft", &team).unwrap();
            // Warm the cached snapshot so we verify in-place patching without invalidation.
            let snap0 = store.snapshot_data("settings", "current").unwrap();
            assert_eq!(snap0.workstreams[0].draft, None);

            store.set_draft(&ws, "Unsent prompt").unwrap();
            let snap1 = store.snapshot_data("settings", "current").unwrap();
            assert_eq!(snap1.workstreams[0].draft.as_deref(), Some("Unsent prompt"));
            // Writing the same draft again is a no-op that keeps the exact Arc.
            store.set_draft(&ws, "Unsent prompt").unwrap();
            let snap2 = store.snapshot_data("settings", "current").unwrap();
            assert!(Arc::ptr_eq(&snap1, &snap2));
            ws
        };

        // Reopen from disk and confirm the draft survived.
        let store = Store::open(&db_path).unwrap();
        let snap = store.snapshot_data("settings", "current").unwrap();
        assert_eq!(snap.workstreams[0].draft.as_deref(), Some("Unsent prompt"));

        // Posting a user message clears the stored draft atomically in the same lock.
        store
            .post(Draft {
                workstream_id: &ws,
                run_id: "r1",
                from: "user",
                to: vec![LEAD.to_owned()],
                kind: MessageKind::Message,
                main: true,
                body: "Unsent prompt",
                images: vec![],
                verdict: None,
                author: None,
            })
            .unwrap();
        let after = store.snapshot_data("settings", "current").unwrap();
        assert_eq!(after.workstreams[0].draft, None);

        // Whitespace-only drafts normalize to NULL.
        store.set_draft(&ws, "   \n  ").unwrap();
        assert_eq!(store.workstream(&ws).unwrap().draft, None);
    }

    #[test]
    fn migrates_v5_to_v6_and_tracks_worktree_seats_with_cascade() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        {
            let db = Connection::open(&db_path).unwrap();
            db.execute_batch(
                "pragma foreign_keys = on;
                 create table folders (id text primary key, name text not null, path text not null, created_at integer not null);
                 create table workstreams (id text primary key, folder_id text not null references folders(id) on delete cascade,
                   name text not null, team text not null, read_seq integer not null default 0, created_at integer not null, draft text);
                 create table messages (id text primary key, workstream_id text not null references workstreams(id) on delete cascade,
                   run_id text not null, seq integer not null, sender text not null, recipients text not null, kind text not null,
                   main integer not null, body text not null, verdict text, author text, at integer not null, images text);
                 create table sessions (workstream_id text not null references workstreams(id) on delete cascade,
                   handle text not null, provider text not null, session text not null, roster text, primary key (workstream_id, handle));
                 create table steps (id integer primary key autoincrement,
                   workstream_id text not null references workstreams(id) on delete cascade, run_id text not null, handle text not null,
                   after_seq integer not null, kind text not null, body text not null, detail text, at integer not null);
                 create table settings (key text primary key, value text not null);
                 insert into folders values ('f1', 'repo', '/tmp/repo', 1);
                 insert into workstreams values ('w1', 'f1', 'Default',
                   '{\"lead\":{\"provider\":\"claude\",\"model\":\"m\",\"effort\":\"default\"},\"workers\":[],\"reviewer\":null,\"access\":\"auto\"}', 0, 1, null);
                 pragma user_version = 5;",
            )
            .unwrap();
        }

        let store = Store::open(&db_path).unwrap();
        let version: i64 = store.read_lock().query_row("pragma user_version", [], |row| row.get(0)).unwrap();
        assert_eq!(version, SCHEMA_VERSION);

        let snap0 = store.snapshot_data("settings", "current").unwrap();
        assert_eq!(snap0.workstreams[0].branch, None);
        assert_eq!(snap0.workstreams[0].base_branch, None);
        assert_eq!(snap0.workstreams[0].base_commit, None);

        store.set_workstream_git("w1", "umbratic/default", "release/1.2", "deadbeef").unwrap();
        let ws = store.workstream("w1").unwrap();
        assert_eq!(ws.branch.as_deref(), Some("umbratic/default"));
        assert_eq!(ws.base_branch.as_deref(), Some("release/1.2"));
        assert_eq!(ws.base_commit.as_deref(), Some("deadbeef"));
        let snap1 = store.snapshot_data("settings", "current").unwrap();
        assert_eq!(snap1.workstreams[0].branch.as_deref(), Some("umbratic/default"));

        assert_eq!(store.seat_state("w1", "worker-1").unwrap(), None);
        store.set_seat_state("w1", "worker-1", SeatState::Dirty, Some("abc123")).unwrap();
        assert_eq!(store.seat_state("w1", "worker-1").unwrap(), Some((SeatState::Dirty, Some("abc123".to_owned()))));
        store.set_seat_state("w1", "worker-1", SeatState::Clean, Some("def456")).unwrap();
        assert_eq!(store.seat_state("w1", "worker-1").unwrap(), Some((SeatState::Clean, Some("def456".to_owned()))));

        store.set_seat_state("w1", "worker-2", SeatState::Dirty, None).unwrap();
        store.remove_workstream("w1").unwrap();
        assert_eq!(store.seat_state("w1", "worker-1").unwrap(), None);
        assert_eq!(store.seat_state("w1", "worker-2").unwrap(), None);
    }

    #[test]
    fn migrates_v6_to_v7_and_persists_landing() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        {
            let db = Connection::open(&db_path).unwrap();
            db.execute_batch(
                "pragma foreign_keys = on;
                 create table folders (id text primary key, name text not null, path text not null, created_at integer not null);
                 create table workstreams (id text primary key, folder_id text not null references folders(id) on delete cascade,
                   name text not null, team text not null, read_seq integer not null default 0, created_at integer not null, draft text,
                   branch text, base_branch text, base_commit text, isolated integer);
                 create table messages (id text primary key, workstream_id text not null references workstreams(id) on delete cascade,
                   run_id text not null, seq integer not null, sender text not null, recipients text not null, kind text not null,
                   main integer not null, body text not null, verdict text, author text, at integer not null, images text);
                 create table sessions (workstream_id text not null references workstreams(id) on delete cascade,
                   handle text not null, provider text not null, session text not null, roster text, primary key (workstream_id, handle));
                 create table worktree_seats (workstream_id text not null references workstreams(id) on delete cascade,
                   handle text not null, state text not null, last_commit text, primary key (workstream_id, handle));
                 create table steps (id integer primary key autoincrement,
                   workstream_id text not null references workstreams(id) on delete cascade, run_id text not null, handle text not null,
                   after_seq integer not null, kind text not null, body text not null, detail text, at integer not null);
                 create table settings (key text primary key, value text not null);
                 insert into folders values ('f1', 'repo', '/tmp/repo', 1);
                 insert into workstreams values ('w1', 'f1', 'Default',
                   '{\"lead\":{\"provider\":\"claude\",\"model\":\"m\",\"effort\":\"default\"},\"workers\":[],\"reviewer\":null,\"access\":\"auto\"}',
                   0, 1, null, 'umbratic/default', 'main', 'abc123', null);
                 pragma user_version = 6;",
            )
            .unwrap();
        }

        let store = Store::open(&db_path).unwrap();
        let version: i64 = store.read_lock().query_row("pragma user_version", [], |row| row.get(0)).unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        assert_eq!(store.workstream("w1").unwrap().landing, None);

        let landing = crate::model::Landing {
            status: crate::model::LandingStatus::Ready,
            run_id: "run-1".to_owned(),
            branch: "umbratic/default".to_owned(),
            base_branch: "main".to_owned(),
            remote_label: Some("GitHub".to_owned()),
            files_changed: 3,
            insertions: 42,
            deletions: 7,
            error: None,
        };
        store.set_workstream_landing("w1", Some(&landing)).unwrap();
        assert_eq!(store.workstream("w1").unwrap().landing.as_ref(), Some(&landing));
        assert_eq!(store.snapshot_data("settings", "current").unwrap().workstreams[0].landing.as_ref(), Some(&landing));

        store.set_workstream_landing("w1", None).unwrap();
        assert_eq!(store.workstream("w1").unwrap().landing, None);
        assert_eq!(store.snapshot_data("settings", "current").unwrap().workstreams[0].landing, None);
    }

    #[test]
    fn only_a_folder_inside_its_own_is_removed() {
        let scratch = tempfile::tempdir().unwrap();
        let own = scratch.path().join("data").join("images");
        let theirs = scratch.path().join("project");
        for dir in [own.join("w1"), own.join("w2"), theirs.join("src")] {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("kept"), "kept").unwrap();
        }

        // What an id that is empty, climbs out or is a path of its own joins to is left alone.
        for id in ["", ".", "..", "../..", "w1/../..", theirs.to_str().unwrap()] {
            remove_own_folder(&own, &own.join(id));
        }
        remove_own_folder(&own, &own);
        remove_own_folder(&own, &theirs);
        for dir in [own.join("w1"), own.join("w2"), theirs.join("src")] {
            assert!(dir.join("kept").is_file(), "{} was removed", dir.display());
        }

        remove_own_folder(&own, &own.join("w1"));
        assert!(!own.join("w1").exists());
        assert!(own.join("w2").join("kept").is_file());

        // Removing a workstream whose id is no id removes no folder.
        let store = Store::open(&scratch.path().join("data").join("umbratic.sqlite")).unwrap();
        store.remove_workstream("").unwrap();
        store.remove_workstream("..").unwrap();
        store.remove_workstream(theirs.to_str().unwrap()).unwrap();
        assert!(own.join("w2").join("kept").is_file());
        assert!(theirs.join("src").join("kept").is_file());
    }

    #[test]
    fn a_direct_session_begun_in_a_copy_of_the_folder_starts_anew() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        drop(Store::open(&db_path).unwrap());
        {
            let db = Connection::open(&db_path).unwrap();
            let team = |mode: &str| {
                format!(r#"{{"lead":{{"provider":"claude","model":"m","effort":"default"}},"workers":[],"reviewer":null,"access":"auto","mode":"{mode}"}}"#)
            };
            db.execute("insert into folders (id, name, path, created_at) values ('f1', 'repo', '/tmp/repo', 1)", []).unwrap();
            for (id, mode, branch) in [("in-copy", "direct", Some("umbratic/a")), ("in-folder", "direct", None), ("team", "custom", Some("umbratic/b"))] {
                db.execute(
                    "insert into workstreams (id, folder_id, name, team, created_at, branch) values (?1, 'f1', ?1, ?2, 1, ?3)",
                    rusqlite::params![id, team(mode), branch],
                )
                .unwrap();
                db.execute("insert into sessions (workstream_id, handle, provider, session) values (?1, 'lead', 'claude', 's')", [id]).unwrap();
            }
            db.execute_batch("pragma user_version = 10;").unwrap();
        }

        let store = Store::open(&db_path).unwrap();
        assert!(!store.has_session("in-copy", LEAD, ProviderId::Claude).unwrap());
        assert!(store.has_session("in-folder", LEAD, ProviderId::Claude).unwrap());
        assert!(store.has_session("team", LEAD, ProviderId::Claude).unwrap());
    }

    #[test]
    fn migrates_v7_to_now_and_persists_multi_provider_sessions_and_handoffs() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        {
            let db = Connection::open(&db_path).unwrap();
            db.execute_batch(
                "pragma foreign_keys = on;
                 create table folders (id text primary key, name text not null, path text not null, created_at integer not null);
                 create table workstreams (id text primary key, folder_id text not null references folders(id) on delete cascade,
                   name text not null, team text not null, read_seq integer not null default 0, created_at integer not null, draft text,
                   branch text, base_branch text, base_commit text, isolated integer, landing text);
                 create table messages (id text primary key, workstream_id text not null references workstreams(id) on delete cascade,
                   run_id text not null, seq integer not null, sender text not null, recipients text not null, kind text not null,
                   main integer not null, body text not null, verdict text, author text, at integer not null, images text);
                 create table sessions (workstream_id text not null references workstreams(id) on delete cascade,
                   handle text not null, provider text not null, session text not null, roster text, primary key (workstream_id, handle));
                 create table worktree_seats (workstream_id text not null references workstreams(id) on delete cascade,
                   handle text not null, state text not null, last_commit text, primary key (workstream_id, handle));
                 create table steps (id integer primary key autoincrement,
                   workstream_id text not null references workstreams(id) on delete cascade, run_id text not null, handle text not null,
                   after_seq integer not null, kind text not null, body text not null, detail text, at integer not null);
                 create table settings (key text primary key, value text not null);
                 insert into folders values ('f1', 'repo', '/tmp/repo', 1);
                 insert into workstreams values ('w1', 'f1', 'Default',
                   '{\"lead\":{\"provider\":\"claude\",\"model\":\"m\",\"effort\":\"default\"},\"workers\":[],\"reviewer\":null,\"access\":\"auto\"}',
                   0, 1, null, 'umbratic/default', 'main', 'abc123', null, null);
                 insert into sessions values ('w1', 'lead', 'claude', 'claude-s1', null);
                 pragma user_version = 7;",
            )
            .unwrap();
        }

        let store = Store::open(&db_path).unwrap();
        let version: i64 = store.read_lock().query_row("pragma user_version", [], |row| row.get(0)).unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        assert_eq!(store.workstream("w1").unwrap().session_boundary_seq, 0);
        assert_eq!(store.workstream("w1").unwrap().left_model, None);
        assert_eq!(
            store.session_info("w1", LEAD, ProviderId::Claude).unwrap(),
            Some(StoredSession { session: "claude-s1".to_owned(), roster: None, last_seq: 0, since_seq: 0 })
        );

        store.set_session_with_seq("w1", LEAD, ProviderId::Codex, Some("codex-s1"), "", 5).unwrap();
        let snap = store.snapshot_data("settings", "current").unwrap();
        let providers = snap.lead_sessions.get("w1").unwrap();
        assert!(providers.contains("claude"));
        assert!(providers.contains("codex"));

        store.touch_session_last_seq("w1", LEAD, ProviderId::Codex, 9).unwrap();
        assert_eq!(store.session_info("w1", LEAD, ProviderId::Codex).unwrap().map(|s| s.last_seq), Some(9));

        // Where a session began is kept beside it, and stays as the session goes on.
        store.set_session_since("w1", LEAD, ProviderId::Codex, 4).unwrap();
        store.set_session_with_seq("w1", LEAD, ProviderId::Codex, Some("codex-s1"), "", 11).unwrap();
        assert_eq!(store.session_info("w1", LEAD, ProviderId::Codex).unwrap().map(|s| (s.last_seq, s.since_seq)), Some((11, 4)));

        store.set_session("w1", LEAD, ProviderId::Codex, None, "").unwrap();
        assert_eq!(store.session_info("w1", LEAD, ProviderId::Codex).unwrap(), None);
        assert_eq!(store.session_info("w1", LEAD, ProviderId::Claude).unwrap().map(|s| s.session), Some("claude-s1".to_owned()));

        // The model the sessions are for is kept while the agent sits on another, and goes with the sessions.
        store.set_left_model("w1", Some("claude:opus")).unwrap();
        assert_eq!(store.workstream("w1").unwrap().left_model.as_deref(), Some("claude:opus"));
        assert_eq!(store.snapshot_data("settings", "current").unwrap().workstreams[0].left_model.as_deref(), Some("claude:opus"));
        store.set_left_model("w1", None).unwrap();
        assert_eq!(store.workstream("w1").unwrap().left_model, None);
        store.set_left_model("w1", Some("claude:opus")).unwrap();
        store.clear_sessions("w1").unwrap();
        assert_eq!(store.workstream("w1").unwrap().left_model, None);
        assert_eq!(store.snapshot_data("settings", "current").unwrap().workstreams[0].left_model, None);
        assert_eq!(store.session_info("w1", LEAD, ProviderId::Claude).unwrap(), None);

        store.set_handoff("w1", 7, "summary text", ProviderId::Claude).unwrap();
        let stored_handoff = store.handoff("w1").unwrap().unwrap();
        assert_eq!(stored_handoff.up_to_seq, 7);
        assert_eq!(stored_handoff.summary, "summary text");
        assert_eq!(stored_handoff.from_provider, "claude");

        store.set_session_boundary("w1", 7).unwrap();
        assert_eq!(store.workstream("w1").unwrap().session_boundary_seq, 7);
        assert_eq!(store.snapshot_data("settings", "current").unwrap().workstreams[0].session_boundary_seq, 7);

        store.clear_handoff("w1").unwrap();
        assert_eq!(store.handoff("w1").unwrap(), None);
    }
}
