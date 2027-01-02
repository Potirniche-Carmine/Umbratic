//! What Umbratic keeps between launches: channels and DMs, every message, what each agent did in its turns, and
//! each agent's CLI session. One SQLite file in the data folder.

mod archive;
mod channels;
mod images;
mod messages;
mod projects;
mod schema;
mod steps;
mod tasks;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Row};

use crate::model::{
    Author, ChannelKind, Landing, Message, MessageImage, MessageKind, Project, ProviderId, Role, Seat, Settings, Step, StepAct, StepKind, Task, TaskStatus,
    TeamSetup, Verdict, Waiting,
};
use crate::providers::Did;

pub use images::{MAX_DRAFT_IMAGES, MAX_DRAFT_IMAGE_BYTES, MAX_PROJECT_PICTURE_BYTES};

use channels::NewChannel;
use images::ImageCache;
use schema::{back_up, last_set_aside, move_aside, remove_old_database, Migration, Opening, BASELINE, FIRST_CHANNEL, FRESH_START_0_5_1, MIGRATIONS, SCHEMA};

type Result<T> = std::result::Result<T, String>;

/// Number of `prepare_cached` slots per SQLite connection (rusqlite defaults to 16, which thrashes on ~94 queries).
const STATEMENT_CACHE_CAPACITY: usize = 128;
/// How long before `opened_at` a folder must have last changed to be swept, for file systems with coarse times.
const SWEEP_MARGIN: Duration = Duration::from_secs(2);

static LOW_MEMORY: AtomicBool = AtomicBool::new(false);
#[cfg(any(target_os = "linux", test))]
const LOW_MEMORY_THRESHOLD_KIB: u64 = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SqliteProfile {
    writer_cache_kib: i64,
    writer_mmap_bytes: i64,
    wal_autocheckpoint: i64,
    journal_size_limit: i64,
    reader_cache_kib: i64,
    reader_mmap_bytes: i64,
    max_readers: usize,
}

const LOW_MEM_PROFILE: SqliteProfile = SqliteProfile {
    writer_cache_kib: -2000,
    writer_mmap_bytes: 0,
    wal_autocheckpoint: 400,
    journal_size_limit: 4_194_304,
    reader_cache_kib: -1000,
    reader_mmap_bytes: 0,
    max_readers: 2,
};

const STD_MEM_PROFILE: SqliteProfile = SqliteProfile {
    writer_cache_kib: -8000,
    writer_mmap_bytes: 67_108_864,
    wal_autocheckpoint: 1000,
    journal_size_limit: 16_777_216,
    reader_cache_kib: -4000,
    reader_mmap_bytes: 67_108_864,
    max_readers: 3,
};

fn sqlite_profile(low_mem: bool) -> SqliteProfile {
    if low_mem {
        LOW_MEM_PROFILE
    } else {
        STD_MEM_PROFILE
    }
}

/// Parses `MemTotal:` in KiB from Linux `/proc/meminfo` text.
#[cfg(any(target_os = "linux", test))]
fn parse_meminfo_kib(contents: &str) -> Option<u64> {
    contents.lines().find_map(|line| line.strip_prefix("MemTotal:")).and_then(|rest| rest.split_whitespace().next()).and_then(|num| num.parse::<u64>().ok())
}

fn detect_low_memory() -> bool {
    if let Some(val) = std::env::var_os("UMBRATIC_LOW_MEMORY") {
        return val == "1" || val.eq_ignore_ascii_case("true");
    }
    #[cfg(target_os = "linux")]
    if let Ok(contents) = std::fs::read_to_string("/proc/meminfo") {
        if let Some(total_kib) = parse_meminfo_kib(&contents) {
            return total_kib <= LOW_MEMORY_THRESHOLD_KIB;
        }
    }
    false
}

/// Enables or disables the low-memory SQLite profile (e.g. for `--server` mode on small hosts).
pub fn set_low_memory(on: bool) {
    LOW_MEMORY.store(on, Ordering::Relaxed);
}

/// Returns whether the low-memory profile is active via `set_low_memory`, `UMBRATIC_LOW_MEMORY=1`,
/// or automatic detection of <= 4 GiB total RAM on Linux.
pub fn low_memory() -> bool {
    LOW_MEMORY.load(Ordering::Relaxed) || detect_low_memory()
}

// ---- Public types

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeatState {
    Clean,
    Dirty,
}

impl SeatState {
    fn as_code(self) -> i64 {
        match self {
            SeatState::Clean => 0,
            SeatState::Dirty => 1,
        }
    }

    fn from_code(code: i64) -> Self {
        if code == 1 {
            SeatState::Dirty
        } else {
            SeatState::Clean
        }
    }
}

/// One step enqueued for asynchronous batched persistence by `Engine`'s background step writer.
pub struct QueuedStep {
    pub channel_id: String,
    pub run_id: String,
    pub handle: String,
    pub after: i64,
    pub at: i64,
    pub did: Did,
}

/// Deferred write portion of `channels.open` (`current` setting + `read_seq` / `unread_count`), executed after
/// returning the read-only payload so switching chats never waits behind the global SQLite writer mutex.
pub struct OpenChannelWrite {
    pub id: String,
    pub need_current: bool,
    pub need_read_seq: bool,
    pub max_seq: i64,
    pub has_unread: bool,
}

/// A project as stored.
#[derive(Clone, Debug, PartialEq)]
pub struct StoredProject {
    pub id: String,
    pub name: String,
    pub folder: Option<String>,
    pub extra_folders: Vec<String>,
    pub seed: String,
    pub picture: Option<String>,
    pub notes: String,
    pub created_at: i64,
}

impl From<&StoredProject> for Project {
    fn from(s: &StoredProject) -> Self {
        Project {
            id: s.id.clone(),
            name: s.name.clone(),
            folder: s.folder.clone(),
            extra_folders: s.extra_folders.clone(),
            seed: s.seed.clone(),
            picture: s.picture.clone(),
            notes: s.notes.clone(),
            created_at: s.created_at,
        }
    }
}

/// A channel or DM as stored. The engine adds what it knows live (who is working) before it reaches the interface.
#[expect(clippy::struct_excessive_bools, reason = "public fields read directly by concurrent engine.rs")]
#[derive(Clone)]
pub struct StoredChannel {
    pub id: String,
    pub project_id: String,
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
    /// The message the person would likely send next, as that reply suggests it (`team::suggestion`).
    pub suggestion: Option<String>,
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
    /// Until when its lead is paused at a usage limit, in milliseconds since 1970.
    pub paused_until: Option<i64>,
    /// The CLIs whose limits paused it.
    pub paused_by: Vec<ProviderId>,
    /// What the paused lead reads when it goes on: each item's text, and whether the person wrote it.
    pub paused_items: Vec<(String, bool)>,
    /// A chat (team channel or direct chat) put away: kept compressed with everything in it, but off the lists,
    /// the dots and the Board. Deleted 30 days after `archived_at`.
    pub archived: bool,
    /// When the chat was archived, in milliseconds since 1970, while it is archived.
    pub archived_at: Option<i64>,
    /// When the chat was last brought back from archive, in milliseconds since 1970.
    pub unarchived_at: Option<i64>,
    /// The folders its team may read and change besides `folder`, which stays the one it works and commits in.
    pub extra_folders: Vec<String>,
    /// Per-channel team setup (lead, workers, reviewer, review), or None to inherit the global default team.
    pub team: Option<TeamSetup>,
    /// A DM chat an automation made for itself: never one a new direct chat is made from.
    pub automation: bool,
    /// Whether what a usage limit paused in it goes on by itself once the limit resets.
    pub auto_continue: bool,
    /// Sequence number of the channel's newest message (0 before its first).
    pub last_seq: i64,
    pub created_at: i64,
}

/// Everything `Engine::snapshot` needs from SQLite, loaded under one connection lock.
#[derive(Clone)]
pub struct SnapshotData {
    pub settings: Arc<Settings>,
    pub team_setup: Arc<TeamSetup>,
    pub current: Option<String>,
    pub fresh_start: bool,
    pub projects: Vec<Arc<StoredProject>>,
    pub channels: Vec<Arc<StoredChannel>>,
    /// `channel_id -> set of provider strings` for channels holding saved lead CLI sessions.
    pub lead_sessions: Arc<HashMap<String, HashSet<String>>>,
    /// `channel_id -> earliest resumes_at` for channels with at least one paused task (`status = 5`).
    pub paused_tasks: Arc<HashMap<String, i64>>,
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

/// A kept "Always allow" rule stored in SQLite.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredApproval {
    pub id: String,
    pub kind: String,
    pub key: String,
    pub project_id: Option<String>,
    pub name: String,
    pub detail: Option<String>,
    pub icon: Option<String>,
    pub created_at: i64,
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

// ---- Author dictionary cache

// ---- Store

pub struct Store {
    /// Lazy pool of read-only SQLite connections in WAL mode so concurrent `add_step` / `post` writes from parallel
    /// workers never block UI reads (`open_channel`, `steps_page`, `snapshot_data`).
    /// Declared before `inner` so Rust drops readers first and lets `inner` run SQLite's final close WAL checkpoint.
    readers: RwLock<Vec<Mutex<Option<Connection>>>>,
    next_reader: AtomicUsize,
    file: PathBuf,
    profile: SqliteProfile,
    inner: Mutex<Connection>,
    /// Read-concurrent cache of snapshot metadata (`channels`, `settings`, `team_setup`, `current`, `lead_sessions`).
    /// Lock order: always acquire `inner` before `snapshot` write lock or `readers` write lock when mutating, so deadlocks are impossible.
    snapshot: RwLock<Option<Arc<SnapshotData>>>,
    /// Monotonic mutation counter so a concurrent WAL reader cold-fill never installs stale data over a newer write.
    snapshot_epoch: AtomicU64,
    /// In-memory cache of the normalized `authors` dictionary table so message & task queries avoid JSON parsing.
    authors: RwLock<HashMap<i64, Author>>,
    /// Channel ids whose `messages` and `steps` rows are currently packed inside `channel_archives`.
    packed: RwLock<HashSet<String>>,
    /// Cached canonical path of `images_dir` so image reads skip redundant `canonicalize` syscalls.
    canonical_images_dir: Mutex<Option<PathBuf>>,
    /// Bounded LRU cache of generated thumbnails keyed by `(canonical_path, max_px_bucket)`.
    image_cache: Mutex<ImageCache>,
    data_dir: PathBuf,
    images_dir: PathBuf,
    /// When `open` began. The orphan sweep only takes folders last changed before then, so a channel, run or image
    /// made while it runs in the background is never taken for an orphan.
    opened_at: SystemTime,
    /// Where the database went when it could not be read at open and a fresh one took its place.
    recovered: Option<PathBuf>,
}

impl Store {
    fn connect(file: &Path) -> rusqlite::Result<Connection> {
        let existed = std::fs::metadata(file).is_ok_and(|meta| meta.len() > 0);
        // The writer connection is already serialized behind `self.inner`, so `NO_MUTEX` skips redundant SQLite mutexes.
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let db = Connection::open_with_flags(file, flags)?;
        db.set_prepared_statement_cache_capacity(STATEMENT_CACHE_CAPACITY);
        let profile = sqlite_profile(low_memory());
        if !existed {
            db.execute_batch("pragma page_size = 8192; pragma auto_vacuum = incremental; pragma journal_mode = wal;")?;
        }
        db.execute_batch(&format!(
            "pragma synchronous = normal; pragma busy_timeout = 5000; pragma foreign_keys = on; pragma temp_store = memory;
             pragma cache_size = {}; pragma mmap_size = {}; pragma wal_autocheckpoint = {}; pragma journal_size_limit = {};",
            profile.writer_cache_kib, profile.writer_mmap_bytes, profile.wal_autocheckpoint, profile.journal_size_limit
        ))?;
        if existed {
            // Reads the file's header: one that is no database fails here.
            let mode: String = db.query_row("pragma journal_mode", [], |row| row.get(0))?;
            if !mode.eq_ignore_ascii_case("wal") {
                db.execute_batch("pragma journal_mode = wal;")?;
            }
        }
        Ok(db)
    }

    fn open_reader(file: &Path, profile: SqliteProfile) -> Result<Connection> {
        let reader = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(failed)?;
        reader.set_prepared_statement_cache_capacity(STATEMENT_CACHE_CAPACITY);
        reader
            .execute_batch(&format!(
                "pragma query_only = on; pragma busy_timeout = 5000; pragma temp_store = memory; pragma cache_size = {}; pragma mmap_size = {};",
                profile.reader_cache_kib, profile.reader_mmap_bytes
            ))
            .map_err(failed)?;
        Ok(reader)
    }

    /// Opens the database in `file`.
    ///
    /// - A brand-new one gets the baseline schema and every migration after it, and is marked as due its first
    ///   channel, which the app's engine makes with `add_first_channel`.
    /// - One at the baseline or after it is upgraded in place by the migrations it has not had, after a copy of it is
    ///   made in `backups/`; what it has is kept.
    /// - One from before the baseline is copied to `backups/` and replaced by a fresh one: nothing of it carries over,
    ///   and the worktrees its channels had are left to the background `cleanup_orphans`.
    /// - One that cannot be read as a database is moved to `backups/corrupt-<ms>.sqlite` and replaced by a fresh one;
    ///   `recovered` says so.
    /// - One of a newer schema is refused.
    pub fn open(file: &Path) -> Result<Store> {
        Self::open_with(file, MIGRATIONS)
    }

    /// `open`, with the migrations after the baseline given.
    fn open_with(file: &Path, migrations: &[Migration]) -> Result<Store> {
        let opened_at = SystemTime::now();
        let (db, recovered) = match Self::ready(file, migrations) {
            Ok(db) => (db, None),
            Err(Opening::Failed(error)) => return Err(error),
            Err(Opening::Unreadable(error)) => {
                let aside = move_aside(file)?;
                crate::log_warn!("store", "could not read the database ({error}); moved it to {} and started afresh", aside.display());
                match Self::ready(file, migrations) {
                    Ok(db) => (db, Some(aside)),
                    Err(Opening::Failed(error)) => return Err(error),
                    Err(Opening::Unreadable(error)) => return Err(failed(error)),
                }
            }
        };
        let packed = load_packed_ids(&db)?;
        let data_dir = file.parent().unwrap_or_else(|| Path::new(".")).to_path_buf();
        let profile = sqlite_profile(low_memory());
        let mut reader_slots = Vec::with_capacity(profile.max_readers);
        reader_slots.push(Mutex::new(Some(Self::open_reader(file, profile)?)));
        for _ in 1..profile.max_readers {
            reader_slots.push(Mutex::new(None));
        }
        Ok(Store {
            readers: RwLock::new(reader_slots),
            next_reader: AtomicUsize::new(0),
            file: file.to_path_buf(),
            profile,
            inner: Mutex::new(db),
            snapshot: RwLock::new(None),
            snapshot_epoch: AtomicU64::new(0),
            authors: RwLock::new(HashMap::new()),
            packed: RwLock::new(packed),
            canonical_images_dir: Mutex::new(None),
            image_cache: Mutex::new(ImageCache::default()),
            images_dir: data_dir.join("images"),
            data_dir,
            opened_at,
            recovered,
        })
    }

    /// Connects to `file` and brings what it holds to the newest schema.
    fn ready(file: &Path, migrations: &[Migration]) -> std::result::Result<Connection, Opening> {
        let target = BASELINE + migrations.len() as i64;
        let mut db = Self::connect(file)?;
        let version: i64 = db.query_row("pragma user_version", [], |row| row.get(0))?;
        if version > target {
            return Err(Opening::Failed(format!("This data was saved by a newer version of Umbratic (schema v{version}). Update Umbratic to open it.")));
        }
        // Reads the schema's pages: a file whose schema is damaged fails here.
        let tables: i64 = db.query_row("select count(*) from sqlite_master where type = 'table'", [], |row| row.get(0))?;
        if version < BASELINE {
            if tables > 0 {
                if !back_up(&db, file, version) {
                    return Err(Opening::Failed(format!(
                        "Umbratic could not back up its data from an earlier version (schema v{version}) before replacing it."
                    )));
                }
                drop(db);
                remove_old_database(file)?;
                // The worktrees its channels had are orphans now: the background sweep after the engine
                // listens (`cleanup_orphans`) removes them, so a large folder never delays the start.
                crate::log_info!("store", "replaced the schema v{version} database with a fresh v{target} one");
                db = Self::connect(file)?;
            }
            let tx = db.unchecked_transaction()?;
            tx.execute_batch(SCHEMA)?;
            // A fresh database starts with nothing in it, so it is due a first channel.
            tx.execute("insert into settings (key, value) values (?1, 'due')", [FIRST_CHANNEL])?;
            for migration in migrations {
                migration(&tx)?;
            }
            tx.execute_batch(&format!("pragma user_version = {target};"))?;
            tx.commit()?;
        } else if version < target {
            if !back_up(&db, file, version) {
                return Err(Opening::Failed(format!("Umbratic could not back up its data (schema v{version}) before upgrading it.")));
            }
            let tx = db.unchecked_transaction()?;
            for migration in &migrations[(version - BASELINE) as usize..] {
                migration(&tx)?;
            }
            tx.execute_batch(&format!("pragma user_version = {target};"))?;
            tx.commit()?;
            let _ = db.execute_batch("pragma optimize;");
            crate::log_info!("store", "brought the schema v{version} database to v{target}");
        }
        // No worker survives a restart: only take the write lock if a task was left `working`.
        let has_working: bool = db.query_row("select exists(select 1 from tasks where status = 0 and status in (0, 5, 6, 7))", [], |row| row.get(0))?;
        if has_working {
            db.execute("update tasks set status = 4 where status = 0", [])?;
        }
        Ok(db)
    }

    /// Where the database went when it could not be read at open and a fresh one took its place.
    pub fn recovered(&self) -> Option<&Path> {
        self.recovered.as_deref()
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn with_reader<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let slots = self.readers.read().unwrap_or_else(|p| p.into_inner());
        let idx = self.next_reader.fetch_add(1, Ordering::Relaxed) % slots.len();
        let mut slot = slots.iter().find_map(|m| m.try_lock().ok()).unwrap_or_else(|| slots[idx].lock().unwrap_or_else(|p| p.into_inner()));
        let conn = match slot.as_mut() {
            Some(conn) => conn,
            None => slot.insert(Self::open_reader(&self.file, self.profile)?),
        };
        f(conn)
    }

    fn snapshot_read(&self) -> RwLockReadGuard<'_, Option<Arc<SnapshotData>>> {
        self.snapshot.read().unwrap_or_else(|p| p.into_inner())
    }

    /// Invalidates the cached snapshot and bumps `snapshot_epoch` so concurrent cold readers never install stale data.
    fn invalidate_snapshot(&self) {
        self.snapshot_epoch.fetch_add(1, Ordering::AcqRel);
        *self.snapshot.write().unwrap_or_else(|p| p.into_inner()) = None;
    }

    /// Reclaims freed SQLite pages when the freelist has accumulated pages (e.g. after deleting folders/channels
    /// or pruning old steps), keeping `umbratic.sqlite` compact on disk.
    fn reclaim_freelist(db: &Connection, max_pages: Option<i64>) {
        let freelist: i64 = db.query_row("pragma freelist_count", [], |row| row.get(0)).unwrap_or(0);
        if freelist <= 0 {
            return;
        }
        let sql = format!("pragma incremental_vacuum({})", max_pages.unwrap_or(0));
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
        let readers = self.readers.write().unwrap_or_else(|p| p.into_inner());
        Self::reclaim_freelist(&db, None);
        for slot in readers.iter() {
            if let Some(conn) = slot.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
                let _ = conn.execute_batch("pragma shrink_memory;");
            }
        }
        let _ = db.execute_batch("pragma optimize; pragma wal_checkpoint(truncate); pragma shrink_memory;");
        crate::log_debug!("store", "checkpointed and optimized database on shutdown");
    }

    /// Removes orphaned image, worktree and scratch folders inside Umbratic's own data folder whose channel no longer
    /// exists in SQLite (for example after an interrupted deletion or crash, or the worktrees of a database of an
    /// earlier schema that was replaced). Safe to run in the background while channels and runs are made: only folders
    /// last changed before this store was opened are taken, and a folder made since is never one of those.
    ///
    /// What was there when a database that could not be read was set aside is left alone, for as long as that database
    /// is kept in `backups/`: its chats are not in this one, and their worktrees may hold work saved nowhere else.
    pub fn cleanup_orphans(&self) -> usize {
        self.cleanup_orphans_before(self.opened_at.checked_sub(SWEEP_MARGIN).unwrap_or(UNIX_EPOCH))
    }

    /// `cleanup_orphans` for the folders last changed before `before`.
    fn cleanup_orphans_before(&self, before: SystemTime) -> usize {
        let (live_channels, live_projects) = self
            .with_reader(|db| {
                let read_ids = |sql: &str| -> HashSet<String> {
                    db.prepare_cached(sql)
                        .and_then(|mut s| Ok(s.query_map([], |r| r.get::<_, String>(0))?.filter_map(std::result::Result::ok).collect()))
                        .unwrap_or_default()
                };
                Ok((read_ids("select id from channels"), read_ids("select id from projects")))
            })
            .unwrap_or_default();
        let set_aside = last_set_aside(&self.data_dir.join("backups"));
        let mut removed = 0usize;
        // Up to 0.5.5, pages read from the person's Claude account were kept here.
        remove_own_folder(&self.data_dir.join("artifacts"), &self.data_dir.join("artifacts/claude"));
        // `tmp` holds the temporary folders of sandboxed turns (`sandbox.rs`), named for no channel: one left by an engine
        // that stopped is old.
        for sub in ["images", "worktrees", "scratch", "automations", "tmp"] {
            let root = self.data_dir.join(sub);
            let Ok(entries) = std::fs::read_dir(&root) else { continue };
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else { continue };
                let old = entry.metadata().and_then(|m| m.modified()).is_ok_and(|t| t < before && (sub == "tmp" || set_aside.is_none_or(|at| t > at)));
                let kept = live_channels.contains(&name) || (sub == "images" && live_projects.contains(&name));
                if old && !kept {
                    remove_own_folder(&root, &path);
                    removed += 1;
                }
            }
        }
        if removed > 0 {
            crate::log_info!("store", "cleaned up {removed} orphaned folder(s)");
        }
        removed
    }

    /// The scratch folder of a channel with no folder of its own: `<data_dir>/scratch/<id>`.
    pub fn scratch(&self, id: &str) -> PathBuf {
        self.data_dir.join("scratch").join(id)
    }

    /// Where a chat's automations keep what their later runs need: `<data_dir>/automations/<id>`, made by the first run.
    pub fn automation_files(&self, id: &str) -> PathBuf {
        self.data_dir.join("automations").join(id)
    }

    /// Loads everything `Engine::snapshot` needs without ever acquiring the SQLite writer lock:
    /// cache hits take a shared read lock (zero SQLite I/O), and misses read on a WAL reader connection.
    pub fn snapshot_data(&self, settings_key: &str, current_key: &str) -> Result<Arc<SnapshotData>> {
        if let Some(cached) = self.snapshot_read().as_ref() {
            return Ok(Arc::clone(cached));
        }
        let epoch = self.snapshot_epoch.load(Ordering::Acquire);
        let data = self.with_reader(|db| {
            let (settings, team_setup, current, fresh_start) = load_snapshot_settings(db, settings_key, current_key)?;
            let projects = Self::projects_in(db)?.into_iter().map(Arc::new).collect();
            let channels = Self::channels_in(db)?.into_iter().map(Arc::new).collect();
            let mut lead_sessions: HashMap<String, HashSet<String>> = HashMap::new();
            for (ch, prov) in
                query_all(db, "select channel_id, provider from sessions where handle = 'lead'", [], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            {
                lead_sessions.entry(ch).or_default().insert(prov);
            }
            let paused_tasks = Self::paused_task_channels_in(db)?;
            Ok(Arc::new(SnapshotData {
                settings: Arc::new(settings),
                team_setup: Arc::new(team_setup),
                current,
                fresh_start,
                projects,
                channels,
                lead_sessions: Arc::new(lead_sessions),
                paused_tasks: Arc::new(paused_tasks),
            }))
        })?;
        let mut guard = self.snapshot.write().unwrap_or_else(|p| p.into_inner());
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
        Ok(Arc::new(self.setting(team_key)?.and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default()))
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        self.with_reader(|db| {
            db.prepare_cached("select value from settings where key = ?1").map_err(failed)?.query_row([key], |r| r.get(0)).optional().map_err(failed)
        })
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        let db = self.lock();
        db.prepare_cached("insert into settings (key, value) values (?1, ?2) on conflict (key) do update set value = excluded.value")
            .map_err(failed)?
            .execute(params![key, value])
            .map_err(failed)?;
        if matches!(key, "current" | "team" | "settings") {
            self.invalidate_snapshot();
        }
        Ok(())
    }

    pub fn set_settings(&self, key: &str, settings: &Settings) -> Result<()> {
        let serialized = serde_json::to_string(settings).map_err(|e| e.to_string())?;
        self.set_setting(key, &serialized)
    }

    /// Wipes every table, vacuums the database compactly, removes old owned data folders (including backups, images,
    /// pictures, scratch, worktrees, automations, skills, and tmp), and creates a fresh `default_project` (without a
    /// folder) holding one empty chat named `chat_name`.
    pub fn reset_all(&self, default_project: &str, chat_name: &str, current_key: &str) -> Result<(StoredProject, StoredChannel)> {
        let db = self.lock();
        let _readers = self.readers.write().unwrap_or_else(|p| p.into_inner());
        {
            let tx = db.unchecked_transaction().map_err(failed)?;
            tx.execute_batch(
                "delete from automations; delete from worktree_seats; delete from agent_last_steps; delete from steps;
                 delete from sessions; delete from tasks; delete from messages; delete from channel_draft_images;
                 delete from channel_archives; delete from approvals; delete from channels; delete from projects;
                 delete from authors; delete from settings;",
            )
            .map_err(failed)?;
            tx.commit().map_err(failed)?;
        }
        let _ = db.execute_batch("vacuum; pragma wal_checkpoint(truncate); pragma optimize;");
        self.packed.write().unwrap_or_else(|p| p.into_inner()).clear();
        *self.canonical_images_dir.lock().unwrap_or_else(|p| p.into_inner()) = None;
        self.image_cache.lock().unwrap_or_else(|p| p.into_inner()).clear();
        for sub in ["artifacts", "backups", "images", "pictures", "scratch", "worktrees", "automations", "skills", "tmp"] {
            let folder = self.data_dir.join(sub);
            if folder.exists() {
                remove_own_folder(&self.data_dir, &folder);
            }
        }
        let (project, inserted) = {
            let tx = db.unchecked_transaction().map_err(failed)?;
            let pair = self.insert_default_project_and_chat(&tx, default_project, chat_name)?;
            exec(&tx, "insert or replace into settings (key, value) values (?1, ?2)", params![current_key, &pair.1.id])?;
            tx.commit().map_err(failed)?;
            pair
        };
        self.authors.write().unwrap_or_else(|p| p.into_inner()).clear();
        self.invalidate_snapshot();
        Ok((project, inserted))
    }

    pub(super) fn insert_default_project_and_chat(&self, tx: &Connection, project_name: &str, chat_name: &str) -> Result<(StoredProject, StoredChannel)> {
        let (project_id, seed, created_at, chat_id) = (random_id(8), random_id(8), now(), random_id(8));
        std::fs::create_dir_all(self.scratch(&chat_id)).map_err(|error| format!("Could not make a scratch folder: {error}."))?;
        exec(
            tx,
            "insert into projects (id, name, folder, extra_folders, seed, picture, created_at) values (?1, ?2, null, '[]', ?3, null, ?4)",
            params![project_id, project_name, seed, created_at],
        )?;
        let chat = Self::insert_channel(
            tx,
            NewChannel {
                id: chat_id,
                project_id: &project_id,
                kind: ChannelKind::Channel,
                name: chat_name,
                folder: None,
                model: None,
                worktree: false,
                automation: false,
            },
        )?;
        let project = StoredProject {
            id: project_id,
            name: project_name.to_owned(),
            folder: None,
            extra_folders: Vec::new(),
            seed,
            picture: None,
            notes: String::new(),
            created_at,
        };
        Ok((project, chat))
    }

    // ---- Author dictionary helpers

    fn resolve_author_in_tx(&self, tx: &Connection, author: &Author) -> Result<i64> {
        let (role, provider, effort) = (role_code(author.role), provider_code(author.provider), author.effort.as_deref().unwrap_or(""));
        exec(
            tx,
            "insert or ignore into authors (name, role, provider, model, effort) values (?1, ?2, ?3, ?4, ?5)",
            params![author.name, role, provider, author.model, effort],
        )?;
        let id: i64 = tx
            .prepare_cached("select id from authors where name = ?1 and role = ?2 and provider = ?3 and model = ?4 and effort = ?5")
            .map_err(failed)?
            .query_row(params![author.name, role, provider, author.model, effort], |r| r.get(0))
            .map_err(failed)?;
        self.authors.write().unwrap_or_else(|p| p.into_inner()).entry(id).or_insert_with(|| Author { speed: None, ..author.clone() });
        Ok(id)
    }

    fn author_by_id(&self, db: &Connection, author_id: i64, speed: Option<f64>) -> rusqlite::Result<Author> {
        if let Some(template) = self.authors.read().unwrap_or_else(|p| p.into_inner()).get(&author_id) {
            return Ok(template.clone().at(speed));
        }
        let template: Author = db.prepare_cached("select name, role, provider, model, effort from authors where id = ?1")?.query_row([author_id], |row| {
            let effort: String = row.get(4)?;
            Ok(Author {
                name: row.get(0)?,
                role: role_from_code(row.get(1)?),
                provider: provider_from_code(row.get(2)?),
                model: row.get(3)?,
                effort: (!effort.is_empty()).then_some(effort),
                speed: None,
            })
        })?;
        self.authors.write().unwrap_or_else(|p| p.into_inner()).insert(author_id, template.clone());
        Ok(template.at(speed))
    }

    #[cfg(test)]
    pub(crate) fn exec_test_sql(&self, sql: &str) {
        self.lock().execute_batch(sql).unwrap();
    }

    #[cfg(test)]
    pub(crate) fn invalidate_snapshot_for_test(&self) {
        let _db = self.lock();
        self.invalidate_snapshot();
    }
}

fn load_packed_ids(db: &Connection) -> Result<HashSet<String>> {
    let has_table: bool =
        db.query_row("select exists(select 1 from sqlite_master where type = 'table' and name = 'channel_archives')", [], |r| r.get(0)).map_err(failed)?;
    if !has_table {
        return Ok(HashSet::new());
    }
    let mut stmt = db.prepare("select channel_id from channel_archives").map_err(failed)?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(failed)?;
    rows.collect::<rusqlite::Result<_>>().map_err(failed)
}

// ---- Enum code tables and small utilities

macro_rules! code_map {
    ($to:ident, $from:ident, $ty:ty, default $def:expr, [ $( $var:path => $code:literal ),+ $(,)? ]) => {
        fn $to(v: $ty) -> i64 {
            match v { $( $var => $code, )+ }
        }
        fn $from(code: i64) -> $ty {
            match code { $( $code => $var, )+ _ => $def }
        }
    };
    ($to:ident, $from:ident, opt $ty:ty, [ $( $var:path => $code:literal ),+ $(,)? ]) => {
        fn $to(v: $ty) -> i64 {
            match v { $( $var => $code, )+ }
        }
        fn $from(code: i64) -> Option<$ty> {
            match code { $( $code => Some($var), )+ _ => None }
        }
    };
}

code_map!(role_code, role_from_code, Role, default Role::Lead, [Role::Lead => 0, Role::Worker => 1, Role::Reviewer => 2]);
code_map!(provider_code, provider_from_code, ProviderId, default ProviderId::Claude, [
    ProviderId::Claude => 0, ProviderId::Codex => 1, ProviderId::Antigravity => 2, ProviderId::Grok => 3, ProviderId::OpenCode => 4,
]);
code_map!(message_kind_code, message_kind_from_code, MessageKind, default MessageKind::Message, [
    MessageKind::Message => 0, MessageKind::Task => 1, MessageKind::Report => 2, MessageKind::Review => 3,
    MessageKind::Error => 4, MessageKind::Moved => 5, MessageKind::Skill => 6, MessageKind::Automation => 7, MessageKind::Scheduled => 8,
]);
code_map!(verdict_code, verdict_from_code, opt Verdict, [Verdict::Pass => 0, Verdict::Fail => 1]);
code_map!(task_status_code, task_status_from_code, TaskStatus, default TaskStatus::Stopped, [
    TaskStatus::Working => 0, TaskStatus::Waiting => 1, TaskStatus::Done => 2, TaskStatus::Failed => 3,
    TaskStatus::Stopped => 4, TaskStatus::Paused => 5, TaskStatus::Queued => 6, TaskStatus::Reviewing => 7,
]);
code_map!(step_kind_code, step_kind_from_code, StepKind, default StepKind::Text, [StepKind::Text => 0, StepKind::Tool => 1, StepKind::Output => 2]);
code_map!(step_act_code, step_act_from_code, opt StepAct, [
    StepAct::Read => 0, StepAct::Edit => 1, StepAct::Run => 2, StepAct::Search => 3, StepAct::Web => 4,
    StepAct::Agent => 5, StepAct::AgentDone => 6, StepAct::TaskAdded => 7, StepAct::TaskStarted => 8,
    StepAct::TaskCompleted => 9, StepAct::Other => 10,
]);
code_map!(channel_kind_code, channel_kind_from_code, ChannelKind, default ChannelKind::Channel, [ChannelKind::Channel => 0, ChannelKind::Dm => 1]);

fn waiting_code(waiting: Waiting) -> i64 {
    match waiting {
        Waiting::Question => 0,
        Waiting::Stopped => 1,
        Waiting::Limit => unreachable!("worked out from the pause, never stored"),
    }
}

fn waiting_from_code(code: i64) -> Option<Waiting> {
    match code {
        0 => Some(Waiting::Question),
        1 => Some(Waiting::Stopped),
        _ => None,
    }
}

fn exec(db: &Connection, sql: &str, p: impl rusqlite::Params) -> Result<usize> {
    db.prepare_cached(sql).map_err(failed)?.execute(p).map_err(failed)
}

fn query_all<T>(db: &Connection, sql: &str, p: impl rusqlite::Params, map: impl FnMut(&Row) -> rusqlite::Result<T>) -> Result<Vec<T>> {
    let mut stmt = db.prepare_cached(sql).map_err(failed)?;
    let rows = stmt.query_map(p, map).map_err(failed)?;
    rows.collect::<rusqlite::Result<_>>().map_err(failed)
}

fn query_opt<T>(db: &Connection, sql: &str, p: impl rusqlite::Params, map: impl FnOnce(&Row) -> rusqlite::Result<T>) -> Result<Option<T>> {
    db.prepare_cached(sql).map_err(failed)?.query_row(p, map).optional().map_err(failed)
}

fn load_snapshot_settings(db: &Connection, settings_key: &str, current_key: &str) -> Result<(Settings, TeamSetup, Option<String>, bool)> {
    let (mut settings, mut team_setup, mut current, mut fresh_start) = (Settings::default(), TeamSetup::default(), None, false);
    let pairs =
        query_all(db, "select key, value from settings where key in (?1, ?2, 'team', ?3)", params![settings_key, current_key, FRESH_START_0_5_1], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
    for (key, raw) in pairs {
        if key == settings_key {
            if let Ok(parsed) = serde_json::from_str(&raw) {
                settings = parsed;
            }
        } else if key == current_key {
            current = Some(raw);
        } else if key == "team" {
            if let Ok(parsed) = serde_json::from_str(&raw) {
                team_setup = parsed;
            }
        } else if key == FRESH_START_0_5_1 {
            fresh_start = raw == "due";
        }
    }
    Ok((settings, team_setup, current, fresh_start))
}

#[expect(clippy::needless_pass_by_value, reason = "passed directly to Result::map_err")]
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
    let mut out = String::with_capacity(bytes * 2);
    for byte in raw {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn parse_task_id(raw: &str) -> Option<i64> {
    raw.parse::<i64>().ok().filter(|&id| id > 0)
}

fn encode_recipients(recipients: &[String]) -> String {
    recipients.join(",")
}

fn decode_recipients(raw: &str) -> Vec<String> {
    if raw.is_empty() {
        Vec::new()
    } else if !raw.contains(',') {
        vec![raw.to_owned()]
    } else {
        raw.split(',').map(str::to_owned).collect()
    }
}

fn col_str<'a>(row: &'a Row, idx: usize) -> rusqlite::Result<&'a str> {
    row.get_ref(idx)?.as_str().map_err(|err| rusqlite::Error::FromSqlConversionFailure(idx, rusqlite::types::Type::Text, Box::new(err)))
}

fn col_opt_str<'a>(row: &'a Row, idx: usize) -> rusqlite::Result<Option<&'a str>> {
    row.get_ref(idx)?.as_str_or_null().map_err(|err| rusqlite::Error::FromSqlConversionFailure(idx, rusqlite::types::Type::Text, Box::new(err)))
}

pub(crate) fn encode_base64(input: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(input)
}

pub(crate) fn decode_base64(input: &str) -> Result<Vec<u8>> {
    let cleaned: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    base64::engine::general_purpose::STANDARD.decode(&cleaned).map_err(|_| "The pasted image data is not valid base64.".to_owned())
}

pub(crate) fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let hex = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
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

/// Converts macOS pasteboard TIFF/BMP screenshots to PNG using built-in `sips` so every CLI and image view accepts them.
#[cfg(target_os = "macos")]
fn convert_to_png(dir: &Path, bytes: &[u8]) -> Option<Vec<u8>> {
    let stamp = random_id(6);
    let (src, dst) = (dir.join(format!(".tmp-{stamp}.img")), dir.join(format!(".tmp-{stamp}.png")));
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
    let png = ok.then(|| std::fs::read(&dst).ok()).flatten();
    let _ = std::fs::remove_file(&src);
    let _ = std::fs::remove_file(&dst);
    png.filter(|out| !out.is_empty())
}

#[cfg(not(target_os = "macos"))]
fn convert_to_png(_dir: &Path, _bytes: &[u8]) -> Option<Vec<u8>> {
    None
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
