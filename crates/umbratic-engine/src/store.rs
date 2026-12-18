//! What Umbratic keeps between launches: channels and DMs, every message, what each agent did in its turns, and
//! each agent's CLI session. One SQLite file in the data folder.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Row};

use crate::model::{
    Automation, Author, ChannelKind, ImageAttachment, Landing, Message, MessageImage, MessageKind, ProviderId, Seat, Settings, Step, StepAct, StepKind, Task, TaskLanding,
    TaskStatus, TeamSetup, Verdict, Waiting, LEAD,
};
use crate::providers::{Did, Seen, STEP_PICTURE_BYTES};
use crate::team;

const SCHEMA_VERSION: i64 = 27;
const MAX_SCHEMA_BACKUPS: usize = 3;
const MAX_READERS: usize = 4;

/// The tables of a fresh database. A database of an earlier schema is backed up and replaced by these.
const SCHEMA: &str = "
create table channels (id text primary key, kind text not null, name text not null, folder text, model text,
  worktree integer not null default 0, draft text, draft_images text, read_seq integer not null default 0, last_seq integer not null default 0,
  unread_count integer not null default 0, replied_at integer, waiting text, question text, branch text, base_branch text, base_commit text,
  landing text, session_boundary_seq integer not null default 0, notes text not null default '', paused_until integer,
  paused_by text, paused_items text, archived integer not null default 0, extra_folders text not null default '[]',
  team text, created_at integer not null);
create table messages (id text primary key, channel_id text not null references channels(id) on delete cascade,
  run_id text not null, seq integer not null, sender text not null, recipients text not null, kind text not null,
  main integer not null, body text not null, verdict text, author text, at integer not null, images text, thread text);
create index messages_by_channel on messages (channel_id, seq);
create index messages_main on messages (channel_id, seq, sender) where main = 1;
create index messages_by_thread on messages (channel_id, thread, seq) where thread is not null;
create table tasks (channel_id text not null references channels(id) on delete cascade, id text not null,
  handle text not null, title text not null, status text not null, writes integer not null, request text not null,
  author text not null, replies integer not null default 0, root_seq integer not null default 0, session text,
  worktree text, base text, reviews integer not null default 0, land_from text, land_to text, landing text,
  resumes_at integer, seat text, skills text, created_at integer not null, updated_at integer not null, primary key (channel_id, id));
create index tasks_by_channel_created on tasks (channel_id, created_at);
create index tasks_board_open on tasks (updated_at desc) where status in ('working', 'waiting', 'paused');
create index tasks_board_done on tasks (updated_at desc) where status in ('done', 'failed', 'stopped');
create index tasks_by_status on tasks (status) where status in ('working', 'paused');
create table sessions (channel_id text not null references channels(id) on delete cascade, handle text not null,
  provider text not null, session text not null, model text not null default '', roster text,
  primary key (channel_id, handle, provider));
create index sessions_lead on sessions (channel_id, provider) where handle = 'lead';
create table steps (id integer primary key, channel_id text not null references channels(id) on delete cascade,
  run_id text not null, handle text not null, after_seq integer not null, kind text not null, body text not null,
  detail text, at integer not null, call_id text, within_call text, act text, images text);
create index steps_by_agent on steps (channel_id, run_id, handle, id);
create index steps_by_channel_id on steps (channel_id, id);
create index steps_last_tool on steps (channel_id, handle, id) where kind = 'tool';
create table worktree_seats (channel_id text not null references channels(id) on delete cascade, handle text not null,
  state text not null, last_commit text, primary key (channel_id, handle));
create table automations (id text primary key, channel_id text not null references channels(id) on delete cascade,
  title text not null, prompt text not null, schedule text not null, skills text not null, next_run integer not null,
  last_run integer, paused integer not null default 0, created_at integer not null);
create index automations_by_channel on automations (channel_id);
create table settings (key text primary key, value text not null);
";

/// Brings a v19 database to v20 in place: a step can say which call started a CLI's own sub-agent, and which call a
/// sub-agent's step belongs to.
const MIGRATE_19_TO_20: &str = "
alter table steps add column call_id text;
alter table steps add column within_call text;
";

/// Brings a v20 database to v21 in place: denormalizes `channels.question` so channel listing never runs a correlated
/// subquery on `messages`, and adds covering/partial indexes for Board, last tool steps, step pruning, thread queries,
/// and FK cascades.
const MIGRATE_20_TO_21: &str = "
alter table channels add column question text;
create index if not exists messages_by_thread on messages (channel_id, thread, seq) where thread is not null;
create index if not exists tasks_board_open on tasks (updated_at desc) where status in ('working', 'waiting', 'paused');
create index if not exists tasks_board_done on tasks (updated_at desc) where status in ('done', 'failed', 'stopped');
create index if not exists tasks_by_status on tasks (status) where status in ('working', 'paused');
create index if not exists steps_by_channel_id on steps (channel_id, id);
create index if not exists steps_last_tool on steps (channel_id, handle, id) where kind = 'tool';
create index if not exists automations_by_channel on automations (channel_id);
";

/// Brings a v21 database to v22 in place: a channel keeps the images pasted into its unsent draft, as a JSON list of
/// `data:` URLs.
const MIGRATE_21_TO_22: &str = "
alter table channels add column draft_images text;
";

/// Brings a v22 database to v23 in place: a tool step says what kind of thing it did.
const MIGRATE_22_TO_23: &str = "
alter table steps add column act text;
";

/// Brings a v23 database to v24 in place: a DM chat can be archived.
const MIGRATE_23_TO_24: &str = "
alter table channels add column archived integer not null default 0;
";

/// Brings a v24 database to v25 in place: a channel can have folders besides the one it works in, as a JSON list.
const MIGRATE_24_TO_25: &str = "
alter table channels add column extra_folders text not null default '[]';
";

/// Brings a v25 database to v26 in place: a tool step keeps the pictures it looked at, as a JSON list like a message's.
const MIGRATE_25_TO_26: &str = "
alter table steps add column images text;
";

/// Brings a v26 database to v27 in place: each channel can keep its own team setup (lead, workers, reviewer, review).
const MIGRATE_26_TO_27: &str = "
alter table channels add column team text;
";

/// The `settings` key a fresh database is made with, until the app's engine gives it its first channel.
const FIRST_CHANNEL: &str = "first_channel";

/// At most this many images are kept with a channel's unsent draft.
pub const MAX_DRAFT_IMAGES: usize = 16;
/// At most this many bytes of `data:` URLs are kept with a channel's unsent draft.
pub const MAX_DRAFT_IMAGE_BYTES: usize = 48 << 20;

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

/// One pending `add_step` request waiting in the synchronous group-commit queue.
struct PendingStep {
    channel_id: String,
    run_id: String,
    handle: String,
    after: i64,
    at: i64,
    did: Did,
    images: Vec<MessageImage>,
    slot: Arc<(Mutex<Option<Result<Step>>>, Condvar)>,
}

/// Coalesces concurrent `add_step` calls across parallel workers into a single SQLite WAL transaction while preserving
/// strict synchronous durability and zero extra latency when uncontended.
#[derive(Default)]
struct StepBatcher {
    committing: bool,
    queue: VecDeque<PendingStep>,
}

/// Lazy pool of read-only WAL connections so concurrent UI reads never serialize behind each other, while opening only
/// one reader eagerly at `Store::open` for fast cold startup.
struct ReaderPool {
    file: PathBuf,
    conns: Mutex<Vec<Option<Connection>>>,
    available: Condvar,
    opened: Mutex<usize>,
}

struct PooledReader<'a> {
    pool: &'a ReaderPool,
    conn: Option<Connection>,
}

impl std::ops::Deref for PooledReader<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        self.conn.as_ref().expect("pooled reader connection present")
    }
}

impl Drop for PooledReader<'_> {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            let mut slots = self.pool.conns.lock().unwrap_or_else(|p| p.into_inner());
            slots.push(Some(conn));
            self.pool.available.notify_one();
        }
    }
}

/// Exclusive drain of all open reader connections, held during `wal_checkpoint(truncate)` so truncation can reclaim WAL
/// frames without interference.
struct AllReadersGuard<'a> {
    pool: &'a ReaderPool,
    conns: Vec<Connection>,
}

impl Drop for AllReadersGuard<'_> {
    fn drop(&mut self) {
        let mut slots = self.pool.conns.lock().unwrap_or_else(|p| p.into_inner());
        for conn in self.conns.drain(..) {
            slots.push(Some(conn));
        }
        self.pool.available.notify_all();
    }
}

impl ReaderPool {
    fn new(file: PathBuf, first: Connection) -> Self {
        let mut slots = Vec::with_capacity(MAX_READERS);
        slots.push(Some(first));
        Self {
            file,
            conns: Mutex::new(slots),
            available: Condvar::new(),
            opened: Mutex::new(1),
        }
    }

    fn open_one(file: &Path) -> Result<Connection> {
        let reader = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(failed)?;
        reader
            .execute_batch(
                "pragma query_only = on;
                 pragma busy_timeout = 5000;
                 pragma temp_store = memory;
                 pragma cache_size = -16000;
                 pragma mmap_size = 268435456;",
            )
            .map_err(failed)?;
        Ok(reader)
    }

    fn checkout(&self) -> PooledReader<'_> {
        let mut slots = self.conns.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            if let Some(Some(conn)) = slots.pop() {
                return PooledReader { pool: self, conn: Some(conn) };
            }
            // All currently opened readers are checked out; lazily open another up to MAX_READERS.
            let can_open = {
                let mut count = self.opened.lock().unwrap_or_else(|p| p.into_inner());
                if *count < MAX_READERS {
                    *count += 1;
                    true
                } else {
                    false
                }
            };
            if can_open {
                drop(slots);
                match Self::open_one(&self.file) {
                    Ok(conn) => return PooledReader { pool: self, conn: Some(conn) },
                    Err(_) => {
                        let mut count = self.opened.lock().unwrap_or_else(|p| p.into_inner());
                        *count = count.saturating_sub(1);
                        slots = self.conns.lock().unwrap_or_else(|p| p.into_inner());
                    }
                }
            } else {
                slots = self.available.wait(slots).unwrap_or_else(|p| p.into_inner());
            }
        }
    }

    fn lock_all(&self) -> AllReadersGuard<'_> {
        let target = *self.opened.lock().unwrap_or_else(|p| p.into_inner());
        let mut slots = self.conns.lock().unwrap_or_else(|p| p.into_inner());
        let mut held = Vec::with_capacity(target);
        loop {
            while let Some(Some(conn)) = slots.pop() {
                held.push(conn);
            }
            let current_target = *self.opened.lock().unwrap_or_else(|p| p.into_inner());
            if held.len() >= current_target {
                return AllReadersGuard { pool: self, conns: held };
            }
            slots = self.available.wait(slots).unwrap_or_else(|p| p.into_inner());
        }
    }
}

pub struct Store {
    /// Lazy pool of read-only SQLite connections in WAL mode so concurrent `add_step` / `post` writes from parallel
    /// workers never block UI reads (`open_channel`, `steps_page`, `snapshot_data`).
    /// Declared before `inner` so Rust drops readers first and lets `inner` run SQLite's final close WAL checkpoint.
    readers: ReaderPool,
    inner: Mutex<Connection>,
    /// Group-commit queue for concurrent `add_step` calls.
    step_batcher: (Mutex<StepBatcher>, Condvar),
    /// Read-concurrent cache of snapshot metadata (`channels`, `settings`, `team_setup`, `current`, `lead_sessions`).
    /// Lock order: always acquire `inner` before `snapshot` write lock or `readers.lock_all` when mutating so deadlocks are impossible.
    snapshot: RwLock<Option<Arc<SnapshotData>>>,
    /// Monotonic mutation counter so a concurrent WAL reader cold-fill never installs stale data over a newer write.
    snapshot_epoch: AtomicU64,
    data_dir: PathBuf,
    images_dir: PathBuf,
    /// When `open` began. The orphan sweep only takes folders last changed before then, so a channel, run or image
    /// made while it runs in the background is never taken for an orphan.
    opened_at: SystemTime,
}

/// How long before `opened_at` a folder must have last changed to be swept, for file systems with coarse times.
const SWEEP_MARGIN: Duration = Duration::from_secs(2);

/// A channel or DM as stored. The engine adds what it knows live (who is working) before it reaches the interface.
#[derive(Clone)]
pub struct StoredChannel {
    pub id: String,
    pub kind: ChannelKind,
    pub name: String,
    /// The folder it works in; None works in its scratch folder.
    pub folder: Option<String>,
    /// The model a DM chats with.
    pub model: Option<Seat>,
    /// A DM works in a git worktree of its own.
    pub worktree: bool,
    pub unread: u32,
    /// What the lead's latest reply to the person waits on them for, until they write back.
    pub waiting: Option<Waiting>,
    /// The line of that reply that asks, while it waits on a question.
    pub question: Option<String>,
    /// When the lead last replied to the person.
    pub replied_at: Option<i64>,
    /// Saved unsent composer text for this channel, if any.
    pub draft: Option<String>,
    /// Whether images pasted into the unsent draft are kept with it. The images themselves are only read on demand
    /// (`Store::draft_images`), so the cached snapshot never holds their bytes.
    pub draft_images: bool,
    /// Persistent git branch of the channel (`umbratic/<slug>`), set lazily on first isolated run.
    pub branch: Option<String>,
    /// Starting branch (or detached short SHA) in the user's folder when branched.
    pub base_branch: Option<String>,
    /// Initial commit SHA when the channel branched.
    pub base_commit: Option<String>,
    /// Pending or completed end-of-task landing summary.
    pub landing: Option<Landing>,
    /// Highest message `seq` before the latest manual `New session`.
    pub session_boundary_seq: i64,
    /// What the lead keeps in mind between sessions.
    pub notes: String,
    /// Until when its lead is paused at a usage limit, in milliseconds since 1970.
    pub paused_until: Option<i64>,
    /// The CLIs whose limits paused it.
    pub paused_by: Vec<ProviderId>,
    /// What the paused lead reads when it goes on: each item's text, and whether the person wrote it.
    pub paused_items: Vec<(String, bool)>,
    /// A DM chat put away: kept with everything in it, but off the lists, the dots and the Board.
    pub archived: bool,
    /// The folders its team may read and change besides `folder`, which stays the one it works and commits in.
    pub extra_folders: Vec<String>,
    /// Per-channel team setup (lead, workers, reviewer, review), or None to inherit the global default team.
    pub team: Option<TeamSetup>,
    pub created_at: i64,
}

/// Everything `Engine::snapshot` needs from SQLite, loaded under one connection lock.
/// Uses component-level `Arc` sharing so patching one channel only clones the channel being modified, not every
/// channel, `Settings`, `TeamSetup`, or `lead_sessions`.
#[derive(Clone)]
pub struct SnapshotData {
    pub settings: Arc<Settings>,
    pub team_setup: Arc<TeamSetup>,
    pub current: Option<String>,
    pub channels: Vec<Arc<StoredChannel>>,
    /// `channel_id -> set of provider strings` for channels holding saved lead CLI sessions.
    pub lead_sessions: Arc<HashMap<String, HashSet<String>>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredSession {
    pub session: String,
    /// The model the session was started on.
    pub model: String,
    pub roster: Option<String>,
}

/// A task as kept: what the interface sees of it, and what only the engine needs.
#[derive(Clone, Debug, PartialEq)]
pub struct StoredTask {
    pub task: Task,
    /// Its worker's CLI session.
    pub session: Option<String>,
    /// The worktree a writing task works in.
    pub worktree: Option<String>,
    /// The commit its worktree started from: what its diff is taken against.
    pub base: Option<String>,
    /// How many times the reviewer has checked it.
    pub reviews: u32,
    /// The channel's worktree before a writing task's work first came into it, and after it last did: what lands in the
    /// person's folder is what changed between the two.
    pub land_from: Option<String>,
    pub land_to: Option<String>,
    /// The seat its worker sits on since its work moved to another CLI at a usage limit, in place of its handle's.
    pub seat: Option<Seat>,
    /// The names of Umbratic's skills the lead gave its worker, whose bodies go under its prompt.
    pub skills: Vec<String>,
}

/// Everything `channels.open` needs from SQLite, loaded under one connection lock.
pub struct OpenedChannel {
    pub messages: Vec<Message>,
    pub has_more: bool,
    pub last: Vec<Step>,
    pub tasks: Vec<Task>,
    /// Whether opening changed `current` or cleared unread messages in SQLite.
    pub changed: bool,
    /// Whether opening actually cleared unread messages for this channel (and warrants pushing a channel update).
    pub unread_cleared: bool,
}

/// A channel with its maintained summary fields (`unread_count`, `waiting`, `question`, `replied_at`) read directly
/// from `channels` without scanning `messages`.
macro_rules! channel_select {
    () => {
        "select id, kind, name, folder, model, worktree, unread_count, waiting, replied_at,
           draft, branch, base_branch, base_commit, landing, session_boundary_seq, notes, created_at,
           paused_until, paused_by, paused_items, question, draft_images is not null, archived, extra_folders, team
         from channels"
    };
}

/// A message about to be stored: the store gives it its id, place and time.
pub struct Draft<'a> {
    pub channel_id: &'a str,
    pub run_id: &'a str,
    pub from: &'a str,
    pub to: Vec<String>,
    pub kind: MessageKind,
    pub main: bool,
    pub body: &'a str,
    pub images: Vec<MessageImage>,
    pub verdict: Option<Verdict>,
    pub author: Option<Author>,
    /// The task whose thread it goes in.
    pub thread: Option<&'a str>,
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
        MessageKind::Moved => "moved",
        MessageKind::Skill => "skill",
        MessageKind::Automation => "automation",
        MessageKind::Scheduled => "scheduled",
    }
}

fn message_kind_from_str(text: &str) -> MessageKind {
    match text {
        "task" => MessageKind::Task,
        "report" => MessageKind::Report,
        "review" => MessageKind::Review,
        "error" => MessageKind::Error,
        "moved" => MessageKind::Moved,
        "skill" => MessageKind::Skill,
        "automation" => MessageKind::Automation,
        "scheduled" => MessageKind::Scheduled,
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

fn waiting_str(waiting: Waiting) -> &'static str {
    match waiting {
        Waiting::Question => "question",
        Waiting::Stopped => "stopped",
    }
}

fn waiting_from_str(text: &str) -> Option<Waiting> {
    match text {
        "question" => Some(Waiting::Question),
        "stopped" => Some(Waiting::Stopped),
        _ => None,
    }
}

fn task_status_str(status: TaskStatus) -> &'static str {
    match status {
        TaskStatus::Working => "working",
        TaskStatus::Waiting => "waiting",
        TaskStatus::Done => "done",
        TaskStatus::Failed => "failed",
        TaskStatus::Stopped => "stopped",
        TaskStatus::Paused => "paused",
    }
}

fn task_status_from_str(text: &str) -> TaskStatus {
    match text {
        "working" => TaskStatus::Working,
        "waiting" => TaskStatus::Waiting,
        "done" => TaskStatus::Done,
        "failed" => TaskStatus::Failed,
        "paused" => TaskStatus::Paused,
        _ => TaskStatus::Stopped,
    }
}

fn step_kind_str(kind: StepKind) -> &'static str {
    match kind {
        StepKind::Text => "text",
        StepKind::Tool => "tool",
        StepKind::Output => "output",
    }
}

fn step_act_str(act: StepAct) -> &'static str {
    match act {
        StepAct::Read => "read",
        StepAct::Edit => "edit",
        StepAct::Run => "run",
        StepAct::Search => "search",
        StepAct::Web => "web",
        StepAct::Agent => "agent",
        StepAct::AgentDone => "agentDone",
        StepAct::TaskAdded => "taskAdded",
        StepAct::TaskStarted => "taskStarted",
        StepAct::TaskCompleted => "taskCompleted",
        StepAct::Other => "other",
    }
}

fn step_act_from_str(text: &str) -> Option<StepAct> {
    Some(match text {
        "read" => StepAct::Read,
        "edit" => StepAct::Edit,
        "run" => StepAct::Run,
        "search" => StepAct::Search,
        "web" => StepAct::Web,
        "agent" => StepAct::Agent,
        "agentDone" => StepAct::AgentDone,
        "taskAdded" => StepAct::TaskAdded,
        "taskStarted" => StepAct::TaskStarted,
        "taskCompleted" => StepAct::TaskCompleted,
        "other" => StepAct::Other,
        _ => return None,
    })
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

fn col_str<'a>(row: &'a Row, idx: usize) -> rusqlite::Result<&'a str> {
    row.get_ref(idx)?.as_str().map_err(|err| rusqlite::Error::FromSqlConversionFailure(idx, rusqlite::types::Type::Text, Box::new(err)))
}

fn col_opt_str<'a>(row: &'a Row, idx: usize) -> rusqlite::Result<Option<&'a str>> {
    row.get_ref(idx)?.as_str_or_null().map_err(|err| rusqlite::Error::FromSqlConversionFailure(idx, rusqlite::types::Type::Text, Box::new(err)))
}

fn parse_author_cached(raw: Option<&str>, cache: &mut Vec<(String, Author)>) -> Option<Author> {
    let raw = raw?;
    if let Some((_, found)) = cache.iter().find(|(key, _)| key.as_str() == raw) {
        return Some(found.clone());
    }
    let parsed: Author = serde_json::from_str(raw).ok()?;
    if cache.len() < 16 {
        cache.push((raw.to_owned(), parsed.clone()));
    }
    Some(parsed)
}

const INSERT_STEP: &str = "insert into steps (channel_id, run_id, handle, after_seq, kind, body, detail, at, call_id, within_call, act, images)
     values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)";

#[allow(clippy::too_many_arguments)]
fn step_of(id: i64, channel_id: &str, run_id: &str, handle: &str, after: i64, at: i64, did: Did, images: Vec<MessageImage>) -> Step {
    Step {
        id,
        channel_id: channel_id.to_owned(),
        run_id: run_id.to_owned(),
        handle: handle.to_owned(),
        after,
        kind: did.kind,
        body: did.body,
        detail: did.detail,
        at,
        call: did.call,
        within: did.within,
        act: did.act,
        images,
    }
}

/// A step's pictures as its row keeps them: a JSON list, or nothing for none.
fn images_json(images: &[MessageImage]) -> Option<String> {
    (!images.is_empty()).then(|| serde_json::to_string(images).ok()).flatten()
}

fn map_step_row(channel_id: &str, row: &Row) -> rusqlite::Result<Step> {
    let kind = col_str(row, 4)?;
    Ok(Step {
        id: row.get(0)?,
        channel_id: channel_id.to_owned(),
        run_id: row.get(1)?,
        handle: row.get(2)?,
        after: row.get(3)?,
        kind: step_kind_from_str(kind),
        body: row.get(5)?,
        detail: row.get(6)?,
        at: row.get(7)?,
        call: row.get(8)?,
        within: row.get(9)?,
        act: row.get::<_, Option<String>>(10)?.as_deref().and_then(step_act_from_str),
        images: col_opt_str(row, 11)?.and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default(),
    })
}

fn channel_kind_str(kind: ChannelKind) -> &'static str {
    match kind {
        ChannelKind::Channel => "channel",
        ChannelKind::Dm => "dm",
    }
}

fn channel_kind_from_str(text: &str) -> ChannelKind {
    match text {
        "dm" => ChannelKind::Dm,
        _ => ChannelKind::Channel,
    }
}

/// Deletes a backed-up old database file with its WAL and shared-memory files, so a fresh one can be made in its
/// place. One that cannot be deleted (on Windows, another process has it open) is a plain error rather than a fresh
/// schema run against the old file.
fn remove_old_database(file: &Path) -> Result<()> {
    for suffix in ["", "-wal", "-shm"] {
        let mut name = file.as_os_str().to_owned();
        name.push(suffix);
        let path = PathBuf::from(name);
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(format!("Umbratic could not replace its old database at {}: {error}. Quit any other Umbratic and try again.", path.display()))
            }
        }
    }
    Ok(())
}

/// Copies an existing database to `<data_dir>/backups/umbratic-v<version>-<ms>.sqlite` before it gives way to a
/// fresh one, retaining only the `MAX_SCHEMA_BACKUPS` newest snapshots so backups never accumulate unboundedly.
/// False when it could not be copied, and the database must stay as it is.
fn backup_before_migration(db: &Connection, file: &Path, from_version: i64) -> bool {
    let Ok(meta) = std::fs::metadata(file) else { return false };
    if meta.len() == 0 {
        return true;
    }
    let Some(parent) = file.parent() else { return false };
    let _ = db.execute_batch("pragma wal_checkpoint(truncate);");
    let backups_dir = parent.join("backups");
    if std::fs::create_dir_all(&backups_dir).is_err() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&backups_dir, std::fs::Permissions::from_mode(0o700));
    }
    let dest = backups_dir.join(format!("umbratic-v{from_version}-{}.sqlite", now()));
    if let Err(error) = std::fs::copy(file, &dest) {
        crate::log_warn!("store", "could not back up the schema v{from_version} database: {error}");
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o600));
    }
    crate::log_info!("store", "backed up the schema v{from_version} database to {}", dest.display());

    // Prune older schema backups beyond MAX_SCHEMA_BACKUPS.
    if let Ok(entries) = std::fs::read_dir(&backups_dir) {
        let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                let name = entry.file_name();
                let name = name.to_str()?;
                if !(name.starts_with("umbratic-v") && name.ends_with(".sqlite")) {
                    return None;
                }
                let modified = entry.metadata().ok()?.modified().unwrap_or(UNIX_EPOCH);
                Some((modified, path))
            })
            .collect();
        files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        for (_, stale) in files.into_iter().skip(MAX_SCHEMA_BACKUPS) {
            let _ = std::fs::remove_file(stale);
        }
    }
    true
}

/// Populates the denormalized `channels.question` column for any channel currently waiting on a question during a
/// schema v19/v20 -> v21 in-place migration.
fn backfill_channel_questions(tx: &rusqlite::Transaction<'_>) -> Result<()> {
    let pending: Vec<(String, String)> = {
        let mut stmt = tx
            .prepare(
                "select c.id, (select m.body from messages m
                   where m.channel_id = c.id and m.main = 1 and m.sender not in ('user', 'automation') and m.kind <> 'skill'
                   order by m.seq desc limit 1)
                 from channels c where c.waiting = 'question'",
            )
            .map_err(failed)?;
        let rows = stmt
            .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)))
            .map_err(failed)?;
        rows.filter_map(|r| match r {
            Ok((id, Some(body))) => Some(Ok((id, team::question_line(&body)))),
            Ok((_, None)) => None,
            Err(err) => Some(Err(err)),
        })
        .collect::<rusqlite::Result<_>>()
        .map_err(failed)?
    };
    if !pending.is_empty() {
        let mut update = tx.prepare("update channels set question = ?2 where id = ?1").map_err(failed)?;
        for (id, question) in pending {
            update.execute(params![id, question]).map_err(failed)?;
        }
    }
    Ok(())
}

impl Store {
    fn connect(file: &Path) -> Result<Connection> {
        let existed = std::fs::metadata(file).is_ok_and(|meta| meta.len() > 0);
        let db = Connection::open(file).map_err(failed)?;
        // Per-connection pragmas: WAL + synchronous=NORMAL + 32 MiB cache & 256 MiB mmap keeps hot reads, indexes,
        // and cascade deletes in memory without disk thrashing. Skip persistent header pragmas on existing WAL files
        // to avoid an unnecessary write-lock acquisition on every cold open.
        if !existed {
            db.execute_batch("pragma auto_vacuum = incremental; pragma journal_mode = wal;").map_err(failed)?;
        }
        db.execute_batch(
            "pragma synchronous = normal;
             pragma busy_timeout = 5000;
             pragma foreign_keys = on;
             pragma temp_store = memory;
             pragma cache_size = -32000;
             pragma mmap_size = 268435456;
             pragma wal_autocheckpoint = 4000;
             pragma journal_size_limit = 16777216;",
        )
        .map_err(failed)?;
        if existed {
            let mode: String = db.query_row("pragma journal_mode", [], |row| row.get(0)).unwrap_or_default();
            if !mode.eq_ignore_ascii_case("wal") {
                db.execute_batch("pragma auto_vacuum = incremental; pragma journal_mode = wal;").map_err(failed)?;
            }
        }
        Ok(db)
    }

    /// Opens the database in `file`. One of v19 to v24 is brought to v25 in place. One of an earlier schema is
    /// backed up to `backups/` and replaced by a fresh one: nothing of it carries over, and the worktrees its channels
    /// had are left to the background `cleanup_orphans`. A fresh database, brand-new or in place of an earlier one, is
    /// marked as due its first channel, which the app's engine makes with `add_first_channel`. A database of a newer
    /// schema is refused.
    pub fn open(file: &Path) -> Result<Store> {
        let opened_at = SystemTime::now();
        let mut db = Self::connect(file)?;
        let version: i64 = db.query_row("pragma user_version", [], |row| row.get(0)).map_err(failed)?;
        if version > SCHEMA_VERSION {
            return Err(format!(
                "This data was saved by a newer version of Umbratic (schema v{version}). Update Umbratic to open it."
            ));
        }
        let data_dir = file.parent().unwrap_or_else(|| Path::new(".")).to_path_buf();
        if version < SCHEMA_VERSION {
            let tables: i64 = db.query_row("select count(*) from sqlite_master where type = 'table'", [], |row| row.get(0)).map_err(failed)?;
            if (19..=26).contains(&version) && tables > 0 {
                let tx = db.unchecked_transaction().map_err(failed)?;
                if version == 19 {
                    tx.execute_batch(MIGRATE_19_TO_20).map_err(failed)?;
                }
                if version <= 20 {
                    tx.execute_batch(MIGRATE_20_TO_21).map_err(failed)?;
                    backfill_channel_questions(&tx)?;
                }
                if version <= 21 {
                    tx.execute_batch(MIGRATE_21_TO_22).map_err(failed)?;
                }
                if version <= 22 {
                    tx.execute_batch(MIGRATE_22_TO_23).map_err(failed)?;
                }
                if version <= 23 {
                    tx.execute_batch(MIGRATE_23_TO_24).map_err(failed)?;
                }
                if version <= 24 {
                    tx.execute_batch(MIGRATE_24_TO_25).map_err(failed)?;
                }
                if version <= 25 {
                    tx.execute_batch(MIGRATE_25_TO_26).map_err(failed)?;
                }
                tx.execute_batch(MIGRATE_26_TO_27).map_err(failed)?;
                tx.execute_batch(&format!("pragma user_version = {SCHEMA_VERSION};")).map_err(failed)?;
                tx.commit().map_err(failed)?;
                crate::log_info!("store", "brought the schema v{version} database to v{SCHEMA_VERSION}");
            } else {
                if tables > 0 {
                    if !backup_before_migration(&db, file, version) {
                        return Err(format!(
                            "Umbratic could not back up its data from an earlier version (schema v{version}) before replacing it."
                        ));
                    }
                    drop(db);
                    remove_old_database(file)?;
                    // The worktrees its channels had are orphans now: the background sweep after the engine
                    // listens (`cleanup_orphans`) removes them, so a large folder never delays the start.
                    crate::log_info!("store", "replaced the schema v{version} database with a fresh v{SCHEMA_VERSION} one");
                    db = Self::connect(file)?;
                }
                let tx = db.unchecked_transaction().map_err(failed)?;
                tx.execute_batch(SCHEMA).map_err(failed)?;
                // A fresh database starts with nothing in it, so it is due a first channel.
                tx.execute("insert into settings (key, value) values (?1, 'due')", [FIRST_CHANNEL]).map_err(failed)?;
                tx.execute_batch(&format!("pragma user_version = {SCHEMA_VERSION};")).map_err(failed)?;
                tx.commit().map_err(failed)?;
            }
        }
        // Ensure index for ordered channel task listing exists on pre-existing v26 DBs without write lock when present.
        let has_task_idx: bool = db
            .query_row("select exists(select 1 from sqlite_master where type = 'index' and name = 'tasks_by_channel_created')", [], |row| row.get(0))
            .unwrap_or(true);
        if !has_task_idx {
            let _ = db.execute("create index if not exists tasks_by_channel_created on tasks (channel_id, created_at)", []);
        }
        // No worker survives a restart: only acquire a write transaction if any task was left `working`.
        let has_working: bool = db
            .query_row("select exists(select 1 from tasks where status = 'working')", [], |row| row.get(0))
            .map_err(failed)?;
        if has_working {
            db.execute("update tasks set status = 'stopped' where status = 'working'", []).map_err(failed)?;
        }

        let first_reader = ReaderPool::open_one(file)?;
        let images_dir = data_dir.join("images");
        Ok(Store {
            inner: Mutex::new(db),
            step_batcher: (Mutex::new(StepBatcher::default()), Condvar::new()),
            snapshot: RwLock::new(None),
            snapshot_epoch: AtomicU64::new(0),
            readers: ReaderPool::new(file.to_path_buf(), first_reader),
            data_dir,
            images_dir,
            opened_at,
        })
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn read_lock(&self) -> PooledReader<'_> {
        self.readers.checkout()
    }

    fn snapshot_read(&self) -> RwLockReadGuard<'_, Option<Arc<SnapshotData>>> {
        self.snapshot.read().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn snapshot_write(&self) -> RwLockWriteGuard<'_, Option<Arc<SnapshotData>>> {
        self.snapshot.write().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Patches or invalidates the cached snapshot while bumping `snapshot_epoch` so concurrent cold readers never
    /// overwrite a newer mutation. Must be called while holding `self.inner`.
    fn mutate_snapshot(&self, update: impl FnOnce(&mut Option<Arc<SnapshotData>>)) {
        self.snapshot_epoch.fetch_add(1, Ordering::AcqRel);
        let mut guard = self.snapshot_write();
        update(&mut guard);
    }

    /// Reclaims freed SQLite pages when the freelist has accumulated pages (e.g. after deleting folders/channels
    /// or pruning old steps), keeping `umbratic.sqlite` compact on disk.
    fn reclaim_freelist(db: &Connection, max_pages: Option<i64>) {
        let freelist: i64 = db.query_row("pragma freelist_count", [], |row| row.get(0)).unwrap_or(0);
        if freelist <= 0 {
            return;
        }
        let sql = match max_pages {
            Some(pages) => format!("pragma incremental_vacuum({pages})"),
            None => "pragma incremental_vacuum(0)".to_owned(),
        };
        if let Ok(mut stmt) = db.prepare(&sql) {
            // `PRAGMA incremental_vacuum` yields one row per reclaimed page; drain to SQLITE_DONE.
            if let Ok(mut rows) = stmt.query([]) {
                while let Ok(Some(_)) = rows.next() {}
            }
        }
    }

    /// Runs final maintenance (`incremental_vacuum`, `optimize`, and `wal_checkpoint(TRUNCATE)`) on shutdown so
    /// updates and restarts always see a compact, single-file SQLite database.
    pub fn close_cleanly(&self) {
        let db = self.lock();
        let _readers = self.readers.lock_all();
        Self::reclaim_freelist(&db, None);
        let _ = db.execute_batch("pragma optimize; pragma wal_checkpoint(truncate);");
        crate::log_debug!("store", "checkpointed and optimized database on shutdown");
    }

    /// Removes orphaned image, worktree and scratch folders inside Umbratic's own data folder whose channel no longer
    /// exists in SQLite (for example after an interrupted deletion or crash, or the worktrees of a database of an
    /// earlier schema that was replaced). Safe to run in the background while channels and runs are made: only folders
    /// last changed before this store was opened are taken, and a folder made since is never one of those.
    pub fn cleanup_orphans(&self) -> usize {
        self.cleanup_orphans_before(self.opened_at.checked_sub(SWEEP_MARGIN).unwrap_or(UNIX_EPOCH))
    }

    /// `cleanup_orphans` for the folders last changed before `before`.
    fn cleanup_orphans_before(&self, before: SystemTime) -> usize {
        let live: HashSet<String> = {
            let db = self.read_lock();
            let Ok(mut stmt) = db.prepare_cached("select id from channels") else { return 0 };
            let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0)) else { return 0 };
            rows.filter_map(std::result::Result::ok).collect()
        };
        let mut removed = 0usize;
        // `tmp` holds the temporary folders of sandboxed turns (`sandbox.rs`), named for no channel: one left by an engine
        // that stopped is old.
        for sub in ["images", "worktrees", "scratch", "tmp"] {
            let root = self.data_dir.join(sub);
            let Ok(entries) = std::fs::read_dir(&root) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else { continue };
                // A folder changed since (or of unknown age) may belong to a channel made after `live` was read.
                let old = entry.metadata().and_then(|meta| meta.modified()).is_ok_and(|changed| changed < before);
                if old && !live.contains(&name) {
                    remove_own_folder(&root, &path);
                    removed += 1;
                }
            }
        }
        if removed > 0 {
            crate::log_info!("store", "cleaned up {removed} orphaned channel folder(s)");
        }
        removed
    }

    /// The scratch folder of a channel with no folder of its own: `<data_dir>/scratch/<id>`.
    pub fn scratch(&self, id: &str) -> PathBuf {
        self.data_dir.join("scratch").join(id)
    }

    const CHANNELS_ALL: &'static str = concat!(channel_select!(), " order by created_at, rowid");
    const CHANNEL_ONE: &'static str = concat!(channel_select!(), " where id = ?1");

    fn channel_row(row: &Row) -> rusqlite::Result<StoredChannel> {
        let kind = col_str(row, 1)?;
        let model = col_opt_str(row, 4)?;
        let waiting = col_opt_str(row, 7)?;
        let landing = col_opt_str(row, 13)?;
        let paused_by = col_opt_str(row, 18)?;
        let paused_items = col_opt_str(row, 19)?;
        let extra_folders = col_str(row, 23)?;
        let team = col_opt_str(row, 24)?;
        Ok(StoredChannel {
            id: row.get(0)?,
            kind: channel_kind_from_str(kind),
            name: row.get(2)?,
            folder: row.get(3)?,
            model: model.and_then(|raw| serde_json::from_str(raw).ok()),
            worktree: row.get(5)?,
            unread: row.get(6)?,
            waiting: waiting.and_then(waiting_from_str),
            question: row.get(20)?,
            replied_at: row.get(8)?,
            draft: row.get(9)?,
            draft_images: row.get(21)?,
            branch: row.get(10)?,
            base_branch: row.get(11)?,
            base_commit: row.get(12)?,
            landing: landing.and_then(|raw| serde_json::from_str(raw).ok()),
            session_boundary_seq: row.get(14)?,
            notes: row.get(15)?,
            created_at: row.get(16)?,
            paused_until: row.get(17)?,
            paused_by: paused_by.and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default(),
            paused_items: paused_items.and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default(),
            archived: row.get(22)?,
            extra_folders: serde_json::from_str(extra_folders).unwrap_or_default(),
            team: team.and_then(|raw| serde_json::from_str(raw).ok()),
        })
    }

    fn channels_in(db: &Connection) -> Result<Vec<StoredChannel>> {
        let mut query = db.prepare_cached(Self::CHANNELS_ALL).map_err(failed)?;
        let rows = query.query_map([], Self::channel_row).map_err(failed)?;
        rows.collect::<rusqlite::Result<_>>().map_err(failed)
    }

    pub fn channels(&self) -> Result<Vec<StoredChannel>> {
        Self::channels_in(&self.read_lock())
    }

    pub fn channel(&self, id: &str) -> Result<StoredChannel> {
        let db = self.read_lock();
        let mut query = db.prepare_cached(Self::CHANNEL_ONE).map_err(failed)?;
        query.query_row([id], Self::channel_row).optional().map_err(failed)?.ok_or_else(|| "That channel no longer exists.".to_owned())
    }

    /// Loads everything `Engine::snapshot` needs without ever acquiring the SQLite writer lock:
    /// cache hits take a shared read lock (zero SQLite I/O), and misses read on a WAL reader connection.
    pub fn snapshot_data(&self, settings_key: &str, current_key: &str) -> Result<Arc<SnapshotData>> {
        if let Some(cached) = self.snapshot_read().as_ref() {
            return Ok(Arc::clone(cached));
        }
        let epoch = self.snapshot_epoch.load(Ordering::Acquire);
        let data = {
            let db = self.read_lock();
            let mut settings: Settings = Settings::default();
            let mut team_setup: TeamSetup = TeamSetup::default();
            let mut current = None;
            {
                let mut query = db.prepare_cached("select key, value from settings where key in (?1, ?2, 'team')").map_err(failed)?;
                let mut rows = query.query(params![settings_key, current_key]).map_err(failed)?;
                while let Some(row) = rows.next().map_err(failed)? {
                    let key = col_str(row, 0).map_err(failed)?;
                    if key == settings_key {
                        let raw = col_str(row, 1).map_err(failed)?;
                        if let Ok(parsed) = serde_json::from_str::<Settings>(raw) {
                            settings = parsed;
                        }
                    } else if key == current_key {
                        current = Some(row.get::<_, String>(1).map_err(failed)?);
                    } else if key == "team" {
                        let raw = col_str(row, 1).map_err(failed)?;
                        if let Ok(parsed) = serde_json::from_str::<TeamSetup>(raw) {
                            team_setup = parsed;
                        }
                    }
                }
            }
            let channels: Vec<Arc<StoredChannel>> = Self::channels_in(&db)?.into_iter().map(Arc::new).collect();
            let mut lead_sessions: HashMap<String, HashSet<String>> = HashMap::new();
            {
                let mut query = db.prepare_cached("select channel_id, provider from sessions where handle = 'lead'").map_err(failed)?;
                let mut rows = query.query([]).map_err(failed)?;
                while let Some(row) = rows.next().map_err(failed)? {
                    let channel_id: String = row.get(0).map_err(failed)?;
                    let provider: String = row.get(1).map_err(failed)?;
                    lead_sessions.entry(channel_id).or_default().insert(provider);
                }
            }
            Arc::new(SnapshotData {
                settings: Arc::new(settings),
                team_setup: Arc::new(team_setup),
                current,
                channels,
                lead_sessions: Arc::new(lead_sessions),
            })
        };
        let mut guard = self.snapshot_write();
        if self.snapshot_epoch.load(Ordering::Acquire) == epoch {
            *guard = Some(Arc::clone(&data));
        }
        Ok(data)
    }

    /// Reads typed `Settings`, returning the in-memory cached snapshot copy when warm to avoid SQLite + JSON parsing.
    pub fn cached_settings(&self, settings_key: &str) -> Result<Settings> {
        if let Some(cached) = self.snapshot_read().as_ref() {
            return Ok((*cached.settings).clone());
        }
        Ok(self.setting(settings_key)?.and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default())
    }

    /// Reads the cached global `TeamSetup` when the snapshot is warm, avoiding SQLite + JSON parsing.
    pub fn cached_team_setup(&self, team_key: &str) -> Result<Arc<TeamSetup>> {
        if let Some(cached) = self.snapshot_read().as_ref() {
            return Ok(Arc::clone(&cached.team_setup));
        }
        let parsed = self.setting(team_key)?.and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default();
        Ok(Arc::new(parsed))
    }

    /// Loads messages, tasks (and optionally latest tool steps) for a channel on a WAL reader connection so concurrent
    /// worker writes never stall UI opens; acquires the writer lock in one transaction only if `current` or `read_seq`
    /// actually changes. When `set_current` is false (e.g. opening a secondary split pane), `current` is left untouched.
    pub fn open_channel(&self, id: &str, current_key: &str, include_last: bool, set_current: bool) -> Result<OpenedChannel> {
        self.open_channel_since(id, current_key, include_last, set_current, None, None)
    }

    /// Incremental and paginated variant of `open_channel`: when `after_seq` is `Some(seq)`, only messages with
    /// `seq > after_seq` are loaded; otherwise when `limit` is `Some(n)`, only the newest `n` messages are loaded
    /// (with `has_more = true` when older rows remain in SQLite).
    pub fn open_channel_since(
        &self,
        id: &str,
        current_key: &str,
        include_last: bool,
        set_current: bool,
        after_seq: Option<i64>,
        limit: Option<usize>,
    ) -> Result<OpenedChannel> {
        let cached_current: Option<Option<String>> = if set_current {
            self.snapshot_read().as_ref().map(|snap| snap.current.clone())
        } else {
            None
        };
        let (read_seq, unread_count, last_seq, messages, has_more, prev_current, last, tasks) = {
            let db = self.read_lock();
            let (read_seq, unread_count, last_seq): (i64, u32, i64) = db
                .prepare_cached("select read_seq, unread_count, last_seq from channels where id = ?1")
                .map_err(failed)?
                .query_row([id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
                .optional()
                .map_err(failed)?
                .ok_or_else(|| "That channel no longer exists.".to_owned())?;
            let (messages, has_more) = match (after_seq, limit) {
                (Some(since), _) if last_seq <= since => (Vec::new(), false),
                (Some(since), _) => (Self::messages_after_in(&db, id, since)?, false),
                (None, Some(n)) => Self::messages_tail_in(&db, id, n)?,
                (None, None) => (Self::messages_in(&db, id)?, false),
            };
            let prev_current: Option<String> = if set_current {
                match cached_current {
                    Some(prev) => prev,
                    None => db
                        .prepare_cached("select value from settings where key = ?1")
                        .map_err(failed)?
                        .query_row([current_key], |row| row.get(0))
                        .optional()
                        .map_err(failed)?,
                }
            } else {
                None
            };
            let last = if include_last { Self::last_steps_in(&db, id)? } else { Vec::new() };
            let tasks = Self::tasks_in(&db, id)?.into_iter().map(|stored| stored.task).collect();
            (read_seq, unread_count, last_seq, messages, has_more, prev_current, last, tasks)
        };
        let max_seq = messages.last().map_or(last_seq, |message| message.seq.max(last_seq));
        let has_unread = unread_count > 0
            || messages.iter().any(|message| message.main && message.from != "user" && message.from != "automation" && message.seq > read_seq);
        let need_current = set_current && prev_current.as_deref() != Some(id);
        let need_read_seq = max_seq > read_seq || unread_count > 0;
        let mut changed = false;
        if need_current || need_read_seq {
            let db = self.lock();
            let tx = db.unchecked_transaction().map_err(failed)?;
            if need_current {
                tx.prepare_cached("insert into settings (key, value) values (?1, ?2) on conflict (key) do update set value = excluded.value")
                    .map_err(failed)?
                    .execute(params![current_key, id])
                    .map_err(failed)?;
                changed = true;
            }
            if need_read_seq {
                tx.prepare_cached(
                    "update channels
                     set read_seq = max(read_seq, ?2),
                         unread_count = case when max(read_seq, ?2) >= last_seq then 0
                           else (select count(*) from messages m where m.channel_id = ?1 and m.main = 1 and m.sender not in ('user', 'automation') and m.seq > max(channels.read_seq, ?2))
                         end
                     where id = ?1",
                )
                .map_err(failed)?
                .execute(params![id, max_seq])
                .map_err(failed)?;
                changed = true;
            }
            tx.commit().map_err(failed)?;
            if changed {
                self.mutate_snapshot(|slot| {
                    if let Some(cached) = slot.as_mut() {
                        let snap = Arc::make_mut(cached);
                        if need_current {
                            snap.current = Some(id.to_owned());
                        }
                        if need_read_seq {
                            if let Some(ws) = snap.channels.iter_mut().find(|ws| ws.id == id) {
                                Arc::make_mut(ws).unread = 0;
                            }
                        }
                    }
                });
            }
        }
        Ok(OpenedChannel { messages, has_more, last, tasks, changed, unread_cleared: has_unread && need_read_seq })
    }

    /// Keeps a new channel or DM. One with no folder gets its scratch folder.
    pub fn add_channel(&self, kind: ChannelKind, name: &str, folder: Option<&str>, model: Option<&Seat>, worktree: bool) -> Result<StoredChannel> {
        let id = random_id(8);
        let raw_model = model.map(|seat| serde_json::to_string(seat).map_err(|error| error.to_string())).transpose()?;
        if folder.is_none() {
            std::fs::create_dir_all(self.scratch(&id)).map_err(|error| format!("Could not make a scratch folder: {error}."))?;
        }
        let db = self.lock();
        let inserted = Self::insert_channel(&db, id, kind, name, folder, model, raw_model.as_deref(), worktree)?;
        self.cache_new_channel(&inserted);
        Ok(inserted)
    }

    /// Gives a fresh database its first channel, a channel `name` with no folder of its own. Only once: the mark
    /// `Store::open` made with the database is taken in the same transaction that adds the channel, so a later launch,
    /// or one after the person removed the channel, adds nothing. A database that was kept as it was has no mark.
    pub fn add_first_channel(&self, name: &str) -> Result<Option<StoredChannel>> {
        // Fast read-only check so normal launches skip acquiring a write transaction.
        let due: bool = self
            .read_lock()
            .prepare_cached("select exists(select 1 from settings where key = ?1)")
            .map_err(failed)?
            .query_row([FIRST_CHANNEL], |row| row.get(0))
            .map_err(failed)?;
        if !due {
            return Ok(None);
        }
        let db = self.lock();
        let tx = db.unchecked_transaction().map_err(failed)?;
        if tx.prepare_cached("delete from settings where key = ?1").map_err(failed)?.execute([FIRST_CHANNEL]).map_err(failed)? == 0 {
            return Ok(None);
        }
        let id = random_id(8);
        std::fs::create_dir_all(self.scratch(&id)).map_err(|error| format!("Could not make a scratch folder: {error}."))?;
        let inserted = Self::insert_channel(&tx, id, ChannelKind::Channel, name, None, None, None, false)?;
        tx.commit().map_err(failed)?;
        self.cache_new_channel(&inserted);
        Ok(Some(inserted))
    }

    /// Inserts a new channel's row. The caller holds the writer and patches the cached snapshot once it is kept.
    #[allow(clippy::too_many_arguments)]
    fn insert_channel(
        db: &Connection,
        id: String,
        kind: ChannelKind,
        name: &str,
        folder: Option<&str>,
        model: Option<&Seat>,
        raw_model: Option<&str>,
        worktree: bool,
    ) -> Result<StoredChannel> {
        let created_at = now();
        db.prepare_cached("insert into channels (id, kind, name, folder, model, worktree, created_at) values (?1, ?2, ?3, ?4, ?5, ?6, ?7)")
            .map_err(failed)?
            .execute(params![id, channel_kind_str(kind), name, folder, raw_model, worktree, created_at])
            .map_err(failed)?;
        Ok(StoredChannel {
            id,
            kind,
            name: name.to_owned(),
            folder: folder.map(str::to_owned),
            model: model.cloned(),
            worktree,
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
            notes: String::new(),
            paused_until: None,
            paused_by: Vec::new(),
            paused_items: Vec::new(),
            archived: false,
            extra_folders: Vec::new(),
            team: None,
            created_at,
        })
    }

    /// Adds a just-kept channel to the cached snapshot. Called while holding `self.inner`.
    fn cache_new_channel(&self, inserted: &StoredChannel) {
        let cached = Arc::new(inserted.clone());
        self.mutate_snapshot(|slot| {
            if let Some(snap) = slot.as_mut() {
                Arc::make_mut(snap).channels.push(cached);
            }
        });
    }

    /// Patches one cached channel, or drops the cache when it does not hold it. Called while holding `self.inner`.
    fn patch_channel(&self, id: &str, patch: impl FnOnce(&mut StoredChannel)) {
        self.mutate_snapshot(|slot| {
            if let Some(cached) = slot.as_mut() {
                match Arc::make_mut(cached).channels.iter_mut().find(|channel| channel.id == id) {
                    Some(channel) => patch(Arc::make_mut(channel)),
                    None => *slot = None,
                }
            }
        });
    }

    pub fn rename_channel(&self, id: &str, name: &str) -> Result<()> {
        let db = self.lock();
        db.prepare_cached("update channels set name = ?2 where id = ?1").map_err(failed)?.execute(params![id, name]).map_err(failed)?;
        self.patch_channel(id, |channel| channel.name = name.to_owned());
        Ok(())
    }

    /// A chat begins with its first message, however long ago it was made and left empty: it is from then, and takes
    /// `name`, when the message gives it one.
    pub fn begin_chat(&self, id: &str, name: Option<&str>) -> Result<()> {
        let at = now();
        let db = self.lock();
        db.prepare_cached("update channels set created_at = ?2, name = coalesce(?3, name) where id = ?1").map_err(failed)?.execute(params![id, at, name]).map_err(failed)?;
        self.patch_channel(id, |channel| {
            channel.created_at = at;
            if let Some(name) = name {
                channel.name = name.to_owned();
            }
        });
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
        self.patch_channel(id, |channel| {
            channel.folder = folder.map(str::to_owned);
            (channel.branch, channel.base_branch, channel.base_commit, channel.landing) = (None, None, None, None);
        });
        Ok(())
    }

    /// Sets the folders a channel's team may read and change besides the one it works in.
    pub fn set_extra_folders(&self, id: &str, folders: &[String]) -> Result<()> {
        let raw = serde_json::to_string(folders).map_err(|error| error.to_string())?;
        let db = self.lock();
        db.prepare_cached("update channels set extra_folders = ?2 where id = ?1").map_err(failed)?.execute(params![id, raw]).map_err(failed)?;
        self.patch_channel(id, |channel| channel.extra_folders = folders.to_vec());
        Ok(())
    }

    /// Sets the model a DM chats with: its effort or fast mode, on the same model.
    pub fn set_channel_model(&self, id: &str, model: &Seat) -> Result<()> {
        let raw = serde_json::to_string(model).map_err(|error| error.to_string())?;
        let db = self.lock();
        db.prepare_cached("update channels set model = ?2 where id = ?1").map_err(failed)?.execute(params![id, raw]).map_err(failed)?;
        self.patch_channel(id, |channel| channel.model = Some(model.clone()));
        Ok(())
    }

    /// Sets the team setup (lead, workers, reviewer, review) for one channel.
    pub fn set_channel_team(&self, id: &str, team: &TeamSetup) -> Result<()> {
        let raw = serde_json::to_string(team).map_err(|error| error.to_string())?;
        let db = self.lock();
        db.prepare_cached("update channels set team = ?2 where id = ?1").map_err(failed)?.execute(params![id, raw]).map_err(failed)?;
        self.patch_channel(id, |channel| channel.team = Some(team.clone()));
        Ok(())
    }

    /// Sets whether a DM works in a worktree of its own.
    pub fn set_channel_worktree(&self, id: &str, worktree: bool) -> Result<()> {
        let db = self.lock();
        db.prepare_cached("update channels set worktree = ?2 where id = ?1").map_err(failed)?.execute(params![id, worktree]).map_err(failed)?;
        self.patch_channel(id, |channel| channel.worktree = worktree);
        Ok(())
    }

    /// Archives the given chats, or with `archived` false brings them back. Ids that are not DMs are left as they are.
    /// Returns the ids that changed.
    pub fn set_archived(&self, ids: &[String], archived: bool) -> Result<Vec<String>> {
        let db = self.lock();
        let tx = db.unchecked_transaction().map_err(failed)?;
        let mut changed = Vec::new();
        {
            let mut update = tx
                .prepare_cached("update channels set archived = ?2 where id = ?1 and kind = 'dm' and archived != ?2")
                .map_err(failed)?;
            for id in ids {
                if update.execute(params![id, archived]).map_err(failed)? > 0 {
                    changed.push(id.clone());
                }
            }
        }
        tx.commit().map_err(failed)?;
        if !changed.is_empty() {
            self.mutate_snapshot(|slot| {
                if let Some(cached) = slot.as_mut() {
                    let channels = &mut Arc::make_mut(cached).channels;
                    for id in &changed {
                        if let Some(channel) = channels.iter_mut().find(|channel| channel.id == *id) {
                            Arc::make_mut(channel).archived = archived;
                        }
                    }
                }
            });
        }
        Ok(changed)
    }

    /// Removes a channel's database rows and own folders immediately and updates the cached snapshot without stalling
    /// on SQLite vacuum/checkpoint. Call `reclaim_removed_channel` on a background blocking thread afterwards.
    pub fn remove_channel_fast(&self, id: &str) -> Result<bool> {
        let deleted = {
            let db = self.lock();
            let deleted = db.prepare_cached("delete from channels where id = ?1").map_err(failed)?.execute([id]).map_err(failed)?;
            if deleted > 0 {
                self.mutate_snapshot(|slot| {
                    if let Some(cached) = slot.as_mut() {
                        let snap = Arc::make_mut(cached);
                        snap.channels.retain(|channel| channel.id != id);
                        if snap.lead_sessions.contains_key(id) {
                            Arc::make_mut(&mut snap.lead_sessions).remove(id);
                        }
                        if snap.current.as_deref() == Some(id) {
                            snap.current = None;
                        }
                    }
                });
            }
            deleted
        };
        remove_own_folder(&self.images_dir, &self.images_dir.join(id));
        let scratch = self.data_dir.join("scratch");
        remove_own_folder(&scratch, &scratch.join(id));
        Ok(deleted > 0)
    }

    /// Empties a channel's chat: its messages with their images, its tasks, steps and sessions go, and its branch and
    /// landing card with them. The channel stays with its name, folders, team, Notes, automations and unsent draft, and
    /// its messages go on being numbered from where they were, so a window that still knows the old ones takes no new
    /// one for one of them.
    pub fn clear_channel(&self, id: &str) -> Result<()> {
        {
            let db = self.lock();
            let tx = db.unchecked_transaction().map_err(failed)?;
            for table in ["messages", "tasks", "steps", "sessions", "worktree_seats"] {
                tx.execute(&format!("delete from {table} where channel_id = ?1"), [id]).map_err(failed)?;
            }
            tx.execute(
                "update channels set read_seq = last_seq, session_boundary_seq = last_seq, unread_count = 0, replied_at = null, waiting = null,
                   question = null, branch = null, base_branch = null, base_commit = null, landing = null, paused_until = null, paused_by = null,
                   paused_items = null where id = ?1",
                [id],
            )
            .map_err(failed)?;
            tx.commit().map_err(failed)?;
            // Read again from what is kept now.
            self.mutate_snapshot(|slot| *slot = None);
        }
        remove_own_folder(&self.images_dir, &self.images_dir.join(id));
        Ok(())
    }

    /// Background SQLite cleanup after `remove_channel_fast` or `clear_channel`: incrementally reclaims freed pages without locking out readers.
    pub fn reclaim_removed_channel(&self) {
        let db = self.lock();
        Self::reclaim_freelist(&db, Some(256));
        let _ = db.execute_batch("pragma wal_checkpoint(passive);");
    }

    /// Removes a channel with everything kept for it: its messages, steps and sessions, its images and its scratch
    /// folder, and synchronously reclaims freed disk pages.
    pub fn remove_channel(&self, id: &str) -> Result<()> {
        if self.remove_channel_fast(id)? {
            let db = self.lock();
            Self::reclaim_freelist(&db, None);
            {
                let _readers = self.readers.lock_all();
                let _ = db.execute_batch("pragma wal_checkpoint(truncate);");
            }
        }
        Ok(())
    }

    /// Saves or clears a channel's unsent composer draft, updating the cached snapshot in-place without invalidation.
    pub fn set_draft(&self, id: &str, body: &str) -> Result<()> {
        let value: Option<&str> = (!body.trim().is_empty()).then_some(body);
        if let Some(cached) = self.snapshot_read().as_ref() {
            if let Some(ws) = cached.channels.iter().find(|ws| ws.id == id) {
                if ws.draft.as_deref() == value {
                    return Ok(());
                }
            }
        }
        let db = self.lock();
        db.prepare_cached("update channels set draft = ?2 where id = ?1")
            .map_err(failed)?
            .execute(params![id, value])
            .map_err(failed)?;
        self.patch_channel(id, |ws| ws.draft = value.map(str::to_owned));
        Ok(())
    }

    /// Keeps the images pasted into a channel's unsent draft, or clears them with none. Each is kept as a `data:` URL,
    /// so a pasted file that goes away later is still there. The cached snapshot only learns whether there are any.
    pub fn set_draft_images(&self, id: &str, attachments: &[ImageAttachment]) -> Result<()> {
        if attachments.len() > MAX_DRAFT_IMAGES {
            return Err(format!("A draft can keep at most {MAX_DRAFT_IMAGES} images."));
        }
        if attachments.is_empty() {
            if let Some(cached) = self.snapshot_read().as_ref() {
                if cached.channels.iter().any(|ws| ws.id == id && !ws.draft_images) {
                    return Ok(());
                }
            }
        }
        let mut kept: Vec<ImageAttachment> = Vec::with_capacity(attachments.len());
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
        let raw = if kept.is_empty() { None } else { Some(serde_json::to_string(&kept).map_err(|error| error.to_string())?) };
        let has = raw.is_some();
        let db = self.lock();
        db.prepare_cached("update channels set draft_images = ?2 where id = ?1").map_err(failed)?.execute(params![id, raw]).map_err(failed)?;
        self.patch_channel(id, |ws| ws.draft_images = has);
        Ok(())
    }

    /// The images kept with a channel's unsent draft, as `data:` URLs with their media types; none for a channel that
    /// has none or is gone.
    pub fn draft_images(&self, id: &str) -> Result<Vec<ImageAttachment>> {
        let raw: Option<String> = self
            .read_lock()
            .prepare_cached("select draft_images from channels where id = ?1")
            .map_err(failed)?
            .query_row([id], |row| row.get(0))
            .optional()
            .map_err(failed)?
            .flatten();
        Ok(raw.and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default())
    }

    /// Persists the channel's git branch metadata (`branch`, `base_branch`, `base_commit`) once branched.
    pub fn set_channel_git(&self, id: &str, branch: &str, base_branch: &str, base_commit: &str) -> Result<()> {
        let db = self.lock();
        db.prepare_cached("update channels set branch = ?2, base_branch = ?3, base_commit = ?4 where id = ?1")
            .map_err(failed)?
            .execute(params![id, branch, base_branch, base_commit])
            .map_err(failed)?;
        self.patch_channel(id, |ws| {
            ws.branch = Some(branch.to_owned());
            ws.base_branch = Some(base_branch.to_owned());
            ws.base_commit = Some(base_commit.to_owned());
        });
        Ok(())
    }

    /// Persists or clears the channel's end-of-task landing card state.
    pub fn set_channel_landing(&self, id: &str, landing: Option<&Landing>) -> Result<()> {
        let raw = match landing {
            Some(value) => Some(serde_json::to_string(value).map_err(|error| error.to_string())?),
            None => None,
        };
        let db = self.lock();
        db.prepare_cached("update channels set landing = ?2 where id = ?1")
            .map_err(failed)?
            .execute(params![id, raw])
            .map_err(failed)?;
        self.patch_channel(id, |ws| ws.landing = landing.cloned());
        Ok(())
    }

    /// Updates the message `seq` boundary marking the start of the active conversation session.
    pub fn set_session_boundary(&self, id: &str, seq: i64) -> Result<()> {
        let db = self.lock();
        db.prepare_cached("update channels set session_boundary_seq = ?2 where id = ?1")
            .map_err(failed)?
            .execute(params![id, seq])
            .map_err(failed)?;
        self.patch_channel(id, |ws| ws.session_boundary_seq = seq);
        Ok(())
    }

    /// Replaces what the channel's lead keeps in mind between sessions.
    pub fn set_notes(&self, id: &str, notes: &str) -> Result<()> {
        let db = self.lock();
        db.prepare_cached("update channels set notes = ?2 where id = ?1").map_err(failed)?.execute(params![id, notes]).map_err(failed)?;
        self.patch_channel(id, |channel| channel.notes = notes.to_owned());
        Ok(())
    }

    /// Pauses a channel's lead until `until` at the limits of `by`, with what it reads when it goes on; `None` lets
    /// it go on.
    pub fn set_channel_paused(&self, id: &str, until: Option<i64>, by: &[ProviderId], items: &[(String, bool)]) -> Result<()> {
        let by_raw = serde_json::to_string(by).map_err(|error| error.to_string())?;
        let items_raw = serde_json::to_string(items).map_err(|error| error.to_string())?;
        let (by_raw, items_raw) = if until.is_some() { (Some(by_raw), Some(items_raw)) } else { (None, None) };
        let db = self.lock();
        db.prepare_cached("update channels set paused_until = ?2, paused_by = ?3, paused_items = ?4 where id = ?1")
            .map_err(failed)?
            .execute(params![id, until, by_raw, items_raw])
            .map_err(failed)?;
        let (by, items) = if until.is_some() { (by.to_vec(), items.to_vec()) } else { (Vec::new(), Vec::new()) };
        self.patch_channel(id, |channel| (channel.paused_until, channel.paused_by, channel.paused_items) = (until, by, items));
        Ok(())
    }

    /// Keeps a new task of a channel, numbered after its last one.
    #[allow(clippy::too_many_arguments)]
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
        let author_json = serde_json::to_string(author).map_err(|error| error.to_string())?;
        let skills_json = (!skills.is_empty()).then(|| serde_json::to_string(skills).unwrap_or_default());
        let at = now();
        let db = self.lock();
        let tx = db.unchecked_transaction().map_err(failed)?;
        let number: i64 = tx
            .query_row("select coalesce(max(cast(id as integer)), 0) + 1 from tasks where channel_id = ?1", [channel_id], |row| row.get(0))
            .map_err(failed)?;
        let id = number.to_string();
        tx.prepare_cached(
            "insert into tasks (channel_id, id, handle, title, status, writes, request, author, root_seq, skills, created_at, updated_at)
             values (?1, ?2, ?3, ?4, 'working', ?5, ?6, ?7, ?8, ?10, ?9, ?9)",
        )
        .map_err(failed)?
        .execute(params![channel_id, id, handle, title, writes, request, author_json, root_seq, at, skills_json])
        .map_err(failed)?;
        tx.commit().map_err(failed)?;
        Ok(StoredTask {
            task: Task {
                id,
                channel_id: channel_id.to_owned(),
                handle: handle.to_owned(),
                title: title.to_owned(),
                status: TaskStatus::Working,
                writes,
                request: request.to_owned(),
                author: author.clone(),
                replies: 0,
                root_seq,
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
            skills: skills.to_vec(),
        })
    }

    const TASKS_BY_CHANNEL: &'static str = "select id, handle, title, status, writes, request, author, replies, root_seq, created_at, updated_at,
           session, worktree, base, reviews, channel_id, land_from, land_to, landing, resumes_at, seat, skills from tasks
           where channel_id = ?1 order by created_at, cast(id as integer)";
    const TASK_ONE: &'static str = "select id, handle, title, status, writes, request, author, replies, root_seq, created_at, updated_at,
           session, worktree, base, reviews, channel_id, land_from, land_to, landing, resumes_at, seat, skills from tasks
           where channel_id = ?1 and id = ?2";
    const BOARD_TASKS_OPEN: &'static str = "select id, handle, title, status, writes, request, author, replies, root_seq, created_at, updated_at,
           session, worktree, base, reviews, channel_id, land_from, land_to, landing, resumes_at, seat, skills from tasks
           where status in ('working', 'waiting', 'paused') order by updated_at desc limit ?1";
    const BOARD_TASKS_DONE: &'static str = "select id, handle, title, status, writes, request, author, replies, root_seq, created_at, updated_at,
           session, worktree, base, reviews, channel_id, land_from, land_to, landing, resumes_at, seat, skills from tasks
           where status in ('done', 'failed', 'stopped') and updated_at >= ?2 order by updated_at desc limit ?1";
    const TASKS_PAUSED: &'static str = "select id, handle, title, status, writes, request, author, replies, root_seq, created_at, updated_at,
           session, worktree, base, reviews, channel_id, land_from, land_to, landing, resumes_at, seat, skills from tasks
           where status = 'paused'";

    fn task_row_cached(row: &Row, author_cache: &mut Vec<(String, Author)>) -> rusqlite::Result<StoredTask> {
        let status = col_str(row, 3)?;
        let author_raw = col_str(row, 6)?;
        let author = match parse_author_cached(Some(author_raw), author_cache) {
            Some(found) => found,
            None => serde_json::from_str(author_raw)
                .map_err(|error| rusqlite::Error::FromSqlConversionFailure(6, rusqlite::types::Type::Text, Box::new(error)))?,
        };
        let landing = col_opt_str(row, 18)?;
        let seat = col_opt_str(row, 20)?;
        let skills = col_opt_str(row, 21)?;
        Ok(StoredTask {
            task: Task {
                id: row.get(0)?,
                channel_id: row.get(15)?,
                handle: row.get(1)?,
                title: row.get(2)?,
                status: task_status_from_str(status),
                writes: row.get(4)?,
                request: row.get(5)?,
                author,
                replies: row.get(7)?,
                root_seq: row.get(8)?,
                landing: landing.and_then(|raw| serde_json::from_str(raw).ok()),
                resumes_at: row.get(19)?,
                created_at: row.get(9)?,
                updated_at: row.get(10)?,
            },
            session: row.get(11)?,
            worktree: row.get(12)?,
            base: row.get(13)?,
            reviews: row.get(14)?,
            land_from: row.get(16)?,
            land_to: row.get(17)?,
            seat: seat.and_then(|raw| serde_json::from_str(raw).ok()),
            skills: skills.and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default(),
        })
    }

    fn tasks_in(db: &Connection, channel_id: &str) -> Result<Vec<StoredTask>> {
        let mut query = db.prepare_cached(Self::TASKS_BY_CHANNEL).map_err(failed)?;
        let mut author_cache: Vec<(String, Author)> = Vec::with_capacity(8);
        let mut rows = query.query([channel_id]).map_err(failed)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(failed)? {
            out.push(Self::task_row_cached(row, &mut author_cache).map_err(failed)?);
        }
        Ok(out)
    }

    /// Every task of a channel, oldest first.
    pub fn tasks(&self, channel_id: &str) -> Result<Vec<StoredTask>> {
        Self::tasks_in(&self.read_lock(), channel_id)
    }

    pub fn task(&self, channel_id: &str, id: &str) -> Result<Option<StoredTask>> {
        let db = self.read_lock();
        let mut query = db.prepare_cached(Self::TASK_ONE).map_err(failed)?;
        let mut cache = Vec::new();
        query.query_row(params![channel_id, id], |row| Self::task_row_cached(row, &mut cache)).optional().map_err(failed)
    }

    pub fn set_task_status(&self, channel_id: &str, id: &str, status: TaskStatus) -> Result<()> {
        self.lock()
            .prepare_cached("update tasks set status = ?3, resumes_at = null, updated_at = ?4 where channel_id = ?1 and id = ?2")
            .map_err(failed)?
            .execute(params![channel_id, id, task_status_str(status), now()])
            .map_err(failed)?;
        Ok(())
    }

    /// Pauses a task until `resumes_at`, in milliseconds since 1970.
    pub fn pause_task(&self, channel_id: &str, id: &str, resumes_at: i64) -> Result<()> {
        self.lock()
            .prepare_cached("update tasks set status = 'paused', resumes_at = ?3, updated_at = ?4 where channel_id = ?1 and id = ?2")
            .map_err(failed)?
            .execute(params![channel_id, id, resumes_at, now()])
            .map_err(failed)?;
        Ok(())
    }

    /// What the Board shows, in every channel, newest change first: every task that is not over, and those over since
    /// `since`, in milliseconds since 1970. At most `most` of each.
    pub fn board_tasks(&self, since: i64, most: usize) -> Result<Vec<StoredTask>> {
        let db = self.read_lock();
        let mut out = Vec::with_capacity(most.min(64));
        let mut author_cache: Vec<(String, Author)> = Vec::with_capacity(8);
        {
            let mut query = db.prepare_cached(Self::BOARD_TASKS_OPEN).map_err(failed)?;
            let mut rows = query.query([most as i64]).map_err(failed)?;
            while let Some(row) = rows.next().map_err(failed)? {
                out.push(Self::task_row_cached(row, &mut author_cache).map_err(failed)?);
            }
        }
        {
            let mut query = db.prepare_cached(Self::BOARD_TASKS_DONE).map_err(failed)?;
            let mut rows = query.query(params![most as i64, since]).map_err(failed)?;
            while let Some(row) = rows.next().map_err(failed)? {
                out.push(Self::task_row_cached(row, &mut author_cache).map_err(failed)?);
            }
        }
        Ok(out)
    }

    /// Every paused task, in every channel: what goes on at its time, also after a restart.
    pub fn paused_tasks(&self) -> Result<Vec<StoredTask>> {
        let db = self.read_lock();
        let mut query = db.prepare_cached(Self::TASKS_PAUSED).map_err(failed)?;
        let mut author_cache: Vec<(String, Author)> = Vec::with_capacity(8);
        let mut rows = query.query([]).map_err(failed)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(failed)? {
            out.push(Self::task_row_cached(row, &mut author_cache).map_err(failed)?);
        }
        Ok(out)
    }

    /// Moves a task's worker onto `seat`, as `author`; `None` puts it back on its handle's seat.
    pub fn set_task_seat(&self, channel_id: &str, id: &str, seat: Option<&Seat>, author: &Author) -> Result<()> {
        let seat = seat.map(serde_json::to_string).transpose().map_err(|error| error.to_string())?;
        let author = serde_json::to_string(author).map_err(|error| error.to_string())?;
        self.lock()
            .prepare_cached("update tasks set seat = ?3, author = ?4, updated_at = ?5 where channel_id = ?1 and id = ?2")
            .map_err(failed)?
            .execute(params![channel_id, id, seat, author, now()])
            .map_err(failed)?;
        Ok(())
    }

    /// Keeps the CLI session a task's worker continues.
    pub fn set_task_session(&self, channel_id: &str, id: &str, session: Option<&str>) -> Result<()> {
        self.lock()
            .prepare_cached("update tasks set session = ?3 where channel_id = ?1 and id = ?2")
            .map_err(failed)?
            .execute(params![channel_id, id, session])
            .map_err(failed)?;
        Ok(())
    }

    /// Keeps the worktree a writing task works in, and the commit its diff is taken against.
    pub fn set_task_worktree(&self, channel_id: &str, id: &str, worktree: Option<&str>, base: Option<&str>) -> Result<()> {
        self.lock()
            .prepare_cached("update tasks set worktree = ?3, base = ?4 where channel_id = ?1 and id = ?2")
            .map_err(failed)?
            .execute(params![channel_id, id, worktree, base])
            .map_err(failed)?;
        Ok(())
    }

    pub fn set_task_reviews(&self, channel_id: &str, id: &str, reviews: u32) -> Result<()> {
        self.lock()
            .prepare_cached("update tasks set reviews = ?3 where channel_id = ?1 and id = ?2")
            .map_err(failed)?
            .execute(params![channel_id, id, reviews])
            .map_err(failed)?;
        Ok(())
    }

    /// Keeps where a writing task's work stands in the channel's worktree: `from` only the first time it is given.
    pub fn set_task_land_range(&self, channel_id: &str, id: &str, from: &str, to: &str) -> Result<()> {
        self.lock()
            .prepare_cached("update tasks set land_from = coalesce(land_from, ?3), land_to = ?4 where channel_id = ?1 and id = ?2")
            .map_err(failed)?
            .execute(params![channel_id, id, from, to])
            .map_err(failed)?;
        Ok(())
    }

    /// Keeps where a task's changes went.
    pub fn set_task_landing(&self, channel_id: &str, id: &str, landing: Option<&TaskLanding>) -> Result<()> {
        let raw = landing.map(serde_json::to_string).transpose().map_err(|error| error.to_string())?;
        self.lock()
            .prepare_cached("update tasks set landing = ?3, updated_at = ?4 where channel_id = ?1 and id = ?2")
            .map_err(failed)?
            .execute(params![channel_id, id, raw, now()])
            .map_err(failed)?;
        Ok(())
    }

    /// Points a task at the message of the main conversation its thread hangs from.
    pub fn set_task_root(&self, channel_id: &str, id: &str, root_seq: i64) -> Result<()> {
        self.lock()
            .prepare_cached("update tasks set root_seq = ?3 where channel_id = ?1 and id = ?2")
            .map_err(failed)?
            .execute(params![channel_id, id, root_seq])
            .map_err(failed)?;
        Ok(())
    }

    pub fn seat_state(&self, channel_id: &str, handle: &str) -> Result<Option<(SeatState, Option<String>)>> {
        self.read_lock()
            .prepare_cached("select state, last_commit from worktree_seats where channel_id = ?1 and handle = ?2")
            .map_err(failed)?
            .query_row(params![channel_id, handle], |row| {
                let state = col_str(row, 0)?;
                let last_commit: Option<String> = row.get(1)?;
                Ok((SeatState::parse(state), last_commit))
            })
            .optional()
            .map_err(failed)
    }

    pub fn set_seat_state(&self, channel_id: &str, handle: &str, state: SeatState, last_commit: Option<&str>) -> Result<()> {
        let db = self.lock();
        db.prepare_cached(
            "insert into worktree_seats (channel_id, handle, state, last_commit) values (?1, ?2, ?3, ?4)
             on conflict (channel_id, handle) do update set state = excluded.state, last_commit = excluded.last_commit",
        )
        .map_err(failed)?
        .execute(params![channel_id, handle, state.as_str(), last_commit])
        .map_err(failed)?;
        Ok(())
    }

    pub fn clear_worktree_seats(&self, channel_id: &str) -> Result<()> {
        let db = self.lock();
        db.prepare_cached("delete from worktree_seats where channel_id = ?1").map_err(failed)?.execute([channel_id]).map_err(failed)?;
        Ok(())
    }

    pub fn mark_read(&self, id: &str) -> Result<()> {
        let db = self.lock();
        db.prepare_cached("update channels set read_seq = last_seq, unread_count = 0 where id = ?1")
            .map_err(failed)?
            .execute([id])
            .map_err(failed)?;
        self.patch_channel(id, |ws| ws.unread = 0);
        Ok(())
    }

    pub fn post(&self, draft: Draft) -> Result<Message> {
        let at = now();
        // A quiet line in the main chat, as a skill saved, is not a reply: the person has nothing new to read or answer.
        // Nor is an automation's run, which asks the lead as the person would.
        let reply = draft.main && !matches!(draft.kind, MessageKind::Skill | MessageKind::Automation | MessageKind::Scheduled);
        let next_waiting = if reply && draft.from != "user" {
            team::waiting(draft.kind, draft.body)
        } else {
            None
        };
        let next_question = (next_waiting == Some(Waiting::Question)).then(|| team::question_line(draft.body));
        let recipients_json = serde_json::to_string(&draft.to).unwrap_or_default();
        let author_json = draft.author.as_ref().and_then(|author| serde_json::to_string(author).ok());
        let images_json = (!draft.images.is_empty()).then(|| serde_json::to_string(&draft.images).ok()).flatten();
        let id = random_id(8);

        let db = self.lock();
        let tx = db.unchecked_transaction().map_err(failed)?;
        let (seq, updated_unread): (i64, u32) = if draft.main && draft.from == "user" {
            tx.prepare_cached(
                "update channels
                 set last_seq = last_seq + 1, draft = null, draft_images = null, waiting = null, question = null
                 where id = ?1
                 returning last_seq, unread_count",
            )
            .map_err(failed)?
            .query_row([draft.channel_id], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()
            .map_err(failed)?
            .ok_or_else(|| "That channel no longer exists.".to_owned())?
        } else if reply {
            tx.prepare_cached(
                "update channels
                 set last_seq = last_seq + 1,
                     unread_count = case when last_seq + 1 > read_seq then unread_count + 1 else unread_count end,
                     replied_at = ?2,
                     waiting = ?3,
                     question = ?4
                 where id = ?1
                 returning last_seq, unread_count",
            )
            .map_err(failed)?
            .query_row(params![draft.channel_id, at, next_waiting.map(waiting_str), next_question.as_deref()], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()
            .map_err(failed)?
            .ok_or_else(|| "That channel no longer exists.".to_owned())?
        } else {
            tx.prepare_cached(
                "update channels
                 set last_seq = last_seq + 1,
                     draft = case when ?2 = 'user' then null else draft end,
                     draft_images = case when ?2 = 'user' then null else draft_images end,
                     waiting = case when ?2 = 'user' then null else waiting end,
                     question = case when ?2 = 'user' then null else question end
                 where id = ?1
                 returning last_seq, unread_count",
            )
            .map_err(failed)?
            .query_row(params![draft.channel_id, draft.from], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()
            .map_err(failed)?
            .ok_or_else(|| "That channel no longer exists.".to_owned())?
        };

        tx.prepare_cached(
            "insert into messages (id, channel_id, run_id, seq, sender, recipients, kind, main, body, verdict, author, at, images, thread)
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        )
        .map_err(failed)?
        .execute(params![
            id,
            draft.channel_id,
            draft.run_id,
            seq,
            draft.from,
            recipients_json,
            message_kind_str(draft.kind),
            draft.main,
            draft.body,
            draft.verdict.map(verdict_str),
            author_json,
            at,
            images_json,
            draft.thread,
        ])
        .map_err(failed)?;
        if let Some(thread) = draft.thread {
            // The lead's initial task prompt and a line saying the work moved to another CLI are not replies.
            let reply = i64::from(!matches!(draft.kind, MessageKind::Moved | MessageKind::Task));
            tx.prepare_cached("update tasks set replies = replies + ?4, updated_at = ?3 where channel_id = ?1 and id = ?2")
                .map_err(failed)?
                .execute(params![draft.channel_id, thread, at, reply])
                .map_err(failed)?;
        }
        tx.commit().map_err(failed)?;

        let message = Message {
            id,
            channel_id: draft.channel_id.to_owned(),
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
            thread: draft.thread.map(str::to_owned),
            at,
        };

        // Patch the cached snapshot in-place instead of invalidating the entire snapshot on every message post.
        if reply || message.from == "user" {
            self.patch_channel(&message.channel_id, |ws| {
                if message.from == "user" {
                    ws.draft = None;
                    ws.draft_images = false;
                    ws.waiting = None;
                    ws.question = None;
                } else if reply {
                    ws.unread = updated_unread;
                    ws.replied_at = Some(at);
                    ws.waiting = next_waiting;
                    ws.question = next_question;
                }
            });
        }
        Ok(message)
    }

    /// Removes one message from a channel (used when cancelling or editing a queued user message before a run reads it)
    /// and returns its original body if it existed.
    pub fn delete_message(&self, channel_id: &str, message_id: &str) -> Result<Option<String>> {
        let db = self.lock();
        let body: Option<String> = db
            .prepare_cached("select body from messages where channel_id = ?1 and id = ?2")
            .map_err(failed)?
            .query_row(params![channel_id, message_id], |row| row.get(0))
            .optional()
            .map_err(failed)?;
        if body.is_some() {
            db.prepare_cached("delete from messages where channel_id = ?1 and id = ?2")
                .map_err(failed)?
                .execute(params![channel_id, message_id])
                .map_err(failed)?;
        }
        Ok(body)
    }

    /// The `seq` of a channel's newest message: 0 before its first. O(1) primary-key lookup on `channels`.
    pub fn newest(&self, channel_id: &str) -> Result<i64> {
        Ok(self
            .read_lock()
            .prepare_cached("select last_seq from channels where id = ?1")
            .map_err(failed)?
            .query_row([channel_id], |row| row.get(0))
            .optional()
            .map_err(failed)?
            .unwrap_or(0))
    }

    /// The words of the first message `sender` wrote in a channel, None before one.
    pub fn first_body(&self, channel_id: &str, sender: &str) -> Result<Option<String>> {
        self.read_lock()
            .prepare_cached("select body from messages where channel_id = ?1 and main = 1 and sender = ?2 order by seq limit 1")
            .map_err(failed)?
            .query_row(params![channel_id, sender], |row| row.get(0))
            .optional()
            .map_err(failed)
    }

    /// Commits a drained batch of queued `PendingStep`s in a single SQLite transaction and delivers each caller's
    /// persisted `Step` (with exact rowid) via its condvar slot.
    fn commit_pending_steps(&self, batch: Vec<PendingStep>) {
        let mut results: Vec<Result<Step>> = Vec::with_capacity(batch.len());
        let slots: Vec<Arc<(Mutex<Option<Result<Step>>>, Condvar)>> = batch.iter().map(|p| Arc::clone(&p.slot)).collect();
        {
            let db = self.lock();
            match db.unchecked_transaction().map_err(failed) {
                Err(err) => {
                    for _ in 0..batch.len() {
                        results.push(Err(err.clone()));
                    }
                }
                Ok(tx) => {
                    let mut failed_err: Option<String> = None;
                    let mut produced = Vec::with_capacity(batch.len());
                    {
                        match tx.prepare_cached(INSERT_STEP).map_err(failed) {
                            Err(err) => failed_err = Some(err),
                            Ok(mut stmt) => {
                                for item in batch {
                                    match stmt
                                        .execute(params![
                                            item.channel_id,
                                            item.run_id,
                                            item.handle,
                                            item.after,
                                            step_kind_str(item.did.kind),
                                            item.did.body,
                                            item.did.detail,
                                            item.at,
                                            item.did.call,
                                            item.did.within,
                                            item.did.act.map(step_act_str),
                                            images_json(&item.images)
                                        ])
                                        .map_err(failed)
                                    {
                                        Ok(_) => produced.push(step_of(
                                            tx.last_insert_rowid(),
                                            &item.channel_id,
                                            &item.run_id,
                                            &item.handle,
                                            item.after,
                                            item.at,
                                            item.did,
                                            item.images,
                                        )),
                                        Err(err) => {
                                            failed_err = Some(err);
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if let Some(err) = failed_err {
                        let _ = tx.rollback();
                        for _ in 0..slots.len() {
                            results.push(Err(err.clone()));
                        }
                    } else if let Err(err) = tx.commit().map_err(failed) {
                        for _ in 0..slots.len() {
                            results.push(Err(err.clone()));
                        }
                    } else {
                        for step in produced {
                            results.push(Ok(step));
                        }
                    }
                }
            };
        }
        for (slot, res) in slots.into_iter().zip(results.into_iter()) {
            let (lock, cvar) = &*slot;
            *lock.lock().unwrap_or_else(|p| p.into_inner()) = Some(res);
            cvar.notify_one();
        }
    }

    /// Keeps one thing an agent did in a turn that began after the message with the `seq` `after`.
    /// Uses synchronous group-commit batching when multiple workers write concurrently, with zero overhead when uncontended.
    pub fn add_step(&self, channel_id: &str, run_id: &str, handle: &str, after: i64, mut did: Did) -> Result<Step> {
        let images = self.keep_pictures(channel_id, std::mem::take(&mut did.seen));
        let at = now();
        let (lock, _) = &self.step_batcher;
        let role = {
            let mut batcher = lock.lock().unwrap_or_else(|p| p.into_inner());
            if !batcher.committing && batcher.queue.is_empty() {
                batcher.committing = true;
                Ok((did, images))
            } else {
                let slot = Arc::new((Mutex::new(None), Condvar::new()));
                batcher.queue.push_back(PendingStep {
                    channel_id: channel_id.to_owned(),
                    run_id: run_id.to_owned(),
                    handle: handle.to_owned(),
                    after,
                    at,
                    did,
                    images,
                    slot: Arc::clone(&slot),
                });
                Err(slot)
            }
        };

        let (did, images) = match role {
            Ok(own) => own,
            Err(slot) => {
                let (res_lock, cvar) = &*slot;
                let mut guard = res_lock.lock().unwrap_or_else(|p| p.into_inner());
                loop {
                    if let Some(res) = guard.take() {
                        return res;
                    }
                    guard = cvar.wait(guard).unwrap_or_else(|p| p.into_inner());
                }
            }
        };

        // Leader path: commit our own step directly, then drain any followers that arrived while committing.
        let own_result = {
            let db = self.lock();
            db.prepare_cached(INSERT_STEP)
                .map_err(failed)
                .and_then(|mut stmt| {
                    stmt.execute(params![
                        channel_id,
                        run_id,
                        handle,
                        after,
                        step_kind_str(did.kind),
                        did.body,
                        did.detail,
                        at,
                        did.call,
                        did.within,
                        did.act.map(step_act_str),
                        images_json(&images)
                    ])
                    .map_err(failed)
                })
                .map(|_| step_of(db.last_insert_rowid(), channel_id, run_id, handle, after, at, did, images))
        };

        loop {
            let batch: Vec<PendingStep> = {
                let mut batcher = lock.lock().unwrap_or_else(|p| p.into_inner());
                if batcher.queue.is_empty() {
                    batcher.committing = false;
                    break;
                }
                batcher.queue.drain(..).collect()
            };
            self.commit_pending_steps(batch);
        }

        own_result
    }

    /// Keeps a batch of steps from one agent turn in a single SQLite transaction and lock acquisition.
    pub fn add_steps_batch(&self, channel_id: &str, run_id: &str, handle: &str, after: i64, items: Vec<Did>) -> Result<Vec<Step>> {
        if items.is_empty() {
            return Ok(Vec::new());
        }
        if items.len() == 1 {
            let did = items.into_iter().next().unwrap();
            return Ok(vec![self.add_step(channel_id, run_id, handle, after, did)?]);
        }
        let items: Vec<(Did, Vec<MessageImage>)> = items
            .into_iter()
            .map(|mut did| {
                let images = self.keep_pictures(channel_id, std::mem::take(&mut did.seen));
                (did, images)
            })
            .collect();
        let db = self.lock();
        let at = now();
        let tx = db.unchecked_transaction().map_err(failed)?;
        let mut out = Vec::with_capacity(items.len());
        {
            let mut stmt = tx.prepare_cached(INSERT_STEP).map_err(failed)?;
            for (did, images) in items {
                stmt.execute(params![
                    channel_id,
                    run_id,
                    handle,
                    after,
                    step_kind_str(did.kind),
                    did.body,
                    did.detail,
                    at,
                    did.call,
                    did.within,
                    did.act.map(step_act_str),
                    images_json(&images)
                ])
                .map_err(failed)?;
                out.push(step_of(tx.last_insert_rowid(), channel_id, run_id, handle, after, at, did, images));
            }
        }
        tx.commit().map_err(failed)?;
        Ok(out)
    }

    /// Bounds long-term step-log growth for a channel: when stored steps exceed `max_steps + 500`, deletes the
    /// oldest steps beyond `max_steps` (never deleting steps from `keep_run_id`) and reclaims freed pages.
    pub fn prune_steps(&self, channel_id: &str, keep_run_id: Option<&str>, max_steps: usize) -> Result<usize> {
        let max_steps = max_steps as i64;
        let count: i64 = self
            .read_lock()
            .prepare_cached("select count(*) from steps where channel_id = ?1")
            .map_err(failed)?
            .query_row([channel_id], |row| row.get(0))
            .map_err(failed)?;
        if count <= max_steps + 500 {
            return Ok(0);
        }
        let db = self.lock();
        let cutoff: Option<i64> = db
            .prepare_cached("select id from steps where channel_id = ?1 order by id desc limit 1 offset ?2")
            .map_err(failed)?
            .query_row(params![channel_id, max_steps], |row| row.get(0))
            .optional()
            .map_err(failed)?;
        let Some(cutoff_id) = cutoff else { return Ok(0) };
        // Each deleted step's pictures, so their copies go with it.
        let pictures: Vec<Option<String>> = match keep_run_id {
            Some(keep) => db
                .prepare_cached("delete from steps where channel_id = ?1 and id <= ?2 and run_id <> ?3 returning images")
                .map_err(failed)?
                .query_map(params![channel_id, cutoff_id, keep], |row| row.get(0))
                .map_err(failed)?
                .collect::<rusqlite::Result<_>>()
                .map_err(failed)?,
            None => db
                .prepare_cached("delete from steps where channel_id = ?1 and id <= ?2 returning images")
                .map_err(failed)?
                .query_map(params![channel_id, cutoff_id], |row| row.get(0))
                .map_err(failed)?
                .collect::<rusqlite::Result<_>>()
                .map_err(failed)?,
        };
        let deleted = pictures.len();
        for raw in pictures.into_iter().flatten() {
            for image in serde_json::from_str::<Vec<MessageImage>>(&raw).unwrap_or_default() {
                let _ = std::fs::remove_file(&image.path);
            }
        }
        if deleted > 0 {
            Self::reclaim_freelist(&db, Some(256));
            crate::log_debug!("store", "pruned {deleted} old step(s) from channel {channel_id}");
        }
        Ok(deleted)
    }

    /// Everything one agent did in a run, oldest first.
    pub fn steps(&self, channel_id: &str, run_id: &str, handle: &str) -> Result<Vec<Step>> {
        self.steps_page(channel_id, run_id, handle, None, None)
    }

    /// Paginated step history for one agent in a run, always returned oldest-first. When `limit` is set, fetches the
    /// newest `limit` steps (or those strictly before `before_id`) via a reverse index seek on `steps_by_agent`.
    pub fn steps_page(&self, channel_id: &str, run_id: &str, handle: &str, limit: Option<usize>, before_id: Option<i64>) -> Result<Vec<Step>> {
        let db = self.read_lock();
        let Some(limit) = limit else {
            let mut query = db
                .prepare_cached("select id, run_id, handle, after_seq, kind, body, detail, at, call_id, within_call, act, images from steps where channel_id = ?1 and run_id = ?2 and handle = ?3 order by id")
                .map_err(failed)?;
            let rows = query.query_map(params![channel_id, run_id, handle], |row| map_step_row(channel_id, row)).map_err(failed)?;
            return rows.collect::<rusqlite::Result<_>>().map_err(failed);
        };
        let capped = limit.clamp(1, 500) as i64;
        let mut out: Vec<Step> = if let Some(before) = before_id {
            let mut query = db
                .prepare_cached(
                    "select id, run_id, handle, after_seq, kind, body, detail, at, call_id, within_call, act, images from steps
                     where channel_id = ?1 and run_id = ?2 and handle = ?3 and id < ?4
                     order by id desc limit ?5",
                )
                .map_err(failed)?;
            let rows = query.query_map(params![channel_id, run_id, handle, before, capped], |row| map_step_row(channel_id, row)).map_err(failed)?;
            rows.collect::<rusqlite::Result<_>>().map_err(failed)?
        } else {
            let mut query = db
                .prepare_cached(
                    "select id, run_id, handle, after_seq, kind, body, detail, at, call_id, within_call, act, images from steps
                     where channel_id = ?1 and run_id = ?2 and handle = ?3
                     order by id desc limit ?4",
                )
                .map_err(failed)?;
            let rows = query.query_map(params![channel_id, run_id, handle, capped], |row| map_step_row(channel_id, row)).map_err(failed)?;
            rows.collect::<rusqlite::Result<_>>().map_err(failed)?
        };
        out.reverse();
        Ok(out)
    }

    fn last_steps_in(db: &Connection, channel_id: &str) -> Result<Vec<Step>> {
        let mut query = db
            .prepare_cached(
                "select id, run_id, handle, after_seq, kind, body, detail, at, call_id, within_call, act, images from steps
                 where id in (select max(id) from steps where channel_id = ?1 and kind = 'tool' group by handle)
                 order by id",
            )
            .map_err(failed)?;
        let rows = query.query_map([channel_id], |row| map_step_row(channel_id, row)).map_err(failed)?;
        rows.collect::<rusqlite::Result<_>>().map_err(failed)
    }

    /// The last tool each agent of a channel used, in any run.
    pub fn last_steps(&self, channel_id: &str) -> Result<Vec<Step>> {
        Self::last_steps_in(&self.read_lock(), channel_id)
    }

    fn map_message_row(channel_id: &str, row: &Row, author_cache: &mut Vec<(String, Author)>) -> rusqlite::Result<Message> {
        let recipients = col_str(row, 4)?;
        let kind = col_str(row, 5)?;
        let verdict = col_opt_str(row, 8)?;
        let author = col_opt_str(row, 9)?;
        let images = col_opt_str(row, 11)?;
        Ok(Message {
            id: row.get(0)?,
            channel_id: channel_id.to_owned(),
            run_id: row.get(1)?,
            seq: row.get(2)?,
            from: row.get(3)?,
            to: parse_recipients(recipients),
            kind: message_kind_from_str(kind),
            main: row.get(6)?,
            body: row.get(7)?,
            images: images.and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default(),
            verdict: verdict.and_then(verdict_from_str),
            author: parse_author_cached(author, author_cache),
            thread: row.get(12)?,
            at: row.get(10)?,
        })
    }

    fn messages_in(db: &Connection, channel_id: &str) -> Result<Vec<Message>> {
        let mut query = db
            .prepare_cached("select id, run_id, seq, sender, recipients, kind, main, body, verdict, author, at, images, thread from messages where channel_id = ?1 order by seq")
            .map_err(failed)?;
        let mut author_cache: Vec<(String, Author)> = Vec::with_capacity(8);
        let mut rows = query.query([channel_id]).map_err(failed)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(failed)? {
            out.push(Self::map_message_row(channel_id, row, &mut author_cache).map_err(failed)?);
        }
        Ok(out)
    }

    fn messages_after_in(db: &Connection, channel_id: &str, after_seq: i64) -> Result<Vec<Message>> {
        let mut query = db
            .prepare_cached(
                "select id, run_id, seq, sender, recipients, kind, main, body, verdict, author, at, images, thread
                 from messages where channel_id = ?1 and seq > ?2 order by seq",
            )
            .map_err(failed)?;
        let mut author_cache: Vec<(String, Author)> = Vec::with_capacity(8);
        let mut rows = query.query(params![channel_id, after_seq]).map_err(failed)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(failed)? {
            out.push(Self::map_message_row(channel_id, row, &mut author_cache).map_err(failed)?);
        }
        Ok(out)
    }

    /// Loads the newest `limit` messages of a channel (oldest first) via `(channel_id, seq)` descending scan,
    /// returning `(messages, has_more)` without an extra `COUNT(*)` query.
    fn messages_tail_in(db: &Connection, channel_id: &str, limit: usize) -> Result<(Vec<Message>, bool)> {
        let fetch = (limit.saturating_add(1)) as i64;
        let mut query = db
            .prepare_cached(
                "select id, run_id, seq, sender, recipients, kind, main, body, verdict, author, at, images, thread
                 from messages where channel_id = ?1 order by seq desc limit ?2",
            )
            .map_err(failed)?;
        let mut author_cache: Vec<(String, Author)> = Vec::with_capacity(8);
        let mut rows = query.query(params![channel_id, fetch]).map_err(failed)?;
        let mut out = Vec::with_capacity(limit.min(512));
        while let Some(row) = rows.next().map_err(failed)? {
            out.push(Self::map_message_row(channel_id, row, &mut author_cache).map_err(failed)?);
        }
        let has_more = out.len() > limit;
        if has_more {
            out.truncate(limit);
        }
        out.reverse();
        Ok((out, has_more))
    }

    /// Loads up to `limit` messages strictly before `before_seq` (oldest first), returning `(messages, has_more)`.
    pub fn messages_before(&self, channel_id: &str, before_seq: i64, limit: usize) -> Result<(Vec<Message>, bool)> {
        let limit = limit.clamp(1, 2000);
        let fetch = (limit.saturating_add(1)) as i64;
        let db = self.read_lock();
        let mut query = db
            .prepare_cached(
                "select id, run_id, seq, sender, recipients, kind, main, body, verdict, author, at, images, thread
                 from messages where channel_id = ?1 and seq < ?2 order by seq desc limit ?3",
            )
            .map_err(failed)?;
        let mut author_cache: Vec<(String, Author)> = Vec::with_capacity(8);
        let mut rows = query.query(params![channel_id, before_seq, fetch]).map_err(failed)?;
        let mut out = Vec::with_capacity(limit.min(512));
        while let Some(row) = rows.next().map_err(failed)? {
            out.push(Self::map_message_row(channel_id, row, &mut author_cache).map_err(failed)?);
        }
        let has_more = out.len() > limit;
        if has_more {
            out.truncate(limit);
        }
        out.reverse();
        Ok((out, has_more))
    }

    /// Every message in a specific task thread, oldest first, using the partial `messages_by_thread` index.
    pub fn thread_messages(&self, channel_id: &str, thread: &str) -> Result<Vec<Message>> {
        let db = self.read_lock();
        let mut query = db
            .prepare_cached(
                "select id, run_id, seq, sender, recipients, kind, main, body, verdict, author, at, images, thread
                 from messages where channel_id = ?1 and thread = ?2 order by seq",
            )
            .map_err(failed)?;
        let mut author_cache: Vec<(String, Author)> = Vec::with_capacity(8);
        let mut rows = query.query(params![channel_id, thread]).map_err(failed)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(failed)? {
            out.push(Self::map_message_row(channel_id, row, &mut author_cache).map_err(failed)?);
        }
        Ok(out)
    }

    // ---- Automations

    const AUTOMATIONS_ALL: &'static str =
        "select id, channel_id, title, prompt, schedule, skills, next_run, last_run, paused, created_at from automations order by created_at, rowid";
    const AUTOMATION_ONE: &'static str =
        "select id, channel_id, title, prompt, schedule, skills, next_run, last_run, paused, created_at from automations where id = ?1";

    fn automation_row(row: &Row) -> rusqlite::Result<Automation> {
        let schedule = col_str(row, 4)?;
        let skills = col_str(row, 5)?;
        Ok(Automation {
            id: row.get(0)?,
            channel_id: row.get(1)?,
            title: row.get(2)?,
            prompt: row.get(3)?,
            schedule: serde_json::from_str(schedule)
                .map_err(|error| rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(error)))?,
            skills: serde_json::from_str(skills).unwrap_or_default(),
            next_run: row.get(6)?,
            last_run: row.get(7)?,
            paused: row.get(8)?,
            created_at: row.get(9)?,
        })
    }

    /// Every automation, oldest first.
    pub fn automations(&self) -> Result<Vec<Automation>> {
        let db = self.read_lock();
        let mut query = db.prepare_cached(Self::AUTOMATIONS_ALL).map_err(failed)?;
        let rows = query.query_map([], Self::automation_row).map_err(failed)?;
        rows.collect::<rusqlite::Result<_>>().map_err(failed)
    }

    pub fn automation(&self, id: &str) -> Result<Automation> {
        let db = self.read_lock();
        let mut query = db.prepare_cached(Self::AUTOMATION_ONE).map_err(failed)?;
        query.query_row([id], Self::automation_row).optional().map_err(failed)?.ok_or_else(|| format!("There is no automation {id}."))
    }

    /// Keeps an automation, new or changed.
    pub fn put_automation(&self, automation: &Automation) -> Result<()> {
        let schedule = serde_json::to_string(&automation.schedule).map_err(|error| error.to_string())?;
        let skills = serde_json::to_string(&automation.skills).map_err(|error| error.to_string())?;
        self.lock()
            .prepare_cached(
                "insert into automations (id, channel_id, title, prompt, schedule, skills, next_run, last_run, paused, created_at)
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 on conflict (id) do update set title = excluded.title, prompt = excluded.prompt, schedule = excluded.schedule,
                   skills = excluded.skills, next_run = excluded.next_run, last_run = excluded.last_run, paused = excluded.paused",
            )
            .map_err(failed)?
            .execute(params![
                automation.id,
                automation.channel_id,
                automation.title,
                automation.prompt,
                schedule,
                skills,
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

    pub fn messages(&self, channel_id: &str) -> Result<Vec<Message>> {
        Self::messages_in(&self.read_lock(), channel_id)
    }

    pub fn latest_main_seq_before(&self, channel_id: &str, sender: &str, before_seq: i64) -> Result<i64> {
        self.read_lock()
            .prepare_cached("select coalesce(max(seq), 0) from messages where channel_id = ?1 and main = 1 and sender = ?2 and seq < ?3")
            .map_err(failed)?
            .query_row(params![channel_id, sender, before_seq], |row| row.get(0))
            .map_err(failed)
    }

    /// Returns up to `limit` newest main-thread messages in `(after_seq, up_to_seq]`, ordered oldest first.
    pub fn main_messages_between(&self, channel_id: &str, after_seq: i64, up_to_seq: i64, limit: usize) -> Result<Vec<Message>> {
        if limit == 0 || up_to_seq <= after_seq {
            return Ok(Vec::new());
        }
        let db = self.read_lock();
        let mut query = db
            .prepare_cached(
                "select id, run_id, seq, sender, recipients, kind, main, body, verdict, author, at, images, thread
                 from messages where channel_id = ?1 and main = 1 and seq > ?2 and seq <= ?3
                 order by seq desc limit ?4",
            )
            .map_err(failed)?;
        let mut author_cache: Vec<(String, Author)> = Vec::with_capacity(8);
        let mut rows = query.query(params![channel_id, after_seq, up_to_seq, limit as i64]).map_err(failed)?;
        let mut out = Vec::with_capacity(limit.min(32));
        while let Some(row) = rows.next().map_err(failed)? {
            out.push(Self::map_message_row(channel_id, row, &mut author_cache).map_err(failed)?);
        }
        out.reverse();
        Ok(out)
    }

    pub fn session_info(&self, channel_id: &str, handle: &str, provider: ProviderId) -> Result<Option<StoredSession>> {
        self.read_lock()
            .prepare_cached("select session, model, roster from sessions where channel_id = ?1 and handle = ?2 and provider = ?3")
            .map_err(failed)?
            .query_row(params![channel_id, handle, provider.as_str()], |row| {
                Ok(StoredSession { session: row.get(0)?, model: row.get(1)?, roster: row.get(2)? })
            })
            .optional()
            .map_err(failed)
    }

    /// The CLI session an agent of a channel continues, when it was started by the same provider, and what the
    /// agent was last told of its teammates (`team::roster`), when that is known.
    pub fn session(&self, channel_id: &str, handle: &str, provider: ProviderId) -> Result<Option<(String, Option<String>)>> {
        Ok(self.session_info(channel_id, handle, provider)?.map(|info| (info.session, info.roster)))
    }

    /// Keeps an agent's CLI session, started on `model`, or forgets it with `None`.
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
            None => db
                .prepare_cached("delete from sessions where channel_id = ?1 and handle = ?2 and provider = ?3")
                .map_err(failed)?
                .execute(params![channel_id, handle, provider.as_str()]),
        }
        .map_err(failed)?;
        if handle == LEAD {
            self.mutate_snapshot(|slot| {
                if let Some(cached) = slot.as_mut() {
                    let snap = Arc::make_mut(cached);
                    let sessions = Arc::make_mut(&mut snap.lead_sessions);
                    match session {
                        Some(_) => {
                            sessions.entry(channel_id.to_owned()).or_default().insert(provider.as_str().to_owned());
                        }
                        None => {
                            if let Some(set) = sessions.get_mut(channel_id) {
                                set.remove(provider.as_str());
                                if set.is_empty() {
                                    sessions.remove(channel_id);
                                }
                            }
                        }
                    }
                }
            });
        }
        Ok(())
    }

    /// Forgets every CLI session of one agent of a channel, on whichever CLI it was.
    pub fn clear_session(&self, channel_id: &str, handle: &str) -> Result<()> {
        let db = self.lock();
        db.prepare_cached("delete from sessions where channel_id = ?1 and handle = ?2").map_err(failed)?.execute(params![channel_id, handle]).map_err(failed)?;
        if handle == LEAD {
            self.mutate_snapshot(|slot| {
                if let Some(cached) = slot.as_mut() {
                    if cached.lead_sessions.contains_key(channel_id) {
                        Arc::make_mut(&mut Arc::make_mut(cached).lead_sessions).remove(channel_id);
                    }
                }
            });
        }
        Ok(())
    }

    pub fn has_session(&self, channel_id: &str, handle: &str, provider: ProviderId) -> Result<bool> {
        self.read_lock()
            .prepare_cached("select exists(select 1 from sessions where channel_id = ?1 and handle = ?2 and provider = ?3)")
            .map_err(failed)?
            .query_row(params![channel_id, handle, provider.as_str()], |row| row.get(0))
            .map_err(failed)
    }

    /// Removes every agent's saved CLI session for a channel so the next turn starts a fresh conversation.
    pub fn clear_sessions(&self, channel_id: &str) -> Result<()> {
        let db = self.lock();
        db.prepare_cached("delete from sessions where channel_id = ?1").map_err(failed)?.execute([channel_id]).map_err(failed)?;
        self.mutate_snapshot(|slot| {
            if let Some(cached) = slot.as_mut() {
                if cached.lead_sessions.contains_key(channel_id) {
                    Arc::make_mut(&mut Arc::make_mut(cached).lead_sessions).remove(channel_id);
                }
            }
        });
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
        let db = self.lock();
        db.prepare_cached("insert into settings (key, value) values (?1, ?2) on conflict (key) do update set value = excluded.value")
            .map_err(failed)?
            .execute(params![key, value])
            .map_err(failed)?;
        if key == "current" {
            self.mutate_snapshot(|slot| {
                if let Some(cached) = slot.as_mut() {
                    Arc::make_mut(cached).current = Some(value.to_owned());
                }
            });
        } else if key == "team" {
            let parsed: TeamSetup = serde_json::from_str(value).unwrap_or_default();
            let team_arc = Arc::new(parsed);
            self.mutate_snapshot(|slot| {
                if let Some(cached) = slot.as_mut() {
                    Arc::make_mut(cached).team_setup = team_arc;
                }
            });
        } else if key == "settings" {
            self.mutate_snapshot(|slot| *slot = None);
        }
        Ok(())
    }

    /// Persists typed `Settings` and patches the cached snapshot in-place without forcing a full SQL rescan.
    pub fn set_settings(&self, key: &str, settings: &Settings) -> Result<()> {
        let serialized = serde_json::to_string(settings).map_err(|error| error.to_string())?;
        let db = self.lock();
        db.prepare_cached("insert into settings (key, value) values (?1, ?2) on conflict (key) do update set value = excluded.value")
            .map_err(failed)?
            .execute(params![key, serialized])
            .map_err(failed)?;
        let settings_arc = Arc::new(settings.clone());
        self.mutate_snapshot(|slot| {
            if let Some(cached) = slot.as_mut() {
                Arc::make_mut(cached).settings = settings_arc;
            }
        });
        Ok(())
    }

    /// Saves attached images inside Umbratic's own data folder under `images/<channel_id>/`.
    /// Cleans up any files written earlier in the same batch if a later attachment fails validation.
    pub fn save_images(&self, channel_id: &str, attachments: &[ImageAttachment]) -> Result<Vec<MessageImage>> {
        if attachments.is_empty() {
            return Ok(Vec::new());
        }
        let dir = self.images_dir.join(channel_id);
        std::fs::create_dir_all(&dir).map_err(|error| format!("Could not store image: {error}."))?;
        let mut saved: Vec<MessageImage> = Vec::with_capacity(attachments.len());
        let cleanup = |written: &[MessageImage]| {
            for image in written {
                let _ = std::fs::remove_file(&image.path);
            }
        };
        for attachment in attachments {
            let (mut bytes, mut media_type) = match decode_attachment(attachment) {
                Ok(decoded) => decoded,
                Err(err) => {
                    cleanup(&saved);
                    return Err(err);
                }
            };
            if bytes.is_empty() {
                cleanup(&saved);
                return Err("An attached image was empty.".to_owned());
            }
            if bytes.len() > 20 << 20 {
                cleanup(&saved);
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
            if let Err(error) = std::fs::write(&target, &bytes) {
                cleanup(&saved);
                return Err(format!("Could not write image: {error}."));
            }
            saved.push(MessageImage { path: target.display().to_string(), media_type });
        }
        Ok(saved)
    }

    /// Keeps a copy of each picture a step looked at in `images/<channel_id>/`, as a message's images are kept: the
    /// bytes its tool's result held, or the file it read as it is now. One that is not a PNG, JPEG, GIF or WebP, is
    /// larger than `STEP_PICTURE_BYTES`, or cannot be read or written is left out, and the step reads as it would
    /// without it.
    fn keep_pictures(&self, channel_id: &str, seen: Vec<Seen>) -> Vec<MessageImage> {
        let mut kept = Vec::new();
        for picture in seen {
            let bytes = match picture {
                Seen::Bytes { data, .. } => data,
                Seen::File(path) => match std::fs::metadata(&path) {
                    Ok(meta) if meta.is_file() && meta.len() <= STEP_PICTURE_BYTES as u64 => std::fs::read(&path).unwrap_or_default(),
                    _ => continue,
                },
            };
            let Some(media_type) = media_type_from_bytes(&bytes).filter(|kind| matches!(*kind, "image/png" | "image/jpeg" | "image/gif" | "image/webp")) else {
                continue;
            };
            if bytes.len() > STEP_PICTURE_BYTES {
                continue;
            }
            let dir = self.images_dir.join(channel_id);
            let target = dir.join(format!("{}.{}", random_id(8), extension_for_media_type(media_type)));
            match std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&target, &bytes)) {
                Ok(()) => kept.push(MessageImage { path: target.display().to_string(), media_type: media_type.to_owned() }),
                Err(error) => crate::log_debug!("store", "could not keep a step's picture: {error}"),
            }
        }
        kept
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
    use crate::model::{ChannelKind, LEAD};

    /// The schema as it was at v26, before channels kept a team setup of their own.
    fn v26() -> String {
        let v26 = SCHEMA.replace("team text, created_at integer not null);", "created_at integer not null);");
        assert_ne!(v26, SCHEMA);
        v26
    }

    /// The schema as it was at v25, before steps kept the pictures they looked at.
    fn v25() -> String {
        let v25 = v26().replace(", act text, images text);", ", act text);");
        assert_ne!(v25, v26());
        v25
    }

    /// A v25 database is kept and brought to v26 in place; a step keeps a copy of each picture it looked at that can
    /// be shown, a missing or unreadable one is left out, and a pruned step's copies go with it.
    #[test]
    fn steps_keep_copies_of_the_pictures_they_looked_at() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        {
            let db = Connection::open(&db_path).unwrap();
            db.execute_batch(&v25()).unwrap();
            db.execute_batch(
                "insert into channels (id, kind, name, folder, created_at) values ('c1', 'channel', 'general', '/tmp/repo', 1);
                 pragma user_version = 25;",
            )
            .unwrap();
        }
        let store = Store::open(&db_path).unwrap();
        let version: i64 = store.read_lock().query_row("pragma user_version", [], |row| row.get(0)).unwrap();
        assert_eq!(version, SCHEMA_VERSION);

        let png = decode_base64("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgYGD4DwABBAEAwS2OUAAAAABJRU5ErkJggg==").unwrap();
        let file = data.path().join("shot.png");
        std::fs::write(&file, &png).unwrap();
        let looked = |seen: Vec<Seen>| Did {
            kind: StepKind::Tool,
            body: "Reading shot.png".to_owned(),
            detail: None,
            call: None,
            within: None,
            act: Some(StepAct::Read),
            seen,
        };
        let steps = store
            .add_steps_batch(
                "c1",
                "r1",
                "lead",
                0,
                vec![
                    looked(vec![Seen::Bytes { data: png.clone(), media_type: "image/png".to_owned() }, Seen::File(file.clone())]),
                    looked(vec![Seen::File(data.path().join("gone.png")), Seen::Bytes { data: b"not a picture".to_vec(), media_type: "image/png".to_owned() }]),
                ],
            )
            .unwrap();
        assert_eq!(steps[0].images.len(), 2);
        assert!(steps[1].images.is_empty());
        // The copy is what was looked at, whatever becomes of the file.
        std::fs::remove_file(&file).unwrap();
        let kept = store.steps("c1", "r1", "lead").unwrap();
        assert_eq!(kept[0].images, steps[0].images);
        assert!(kept[0].images.iter().all(|image| image.media_type == "image/png" && store.read_image(&image.path).unwrap().starts_with("data:image/png;base64,")));
        assert!(serde_json::to_value(&kept[1]).unwrap().get("images").is_none());

        let one = store.add_step("c1", "r1", "lead", 0, looked(vec![Seen::Bytes { data: png, media_type: "image/png".to_owned() }])).unwrap();
        assert_eq!(one.images.len(), 1);
        let filler: Vec<Did> = (0..600).map(|i| Did { body: format!("step {i}"), seen: Vec::new(), ..looked(Vec::new()) }).collect();
        store.add_steps_batch("c1", "r2", "lead", 0, filler).unwrap();
        store.prune_steps("c1", None, 100).unwrap();
        assert!(store.steps("c1", "r1", "lead").unwrap().is_empty());
        assert!(kept[0].images.iter().chain(&one.images).all(|image| !Path::new(&image.path).exists()));
    }

    fn seat() -> Seat {
        Seat { provider: ProviderId::Claude, model: "m".into(), effort: "default".into(), fast: false }
    }

    fn user_message<'a>(channel_id: &'a str, body: &'a str, images: Vec<MessageImage>) -> Draft<'a> {
        Draft { channel_id, run_id: "r1", from: "user", to: vec![LEAD.to_owned()], kind: MessageKind::Message, main: true, body, images, verdict: None, author: None, thread: None }
    }

    /// A database of an earlier schema is backed up and replaced by a fresh one, and the worktrees its channels had
    /// go with it. Nothing else in the data folder is touched.
    #[test]
    fn an_earlier_database_is_backed_up_and_replaced() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        {
            let db = Connection::open(&db_path).unwrap();
            db.execute_batch(
                "pragma journal_mode = wal;
                 create table folders (id text primary key, name text not null, path text not null, created_at integer not null);
                 create table workstreams (id text primary key, folder_id text not null, name text not null, team text not null, created_at integer not null);
                 insert into folders values ('f1', 'repo', '/tmp/repo', 1);
                 insert into workstreams values ('w1', 'f1', 'Default', '{}', 1);
                 create table settings (key text primary key, value text not null);
                 insert into settings values ('settings', '{\"theme\":\"dark\"}');
                 pragma user_version = 13;",
            )
            .unwrap();
        }
        std::fs::create_dir_all(data.path().join("worktrees").join("w1").join("team")).unwrap();
        std::fs::create_dir_all(data.path().join("logs")).unwrap();

        let store = Store::open(&db_path).unwrap();
        let version: i64 = store.read_lock().query_row("pragma user_version", [], |row| row.get(0)).unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        assert!(store.channels().unwrap().is_empty());
        assert_eq!(store.setting("settings").unwrap(), None);
        let tables: Vec<String> = {
            let reader = store.read_lock();
            let mut stmt = reader.prepare("select name from sqlite_master where type = 'table'").unwrap();
            let names = stmt.query_map([], |row| row.get(0)).unwrap().map(|name| name.unwrap()).collect();
            names
        };
        assert!(!tables.iter().any(|name| name == "folders" || name == "workstreams"), "{tables:?}");
        // Its worktrees are left to the sweep after the engine listens, which takes them as orphans.
        assert!(data.path().join("worktrees").join("w1").join("team").is_dir());
        assert_eq!(store.cleanup_orphans_before(SystemTime::now() + Duration::from_secs(60)), 1);
        assert!(!data.path().join("worktrees").join("w1").exists());
        assert!(data.path().join("logs").is_dir());
        let backups: Vec<_> = std::fs::read_dir(data.path().join("backups")).unwrap().flatten().collect();
        assert_eq!(backups.len(), 1);
        assert!(backups[0].file_name().to_str().unwrap().starts_with("umbratic-v13-"));
        // The backup is the old database, whole.
        let old = Connection::open(backups[0].path()).unwrap();
        assert_eq!(old.query_row("select name from workstreams", [], |row| row.get::<_, String>(0)).unwrap(), "Default");
        drop(old);

        // Opened again, the fresh database stays.
        let channel = store.add_channel(ChannelKind::Channel, "general", Some("/tmp/repo"), None, false).unwrap();
        drop(store);
        let store = Store::open(&db_path).unwrap();
        assert_eq!(store.channels().unwrap().iter().map(|kept| kept.id.clone()).collect::<Vec<_>>(), vec![channel.id]);
        let sqlite = |entry: &std::fs::DirEntry| entry.file_name().to_string_lossy().ends_with(".sqlite");
        assert_eq!(std::fs::read_dir(data.path().join("backups")).unwrap().flatten().filter(sqlite).count(), 1);
    }

    /// An old database that cannot be deleted is a plain error naming it, not a fresh schema run against the old file;
    /// the backup is made first.
    #[cfg(unix)]
    #[test]
    fn an_old_database_that_cannot_be_deleted_is_a_plain_error() {
        use std::os::unix::fs::PermissionsExt;
        let data = tempfile::tempdir().unwrap();
        let locked = data.path().join("locked");
        std::fs::create_dir_all(&locked).unwrap();
        let file = locked.join("umbratic.sqlite");
        std::fs::write(&file, b"old").unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
        let refused = remove_old_database(&file);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        if std::fs::read(&file).is_err() {
            return; // Run with rights that ignore the folder's mode (root): nothing to check.
        }
        let error = refused.unwrap_err();
        assert!(error.starts_with(&format!("Umbratic could not replace its old database at {}: ", file.display())), "{error}");
        assert!(error.ends_with(". Quit any other Umbratic and try again."), "{error}");
        // Missing WAL and shared-memory files are no error.
        remove_old_database(&file).unwrap();
        assert!(!file.exists());
    }

    /// A v19 database is kept and brought to v22 in place: what it had stays, and a step can say which call started a
    /// CLI's own sub-agent and which call it belongs to.
    #[test]
    fn a_v19_database_is_kept_and_steps_say_their_sub_agent_call() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        {
            let db = Connection::open(&db_path).unwrap();
            let v19 = v25()
                .replace(" draft_images text,", "").replace(" archived integer not null default 0,", "").replace(" extra_folders text not null default '[]',\n ", "").replace(", act text", "")
                .replace(", call_id text, within_call text", "")
                .replace(", question text", "")
                .replace("create index messages_by_thread on messages (channel_id, thread, seq) where thread is not null;\n", "")
                .replace("create index tasks_board_open on tasks (updated_at desc) where status in ('working', 'waiting', 'paused');\n", "")
                .replace("create index tasks_board_done on tasks (updated_at desc) where status in ('done', 'failed', 'stopped');\n", "")
                .replace("create index tasks_by_status on tasks (status) where status in ('working', 'paused');\n", "")
                .replace("create index steps_by_channel_id on steps (channel_id, id);\n", "")
                .replace("create index steps_last_tool on steps (channel_id, handle, id) where kind = 'tool';\n", "")
                .replace("create index automations_by_channel on automations (channel_id);\n", "");
            assert_ne!(v19, SCHEMA);
            db.execute_batch(&v19).unwrap();
            db.execute_batch(
                "insert into channels (id, kind, name, created_at) values ('c1', 'dm', 'Claude', 1);
                 insert into steps (channel_id, run_id, handle, after_seq, kind, body, detail, at) values ('c1', 'r1', 'lead', 1, 'tool', 'Reading a.rs', null, 5);
                 pragma user_version = 19;",
            )
            .unwrap();
        }
        let store = Store::open(&db_path).unwrap();
        let version: i64 = store.read_lock().query_row("pragma user_version", [], |row| row.get(0)).unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        assert!(!data.path().join("backups").exists());
        assert_eq!(store.channels().unwrap().iter().map(|kept| kept.id.as_str()).collect::<Vec<_>>(), ["c1"]);
        let kept = store.steps("c1", "r1", "lead").unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!((kept[0].body.as_str(), kept[0].call.as_deref(), kept[0].within.as_deref()), ("Reading a.rs", None, None));

        let did = |body: &str, call: Option<&str>, within: Option<&str>| Did {
            kind: StepKind::Tool,
            body: body.to_owned(),
            detail: None,
            call: call.map(str::to_owned),
            within: within.map(str::to_owned),
            act: None,
            seen: Vec::new(),
        };
        let added = store
            .add_steps_batch("c1", "r1", "lead", 2, vec![did("Working with a sub-agent", Some("toolu_1"), None), did("Running ls", None, Some("toolu_1"))])
            .unwrap();
        assert_eq!(added[0].call.as_deref(), Some("toolu_1"));
        assert_eq!(added[1].within.as_deref(), Some("toolu_1"));
        let single = store.add_step("c1", "r1", "lead", 2, did("Reading b.rs", None, Some("toolu_1"))).unwrap();
        drop(store);
        let store = Store::open(&db_path).unwrap();
        let read: Vec<(i64, Option<String>, Option<String>)> =
            store.steps_page("c1", "r1", "lead", Some(3), None).unwrap().into_iter().map(|step| (step.id, step.call, step.within)).collect();
        assert_eq!(
            read,
            [
                (added[0].id, Some("toolu_1".to_owned()), None),
                (added[1].id, None, Some("toolu_1".to_owned())),
                (single.id, None, Some("toolu_1".to_owned())),
            ]
        );
    }

    /// A v20 database is brought to v22 in place: `channels.question` is backfilled from existing messages and all v21
    /// indexes are created without touching existing data.
    #[test]
    fn a_v20_database_is_migrated_in_place_to_v21_with_question_backfill() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        {
            let db = Connection::open(&db_path).unwrap();
            let v20 = v25()
                .replace(" draft_images text,", "").replace(" archived integer not null default 0,", "").replace(" extra_folders text not null default '[]',\n ", "").replace(", act text", "")
                .replace(", question text", "")
                .replace("create index messages_by_thread on messages (channel_id, thread, seq) where thread is not null;\n", "")
                .replace("create index tasks_board_open on tasks (updated_at desc) where status in ('working', 'waiting', 'paused');\n", "")
                .replace("create index tasks_board_done on tasks (updated_at desc) where status in ('done', 'failed', 'stopped');\n", "")
                .replace("create index tasks_by_status on tasks (status) where status in ('working', 'paused');\n", "")
                .replace("create index steps_by_channel_id on steps (channel_id, id);\n", "")
                .replace("create index steps_last_tool on steps (channel_id, handle, id) where kind = 'tool';\n", "")
                .replace("create index automations_by_channel on automations (channel_id);\n", "");
            assert_ne!(v20, SCHEMA);
            db.execute_batch(&v20).unwrap();
            db.execute_batch(
                "insert into channels (id, kind, name, waiting, last_seq, created_at) values ('c1', 'channel', 'General', 'question', 1, 1);
                 insert into messages (id, channel_id, run_id, seq, sender, recipients, kind, main, body, at)
                   values ('m1', 'c1', 'r1', 1, 'lead', '[\"user\"]', 'message', 1, 'Details.\n\nQUESTION: Proceed with v21?\n- Yes', 2);
                 pragma user_version = 20;",
            )
            .unwrap();
        }
        let store = Store::open(&db_path).unwrap();
        let version: i64 = store.read_lock().query_row("pragma user_version", [], |row| row.get(0)).unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        assert!(!data.path().join("backups").exists());
        let ch = store.channel("c1").unwrap();
        assert_eq!((ch.waiting, ch.question.as_deref()), (Some(Waiting::Question), Some("Proceed with v21?")));
    }

    #[test]
    fn refuses_database_from_newer_schema_version() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        {
            let store = Store::open(&db_path).unwrap();
            store.lock().execute_batch(&format!("pragma user_version = {};", SCHEMA_VERSION + 1)).unwrap();
        }
        let err = Store::open(&db_path).err().expect("newer schema version should fail");
        assert!(err.contains("newer version"), "unexpected error: {err}");
    }

    /// A chat is from its first message: one made and left empty is dated anew when it begins, and named then.
    #[test]
    fn a_chat_is_dated_from_when_it_begins() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        let dm = store.add_channel(ChannelKind::Dm, "New chat", None, Some(&seat()), false).unwrap();
        store.lock().execute("update channels set created_at = 1 where id = ?1", [&dm.id]).unwrap();
        let before = now();
        store.begin_chat(&dm.id, Some("Fix the parser")).unwrap();
        let kept = store.channel(&dm.id).unwrap();
        assert!(kept.created_at >= before);
        assert_eq!(kept.name, "Fix the parser");
        let stored: (i64, String) = store.lock().query_row("select created_at, name from channels where id = ?1", [&dm.id], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
        assert_eq!(stored, (kept.created_at, "Fix the parser".to_owned()));
        // With no name to give, the one it has stays.
        store.begin_chat(&dm.id, None).unwrap();
        assert_eq!(store.channel(&dm.id).unwrap().name, "Fix the parser");
    }

    /// A channel with no folder works in a scratch folder of its own, which goes with it.
    #[test]
    fn channels_keep_their_folder_or_a_scratch_one() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        let warm = store.snapshot_data("settings", "current").unwrap();
        assert!(warm.channels.is_empty());
        let project = store.add_channel(ChannelKind::Channel, "project", Some("/tmp/repo"), None, false).unwrap();
        let dm = store.add_channel(ChannelKind::Dm, "New chat", None, Some(&seat()), true).unwrap();
        assert!(!store.scratch(&project.id).exists());
        assert!(store.scratch(&dm.id).is_dir());

        let snap = store.snapshot_data("settings", "current").unwrap();
        assert_eq!(snap.channels.len(), 2);
        let kept = store.channel(&dm.id).unwrap();
        assert_eq!((kept.kind, kept.folder, kept.model, kept.worktree), (ChannelKind::Dm, None, Some(seat()), true));

        store.rename_channel(&dm.id, "Fix the parser").unwrap();
        store.set_channel_worktree(&dm.id, false).unwrap();
        let faster = Seat { effort: "high".into(), fast: true, ..seat() };
        store.set_channel_model(&dm.id, &faster).unwrap();
        let cached = store.snapshot_data("settings", "current").unwrap();
        let cached = cached.channels.iter().find(|channel| channel.id == dm.id).unwrap();
        assert_eq!((cached.name.as_str(), cached.worktree, cached.model.as_ref()), ("Fix the parser", false, Some(&faster)));

        // Moving a channel forgets its branch, landing card and worktree seats.
        store.set_channel_git(&project.id, "umbratic/project", "main", "abc123").unwrap();
        store.set_seat_state(&project.id, "worker-1", SeatState::Dirty, None).unwrap();
        store.set_channel_folder(&project.id, None).unwrap();
        let moved = store.channel(&project.id).unwrap();
        assert_eq!((moved.folder, moved.branch), (None, None));
        assert_eq!(store.seat_state(&project.id, "worker-1").unwrap(), None);
        assert!(store.scratch(&project.id).is_dir());
        store.set_channel_folder(&project.id, Some("/tmp/other")).unwrap();
        assert_eq!(store.snapshot_data("settings", "current").unwrap().channels[0].folder.as_deref(), Some("/tmp/other"));

        store.remove_channel(&dm.id).unwrap();
        assert!(!store.scratch(&dm.id).exists());
        assert!(store.channel(&dm.id).is_err());
        assert_eq!(store.snapshot_data("settings", "current").unwrap().channels.len(), 1);
    }

    #[test]
    fn keeps_git_landing_seats_sessions_notes_and_tasks_of_a_channel() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        let id = store.add_channel(ChannelKind::Channel, "general", Some("/tmp/repo"), None, false).unwrap().id;
        let _warm = store.snapshot_data("settings", "current").unwrap();

        store.set_channel_git(&id, "umbratic/general", "release/1.2", "deadbeef").unwrap();
        let kept = store.channel(&id).unwrap();
        assert_eq!((kept.branch.as_deref(), kept.base_branch.as_deref(), kept.base_commit.as_deref()), (Some("umbratic/general"), Some("release/1.2"), Some("deadbeef")));
        assert_eq!(store.snapshot_data("settings", "current").unwrap().channels[0].branch.as_deref(), Some("umbratic/general"));

        let landing = Landing {
            status: crate::model::LandingStatus::Ready,
            run_id: "run-1".to_owned(),
            branch: "umbratic/general".to_owned(),
            base_branch: "main".to_owned(),
            remote_label: Some("GitHub".to_owned()),
            files_changed: 3,
            insertions: 42,
            deletions: 7,
            error: None,
        };
        store.set_channel_landing(&id, Some(&landing)).unwrap();
        assert_eq!(store.channel(&id).unwrap().landing.as_ref(), Some(&landing));
        store.set_channel_landing(&id, None).unwrap();
        assert_eq!(store.snapshot_data("settings", "current").unwrap().channels[0].landing, None);

        store.set_seat_state(&id, "worker-1", SeatState::Dirty, Some("abc123")).unwrap();
        assert_eq!(store.seat_state(&id, "worker-1").unwrap(), Some((SeatState::Dirty, Some("abc123".to_owned()))));

        store.set_session(&id, LEAD, ProviderId::Claude, Some("claude-s1"), "opus", "").unwrap();
        store.set_session(&id, LEAD, ProviderId::Codex, Some("codex-s1"), "gpt", "").unwrap();
        let snap = store.snapshot_data("settings", "current").unwrap();
        let providers = snap.lead_sessions.get(&id).unwrap();
        assert!(providers.contains("claude") && providers.contains("codex"));
        assert_eq!(store.session_info(&id, LEAD, ProviderId::Codex).unwrap(), Some(StoredSession { session: "codex-s1".into(), model: "gpt".into(), roster: Some(String::new()) }));
        store.set_session(&id, LEAD, ProviderId::Codex, None, "", "").unwrap();
        assert_eq!(store.session_info(&id, LEAD, ProviderId::Codex).unwrap(), None);
        store.clear_sessions(&id).unwrap();
        assert!(!store.has_session(&id, LEAD, ProviderId::Claude).unwrap());
        assert!(!store.snapshot_data("settings", "current").unwrap().lead_sessions.contains_key(&id));

        store.set_session_boundary(&id, 7).unwrap();
        assert_eq!(store.snapshot_data("settings", "current").unwrap().channels[0].session_boundary_seq, 7);

        store.set_notes(&id, "Ships Fridays.").unwrap();
        assert_eq!(store.channel(&id).unwrap().notes, "Ships Fridays.");
        assert_eq!(store.snapshot_data("settings", "current").unwrap().channels[0].notes, "Ships Fridays.");

        // Tasks are numbered per channel; the lead's initial prompt is not a reply, and subsequent thread messages are.
        let author = Author { name: "worker-1".into(), role: crate::model::Role::Worker, provider: ProviderId::Codex, model: "gpt".into(), effort: None, speed: None };
        let first = store.add_task(&id, "worker-1", "Fix login", true, "Fix the login.", &author, 4, &[]).unwrap();
        let second = store.add_task(&id, "worker-2", "Read docs", false, "Read the docs.", &author, 4, &[]).unwrap();
        assert_eq!((first.task.id.as_str(), second.task.id.as_str()), ("1", "2"));
        store
            .post(Draft { channel_id: &id, run_id: "task-1", from: LEAD, to: vec!["worker-1".into()], kind: MessageKind::Task, main: false, body: "Fix the login.", images: Vec::new(), verdict: None, author: None, thread: Some("1") })
            .unwrap();
        assert_eq!(store.task(&id, "1").unwrap().unwrap().task.replies, 0);
        store
            .post(Draft { channel_id: &id, run_id: "task-1", from: "worker-1", to: vec![LEAD.into()], kind: MessageKind::Report, main: false, body: "Fixed.", images: Vec::new(), verdict: None, author: Some(author.clone()), thread: Some("1") })
            .unwrap();
        store.set_task_status(&id, "1", TaskStatus::Waiting).unwrap();
        store.set_task_session(&id, "1", Some("codex-w1")).unwrap();
        store.set_task_worktree(&id, "1", Some("/tmp/wt"), Some("abc")).unwrap();
        let kept = store.task(&id, "1").unwrap().unwrap();
        assert_eq!((kept.task.status, kept.task.replies, kept.session.as_deref(), kept.base.as_deref()), (TaskStatus::Waiting, 1, Some("codex-w1"), Some("abc")));
        assert_eq!(kept.task.author, author);
        assert_eq!(store.tasks(&id).unwrap().len(), 2);
        assert_eq!(store.messages(&id).unwrap()[0].thread.as_deref(), Some("1"));

        // Everything kept for a channel goes with it.
        store.remove_channel(&id).unwrap();
        assert_eq!(store.seat_state(&id, "worker-1").unwrap(), None);
    }

    /// The Board has every task that is not over, in every channel, and those over in the last days, newest first.
    #[test]
    fn the_board_has_open_and_recent_tasks_across_channels() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        let one = store.add_channel(ChannelKind::Channel, "one", Some("/tmp/one"), None, false).unwrap().id;
        let two = store.add_channel(ChannelKind::Channel, "two", Some("/tmp/two"), None, false).unwrap().id;
        let author = Author { name: "Codex".into(), role: crate::model::Role::Worker, provider: ProviderId::Codex, model: "gpt".into(), effort: None, speed: None };
        for (channel, title) in [(&one, "Open"), (&one, "Done lately"), (&two, "Waiting"), (&two, "Done long ago"), (&two, "Old but open")] {
            store.add_task(channel, "worker-1", title, true, "Do it.", &author, 0, &["weekly-update".to_owned()]).unwrap();
        }
        store.set_task_status(&one, "2", TaskStatus::Done).unwrap();
        store.set_task_status(&two, "1", TaskStatus::Waiting).unwrap();
        store.set_task_status(&two, "2", TaskStatus::Failed).unwrap();
        let long_ago = now() - 30 * 24 * 60 * 60 * 1000;
        store.lock().execute("update tasks set updated_at = ?1 where (channel_id = ?2 and id = '2') or (channel_id = ?2 and id = '3')", params![long_ago, two]).unwrap();

        let board = store.board_tasks(now() - 7 * 24 * 60 * 60 * 1000, 200).unwrap();
        let mut titles: Vec<&str> = board.iter().map(|kept| kept.task.title.as_str()).collect();
        titles.sort_unstable();
        assert_eq!(titles, ["Done lately", "Old but open", "Open", "Waiting"]);
        assert_eq!(board[0].skills, ["weekly-update"]);
        assert_eq!(store.board_tasks(0, 1).unwrap().len(), 2, "at most one of each");
    }

    /// A lead's question is kept as its asking line; a skill's quiet line is no reply, and leaves the question be.
    #[test]
    fn a_question_is_kept_and_a_skill_line_is_quiet() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        let id = store.add_channel(ChannelKind::Channel, "general", Some("/tmp/repo"), None, false).unwrap().id;
        let lead = |kind, body| Draft { channel_id: &id, run_id: "r1", from: LEAD, to: vec!["user".into()], kind, main: true, body, images: Vec::new(), verdict: None, author: None, thread: None };
        store.post(lead(MessageKind::Message, "Two ways.\n\nQUESTION: Ship it today?\n- Yes\n- No")).unwrap();
        let cached = (*store.snapshot_data("settings", "current").unwrap().channels[0]).clone();
        assert_eq!((cached.waiting, cached.question.as_deref(), cached.unread), (Some(Waiting::Question), Some("Ship it today?"), 1));
        store.post(lead(MessageKind::Skill, "weekly-update")).unwrap();
        for channel in [store.channel(&id).unwrap(), (*store.snapshot_data("settings", "current").unwrap().channels[0]).clone()] {
            assert_eq!((channel.waiting, channel.question.as_deref(), channel.unread), (Some(Waiting::Question), Some("Ship it today?"), 1));
        }
        assert_eq!(store.messages(&id).unwrap()[1].kind, MessageKind::Skill);
        store.post(user_message(&id, "Yes", Vec::new())).unwrap();
        assert_eq!(store.channel(&id).unwrap().question, None);
    }

    #[test]
    fn saves_reads_and_deletes_channel_images_in_data_folder() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        let ws = store.add_channel(ChannelKind::Channel, "Shot", Some("/tmp/repo"), None, false).unwrap().id;

        let png_bytes = b"\x89PNG\r\n\x1a\nhello";
        let data_url = format!("data:image/png;base64,{}", encode_base64(png_bytes));
        let saved = store.save_images(&ws, &[ImageAttachment { uri: data_url.clone(), media_type: None }]).unwrap();
        assert_eq!(saved.len(), 1);
        assert!(Path::new(&saved[0].path).starts_with(data.path().join("images").join(&ws)));
        assert_eq!(std::fs::read(&saved[0].path).unwrap(), png_bytes);
        assert_eq!(store.read_image(&saved[0].path).unwrap(), data_url);

        let msg = store.post(user_message(&ws, "", saved.clone())).unwrap();
        assert_eq!(msg.images, saved);
        assert_eq!(store.messages(&ws).unwrap()[0].images, saved);

        store.remove_channel(&ws).unwrap();
        assert!(!Path::new(&saved[0].path).exists());
        assert!(!data.path().join("images").join(&ws).exists());
    }

    #[test]
    fn steps_page_fetches_tail_and_earlier_pages_in_order_via_index() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        let ws = store.add_channel(ChannelKind::Channel, "general", Some("/tmp/repo"), None, false).unwrap().id;
        let mut ids = Vec::new();
        for i in 1..=12 {
            let step = store.add_step(&ws, "r1", "worker-1", 1, Did { kind: StepKind::Tool, body: format!("step {i}"), detail: None, call: None, within: None, act: None, seen: Vec::new() }).unwrap();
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

        // Verify hot queries use covering/partial indexes instead of scanning tables.
        let reader = store.read_lock();
        let plan = |sql: &str| -> Vec<String> {
            let mut stmt = reader.prepare(&format!("explain query plan {sql}")).unwrap();
            stmt.query_map([], |row| row.get::<_, String>(3)).unwrap().map(|r| r.unwrap()).collect()
        };
        let step_plan = plan("select id, run_id, handle, after_seq, kind, body, detail, at, call_id, within_call, act, images from steps where channel_id = 'w' and run_id = 'r' and handle = 'h' and id < 99 order by id desc limit 40");
        assert!(step_plan.iter().any(|line| line.contains("steps_by_agent")), "{step_plan:?}");
        let msg_plan = plan("select coalesce(max(seq), 0) from messages where channel_id = 'w' and main = 1 and sender <> 'user' and seq <= 99");
        assert!(msg_plan.iter().any(|line| line.contains("messages_main")), "{msg_plan:?}");
        let lead_sess_plan = plan("select channel_id, provider from sessions where handle = 'lead'");
        assert!(lead_sess_plan.iter().any(|line| line.contains("sessions_lead")), "{lead_sess_plan:?}");
        let board_open_plan = plan("select id from tasks where status in ('working', 'waiting', 'paused') order by updated_at desc limit 200");
        assert!(board_open_plan.iter().any(|line| line.contains("tasks_board_open")), "{board_open_plan:?}");
        assert!(!board_open_plan.iter().any(|line| line.contains("TEMP B-TREE")), "{board_open_plan:?}");
        let board_done_plan = plan("select id from tasks where status in ('done', 'failed', 'stopped') and updated_at >= 100 order by updated_at desc limit 200");
        assert!(board_done_plan.iter().any(|line| line.contains("tasks_board_done")), "{board_done_plan:?}");
        assert!(!board_done_plan.iter().any(|line| line.contains("TEMP B-TREE")), "{board_done_plan:?}");
        let prune_plan = plan("select id from steps where channel_id = 'w' order by id desc limit 1 offset 200");
        assert!(prune_plan.iter().any(|line| line.contains("steps_by_channel_id")), "{prune_plan:?}");
        let last_tool_plan = plan("select max(id) from steps where channel_id = 'w' and kind = 'tool' group by handle");
        assert!(last_tool_plan.iter().any(|line| line.contains("steps_last_tool")), "{last_tool_plan:?}");
        let thread_plan = plan("select id from messages where channel_id = 'w' and thread = '1' order by seq");
        assert!(thread_plan.iter().any(|line| line.contains("messages_by_thread")), "{thread_plan:?}");
        let auto_plan = plan("select id from automations where channel_id = 'w'");
        assert!(auto_plan.iter().any(|line| line.contains("automations_by_channel")), "{auto_plan:?}");
    }

    #[test]
    fn schema_contains_only_allowed_tables_and_no_credentials_or_ephemeral_state() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        let reader = store.read_lock();
        let mut stmt = reader.prepare("select name from sqlite_master where type = 'table' order by name").unwrap();
        let tables: Vec<String> = stmt.query_map([], |row| row.get::<_, String>(0)).unwrap().map(|r| r.unwrap()).collect();
        let allowed = ["automations", "channels", "messages", "sessions", "settings", "sqlite_sequence", "sqlite_stat1", "steps", "tasks", "worktree_seats"];
        for table in &tables {
            assert!(allowed.contains(&table.as_str()), "Unexpected SQLite table `{table}`; credentials, limits, accounts, and CLI extensions must stay out of SQLite.");
        }
        // Verify no column stores credentials, secrets, limits, accounts, or CLI extensions.
        for table in tables.iter().filter(|name| !name.starts_with("sqlite_")) {
            let mut pragma = reader.prepare(&format!("pragma table_info({table})")).unwrap();
            let cols: Vec<String> = pragma.query_map([], |row| row.get::<_, String>(1)).unwrap().map(|r| r.unwrap()).collect();
            for col in cols {
                // The names of Umbratic's own skills a task's worker, or an automation's task, is given; the CLIs' skills
                // stay with the CLIs.
                if (table == "tasks" || table == "automations") && col == "skills" {
                    continue;
                }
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
            let ws = store.add_channel(ChannelKind::Channel, "Draft", Some("/tmp/repo"), None, false).unwrap().id;
            // Warm the cached snapshot so we verify in-place patching without invalidation.
            let snap0 = store.snapshot_data("settings", "current").unwrap();
            assert_eq!(snap0.channels[0].draft, None);

            store.set_draft(&ws, "Unsent prompt").unwrap();
            let snap1 = store.snapshot_data("settings", "current").unwrap();
            assert_eq!(snap1.channels[0].draft.as_deref(), Some("Unsent prompt"));
            // Writing the same draft again is a no-op that keeps the exact Arc.
            store.set_draft(&ws, "Unsent prompt").unwrap();
            let snap2 = store.snapshot_data("settings", "current").unwrap();
            assert!(Arc::ptr_eq(&snap1, &snap2));
            ws
        };

        // Reopen from disk and confirm the draft survived.
        let store = Store::open(&db_path).unwrap();
        let snap = store.snapshot_data("settings", "current").unwrap();
        assert_eq!(snap.channels[0].draft.as_deref(), Some("Unsent prompt"));

        // Posting a user message clears the stored draft atomically in the same lock.
        store.post(user_message(&ws, "Unsent prompt", vec![])).unwrap();
        let after = store.snapshot_data("settings", "current").unwrap();
        assert_eq!(after.channels[0].draft, None);

        // Whitespace-only drafts normalize to NULL.
        store.set_draft(&ws, "   \n  ").unwrap();
        assert_eq!(store.channel(&ws).unwrap().draft, None);
    }

    /// Images pasted into a draft are kept with the channel as `data:` URLs, even when pasted as a file that goes
    /// away; the cached snapshot only says whether there are any; the person's message takes them with the draft.
    #[test]
    fn draft_images_are_kept_as_data_urls_and_go_with_the_persons_message() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        let png_url = format!("data:image/png;base64,{}", encode_base64(b"\x89PNG\r\n\x1a\nhello"));
        let pasted = data.path().join("pasted shot.jpg");
        std::fs::write(&pasted, b"\xff\xd8\xffjpeg").unwrap();
        let file_url = format!("file://{}", pasted.display().to_string().replace(' ', "%20"));
        let ws = {
            let store = Store::open(&db_path).unwrap();
            let ws = store.add_channel(ChannelKind::Channel, "Draft", Some("/tmp/repo"), None, false).unwrap().id;
            assert!(store.draft_images(&ws).unwrap().is_empty());
            let warm = store.snapshot_data("settings", "current").unwrap();
            assert!(!warm.channels[0].draft_images);
            // Clearing what is already clear keeps the exact cached snapshot.
            store.set_draft_images(&ws, &[]).unwrap();
            assert!(Arc::ptr_eq(&warm, &store.snapshot_data("settings", "current").unwrap()));

            let given = [ImageAttachment { uri: png_url.clone(), media_type: None }, ImageAttachment { uri: file_url, media_type: None }];
            store.set_draft_images(&ws, &given).unwrap();
            // Patched in place: the cache is still warm and says there are some.
            let patched = store.snapshot_read().clone().expect("the cached snapshot is patched, not dropped");
            assert!(patched.channels[0].draft_images);
            ws
        };
        std::fs::remove_file(&pasted).unwrap();

        let store = Store::open(&db_path).unwrap();
        assert!(store.snapshot_data("settings", "current").unwrap().channels[0].draft_images);
        let jpeg_url = format!("data:image/jpeg;base64,{}", encode_base64(b"\xff\xd8\xffjpeg"));
        assert_eq!(
            store.draft_images(&ws).unwrap(),
            [
                ImageAttachment { uri: png_url.clone(), media_type: Some("image/png".to_owned()) },
                ImageAttachment { uri: jpeg_url, media_type: Some("image/jpeg".to_owned()) },
            ]
        );

        // An agent's message leaves them; the person's takes them with the text in the same statement.
        store.set_draft(&ws, "Look at these").unwrap();
        store.post(Draft { from: "lead", ..user_message(&ws, "Working on it", vec![]) }).unwrap();
        assert_eq!(store.draft_images(&ws).unwrap().len(), 2);
        store.post(user_message(&ws, "Look at these", vec![])).unwrap();
        assert!(store.draft_images(&ws).unwrap().is_empty());
        let after = store.snapshot_data("settings", "current").unwrap();
        assert_eq!((after.channels[0].draft.as_deref(), after.channels[0].draft_images), (None, false));
        assert!(!store.channel(&ws).unwrap().draft_images);

        // An empty list clears them.
        let one = ImageAttachment { uri: png_url.clone(), media_type: None };
        store.set_draft_images(&ws, std::slice::from_ref(&one)).unwrap();
        assert!(store.channel(&ws).unwrap().draft_images);
        store.set_draft_images(&ws, &[]).unwrap();
        assert!(store.draft_images(&ws).unwrap().is_empty());
        assert!(!store.channel(&ws).unwrap().draft_images);

        // Too many, too much, empty or not an image is refused and keeps what was there.
        store.set_draft_images(&ws, std::slice::from_ref(&one)).unwrap();
        let many = vec![one.clone(); MAX_DRAFT_IMAGES + 1];
        assert_eq!(store.set_draft_images(&ws, &many).unwrap_err(), "A draft can keep at most 16 images.");
        let big = ImageAttachment { uri: format!("data:image/png;base64,{}", encode_base64(&vec![7u8; 13 << 20])), media_type: None };
        let refused = store.set_draft_images(&ws, &[big.clone(), big.clone(), big.clone(), big]).unwrap_err();
        assert_eq!(refused, "The images in this draft are too large to keep. Remove one and try again.");
        assert!(store.set_draft_images(&ws, &[ImageAttachment { uri: "data:image/png;base64,".to_owned(), media_type: None }]).is_err());
        let html = ImageAttachment { uri: format!("data:text/html;base64,{}", encode_base64(b"<b>hi</b>")), media_type: None };
        assert_eq!(store.set_draft_images(&ws, &[html]).unwrap_err(), "Only images can be kept with a draft.");
        assert_eq!(store.draft_images(&ws).unwrap(), [ImageAttachment { uri: png_url, media_type: Some("image/png".to_owned()) }]);

        // A removed channel keeps nothing.
        store.remove_channel(&ws).unwrap();
        assert!(store.draft_images(&ws).unwrap().is_empty());
    }

    /// A fresh database is due one first channel, `general` with no folder; once made, or once removed, it is not
    /// made again. So is one that replaced an earlier version's data. A database that was kept is not due one.
    #[test]
    fn only_a_fresh_database_gets_a_first_channel_once() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        {
            let store = Store::open(&db_path).unwrap();
            // Opening alone makes no channel: the app's engine asks for it.
            assert!(store.channels().unwrap().is_empty());
        }
        let store = Store::open(&db_path).unwrap();
        let warm = store.snapshot_data("settings", "current").unwrap();
        assert!(warm.channels.is_empty());
        let first = store.add_first_channel("general").unwrap().expect("a brand-new database gets its first channel");
        assert_eq!((first.name.as_str(), first.kind, first.folder.as_deref()), ("general", ChannelKind::Channel, None));
        assert!(store.scratch(&first.id).is_dir());
        let cached: Vec<String> = store.snapshot_data("settings", "current").unwrap().channels.iter().map(|kept| kept.id.clone()).collect();
        assert_eq!(cached, std::slice::from_ref(&first.id));
        assert!(store.add_first_channel("general").unwrap().is_none());
        store.remove_channel(&first.id).unwrap();
        drop(store);

        let store = Store::open(&db_path).unwrap();
        assert!(store.add_first_channel("general").unwrap().is_none());
        assert!(store.channels().unwrap().is_empty());
        // No scratch folder is left behind by the refused attempt.
        assert_eq!(std::fs::read_dir(data.path().join("scratch")).unwrap().count(), 0);

        // A database of an earlier version that is kept is not due one; one that is replaced starts afresh, and is.
        for (version, schema, due) in [
            (21, v25().replace(" draft_images text,", "").replace(", act text", "").replace(" archived integer not null default 0,", "").replace(" extra_folders text not null default '[]',\n ", ""), false),
            (13, "create table folders (id text primary key);".to_owned(), true),
        ] {
            let older = tempfile::tempdir().unwrap();
            let older_path = older.path().join("umbratic.sqlite");
            {
                let db = Connection::open(&older_path).unwrap();
                db.execute_batch(&schema).unwrap();
                db.execute_batch(&format!("pragma user_version = {version};")).unwrap();
            }
            let store = Store::open(&older_path).unwrap();
            assert_eq!(store.add_first_channel("general").unwrap().is_some(), due, "schema v{version}");
            assert_eq!(store.channels().unwrap().len(), usize::from(due), "schema v{version}");
        }
    }

    /// A v21 database is kept and brought to v22 in place: its channels have no draft images yet and can keep some.
    #[test]
    fn a_v21_database_is_kept_and_channels_can_keep_draft_images() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        {
            let db = Connection::open(&db_path).unwrap();
            let v21 = v25().replace(" draft_images text,", "").replace(", act text", "").replace(" archived integer not null default 0,", "").replace(" extra_folders text not null default '[]',\n ", "");
            assert_ne!(v21, SCHEMA);
            db.execute_batch(&v21).unwrap();
            db.execute_batch(
                "insert into channels (id, kind, name, draft, created_at) values ('c1', 'channel', 'general', 'half a thought', 1);
                 pragma user_version = 21;",
            )
            .unwrap();
        }
        let store = Store::open(&db_path).unwrap();
        let version: i64 = store.read_lock().query_row("pragma user_version", [], |row| row.get(0)).unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        assert!(!data.path().join("backups").exists());
        let kept = store.channel("c1").unwrap();
        assert_eq!((kept.draft.as_deref(), kept.draft_images), (Some("half a thought"), false));
        let png = ImageAttachment { uri: format!("data:image/png;base64,{}", encode_base64(b"\x89PNG\r\n\x1a\nx")), media_type: None };
        store.set_draft_images("c1", &[png]).unwrap();
        assert_eq!(store.draft_images("c1").unwrap().len(), 1);
        drop(store);
        // Opened again it stays v22 with what it kept.
        let store = Store::open(&db_path).unwrap();
        assert_eq!(store.draft_images("c1").unwrap().len(), 1);
    }

    /// A v22 database is kept and brought to v23 in place: its steps say no act, and a new tool step keeps its own.
    #[test]
    fn a_v22_database_is_kept_and_steps_say_what_they_did() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        {
            let db = Connection::open(&db_path).unwrap();
            let v22 = v25().replace(", act text", "").replace(" archived integer not null default 0,", "").replace(" extra_folders text not null default '[]',\n ", "");
            assert_ne!(v22, SCHEMA);
            db.execute_batch(&v22).unwrap();
            db.execute_batch(
                "insert into channels (id, kind, name, created_at) values ('c1', 'dm', 'Claude', 1);
                 insert into steps (channel_id, run_id, handle, after_seq, kind, body, detail, at) values ('c1', 'r1', 'lead', 1, 'tool', 'Reading a.rs', null, 5);
                 pragma user_version = 22;",
            )
            .unwrap();
        }
        let store = Store::open(&db_path).unwrap();
        let version: i64 = store.read_lock().query_row("pragma user_version", [], |row| row.get(0)).unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        assert_eq!(store.steps("c1", "r1", "lead").unwrap()[0].act, None);
        let did = |act| Did { kind: StepKind::Tool, body: "Added task Ship it".to_owned(), detail: None, call: None, within: None, act, seen: Vec::new() };
        store.add_steps_batch("c1", "r1", "lead", 2, vec![did(Some(StepAct::TaskAdded)), did(Some(StepAct::TaskStarted))]).unwrap();
        store.add_step("c1", "r1", "lead", 2, did(Some(StepAct::Run))).unwrap();
        drop(store);
        let store = Store::open(&db_path).unwrap();
        let acts: Vec<Option<StepAct>> = store.steps("c1", "r1", "lead").unwrap().into_iter().map(|step| step.act).collect();
        assert_eq!(acts, [None, Some(StepAct::TaskAdded), Some(StepAct::TaskStarted), Some(StepAct::Run)]);
    }

    /// A v23 database is kept and brought to v24 in place: its chats are not archived, and one can be archived and
    /// brought back, which outlasts a restart. A channel cannot be archived.
    #[test]
    fn a_v23_database_is_kept_and_chats_can_be_archived() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        {
            let db = Connection::open(&db_path).unwrap();
            let v23 = v25().replace(" archived integer not null default 0,", "").replace(" extra_folders text not null default '[]',\n ", "");
            assert_ne!(v23, SCHEMA);
            db.execute_batch(&v23).unwrap();
            db.execute_batch(
                "insert into channels (id, kind, name, created_at) values ('d1', 'dm', 'Fix the build', 1);
                 insert into channels (id, kind, name, created_at) values ('d2', 'dm', 'Write the docs', 2);
                 insert into channels (id, kind, name, created_at) values ('c1', 'channel', 'general', 3);
                 insert into messages (id, channel_id, run_id, seq, sender, recipients, kind, main, body, at)
                   values ('m1', 'd1', 'r1', 1, 'user', '[\"lead\"]', 'message', 1, 'Fix it', 2);
                 pragma user_version = 23;",
            )
            .unwrap();
        }
        let store = Store::open(&db_path).unwrap();
        let version: i64 = store.read_lock().query_row("pragma user_version", [], |row| row.get(0)).unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        assert!(!data.path().join("backups").exists());
        assert!(store.channels().unwrap().iter().all(|kept| !kept.archived));
        let warm = store.snapshot_data("settings", "current").unwrap();
        assert!(warm.channels.iter().all(|kept| !kept.archived));

        let ids = ["d1".to_owned(), "c1".to_owned(), "gone".to_owned()];
        assert_eq!(store.set_archived(&ids, true).unwrap(), ["d1"]);
        // Again changes nothing.
        assert_eq!(store.set_archived(&ids, true).unwrap(), Vec::<String>::new());
        let cached = store.snapshot_data("settings", "current").unwrap();
        let archived = |channels: &[Arc<StoredChannel>]| channels.iter().filter(|kept| kept.archived).map(|kept| kept.id.clone()).collect::<Vec<_>>();
        assert_eq!(archived(&cached.channels), ["d1"]);
        assert!(store.channel("d1").unwrap().archived);
        assert!(!store.channel("c1").unwrap().archived);
        // What it had is kept.
        assert_eq!(store.messages("d1").unwrap().len(), 1);
        drop(cached);
        drop(store);

        let store = Store::open(&db_path).unwrap();
        assert!(store.channel("d1").unwrap().archived);
        assert_eq!(store.set_archived(&["d1".to_owned()], false).unwrap(), ["d1"]);
        assert!(!store.channel("d1").unwrap().archived);
        assert!(!store.snapshot_data("settings", "current").unwrap().channels.iter().any(|kept| kept.archived));
    }

    /// A v24 database is kept and brought to v25 in place: its channels have no extra folders, and the ones a channel
    /// is given outlast a restart.
    #[test]
    fn a_v24_database_is_kept_and_channels_keep_extra_folders() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        {
            let db = Connection::open(&db_path).unwrap();
            let v24 = v25().replace(" extra_folders text not null default '[]',\n ", "");
            assert_ne!(v24, SCHEMA);
            db.execute_batch(&v24).unwrap();
            db.execute_batch(
                "insert into channels (id, kind, name, folder, created_at) values ('c1', 'channel', 'general', '/tmp/repo', 1);
                 pragma user_version = 24;",
            )
            .unwrap();
        }
        let store = Store::open(&db_path).unwrap();
        let version: i64 = store.read_lock().query_row("pragma user_version", [], |row| row.get(0)).unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        assert!(!data.path().join("backups").exists());
        assert!(store.channel("c1").unwrap().extra_folders.is_empty());

        let extra = ["/tmp/docs".to_owned(), "/tmp/api".to_owned()];
        store.set_extra_folders("c1", &extra).unwrap();
        assert_eq!(store.channel("c1").unwrap().extra_folders, extra);
        assert_eq!(store.snapshot_data("settings", "current").unwrap().channels[0].extra_folders, extra);
        drop(store);

        let store = Store::open(&db_path).unwrap();
        let kept = store.channel("c1").unwrap();
        assert_eq!((kept.folder.as_deref(), kept.extra_folders.as_slice()), (Some("/tmp/repo"), extra.as_slice()));
    }

    /// A v26 database is brought to v27 in place and keeps per-channel team setups across restarts.
    #[test]
    fn a_v26_database_is_kept_and_channels_keep_their_own_team() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        {
            let db = Connection::open(&db_path).unwrap();
            db.execute_batch(&v26()).unwrap();
            db.execute_batch(
                "insert into channels (id, kind, name, folder, created_at) values ('c1', 'channel', 'one', '/tmp/one', 1);
                 insert into channels (id, kind, name, folder, created_at) values ('c2', 'channel', 'two', '/tmp/two', 2);
                 pragma user_version = 26;",
            )
            .unwrap();
        }
        let store = Store::open(&db_path).unwrap();
        let version: i64 = store.read_lock().query_row("pragma user_version", [], |row| row.get(0)).unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        assert!(!data.path().join("backups").exists());
        assert_eq!(store.channel("c1").unwrap().team, None);

        let custom = TeamSetup {
            lead: Some(Seat { provider: ProviderId::Claude, model: "opus".into(), effort: "high".into(), fast: false }),
            workers: vec![None, Some(Seat { provider: ProviderId::Codex, model: "gpt".into(), effort: "medium".into(), fast: false })],
            reviewer: None,
            review: false,
            access: crate::model::Access::Auto,
        };
        store.set_channel_team("c1", &custom).unwrap();
        assert_eq!(store.channel("c1").unwrap().team.as_ref(), Some(&custom));
        assert_eq!(store.channel("c2").unwrap().team, None);
        assert_eq!(store.snapshot_data("settings", "current").unwrap().channels[0].team.as_ref(), Some(&custom));
        drop(store);

        let store = Store::open(&db_path).unwrap();
        assert_eq!(store.channel("c1").unwrap().team.as_ref(), Some(&custom));
        assert_eq!(store.channel("c2").unwrap().team, None);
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

        // Removing a channel whose id is no id removes no folder.
        let store = Store::open(&scratch.path().join("data").join("umbratic.sqlite")).unwrap();
        store.remove_channel("").unwrap();
        store.remove_channel("..").unwrap();
        store.remove_channel(theirs.to_str().unwrap()).unwrap();
        assert!(own.join("w2").join("kept").is_file());
        assert!(theirs.join("src").join("kept").is_file());
    }

    #[test]
    fn batches_steps_prunes_old_runs_and_cleans_orphans() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        let store = Store::open(&db_path).unwrap();
        let ws = store.add_channel(ChannelKind::Channel, "general", Some("/tmp/repo"), None, false).unwrap().id;
        let dm = store.add_channel(ChannelKind::Dm, "New chat", None, Some(&seat()), false).unwrap().id;

        let old_batch: Vec<Did> = (0..600).map(|i| Did { kind: StepKind::Tool, body: format!("old {i}"), detail: None, call: None, within: None, act: None, seen: Vec::new() }).collect();
        let kept_old = store.add_steps_batch(&ws, "old-run", LEAD, 1, old_batch).unwrap();
        assert_eq!(kept_old.len(), 600);
        let new_batch: Vec<Did> = (0..100).map(|i| Did { kind: StepKind::Tool, body: format!("new {i}"), detail: None, call: None, within: None, act: None, seen: Vec::new() }).collect();
        store.add_steps_batch(&ws, "active-run", LEAD, 2, new_batch).unwrap();

        // 700 > max(100) + 500 -> prunes oldest steps from `old-run` while preserving `active-run`.
        let pruned = store.prune_steps(&ws, Some("active-run"), 100).unwrap();
        assert_eq!(pruned, 600);
        assert_eq!(store.steps(&ws, "old-run", LEAD).unwrap().len(), 0);
        assert_eq!(store.steps(&ws, "active-run", LEAD).unwrap().len(), 100);

        // Orphan cleanup removes unknown channel folders while keeping live ones.
        std::fs::create_dir_all(data.path().join("images").join(&ws)).unwrap();
        std::fs::create_dir_all(data.path().join("images").join("dead-ws")).unwrap();
        std::fs::create_dir_all(data.path().join("worktrees").join("dead-ws-2")).unwrap();
        std::fs::create_dir_all(data.path().join("scratch").join("dead-ws-3")).unwrap();
        // Folders made since the store opened may be a new channel's whose row is not in yet: never swept.
        assert_eq!(store.cleanup_orphans(), 0);
        assert!(data.path().join("images").join("dead-ws").is_dir());
        assert_eq!(store.cleanup_orphans_before(SystemTime::now() + Duration::from_secs(60)), 3);
        assert!(data.path().join("images").join(&ws).is_dir());
        assert!(store.scratch(&dm).is_dir());
        assert!(!data.path().join("images").join("dead-ws").exists());
        assert!(!data.path().join("worktrees").join("dead-ws-2").exists());
        assert!(!data.path().join("scratch").join("dead-ws-3").exists());

        store.close_cleanly();
    }

    #[test]
    fn remove_channel_reclaims_disk_space() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        let store = Store::open(&db_path).unwrap();
        let w1 = store.add_channel(ChannelKind::Channel, "W1", Some("/tmp/f1"), None, false).unwrap().id;
        let w2 = store.add_channel(ChannelKind::Channel, "W2", Some("/tmp/f2"), None, false).unwrap().id;
        let big = "x".repeat(4000);
        for ws in [&w1, &w2] {
            let batch: Vec<Did> = (0..300).map(|_| Did { kind: StepKind::Output, body: big.clone(), detail: None, call: None, within: None, act: None, seen: Vec::new() }).collect();
            store.add_steps_batch(ws, "r1", LEAD, 1, batch).unwrap();
        }
        store.close_cleanly();
        let before = std::fs::metadata(&db_path).unwrap().len();
        store.remove_channel(&w1).unwrap();
        let after = std::fs::metadata(&db_path).unwrap().len();
        let wal_after = std::fs::metadata(data.path().join("umbratic.sqlite-wal")).map(|m| m.len()).unwrap_or(0);
        assert!(after < before * 7 / 10, "expected disk space reclamation: before={before} after={after} wal={wal_after}");
    }

    #[test]
    fn paginated_open_and_messages_before() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        let ch = store.add_channel(ChannelKind::Channel, "long", Some("/tmp/long"), None, false).unwrap().id;
        for i in 1..=25 {
            store
                .post(Draft {
                    channel_id: &ch,
                    run_id: "r1",
                    from: if i % 2 == 1 { "user" } else { LEAD },
                    to: vec![if i % 2 == 1 { LEAD } else { "user" }.into()],
                    kind: MessageKind::Message,
                    main: true,
                    body: &format!("msg-{i}"),
                    images: Vec::new(),
                    verdict: None,
                    author: None,
                    thread: None,
                })
                .unwrap();
        }
        let opened = store.open_channel_since(&ch, "current", false, true, None, Some(10)).unwrap();
        assert!(opened.has_more);
        let seqs: Vec<i64> = opened.messages.iter().map(|m| m.seq).collect();
        assert_eq!(seqs, (16..=25).collect::<Vec<_>>());

        let (page2, more2) = store.messages_before(&ch, seqs[0], 10).unwrap();
        assert!(more2);
        let seqs2: Vec<i64> = page2.iter().map(|m| m.seq).collect();
        assert_eq!(seqs2, (6..=15).collect::<Vec<_>>());

        let (page3, more3) = store.messages_before(&ch, seqs2[0], 10).unwrap();
        assert!(!more3);
        let seqs3: Vec<i64> = page3.iter().map(|m| m.seq).collect();
        assert_eq!(seqs3, (1..=5).collect::<Vec<_>>());

        // Unlimited open returns all 25 with has_more == false.
        let all = store.open_channel_since(&ch, "current", false, false, None, None).unwrap();
        assert!(!all.has_more);
        assert_eq!(all.messages.len(), 25);
    }
}
