//! What Umbratic keeps between launches: channels and DMs, every message, what each agent did in its turns, and
//! each agent's CLI session. One SQLite file in the data folder.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use crate::model::{
    Author, Automation, ChannelKind, ImageAttachment, Landing, Message, MessageImage, MessageKind, Project, ProviderId, Role, Seat, Settings, Step, StepAct,
    StepKind, Task, TaskLanding, TaskStatus, TeamSetup, Verdict, Waiting, ANSWERS, AUTOMATION, LEAD, USER,
};
use crate::providers::{Did, Seen, STEP_PICTURE_BYTES};
use crate::team;

/// The schema 0.3.2 started from. A database older than it is backed up and replaced by a fresh one; from it on,
/// upgrades keep what a database has.
const BASELINE: i64 = 29;
const MAX_SCHEMA_BACKUPS: usize = 3;

static LOW_MEMORY: AtomicBool = AtomicBool::new(false);
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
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

fn sqlite_profile(low_mem: bool) -> SqliteProfile {
    if low_mem {
        SqliteProfile {
            writer_cache_kib: -2000,
            writer_mmap_bytes: 0,
            wal_autocheckpoint: 400,
            journal_size_limit: 4_194_304,
            reader_cache_kib: -1000,
            reader_mmap_bytes: 0,
            max_readers: 2,
        }
    } else {
        SqliteProfile {
            writer_cache_kib: -8000,
            writer_mmap_bytes: 67_108_864,
            wal_autocheckpoint: 1000,
            journal_size_limit: 16_777_216,
            reader_cache_kib: -4000,
            reader_mmap_bytes: 67_108_864,
            max_readers: 3,
        }
    }
}

/// Parses `MemTotal:` in KiB from Linux `/proc/meminfo` text.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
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

/// The tables of the baseline schema, v29. Never change it: a change to the schema is a new entry in `MIGRATIONS`,
/// which a fresh database runs after it as an upgraded one does.
const SCHEMA: &str = "
create table authors (
  id integer primary key,
  name text not null,
  role integer not null check (role between 0 and 2),
  provider integer not null check (provider between 0 and 4),
  model text not null,
  effort text not null default '',
  unique (name, role, provider, model, effort)
) strict;
create table channels (
  id text primary key,
  kind integer not null check (kind between 0 and 1),
  name text not null,
  folder text,
  model text,
  worktree integer not null default 0 check (worktree in (0, 1)),
  draft text,
  has_draft_images integer not null default 0 check (has_draft_images in (0, 1)),
  read_seq integer not null default 0,
  last_seq integer not null default 0,
  unread_count integer not null default 0,
  replied_at integer,
  waiting integer check (waiting between 0 and 1),
  question text,
  branch text,
  base_branch text,
  base_commit text,
  landing text,
  session_boundary_seq integer not null default 0,
  notes text not null default '',
  paused_until integer,
  paused_by text,
  paused_items text,
  archived integer not null default 0 check (archived in (0, 1)),
  extra_folders text not null default '[]',
  team text,
  last_task_id integer not null default 0,
  step_count integer not null default 0,
  created_at integer not null
) strict;
create table channel_draft_images (
  channel_id text primary key references channels(id) on delete cascade,
  data text not null
) strict, without rowid;
create table messages (
  id text primary key,
  channel_id text not null references channels(id) on delete cascade,
  run_id text not null,
  seq integer not null,
  sender text not null,
  recipients text not null,
  kind integer not null check (kind between 0 and 8),
  main integer not null check (main in (0, 1)),
  body text not null,
  verdict integer check (verdict between 0 and 1),
  author_id integer references authors(id),
  author_speed real,
  at integer not null,
  images text,
  thread integer
) strict;
create unique index messages_by_channel on messages (channel_id, seq);
create index messages_main on messages (channel_id, seq) where main = 1;
create index messages_main_sender on messages (channel_id, sender, seq) where main = 1;
create index messages_by_thread on messages (channel_id, thread, seq) where thread is not null;
create table tasks (
  channel_id text not null references channels(id) on delete cascade,
  id integer not null,
  handle text not null,
  title text not null,
  status integer not null check (status between 0 and 5),
  writes integer not null check (writes in (0, 1)),
  request text not null,
  author_id integer not null references authors(id),
  author_speed real,
  replies integer not null default 0,
  root_seq integer not null default 0,
  session text,
  worktree text,
  base text,
  reviews integer not null default 0,
  land_from text,
  land_to text,
  landing text,
  resumes_at integer,
  seat text,
  skills text,
  created_at integer not null,
  updated_at integer not null,
  primary key (channel_id, id)
) strict, without rowid;
create index tasks_board_open on tasks (updated_at desc) where status in (0, 1, 5);
create index tasks_board_done on tasks (updated_at desc) where status in (2, 3, 4);
create index tasks_by_status on tasks (status) where status in (0, 5);
create table sessions (
  channel_id text not null references channels(id) on delete cascade,
  handle text not null,
  provider text not null,
  session text not null,
  model text not null default '',
  roster text,
  primary key (channel_id, handle, provider)
) strict, without rowid;
create index sessions_lead on sessions (channel_id, provider) where handle = 'lead';
create table steps (
  id integer primary key,
  channel_id text not null references channels(id) on delete cascade,
  run_id text not null,
  handle text not null,
  after_seq integer not null,
  kind integer not null check (kind between 0 and 2),
  body text not null,
  detail text,
  at integer not null,
  call_id text,
  within_call text,
  act integer check (act between 0 and 10),
  images text
) strict;
create index steps_by_agent on steps (channel_id, run_id, handle, id);
create index steps_by_channel_id on steps (channel_id, id);
create table agent_last_steps (
  channel_id text not null references channels(id) on delete cascade,
  handle text not null,
  step_id integer not null,
  run_id text not null,
  after_seq integer not null,
  body text not null,
  detail text,
  at integer not null,
  call_id text,
  within_call text,
  act integer check (act between 0 and 10),
  images text,
  primary key (channel_id, handle)
) strict, without rowid;
create table worktree_seats (
  channel_id text not null references channels(id) on delete cascade,
  handle text not null,
  state integer not null check (state between 0 and 1),
  last_commit text,
  primary key (channel_id, handle)
) strict, without rowid;
create table automations (
  id text primary key,
  channel_id text not null references channels(id) on delete cascade,
  title text not null,
  prompt text not null,
  schedule text not null,
  skills text not null,
  next_run integer not null,
  last_run integer,
  paused integer not null default 0 check (paused in (0, 1)),
  created_at integer not null
) strict;
create index automations_by_channel on automations (channel_id);
create table settings (
  key text primary key,
  value text not null
) strict, without rowid;
";

/// One step of the schema: brings a database from the version before it to the one after, inside the transaction
/// all the pending steps share.
type Migration = fn(&rusqlite::Transaction<'_>) -> rusqlite::Result<()>;

/// The steps after the baseline, in order: the first brings v29 to v30, the next v30 to v31. Only ever append. Before
/// any of them runs on a database that has data, it is copied whole to `backups/`.
const MIGRATIONS: &[Migration] = &[
    |tx| {
        // v30: widen tasks.status check constraint to include Queued (6) and Reviewing (7) and refresh partial indexes.
        tx.execute_batch(
            "create table tasks_new (
           channel_id text not null references channels(id) on delete cascade,
           id integer not null,
           handle text not null,
           title text not null,
           status integer not null check (status between 0 and 7),
           writes integer not null check (writes in (0, 1)),
           request text not null,
           author_id integer not null references authors(id),
           author_speed real,
           replies integer not null default 0,
           root_seq integer not null default 0,
           session text,
           worktree text,
           base text,
           reviews integer not null default 0,
           land_from text,
           land_to text,
           landing text,
           resumes_at integer,
           seat text,
           skills text,
           created_at integer not null,
           updated_at integer not null,
           primary key (channel_id, id)
         ) strict, without rowid;
         insert into tasks_new select * from tasks;
         drop table tasks;
         alter table tasks_new rename to tasks;
         create index tasks_board_open on tasks (updated_at desc) where status in (0, 1, 5, 6, 7);
         create index tasks_board_done on tasks (updated_at desc) where status in (2, 3, 4);
         create index tasks_by_status on tasks (status) where status in (0, 5, 6, 7);",
        )
    },
    |tx| {
        // v31: optional single-model runner for automations (null = channel's team).
        tx.execute_batch("alter table automations add column model text;")
    },
    |tx| {
        // v32: the DM channel id an automation last ran in (null = team channel or never ran).
        tx.execute_batch("alter table automations add column last_channel_id text;")
    },
    |tx| {
        // v33: a chat an automation made says so itself (channels.automation), for it stays one after the automation
        // is gone. Marked are the chats whose first message an automation wrote, and empty ones an automation points
        // to. A chat the person began, which an automation once ran in, stays theirs.
        tx.execute_batch(
            "alter table channels add column automation integer not null default 0 check (automation in (0, 1));
             update channels set automation = 1 where kind = 1 and (
               (select sender from messages where channel_id = channels.id and main = 1 order by seq limit 1) = 'automation'
               or (id in (select last_channel_id from automations where last_channel_id is not null)
                   and not exists (select 1 from messages where channel_id = channels.id and main = 1)));",
        )
    },
    |tx| {
        // v34: where the person put a channel among the channels (null = after those put somewhere, by age).
        tx.execute_batch("alter table channels add column position integer;")
    },
    migrate_v35,
    migrate_v36,
    |tx| {
        // v37: the message the person would likely send next, as the lead's latest reply suggests it.
        tx.execute_batch("alter table channels add column suggestion text;")
    },
    |tx| {
        // v38: partial index for `files_touched` so opening files outside a project skips non-read/edit steps.
        tx.execute_batch("create index steps_files_touched on steps (channel_id, id desc) where act in (0, 1) and detail is not null;")
    },
    |tx| {
        // v39: mark databases upgraded from before 0.5.1 as due the one-time clean-slate disclaimer when they already
        // hold projects or chats. A brand-new database has `first_channel = 'due'` and skips it.
        let fresh: bool = tx.query_row("select exists(select 1 from settings where key = 'first_channel')", [], |row| row.get(0))?;
        if !fresh {
            let has_data: bool = tx.query_row("select exists(select 1 from projects) or exists(select 1 from channels)", [], |row| row.get(0))?;
            if has_data {
                tx.execute("insert or replace into settings (key, value) values ('fresh_start_0_5_1', 'due')", [])?;
            }
        }
        Ok(())
    },
    migrate_v40,
    migrate_v41,
    migrate_v42,
];

/// v40: auto-archive timestamps (`archived_at`, `unarchived_at`) and compressed archive storage (`channel_archives`).
/// Chats already archived count as archived at the moment of migration so none is deleted right after an update.
fn migrate_v40(tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "alter table channels add column archived_at integer;
         alter table channels add column unarchived_at integer;
         create table channel_archives (
           channel_id text primary key references channels(id) on delete cascade,
           format integer not null,
           data blob not null,
           packed_at integer not null
         ) strict, without rowid;",
    )?;
    tx.execute("update channels set archived_at = ?1 where archived = 1 and archived_at is null", [now()])?;
    Ok(())
}

/// v41: covering partial index for `tasks_by_status` so `paused_task_channels`, `open_task_channel_ids`, and
/// `has_working_tasks` avoid full-table scans on `tasks`.
fn migrate_v41(tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "drop index if exists tasks_by_status;
         create index tasks_by_status on tasks (status, channel_id, resumes_at) where status in (0, 5, 6, 7);",
    )
}

/// v42: kept "Always allow" rules, in a table of their own so app icons stay out of Settings snapshots.
fn migrate_v42(tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "create table approvals (
           id text primary key,
           kind text not null,
           key text not null,
           project_id text references projects(id) on delete cascade,
           name text not null,
           detail text,
           icon text,
           created_at integer not null
         ) strict;
         create unique index approvals_unique on approvals (kind, key, coalesce(project_id, ''));
         create index approvals_created on approvals (created_at desc);
         create index approvals_project on approvals (project_id) where project_id is not null;",
    )
}

/// Format code stored in `channel_archives.format` for zlib-compressed JSON of raw `messages` and `steps` rows.
const ARCHIVE_FORMAT_JSON_ZLIB: i64 = 1;

#[derive(Serialize, Deserialize, PartialEq)]
struct ArchivedMessageRow {
    id: String,
    run_id: String,
    seq: i64,
    sender: String,
    recipients: String,
    kind: i64,
    main: i64,
    body: String,
    verdict: Option<i64>,
    author_id: Option<i64>,
    author_speed: Option<f64>,
    at: i64,
    images: Option<String>,
    thread: Option<i64>,
}

#[derive(Serialize, Deserialize, PartialEq)]
struct ArchivedStepRow {
    id: i64,
    run_id: String,
    handle: String,
    after_seq: i64,
    kind: i64,
    body: String,
    detail: Option<String>,
    at: i64,
    call_id: Option<String>,
    within_call: Option<String>,
    act: Option<i64>,
    images: Option<String>,
}

#[derive(Serialize, Deserialize, PartialEq)]
struct ArchivedPayload {
    messages: Vec<ArchivedMessageRow>,
    steps: Vec<ArchivedStepRow>,
}

fn compress_archive(payload: &ArchivedPayload) -> Result<Vec<u8>> {
    let raw = serde_json::to_vec(payload).map_err(|e| format!("Could not serialize archived chat: {e}."))?;
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&raw).map_err(|e| format!("Could not compress archived chat: {e}."))?;
    let compressed = encoder.finish().map_err(|e| format!("Could not finish compressing archived chat: {e}."))?;
    // Verify the blob reads back to the exact same bytes and parses before any rows are deleted.
    let mut decoder = flate2::read::ZlibDecoder::new(compressed.as_slice());
    let mut check = Vec::with_capacity(raw.len());
    decoder.read_to_end(&mut check).map_err(|e| format!("Could not verify compressed archived chat: {e}."))?;
    if check != raw {
        return Err("Compressed archived chat did not verify back to the original rows.".to_owned());
    }
    let _: ArchivedPayload = serde_json::from_slice(&check).map_err(|e| format!("Could not verify archived chat structure: {e}."))?;
    Ok(compressed)
}

fn decompress_archive(format: i64, data: &[u8]) -> Result<ArchivedPayload> {
    if format != ARCHIVE_FORMAT_JSON_ZLIB {
        return Err("This archived chat uses an unsupported format and could not be opened.".to_owned());
    }
    let mut decoder = flate2::read::ZlibDecoder::new(data);
    let mut raw = Vec::new();
    decoder.read_to_end(&mut raw).map_err(|e| format!("This archived chat's saved copy could not be read: {e}."))?;
    serde_json::from_slice(&raw).map_err(|e| format!("This archived chat's saved copy could not be decoded: {e}."))
}

/// The last path segment of a folder path (handling both `/` and `\`), or `"General"` when empty.
fn path_basename(path: &str) -> String {
    path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).find(|part| !part.is_empty()).unwrap_or("General").to_owned()
}

/// A folder path without trailing separators, for comparing folders during migration. Keeps roots like `/` and `C:\`.
fn folder_key(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        if path.is_empty() {
            ""
        } else {
            &path[..1]
        }
    } else if trimmed.len() == 2 && trimmed.as_bytes()[0].is_ascii_alphabetic() && trimmed.as_bytes()[1] == b':' && path.len() > 2 {
        &path[..3]
    } else {
        trimmed
    }
}

/// v35: projects table and `channels.project_id`, carrying existing channels and direct chats over.
fn migrate_v35(tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "create table projects (
           id text primary key,
           name text not null,
           folder text,
           extra_folders text not null default '[]',
           seed text not null,
           picture text,
           position integer,
           created_at integer not null
         ) strict;
         alter table channels add column project_id text references projects(id) on delete cascade;
         create index channels_by_project on channels (project_id);",
    )?;

    let insert_project =
        |tx: &rusqlite::Transaction<'_>, name: &str, folder: Option<&str>, extra_folders: &str, position: i64, created_at: i64| -> rusqlite::Result<String> {
            let id: String = tx.query_row("select lower(hex(randomblob(8)))", [], |row| row.get(0))?;
            let seed: String = tx.query_row("select lower(hex(randomblob(8)))", [], |row| row.get(0))?;
            tx.execute(
                "insert into projects (id, name, folder, extra_folders, seed, picture, position, created_at)
             values (?1, ?2, ?3, ?4, ?5, null, ?6, ?7)",
                params![id, name, folder, extra_folders, seed, position, created_at],
            )?;
            Ok(id)
        };

    // For channels sharing a non-null folder, the oldest one supplies the project's name, extra folders and age.
    let mut oldest_by_folder: HashMap<String, (String, String, i64)> = HashMap::new();
    {
        let mut stmt =
            tx.prepare("select folder, name, extra_folders, created_at from channels where kind = 0 and folder is not null order by created_at, rowid")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let folder: String = row.get(0)?;
            oldest_by_folder.entry(folder_key(&folder).to_owned()).or_insert((row.get(1)?, row.get(2)?, row.get(3)?));
        }
    }

    let mut team_channels: Vec<(String, String, Option<String>, String, i64)> = Vec::new();
    {
        let mut stmt = tx.prepare(
            "select id, name, folder, extra_folders, created_at from channels where kind = 0 order by position is null, position, created_at, rowid",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            team_channels.push((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?));
        }
    }

    let mut project_by_folder: HashMap<String, String> = HashMap::new();
    let mut oldest_folderless: Option<(i64, String)> = None;
    let mut next_pos: i64 = 0;

    for (ch_id, ch_name, ch_folder, ch_extra, ch_created) in team_channels {
        let project_id = match ch_folder {
            Some(folder) => {
                let key = folder_key(&folder);
                if let Some(existing) = project_by_folder.get(key) {
                    existing.clone()
                } else {
                    let (name, extra, created) = oldest_by_folder.get(key).cloned().unwrap_or((ch_name, ch_extra, ch_created));
                    let pid = insert_project(tx, &name, Some(&folder), &extra, next_pos, created)?;
                    next_pos += 1;
                    project_by_folder.insert(key.to_owned(), pid.clone());
                    pid
                }
            }
            None => {
                let pid = insert_project(tx, &ch_name, None, &ch_extra, next_pos, ch_created)?;
                next_pos += 1;
                if oldest_folderless.as_ref().is_none_or(|(at, _)| ch_created < *at) {
                    oldest_folderless = Some((ch_created, pid.clone()));
                }
                pid
            }
        };
        tx.execute("update channels set project_id = ?2 where id = ?1", params![ch_id, project_id])?;
    }

    let mut dms: Vec<(String, Option<String>, i64)> = Vec::new();
    {
        let mut stmt = tx.prepare("select id, folder, created_at from channels where kind = 1 order by created_at, rowid")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            dms.push((row.get(0)?, row.get(1)?, row.get(2)?));
        }
    }

    for (dm_id, dm_folder, dm_created) in dms {
        let project_id = match dm_folder {
            Some(folder) => {
                let key = folder_key(&folder);
                if let Some(existing) = project_by_folder.get(key) {
                    existing.clone()
                } else {
                    let name = path_basename(&folder);
                    let pid = insert_project(tx, &name, Some(&folder), "[]", next_pos, dm_created)?;
                    next_pos += 1;
                    project_by_folder.insert(key.to_owned(), pid.clone());
                    pid
                }
            }
            None => {
                if let Some((_, existing)) = &oldest_folderless {
                    existing.clone()
                } else {
                    let pid = insert_project(tx, "General", None, "[]", next_pos, dm_created)?;
                    next_pos += 1;
                    oldest_folderless = Some((dm_created, pid.clone()));
                    pid
                }
            }
        };
        tx.execute("update channels set project_id = ?2 where id = ?1", params![dm_id, project_id])?;
    }

    Ok(())
}

/// v36: a project's notes for its agents, from what its channels' Notes said, and whether what a usage limit paused in a
/// chat goes on by itself.
fn migrate_v36(tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "alter table projects add column notes text not null default '';
         alter table channels add column auto_continue integer not null default 1 check (auto_continue in (0, 1));",
    )?;
    let mut by_project: Vec<(String, Vec<(String, String)>)> = Vec::new();
    {
        let mut stmt = tx.prepare("select project_id, name, notes from channels where kind = 0 and project_id is not null and trim(notes) <> '' order by project_id, created_at, rowid")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let (project, name, notes): (String, String, String) = (row.get(0)?, row.get(1)?, row.get(2)?);
            let notes = notes.trim().to_owned();
            match by_project.last_mut().filter(|(id, _)| *id == project) {
                Some((_, kept)) if kept.iter().any(|(_, same)| *same == notes) => {}
                Some((_, kept)) => kept.push((name, notes)),
                None => by_project.push((project, vec![(name, notes)])),
            }
        }
    }
    for (project, kept) in by_project {
        // Notes of several channels go one after the other, each under its channel's name.
        let notes = match kept.as_slice() {
            [(_, one)] => one.clone(),
            many => many.iter().map(|(name, notes)| format!("## {name}\n\n{notes}")).collect::<Vec<_>>().join("\n\n"),
        };
        tx.execute("update projects set notes = ?2 where id = ?1", params![project, notes])?;
    }
    Ok(())
}

/// The `settings` key a fresh database is made with, until the app's engine gives it its first channel.
const FIRST_CHANNEL: &str = "first_channel";
/// The `settings` key set once when upgrading an existing pre-0.5.1 database until the person accepts the 0.5.1 reset.
const FRESH_START_0_5_1: &str = "fresh_start_0_5_1";

/// A picture larger than this is not kept with the reply that shows it: a phone is still sent one of this size whole.
const SHOWN_PICTURE_BYTES: usize = 12 << 20;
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
    pub fn as_code(self) -> i64 {
        match self {
            SeatState::Clean => 0,
            SeatState::Dirty => 1,
        }
    }

    pub fn from_code(code: i64) -> Self {
        match code {
            1 => SeatState::Dirty,
            _ => SeatState::Clean,
        }
    }
}

#[derive(Clone, Hash, PartialEq, Eq)]
struct AuthorKey {
    name: String,
    role: u8,
    provider: u8,
    model: String,
    effort: String,
}

impl AuthorKey {
    fn of(author: &Author) -> Self {
        Self {
            name: author.name.clone(),
            role: role_code(author.role),
            provider: provider_code(author.provider),
            model: author.model.clone(),
            effort: author.effort.clone().unwrap_or_default(),
        }
    }

    fn into_template(self) -> Author {
        Author {
            name: self.name,
            role: role_from_code(i64::from(self.role)),
            provider: provider_from_code(i64::from(self.provider)),
            model: self.model,
            effort: (!self.effort.is_empty()).then_some(self.effort),
            speed: None,
        }
    }
}

#[derive(Default)]
struct AuthorRegistry {
    loaded: bool,
    by_id: HashMap<i64, Author>,
    by_key: HashMap<AuthorKey, i64>,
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

/// Number of `prepare_cached` slots per SQLite connection (rusqlite defaults to 16, which thrashes on ~94 queries).
const STATEMENT_CACHE_CAPACITY: usize = 128;

/// Coalesces concurrent `add_step` calls across parallel workers into a single SQLite WAL transaction while preserving
/// strict synchronous durability and zero extra latency when uncontended.
#[derive(Default)]
struct StepBatcher {
    committing: bool,
    queue: VecDeque<PendingStep>,
}

/// Ensures `StepBatcher::committing` is always cleared even if a leader panics while committing.
struct CommittingGuard<'a>(&'a Mutex<StepBatcher>);

impl Drop for CommittingGuard<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).committing = false;
    }
}

struct ReaderPoolState {
    conns: Vec<Option<Connection>>,
    opened: usize,
    draining: bool,
}

/// Lazy pool of read-only WAL connections so concurrent UI reads never serialize behind each other, while opening only
/// one reader eagerly at `Store::open` for fast cold startup.
struct ReaderPool {
    file: PathBuf,
    max_readers: usize,
    profile: SqliteProfile,
    state: Mutex<ReaderPoolState>,
    available: Condvar,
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
            let mut state = self.pool.state.lock().unwrap_or_else(|p| p.into_inner());
            state.conns.push(Some(conn));
            if state.draining {
                self.pool.available.notify_all();
            } else {
                self.pool.available.notify_one();
            }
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
        let mut state = self.pool.state.lock().unwrap_or_else(|p| p.into_inner());
        state.draining = false;
        for conn in self.conns.drain(..) {
            state.conns.push(Some(conn));
        }
        self.pool.available.notify_all();
    }
}

impl ReaderPool {
    fn new(file: PathBuf, first: Connection, profile: SqliteProfile) -> Self {
        let mut conns = Vec::with_capacity(profile.max_readers);
        conns.push(Some(first));
        Self {
            file,
            max_readers: profile.max_readers,
            profile,
            state: Mutex::new(ReaderPoolState { conns, opened: 1, draining: false }),
            available: Condvar::new(),
        }
    }

    fn open_one(file: &Path, profile: SqliteProfile) -> Result<Connection> {
        let reader = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(failed)?;
        reader.set_prepared_statement_cache_capacity(STATEMENT_CACHE_CAPACITY);
        reader
            .execute_batch(&format!(
                "pragma query_only = on;
                 pragma busy_timeout = 5000;
                 pragma temp_store = memory;
                 pragma cache_size = {};
                 pragma mmap_size = {};",
                profile.reader_cache_kib, profile.reader_mmap_bytes
            ))
            .map_err(failed)?;
        Ok(reader)
    }

    fn checkout(&self) -> PooledReader<'_> {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            if !state.draining {
                if let Some(Some(conn)) = state.conns.pop() {
                    return PooledReader { pool: self, conn: Some(conn) };
                }
                if state.opened < self.max_readers {
                    state.opened += 1;
                    let profile = self.profile;
                    drop(state);
                    match Self::open_one(&self.file, profile) {
                        Ok(conn) => return PooledReader { pool: self, conn: Some(conn) },
                        Err(_) => {
                            state = self.state.lock().unwrap_or_else(|p| p.into_inner());
                            state.opened = state.opened.saturating_sub(1);
                            self.available.notify_all();
                            let (guard, _) = self.available.wait_timeout(state, Duration::from_millis(10)).unwrap_or_else(|p| p.into_inner());
                            state = guard;
                            continue;
                        }
                    }
                }
            }
            state = self.available.wait(state).unwrap_or_else(|p| p.into_inner());
        }
    }

    fn lock_all(&self) -> AllReadersGuard<'_> {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        while state.draining {
            state = self.available.wait(state).unwrap_or_else(|p| p.into_inner());
        }
        state.draining = true;
        let mut held = Vec::with_capacity(state.opened);
        loop {
            while let Some(Some(conn)) = state.conns.pop() {
                held.push(conn);
            }
            if held.len() >= state.opened {
                return AllReadersGuard { pool: self, conns: held };
            }
            state = self.available.wait(state).unwrap_or_else(|p| p.into_inner());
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
    /// In-memory cache of the normalized `authors` dictionary table so message & task queries avoid JSON parsing.
    authors: RwLock<AuthorRegistry>,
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

/// How long before `opened_at` a folder must have last changed to be swept, for file systems with coarse times.
const SWEEP_MARGIN: Duration = Duration::from_secs(2);

/// At most this many bytes for a project's chosen picture.
pub const MAX_PROJECT_PICTURE_BYTES: usize = 5 << 20;

const IMAGE_CACHE_MAX_ENTRIES: usize = 64;
const IMAGE_CACHE_MAX_BYTES: usize = 24 << 20;
const IMAGE_CACHE_ENTRY_CAP: usize = 4 << 20;

#[derive(Default)]
struct ImageCache {
    entries: HashMap<(PathBuf, u32), (Arc<Vec<u8>>, &'static str)>,
    order: VecDeque<(PathBuf, u32)>,
    total_bytes: usize,
}

impl ImageCache {
    fn get(&mut self, key: &(PathBuf, u32)) -> Option<(Arc<Vec<u8>>, &'static str)> {
        let hit = self.entries.get(key).map(|(bytes, media)| (Arc::clone(bytes), *media))?;
        if let Some(pos) = self.order.iter().position(|existing| existing == key) {
            self.order.remove(pos);
        }
        self.order.push_back(key.clone());
        Some(hit)
    }

    fn insert(&mut self, key: (PathBuf, u32), bytes: Arc<Vec<u8>>, media_type: &'static str) {
        let len = bytes.len();
        if len > IMAGE_CACHE_ENTRY_CAP {
            return;
        }
        if let Some((prev, _)) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.len());
            if let Some(pos) = self.order.iter().position(|existing| existing == &key) {
                self.order.remove(pos);
            }
        }
        while self.entries.len() >= IMAGE_CACHE_MAX_ENTRIES || self.total_bytes + len > IMAGE_CACHE_MAX_BYTES {
            let Some(oldest) = self.order.pop_front() else { break };
            if let Some((evicted, _)) = self.entries.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.len());
            }
        }
        self.total_bytes += len;
        self.order.push_back(key.clone());
        self.entries.insert(key, (bytes, media_type));
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.total_bytes = 0;
    }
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
    fn from(stored: &StoredProject) -> Self {
        Project {
            id: stored.id.clone(),
            name: stored.name.clone(),
            folder: stored.folder.clone(),
            extra_folders: stored.extra_folders.clone(),
            seed: stored.seed.clone(),
            picture: stored.picture.clone(),
            notes: stored.notes.clone(),
            created_at: stored.created_at,
        }
    }
}

/// A channel or DM as stored. The engine adds what it knows live (who is working) before it reaches the interface.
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
/// Uses component-level `Arc` sharing so patching one channel only clones the channel being modified, not every
/// channel, `Settings`, `TeamSetup`, or `lead_sessions`.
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

/// A channel with its maintained summary fields (`unread_count`, `waiting`, `question`, `replied_at`) read directly
/// from `channels` without scanning `messages`.
macro_rules! channel_select {
    () => {
        "select id, kind, name, folder, model, worktree, unread_count, waiting, replied_at,
           draft, branch, base_branch, base_commit, landing, session_boundary_seq, created_at,
           paused_until, paused_by, paused_items, question, has_draft_images, archived, extra_folders, team, automation, project_id, auto_continue, suggestion, last_seq, archived_at, unarchived_at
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

fn role_code(role: Role) -> u8 {
    match role {
        Role::Lead => 0,
        Role::Worker => 1,
        Role::Reviewer => 2,
    }
}

fn role_from_code(code: i64) -> Role {
    match code {
        1 => Role::Worker,
        2 => Role::Reviewer,
        _ => Role::Lead,
    }
}

fn provider_code(provider: ProviderId) -> u8 {
    match provider {
        ProviderId::Claude => 0,
        ProviderId::Codex => 1,
        ProviderId::Antigravity => 2,
        ProviderId::Grok => 3,
        ProviderId::OpenCode => 4,
    }
}

fn provider_from_code(code: i64) -> ProviderId {
    match code {
        1 => ProviderId::Codex,
        2 => ProviderId::Antigravity,
        3 => ProviderId::Grok,
        4 => ProviderId::OpenCode,
        _ => ProviderId::Claude,
    }
}

fn message_kind_code(kind: MessageKind) -> i64 {
    match kind {
        MessageKind::Message => 0,
        MessageKind::Task => 1,
        MessageKind::Report => 2,
        MessageKind::Review => 3,
        MessageKind::Error => 4,
        MessageKind::Moved => 5,
        MessageKind::Skill => 6,
        MessageKind::Automation => 7,
        MessageKind::Scheduled => 8,
    }
}

fn message_kind_from_code(code: i64) -> MessageKind {
    match code {
        1 => MessageKind::Task,
        2 => MessageKind::Report,
        3 => MessageKind::Review,
        4 => MessageKind::Error,
        5 => MessageKind::Moved,
        6 => MessageKind::Skill,
        7 => MessageKind::Automation,
        8 => MessageKind::Scheduled,
        _ => MessageKind::Message,
    }
}

fn verdict_code(verdict: Verdict) -> i64 {
    match verdict {
        Verdict::Pass => 0,
        Verdict::Fail => 1,
    }
}

fn verdict_from_code(code: i64) -> Option<Verdict> {
    match code {
        0 => Some(Verdict::Pass),
        1 => Some(Verdict::Fail),
        _ => None,
    }
}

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

fn task_status_code(status: TaskStatus) -> i64 {
    match status {
        TaskStatus::Working => 0,
        TaskStatus::Waiting => 1,
        TaskStatus::Done => 2,
        TaskStatus::Failed => 3,
        TaskStatus::Stopped => 4,
        TaskStatus::Paused => 5,
        TaskStatus::Queued => 6,
        TaskStatus::Reviewing => 7,
    }
}

fn task_status_from_code(code: i64) -> TaskStatus {
    match code {
        0 => TaskStatus::Working,
        1 => TaskStatus::Waiting,
        2 => TaskStatus::Done,
        3 => TaskStatus::Failed,
        5 => TaskStatus::Paused,
        6 => TaskStatus::Queued,
        7 => TaskStatus::Reviewing,
        _ => TaskStatus::Stopped,
    }
}

fn step_kind_code(kind: StepKind) -> i64 {
    match kind {
        StepKind::Text => 0,
        StepKind::Tool => 1,
        StepKind::Output => 2,
    }
}

fn step_kind_from_code(code: i64) -> StepKind {
    match code {
        1 => StepKind::Tool,
        2 => StepKind::Output,
        _ => StepKind::Text,
    }
}

fn step_act_code(act: StepAct) -> i64 {
    match act {
        StepAct::Read => 0,
        StepAct::Edit => 1,
        StepAct::Run => 2,
        StepAct::Search => 3,
        StepAct::Web => 4,
        StepAct::Agent => 5,
        StepAct::AgentDone => 6,
        StepAct::TaskAdded => 7,
        StepAct::TaskStarted => 8,
        StepAct::TaskCompleted => 9,
        StepAct::Other => 10,
    }
}

fn step_act_from_code(code: i64) -> Option<StepAct> {
    Some(match code {
        0 => StepAct::Read,
        1 => StepAct::Edit,
        2 => StepAct::Run,
        3 => StepAct::Search,
        4 => StepAct::Web,
        5 => StepAct::Agent,
        6 => StepAct::AgentDone,
        7 => StepAct::TaskAdded,
        8 => StepAct::TaskStarted,
        9 => StepAct::TaskCompleted,
        10 => StepAct::Other,
        _ => return None,
    })
}

fn parse_task_id(raw: &str) -> Option<i64> {
    raw.parse::<i64>().ok().filter(|id| *id > 0)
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

const INSERT_STEP: &str = "insert into steps (channel_id, run_id, handle, after_seq, kind, body, detail, at, call_id, within_call, act, images)
     values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)";
const UPSERT_LAST_TOOL_STEP: &str =
    "insert into agent_last_steps (channel_id, handle, step_id, run_id, after_seq, body, detail, at, call_id, within_call, act, images)
     values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
     on conflict (channel_id, handle) do update set
       step_id = excluded.step_id, run_id = excluded.run_id, after_seq = excluded.after_seq,
       body = excluded.body, detail = excluded.detail, at = excluded.at, call_id = excluded.call_id,
       within_call = excluded.within_call, act = excluded.act, images = excluded.images
     where excluded.step_id > agent_last_steps.step_id";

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
    let kind: i64 = row.get(4)?;
    let act: Option<i64> = row.get(10)?;
    Ok(Step {
        id: row.get(0)?,
        channel_id: channel_id.to_owned(),
        run_id: row.get(1)?,
        handle: row.get(2)?,
        after: row.get(3)?,
        kind: step_kind_from_code(kind),
        body: row.get(5)?,
        detail: row.get(6)?,
        at: row.get(7)?,
        call: row.get(8)?,
        within: row.get(9)?,
        act: act.and_then(step_act_from_code),
        images: col_opt_str(row, 11)?.and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default(),
    })
}

fn channel_kind_code(kind: ChannelKind) -> i64 {
    match kind {
        ChannelKind::Channel => 0,
        ChannelKind::Dm => 1,
    }
}

fn channel_kind_from_code(code: i64) -> ChannelKind {
    match code {
        1 => ChannelKind::Dm,
        _ => ChannelKind::Channel,
    }
}

/// `file` with `suffix` after its name: its `-wal` or `-shm` file.
fn companion(file: &Path, suffix: &str) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Deletes a backed-up old database file with its WAL and shared-memory files, so a fresh one can be made in its
/// place. One that cannot be deleted (on Windows, another process has it open) is a plain error rather than a fresh
/// schema run against the old file.
fn remove_old_database(file: &Path) -> Result<()> {
    for suffix in ["", "-wal", "-shm"] {
        let path = companion(file, suffix);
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

/// `backups/` beside the database `file`, made if need be and private to the person. None when it cannot be made.
fn backups_dir(file: &Path) -> Option<PathBuf> {
    let dir = file.parent()?.join("backups");
    std::fs::create_dir_all(&dir).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    Some(dir)
}

fn make_private(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Keeps the `MAX_SCHEMA_BACKUPS` newest `<prefix>….sqlite` files in `dir`, with their WAL and shared-memory files,
/// so backups never pile up.
fn prune_backups(dir: &Path, prefix: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let name = name.to_str()?;
            if !(name.starts_with(prefix) && name.ends_with(".sqlite")) {
                return None;
            }
            let modified = entry.metadata().ok()?.modified().unwrap_or(UNIX_EPOCH);
            Some((modified, entry.path()))
        })
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    for (_, stale) in files.into_iter().skip(MAX_SCHEMA_BACKUPS) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(companion(&stale, suffix));
        }
    }
}

/// Copies the database `db` has open, whole and with what its WAL holds, to `backups/umbratic-v<version>-<ms>.sqlite`
/// before its schema changes or it gives way to a fresh one. False when it could not be copied, and the database must
/// stay as it is.
fn back_up(db: &Connection, file: &Path, version: i64) -> bool {
    let Some(dir) = backups_dir(file) else { return false };
    let dest = dir.join(format!("umbratic-v{version}-{}.sqlite", now()));
    let Some(target) = dest.to_str() else { return false };
    if let Err(error) = db.execute("vacuum into ?1", [target]) {
        crate::log_warn!("store", "could not back up the schema v{version} database: {error}");
        let _ = std::fs::remove_file(&dest);
        return false;
    }
    make_private(&dest);
    crate::log_info!("store", "backed up the schema v{version} database to {}", dest.display());
    prune_backups(&dir, "umbratic-v");
    true
}

/// Moves a database that cannot be read, with its WAL and shared-memory files, to `backups/corrupt-<ms>.sqlite`, so a
/// fresh one can be made in its place and the old one is still there to look at. Where it went.
fn move_aside(file: &Path) -> Result<PathBuf> {
    let stuck = |error: &dyn std::fmt::Display| {
        format!("Umbratic could not read its data at {} and could not move it aside: {error}. Quit any other Umbratic and try again.", file.display())
    };
    let dir = backups_dir(file).ok_or_else(|| stuck(&"the backups folder could not be made"))?;
    let dest = dir.join(format!("corrupt-{}.sqlite", now()));
    // The WAL first: a database file left without it is whole, one left with a WAL that is not its own is not.
    for suffix in ["-wal", "-shm", ""] {
        let to = companion(&dest, suffix);
        match std::fs::rename(companion(file, suffix), &to) {
            Ok(()) => make_private(&to),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(stuck(&error)),
        }
    }
    prune_backups(&dir, "corrupt-");
    Ok(dest)
}

/// When the newest `corrupt-<ms>.sqlite` in `dir` was set aside (`move_aside`).
fn last_set_aside(dir: &Path) -> Option<SystemTime> {
    let names = std::fs::read_dir(dir).ok()?.flatten().filter_map(|entry| entry.file_name().into_string().ok());
    let at = names.filter_map(|name| name.strip_prefix("corrupt-")?.strip_suffix(".sqlite")?.parse::<u64>().ok()).max()?;
    Some(UNIX_EPOCH + Duration::from_millis(at))
}

/// Whether SQLite says the file is no database, or a damaged one.
fn unreadable(error: &rusqlite::Error) -> bool {
    matches!(error, rusqlite::Error::SqliteFailure(failure, _)
        if matches!(failure.code, rusqlite::ErrorCode::NotADatabase | rusqlite::ErrorCode::DatabaseCorrupt))
}

/// Why a database could not be made ready.
enum Opening {
    /// It cannot be read as a database: it is moved aside and a fresh one made.
    Unreadable(rusqlite::Error),
    /// Anything else, said to the person as it is.
    Failed(String),
}

impl From<rusqlite::Error> for Opening {
    fn from(error: rusqlite::Error) -> Self {
        if unreadable(&error) {
            Opening::Unreadable(error)
        } else {
            Opening::Failed(failed(error))
        }
    }
}

impl From<String> for Opening {
    fn from(error: String) -> Self {
        Opening::Failed(error)
    }
}

impl Store {
    fn connect(file: &Path) -> rusqlite::Result<Connection> {
        let existed = std::fs::metadata(file).is_ok_and(|meta| meta.len() > 0);
        // The writer connection is already serialized behind `self.inner`, so `NO_MUTEX` skips redundant SQLite mutexes.
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let db = Connection::open_with_flags(file, flags)?;
        db.set_prepared_statement_cache_capacity(STATEMENT_CACHE_CAPACITY);
        let profile = sqlite_profile(low_memory());
        // Per-connection pragmas: 8 KiB pages, WAL + synchronous=NORMAL, scaled by `SqliteProfile`. `page_size` and
        // `auto_vacuum` only take on a fresh file before any tables are created.
        if !existed {
            db.execute_batch("pragma page_size = 8192; pragma auto_vacuum = incremental; pragma journal_mode = wal;")?;
        }
        db.execute_batch(&format!(
            "pragma synchronous = normal;
             pragma busy_timeout = 5000;
             pragma foreign_keys = on;
             pragma temp_store = memory;
             pragma cache_size = {};
             pragma mmap_size = {};
             pragma wal_autocheckpoint = {};
             pragma journal_size_limit = {};",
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

    fn load_authors_in(db: &Connection) -> Result<AuthorRegistry> {
        let mut reg = AuthorRegistry { loaded: true, ..AuthorRegistry::default() };
        let mut stmt = db.prepare_cached("select id, name, role, provider, model, effort from authors").map_err(failed)?;
        let mut rows = stmt.query([]).map_err(failed)?;
        while let Some(row) = rows.next().map_err(failed)? {
            let id: i64 = row.get(0).map_err(failed)?;
            let name: String = row.get(1).map_err(failed)?;
            let role: i64 = row.get(2).map_err(failed)?;
            let provider: i64 = row.get(3).map_err(failed)?;
            let model: String = row.get(4).map_err(failed)?;
            let effort: String = row.get(5).map_err(failed)?;
            let key = AuthorKey { name: name.clone(), role: role as u8, provider: provider as u8, model: model.clone(), effort: effort.clone() };
            let author = Author {
                name,
                role: role_from_code(role),
                provider: provider_from_code(provider),
                model,
                effort: (!effort.is_empty()).then_some(effort),
                speed: None,
            };
            reg.by_key.insert(key, id);
            reg.by_id.insert(id, author);
        }
        Ok(reg)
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
        let packed: HashSet<String> = {
            let has_table: bool = db
                .query_row("select exists(select 1 from sqlite_master where type = 'table' and name = 'channel_archives')", [], |row| row.get(0))
                .map_err(failed)?;
            if has_table {
                let mut stmt = db.prepare("select channel_id from channel_archives").map_err(failed)?;
                let rows = stmt.query_map([], |row| row.get::<_, String>(0)).map_err(failed)?;
                rows.collect::<rusqlite::Result<_>>().map_err(failed)?
            } else {
                HashSet::new()
            }
        };
        let data_dir = file.parent().unwrap_or_else(|| Path::new(".")).to_path_buf();
        let profile = sqlite_profile(low_memory());
        let first_reader = ReaderPool::open_one(file, profile)?;
        let images_dir = data_dir.join("images");
        Ok(Store {
            inner: Mutex::new(db),
            step_batcher: (Mutex::new(StepBatcher::default()), Condvar::new()),
            snapshot: RwLock::new(None),
            snapshot_epoch: AtomicU64::new(0),
            authors: RwLock::new(AuthorRegistry::default()),
            packed: RwLock::new(packed),
            canonical_images_dir: Mutex::new(None),
            image_cache: Mutex::new(ImageCache::default()),
            readers: ReaderPool::new(file.to_path_buf(), first_reader, profile),
            data_dir,
            images_dir,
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
            Self::upgrade(&db, file, version, migrations)?;
        }
        // No worker survives a restart: only take the write lock if a task was left `working`.
        // Literal `status in (0, 5, 6, 7)` lets SQLite prove the `tasks_by_status` partial index covers the query.
        let has_working: bool = db.query_row("select exists(select 1 from tasks where status = 0 and status in (0, 5, 6, 7))", [], |row| row.get(0))?;
        if has_working {
            db.execute("update tasks set status = 4 where status = 0", [])?;
        }
        Ok(db)
    }

    /// Brings a database at `version`, the baseline or after it, to the newest schema, keeping what it has: copies it
    /// to `backups/` first, then runs the migrations after `version` in one transaction, so they all take or none do.
    fn upgrade(db: &Connection, file: &Path, version: i64, migrations: &[Migration]) -> std::result::Result<(), Opening> {
        let target = BASELINE + migrations.len() as i64;
        if !back_up(db, file, version) {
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
        Ok(())
    }

    /// Where the database went when it could not be read at open and a fresh one took its place.
    pub fn recovered(&self) -> Option<&Path> {
        self.recovered.as_deref()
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
        let readers = self.readers.lock_all();
        Self::reclaim_freelist(&db, None);
        for conn in &readers.conns {
            let _ = conn.execute_batch("pragma shrink_memory;");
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
        let (live_channels, live_projects): (HashSet<String>, HashSet<String>) = {
            let db = self.read_lock();
            let channels = db
                .prepare_cached("select id from channels")
                .and_then(|mut stmt| {
                    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
                    Ok(rows.filter_map(std::result::Result::ok).collect::<HashSet<String>>())
                })
                .unwrap_or_default();
            let projects = db
                .prepare_cached("select id from projects")
                .and_then(|mut stmt| {
                    let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
                    Ok(rows.filter_map(std::result::Result::ok).collect::<HashSet<String>>())
                })
                .unwrap_or_default();
            (channels, projects)
        };
        let set_aside = last_set_aside(&self.data_dir.join("backups"));
        let mut removed = 0usize;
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
                // A folder changed since (or of unknown age) may belong to a channel or project made after `live` was read.
                let old = entry
                    .metadata()
                    .and_then(|meta| meta.modified())
                    .is_ok_and(|changed| changed < before && (sub == "tmp" || set_aside.is_none_or(|at| changed > at)));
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

    const PROJECTS_ALL: &'static str =
        "select id, name, folder, extra_folders, seed, picture, created_at, notes from projects order by position is null, position, created_at, rowid";
    const PROJECT_ONE: &'static str = "select id, name, folder, extra_folders, seed, picture, created_at, notes from projects where id = ?1";

    fn project_row(row: &Row) -> rusqlite::Result<StoredProject> {
        let extra_folders = col_str(row, 3)?;
        Ok(StoredProject {
            id: row.get(0)?,
            name: row.get(1)?,
            folder: row.get(2)?,
            extra_folders: serde_json::from_str(extra_folders).unwrap_or_default(),
            seed: row.get(4)?,
            picture: row.get(5)?,
            created_at: row.get(6)?,
            notes: row.get(7)?,
        })
    }

    fn projects_in(db: &Connection) -> Result<Vec<StoredProject>> {
        let mut query = db.prepare_cached(Self::PROJECTS_ALL).map_err(failed)?;
        let rows = query.query_map([], Self::project_row).map_err(failed)?;
        rows.collect::<rusqlite::Result<_>>().map_err(failed)
    }

    pub fn projects(&self) -> Result<Vec<StoredProject>> {
        Self::projects_in(&self.read_lock())
    }

    pub fn project(&self, id: &str) -> Result<StoredProject> {
        let db = self.read_lock();
        let mut query = db.prepare_cached(Self::PROJECT_ONE).map_err(failed)?;
        query.query_row([id], Self::project_row).optional().map_err(failed)?.ok_or_else(|| "That project no longer exists.".to_owned())
    }

    const CHANNELS_ALL: &'static str = concat!(channel_select!(), " order by created_at, rowid");
    const CHANNEL_ONE: &'static str = concat!(channel_select!(), " where id = ?1");

    fn channel_row(row: &Row) -> rusqlite::Result<StoredChannel> {
        let kind: i64 = row.get(1)?;
        let model = col_opt_str(row, 4)?;
        let waiting: Option<i64> = row.get(7)?;
        let landing = col_opt_str(row, 13)?;
        let paused_by = col_opt_str(row, 17)?;
        let paused_items = col_opt_str(row, 18)?;
        let extra_folders = col_str(row, 22)?;
        let team = col_opt_str(row, 23)?;
        Ok(StoredChannel {
            id: row.get(0)?,
            project_id: row.get(25)?,
            kind: channel_kind_from_code(kind),
            name: row.get(2)?,
            folder: row.get(3)?,
            model: model.and_then(|raw| serde_json::from_str(raw).ok()),
            worktree: row.get(5)?,
            unread: row.get(6)?,
            waiting: waiting.and_then(waiting_from_code),
            question: row.get(19)?,
            replied_at: row.get(8)?,
            draft: row.get(9)?,
            draft_images: row.get(20)?,
            branch: row.get(10)?,
            base_branch: row.get(11)?,
            base_commit: row.get(12)?,
            landing: landing.and_then(|raw| serde_json::from_str(raw).ok()),
            session_boundary_seq: row.get(14)?,
            created_at: row.get(15)?,
            paused_until: row.get(16)?,
            paused_by: paused_by.and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default(),
            paused_items: paused_items.and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default(),
            archived: row.get(21)?,
            archived_at: row.get(29)?,
            unarchived_at: row.get(30)?,
            extra_folders: serde_json::from_str(extra_folders).unwrap_or_default(),
            team: team.and_then(|raw| serde_json::from_str(raw).ok()),
            automation: row.get(24)?,
            auto_continue: row.get(26)?,
            suggestion: row.get(27)?,
            last_seq: row.get(28)?,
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
            let mut fresh_start = false;
            {
                let mut query = db.prepare_cached("select key, value from settings where key in (?1, ?2, 'team', ?3)").map_err(failed)?;
                let mut rows = query.query(params![settings_key, current_key, FRESH_START_0_5_1]).map_err(failed)?;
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
                    } else if key == FRESH_START_0_5_1 {
                        fresh_start = col_str(row, 1).map_err(failed)? == "due";
                    }
                }
            }
            let projects: Vec<Arc<StoredProject>> = Self::projects_in(&db)?.into_iter().map(Arc::new).collect();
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
            let paused_tasks = Self::paused_task_channels_in(&db)?;
            Arc::new(SnapshotData {
                settings: Arc::new(settings),
                team_setup: Arc::new(team_setup),
                current,
                fresh_start,
                projects,
                channels,
                lead_sessions: Arc::new(lead_sessions),
                paused_tasks: Arc::new(paused_tasks),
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
        let cached_current: Option<Option<String>> = if set_current { self.snapshot_read().as_ref().map(|snap| snap.current.clone()) } else { None };
        let (read_seq, unread_count, last_seq, messages, has_more, prev_current, last, tasks) = {
            let db = self.read_lock();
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
                (Some(since), _) => (self.messages_after_in(&tx, id, since)?, false),
                (None, Some(n)) => self.messages_tail_in(&tx, id, n)?,
                (None, None) => (self.messages_in(&tx, id)?, false),
            };
            let prev_current: Option<String> = if set_current {
                match cached_current {
                    Some(prev) => prev,
                    None => tx
                        .prepare_cached("select value from settings where key = ?1")
                        .map_err(failed)?
                        .query_row([current_key], |row| row.get(0))
                        .optional()
                        .map_err(failed)?,
                }
            } else {
                None
            };
            let last = if include_last { Self::last_steps_in(&tx, id)? } else { Vec::new() };
            let tasks = self.tasks_in(&tx, id)?.into_iter().map(|stored| stored.task).collect();
            drop(tx);
            (read_seq, unread_count, last_seq, messages, has_more, prev_current, last, tasks)
        };
        let max_seq = messages.last().map_or(last_seq, |message| message.seq.max(last_seq));
        let has_unread = unread_count > 0
            || messages.iter().any(|message| message.main && ![USER, AUTOMATION, ANSWERS].contains(&message.from.as_str()) && message.seq > read_seq);
        let need_current = set_current && prev_current.as_deref() != Some(id);
        let need_read_seq = max_seq > read_seq || unread_count > 0;
        let pending = (need_current || need_read_seq).then(|| OpenChannelWrite { id: id.to_owned(), need_current, need_read_seq, max_seq, has_unread });
        Ok((OpenedChannel { messages, has_more, last, tasks, changed: false, unread_cleared: false }, pending))
    }

    /// Commits the `current` / `read_seq` update produced by `read_channel_since`. Returns `true` when unread messages
    /// were cleared.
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
                     where id = ?1
                     returning unread_count",
                )
                .map_err(failed)?
                .query_row(params![write.id, write.max_seq], |row| row.get(0))
                .optional()
                .map_err(failed)?;
            if remaining_unread.is_some() {
                changed = true;
            }
        }
        tx.commit().map_err(failed)?;
        if changed {
            self.mutate_snapshot(|slot| {
                if let Some(cached) = slot.as_mut() {
                    let snap = Arc::make_mut(cached);
                    if write.need_current {
                        snap.current = Some(write.id.clone());
                    }
                    if let Some(unread) = remaining_unread {
                        if let Some(ws) = snap.channels.iter_mut().find(|ws| ws.id == write.id) {
                            Arc::make_mut(ws).unread = unread;
                        }
                    }
                }
            });
        }
        Ok(write.has_unread && remaining_unread.is_some())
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
    pub fn add_project(&self, name: &str, folder: Option<&str>, extra_folders: &[String], seed: &str, picture_source: Option<&str>) -> Result<StoredProject> {
        let id = random_id(8);
        let picture = match picture_source {
            Some(source) => Some(self.save_project_picture(&id, source)?),
            None => None,
        };
        let raw_extra = serde_json::to_string(extra_folders).map_err(|error| error.to_string())?;
        let created_at = now();
        let db = self.lock();
        if let Err(error) = db
            .prepare_cached(
                "insert into projects (id, name, folder, extra_folders, seed, picture, created_at)
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )
            .map_err(failed)
            .and_then(|mut stmt| stmt.execute(params![id, name, folder, raw_extra, seed, picture, created_at]).map_err(failed))
        {
            if picture.is_some() {
                remove_own_folder(&self.images_dir, &self.images_dir.join(&id));
            }
            return Err(error);
        }
        let inserted = StoredProject {
            id,
            name: name.to_owned(),
            folder: folder.map(str::to_owned),
            extra_folders: extra_folders.to_vec(),
            seed: seed.to_owned(),
            picture,
            notes: String::new(),
            created_at,
        };
        self.cache_new_project(&inserted);
        Ok(inserted)
    }

    /// Updates a project's fields (and optionally its notes) in SQLite in one statement and patches the cached snapshot.
    #[allow(clippy::too_many_arguments)]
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
                "update projects
                 set name = ?2, folder = ?3, extra_folders = ?4, seed = ?5, picture = ?6, notes = coalesce(?7, notes)
                 where id = ?1
                 returning created_at, notes",
            )
            .map_err(failed)?
            .query_row(params![id, name, folder, raw_extra, seed, picture, notes], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()
            .map_err(failed)?
            .ok_or_else(|| "That project no longer exists.".to_owned())?;
        let project = StoredProject {
            id: id.to_owned(),
            name: name.to_owned(),
            folder: folder.map(str::to_owned),
            extra_folders: extra_folders.to_vec(),
            seed: seed.to_owned(),
            picture: picture.map(str::to_owned),
            notes,
            created_at,
        };
        self.patch_project(id, |stored| *stored = project.clone());
        Ok(project)
    }

    /// Keeps what a project's agents are to follow.
    pub fn set_project_notes(&self, id: &str, notes: &str) -> Result<()> {
        let db = self.lock();
        let updated = db.prepare_cached("update projects set notes = ?2 where id = ?1").map_err(failed)?.execute([id, notes]).map_err(failed)?;
        if updated == 0 {
            return Err("That project no longer exists.".to_owned());
        }
        self.patch_project(id, |stored| stored.notes = notes.to_owned());
        Ok(())
    }

    /// Removes a project and all its cascaded channels in one SQLite delete, updates the cached snapshot, and removes
    /// its `images/<id>` folder along with every deleted channel's own folders (`images`, `scratch`, `automations`).
    pub fn remove_project_fast(&self, id: &str) -> Result<bool> {
        let (deleted, gone_channels) = {
            let db = self.lock();
            let tx = db.unchecked_transaction().map_err(failed)?;
            let gone_channels: Vec<String> = {
                let mut stmt = tx.prepare_cached("select id from channels where project_id = ?1").map_err(failed)?;
                let rows = stmt.query_map([id], |row| row.get::<_, String>(0)).map_err(failed)?;
                rows.collect::<rusqlite::Result<_>>().map_err(failed)?
            };
            let deleted = tx.prepare_cached("delete from projects where id = ?1").map_err(failed)?.execute([id]).map_err(failed)?;
            tx.commit().map_err(failed)?;
            if deleted > 0 {
                self.mutate_snapshot(|slot| {
                    if let Some(cached) = slot.as_mut() {
                        let snap = Arc::make_mut(cached);
                        snap.projects.retain(|project| project.id != id);
                        snap.channels.retain(|ch| ch.project_id != id);
                        for ch_id in &gone_channels {
                            if snap.lead_sessions.contains_key(ch_id) {
                                Arc::make_mut(&mut snap.lead_sessions).remove(ch_id);
                            }
                            if snap.paused_tasks.contains_key(ch_id) {
                                Arc::make_mut(&mut snap.paused_tasks).remove(ch_id);
                            }
                            if snap.current.as_deref() == Some(ch_id.as_str()) {
                                snap.current = None;
                            }
                        }
                    }
                });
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
        self.mutate_snapshot(|slot| *slot = None);
        Ok(())
    }

    /// Adds a just-kept project to the cached snapshot. Called while holding `self.inner`.
    fn cache_new_project(&self, inserted: &StoredProject) {
        let cached = Arc::new(inserted.clone());
        self.mutate_snapshot(|slot| {
            if let Some(snap) = slot.as_mut() {
                Arc::make_mut(snap).projects.push(cached);
            }
        });
    }

    /// Patches one cached project, or drops the cache when it does not hold it. Called while holding `self.inner`.
    fn patch_project(&self, id: &str, patch: impl FnOnce(&mut StoredProject)) {
        self.mutate_snapshot(|slot| {
            if let Some(cached) = slot.as_mut() {
                match Arc::make_mut(cached).projects.iter_mut().find(|project| project.id == id) {
                    Some(project) => patch(Arc::make_mut(project)),
                    None => *slot = None,
                }
            }
        });
    }

    /// Keeps a new chat or direct chat in `project_id`. One with no folder gets its scratch folder.
    pub fn add_channel(
        &self,
        project_id: &str,
        kind: ChannelKind,
        name: &str,
        folder: Option<&str>,
        model: Option<&Seat>,
        worktree: bool,
    ) -> Result<StoredChannel> {
        self.add_channel_kind(project_id, kind, name, folder, model, worktree, false)
    }

    /// Adds the direct chat an automation makes for itself, marked as one for good.
    pub fn add_automation_chat(&self, project_id: &str, name: &str, folder: Option<&str>, model: &Seat) -> Result<StoredChannel> {
        self.add_channel_kind(project_id, ChannelKind::Dm, name, folder, Some(model), false, true)
    }

    #[allow(clippy::too_many_arguments)]
    fn add_channel_kind(
        &self,
        project_id: &str,
        kind: ChannelKind,
        name: &str,
        folder: Option<&str>,
        model: Option<&Seat>,
        worktree: bool,
        automation: bool,
    ) -> Result<StoredChannel> {
        let id = random_id(8);
        let raw_model = model.map(|seat| serde_json::to_string(seat).map_err(|error| error.to_string())).transpose()?;
        if folder.is_none() {
            std::fs::create_dir_all(self.scratch(&id)).map_err(|error| format!("Could not make a scratch folder: {error}."))?;
        }
        let db = self.lock();
        let inserted = Self::insert_channel(&db, id, project_id, kind, name, folder, model, raw_model.as_deref(), worktree, automation)?;
        self.cache_new_channel(&inserted);
        Ok(inserted)
    }

    /// Gives a fresh database its first project (`project_name`, without a folder) holding one empty chat named
    /// `chat_name`. Only once: the mark `Store::open` made with the database is taken in the same transaction, so a
    /// later launch, or one after the person removed the project, adds nothing. A database that was kept as it was has
    /// no mark.
    pub fn add_first_channel(&self, project_name: &str, chat_name: &str) -> Result<Option<(StoredProject, StoredChannel)>> {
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
        let project_id = random_id(8);
        let seed = random_id(8);
        let created_at = now();
        tx.prepare_cached(
            "insert into projects (id, name, folder, extra_folders, seed, picture, created_at)
             values (?1, ?2, null, '[]', ?3, null, ?4)",
        )
        .map_err(failed)?
        .execute(params![project_id, project_name, seed, created_at])
        .map_err(failed)?;
        let project = StoredProject {
            id: project_id.clone(),
            name: project_name.to_owned(),
            folder: None,
            extra_folders: Vec::new(),
            seed,
            picture: None,
            notes: String::new(),
            created_at,
        };
        let chat_id = random_id(8);
        std::fs::create_dir_all(self.scratch(&chat_id)).map_err(|error| format!("Could not make a scratch folder: {error}."))?;
        let inserted = Self::insert_channel(&tx, chat_id, &project_id, ChannelKind::Channel, chat_name, None, None, None, false, false)?;
        tx.commit().map_err(failed)?;
        self.cache_new_project(&project);
        self.cache_new_channel(&inserted);
        Ok(Some((project, inserted)))
    }

    /// Wipes every table, vacuums the database compactly, removes old owned data folders (including backups, images,
    /// pictures, scratch, worktrees, automations, skills, and tmp), and creates a fresh `default_project` (without a
    /// folder) holding one empty chat named `chat_name`.
    pub fn reset_all(&self, default_project: &str, chat_name: &str, current_key: &str) -> Result<(StoredProject, StoredChannel)> {
        let db = self.lock();
        let _readers = self.readers.lock_all();
        {
            let tx = db.unchecked_transaction().map_err(failed)?;
            tx.execute_batch(
                "delete from automations;
                 delete from worktree_seats;
                 delete from agent_last_steps;
                 delete from steps;
                 delete from sessions;
                 delete from tasks;
                 delete from messages;
                 delete from channel_draft_images;
                 delete from channel_archives;
                 delete from approvals;
                 delete from channels;
                 delete from projects;
                 delete from authors;
                 delete from settings;",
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
        let project_id = random_id(8);
        let seed = random_id(8);
        let created_at = now();
        let chat_id = random_id(8);
        std::fs::create_dir_all(self.scratch(&chat_id)).map_err(|error| format!("Could not make a scratch folder: {error}."))?;
        let inserted = {
            let tx = db.unchecked_transaction().map_err(failed)?;
            tx.prepare_cached(
                "insert into projects (id, name, folder, extra_folders, seed, picture, created_at)
                 values (?1, ?2, null, '[]', ?3, null, ?4)",
            )
            .map_err(failed)?
            .execute(params![project_id, default_project, seed, created_at])
            .map_err(failed)?;
            let inserted = Self::insert_channel(&tx, chat_id, &project_id, ChannelKind::Channel, chat_name, None, None, None, false, false)?;
            tx.prepare_cached("insert or replace into settings (key, value) values (?1, ?2)")
                .map_err(failed)?
                .execute(params![current_key, &inserted.id])
                .map_err(failed)?;
            tx.commit().map_err(failed)?;
            inserted
        };
        let project = StoredProject {
            id: project_id,
            name: default_project.to_owned(),
            folder: None,
            extra_folders: Vec::new(),
            seed,
            picture: None,
            notes: String::new(),
            created_at,
        };
        {
            let mut reg = self.authors.write().unwrap_or_else(|p| p.into_inner());
            reg.loaded = false;
            reg.by_id.clear();
            reg.by_key.clear();
        }
        self.mutate_snapshot(|snap| *snap = None);
        Ok((project, inserted))
    }

    /// Inserts a new channel's row. The caller holds the writer and patches the cached snapshot once it is kept.
    #[allow(clippy::too_many_arguments)]
    fn insert_channel(
        db: &Connection,
        id: String,
        project_id: &str,
        kind: ChannelKind,
        name: &str,
        folder: Option<&str>,
        model: Option<&Seat>,
        raw_model: Option<&str>,
        worktree: bool,
        automation: bool,
    ) -> Result<StoredChannel> {
        let created_at = now();
        db.prepare_cached(
            "insert into channels (id, project_id, kind, name, folder, model, worktree, automation, created_at) values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )
        .map_err(failed)?
        .execute(params![id, project_id, channel_kind_code(kind), name, folder, raw_model, worktree, automation, created_at])
        .map_err(failed)?;
        Ok(StoredChannel {
            id,
            project_id: project_id.to_owned(),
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
            paused_until: None,
            paused_by: Vec::new(),
            paused_items: Vec::new(),
            archived: false,
            archived_at: None,
            unarchived_at: None,
            extra_folders: Vec::new(),
            team: None,
            automation,
            auto_continue: true,
            suggestion: None,
            last_seq: 0,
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
        db.prepare_cached("update channels set created_at = ?2, name = coalesce(?3, name) where id = ?1")
            .map_err(failed)?
            .execute(params![id, at, name])
            .map_err(failed)?;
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
        let tx = db.unchecked_transaction().map_err(failed)?;
        let mut changed = Vec::new();
        {
            let mut update = if archived {
                tx.prepare_cached("update channels set archived = 1, archived_at = ?2 where id = ?1 and archived = 0").map_err(failed)?
            } else {
                tx.prepare_cached("update channels set archived = 0, archived_at = null, unarchived_at = ?2 where id = ?1 and archived = 1").map_err(failed)?
            };
            for id in ids {
                if update.execute(params![id, at]).map_err(failed)? > 0 {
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
                            let c = Arc::make_mut(channel);
                            c.archived = archived;
                            if archived {
                                c.archived_at = Some(at);
                            } else {
                                c.archived_at = None;
                                c.unarchived_at = Some(at);
                            }
                        }
                    }
                }
            });
        }
        Ok(changed)
    }

    /// Whether `channel_id`'s `messages` and `steps` are currently packed in `channel_archives`.
    pub fn is_packed(&self, channel_id: &str) -> bool {
        self.packed.read().unwrap_or_else(|p| p.into_inner()).contains(channel_id)
    }

    /// Unpacks `channel_id` if it is currently packed. Fast O(1) read-lock check when already unpacked.
    pub fn ensure_unpacked(&self, channel_id: &str) -> Result<()> {
        if self.is_packed(channel_id) {
            self.unpack_channel(channel_id)?;
        }
        Ok(())
    }

    /// Packs an archived chat's `messages` and `steps` into one zlib-compressed blob in `channel_archives` and
    /// deletes the raw rows in one transaction, after verifying the compressed blob reads back identically.
    /// Reads and compresses without holding the writer lock, then re-checks row counts and max keys before deleting.
    pub fn pack_channel(&self, channel_id: &str) -> Result<bool> {
        if self.is_packed(channel_id) {
            return Ok(false);
        }
        let (messages, steps, msg_count, max_seq, step_count, max_step_id) = {
            let db = self.read_lock();
            let archived: Option<bool> = db
                .prepare_cached("select archived from channels where id = ?1")
                .map_err(failed)?
                .query_row([channel_id], |row| row.get(0))
                .optional()
                .map_err(failed)?;
            if archived != Some(true) {
                return Ok(false);
            }
            let already: bool = db
                .prepare_cached("select exists(select 1 from channel_archives where channel_id = ?1)")
                .map_err(failed)?
                .query_row([channel_id], |row| row.get(0))
                .map_err(failed)?;
            if already {
                drop(db);
                self.packed.write().unwrap_or_else(|p| p.into_inner()).insert(channel_id.to_owned());
                return Ok(false);
            }
            let messages: Vec<ArchivedMessageRow> = {
                let mut stmt = db
                    .prepare_cached(
                        "select id, run_id, seq, sender, recipients, kind, main, body, verdict, author_id, author_speed, at, images, thread
                         from messages where channel_id = ?1 order by seq",
                    )
                    .map_err(failed)?;
                let rows = stmt
                    .query_map([channel_id], |row| {
                        Ok(ArchivedMessageRow {
                            id: row.get(0)?,
                            run_id: row.get(1)?,
                            seq: row.get(2)?,
                            sender: row.get(3)?,
                            recipients: row.get(4)?,
                            kind: row.get(5)?,
                            main: row.get(6)?,
                            body: row.get(7)?,
                            verdict: row.get(8)?,
                            author_id: row.get(9)?,
                            author_speed: row.get(10)?,
                            at: row.get(11)?,
                            images: row.get(12)?,
                            thread: row.get(13)?,
                        })
                    })
                    .map_err(failed)?;
                rows.collect::<rusqlite::Result<_>>().map_err(failed)?
            };
            let steps: Vec<ArchivedStepRow> = {
                let mut stmt = db
                    .prepare_cached(
                        "select id, run_id, handle, after_seq, kind, body, detail, at, call_id, within_call, act, images
                         from steps where channel_id = ?1 order by id",
                    )
                    .map_err(failed)?;
                let rows = stmt
                    .query_map([channel_id], |row| {
                        Ok(ArchivedStepRow {
                            id: row.get(0)?,
                            run_id: row.get(1)?,
                            handle: row.get(2)?,
                            after_seq: row.get(3)?,
                            kind: row.get(4)?,
                            body: row.get(5)?,
                            detail: row.get(6)?,
                            at: row.get(7)?,
                            call_id: row.get(8)?,
                            within_call: row.get(9)?,
                            act: row.get(10)?,
                            images: row.get(11)?,
                        })
                    })
                    .map_err(failed)?;
                rows.collect::<rusqlite::Result<_>>().map_err(failed)?
            };
            let msg_count = messages.len() as i64;
            let max_seq = messages.last().map(|m| m.seq);
            let step_count = steps.len() as i64;
            let max_step_id = steps.last().map(|s| s.id);
            (messages, steps, msg_count, max_seq, step_count, max_step_id)
        };

        if messages.is_empty() && steps.is_empty() {
            return Ok(false);
        }

        let payload = ArchivedPayload { messages, steps };
        let compressed = compress_archive(&payload)?;
        let packed_at = now();

        let db = self.lock();
        let tx = db.unchecked_transaction().map_err(failed)?;
        // A chat put away with work still open goes on writing: it is packed once that is over.
        let archived: Option<bool> = tx
            .prepare_cached(
                "select archived = 1 and paused_until is null
                   and not exists (select 1 from tasks where channel_id = channels.id and status in (0, 5, 6, 7))
                 from channels where id = ?1",
            )
            .map_err(failed)?
            .query_row([channel_id], |row| row.get(0))
            .optional()
            .map_err(failed)?;
        if archived != Some(true) {
            return Ok(false);
        }
        let already: bool = tx
            .prepare_cached("select exists(select 1 from channel_archives where channel_id = ?1)")
            .map_err(failed)?
            .query_row([channel_id], |row| row.get(0))
            .map_err(failed)?;
        if already {
            drop(tx);
            drop(db);
            self.packed.write().unwrap_or_else(|p| p.into_inner()).insert(channel_id.to_owned());
            return Ok(false);
        }
        let (cur_msg_count, cur_max_seq): (i64, Option<i64>) = tx
            .prepare_cached("select count(*), max(seq) from messages where channel_id = ?1")
            .map_err(failed)?
            .query_row([channel_id], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(failed)?;
        let (cur_step_count, cur_max_step_id): (i64, Option<i64>) = tx
            .prepare_cached("select count(*), max(id) from steps where channel_id = ?1")
            .map_err(failed)?
            .query_row([channel_id], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(failed)?;
        if cur_msg_count != msg_count || cur_max_seq != max_seq || cur_step_count != step_count || cur_max_step_id != max_step_id {
            // Something changed while compressing off-lock; leave rows intact for a later sweep.
            return Ok(false);
        }
        tx.prepare_cached("insert into channel_archives (channel_id, format, data, packed_at) values (?1, ?2, ?3, ?4)")
            .map_err(failed)?
            .execute(params![channel_id, ARCHIVE_FORMAT_JSON_ZLIB, compressed, packed_at])
            .map_err(failed)?;
        tx.prepare_cached("delete from messages where channel_id = ?1").map_err(failed)?.execute([channel_id]).map_err(failed)?;
        tx.prepare_cached("delete from steps where channel_id = ?1").map_err(failed)?.execute([channel_id]).map_err(failed)?;
        tx.commit().map_err(failed)?;
        // Said before the writer lock goes: whoever writes next knows the rows are packed.
        self.packed.write().unwrap_or_else(|p| p.into_inner()).insert(channel_id.to_owned());
        Ok(true)
    }

    /// Restores a packed chat's `messages` and `steps` from `channel_archives`, remapping `steps.id` (and
    /// `agent_last_steps.step_id`) when another chat has reused any of its old step ids. Never deletes the blob
    /// if reading or decoding fails.
    pub fn unpack_channel(&self, channel_id: &str) -> Result<bool> {
        let blob: Option<(i64, Vec<u8>)> = {
            let db = self.read_lock();
            let found = db
                .prepare_cached("select format, data from channel_archives where channel_id = ?1")
                .map_err(failed)?
                .query_row([channel_id], |row| Ok((row.get(0)?, row.get(1)?)))
                .optional()
                .map_err(failed)?;
            found
        };
        let Some((format, data)) = blob else {
            self.packed.write().unwrap_or_else(|p| p.into_inner()).remove(channel_id);
            return Ok(false);
        };
        let payload = decompress_archive(format, &data)?;

        let db = self.lock();
        let tx = db.unchecked_transaction().map_err(failed)?;
        let still_there: bool = tx
            .prepare_cached("select exists(select 1 from channel_archives where channel_id = ?1)")
            .map_err(failed)?
            .query_row([channel_id], |row| row.get(0))
            .map_err(failed)?;
        if !still_there {
            drop(tx);
            drop(db);
            self.packed.write().unwrap_or_else(|p| p.into_inner()).remove(channel_id);
            return Ok(false);
        }
        {
            let mut ins_msg = tx
                .prepare_cached(
                    "insert into messages (id, channel_id, run_id, seq, sender, recipients, kind, main, body, verdict, author_id, author_speed, at, images, thread)
                     values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
                )
                .map_err(failed)?;
            for m in &payload.messages {
                ins_msg
                    .execute(params![
                        m.id,
                        channel_id,
                        m.run_id,
                        m.seq,
                        m.sender,
                        m.recipients,
                        m.kind,
                        m.main,
                        m.body,
                        m.verdict,
                        m.author_id,
                        m.author_speed,
                        m.at,
                        m.images,
                        m.thread,
                    ])
                    .map_err(failed)?;
            }
        }
        if !payload.steps.is_empty() {
            let max_existing: Option<i64> = tx.prepare_cached("select max(id) from steps").map_err(failed)?.query_row([], |row| row.get(0)).map_err(failed)?;
            let mut has_collision = false;
            if let Some(max_id) = max_existing {
                if payload.steps.first().is_some_and(|s| s.id <= max_id) {
                    let mut check = tx.prepare_cached("select exists(select 1 from steps where id = ?1)").map_err(failed)?;
                    for s in &payload.steps {
                        if check.query_row([s.id], |row| row.get::<_, bool>(0)).map_err(failed)? {
                            has_collision = true;
                            break;
                        }
                    }
                }
            }
            let mut ins_step = tx
                .prepare_cached(
                    "insert into steps (id, channel_id, run_id, handle, after_seq, kind, body, detail, at, call_id, within_call, act, images)
                     values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                )
                .map_err(failed)?;
            if has_collision {
                let mut next_id = max_existing.unwrap_or(0) + 1;
                let mut id_map: Vec<(i64, i64)> = Vec::with_capacity(payload.steps.len());
                for s in &payload.steps {
                    let new_id = next_id;
                    next_id += 1;
                    ins_step
                        .execute(params![
                            new_id,
                            channel_id,
                            s.run_id,
                            s.handle,
                            s.after_seq,
                            s.kind,
                            s.body,
                            s.detail,
                            s.at,
                            s.call_id,
                            s.within_call,
                            s.act,
                            s.images,
                        ])
                        .map_err(failed)?;
                    id_map.push((s.id, new_id));
                }
                let mut remap = tx.prepare_cached("update agent_last_steps set step_id = ?3 where channel_id = ?1 and step_id = ?2").map_err(failed)?;
                for (old_id, new_id) in id_map {
                    remap.execute(params![channel_id, old_id, new_id]).map_err(failed)?;
                }
            } else {
                for s in &payload.steps {
                    ins_step
                        .execute(params![
                            s.id,
                            channel_id,
                            s.run_id,
                            s.handle,
                            s.after_seq,
                            s.kind,
                            s.body,
                            s.detail,
                            s.at,
                            s.call_id,
                            s.within_call,
                            s.act,
                            s.images,
                        ])
                        .map_err(failed)?;
                }
            }
        }
        tx.prepare_cached("delete from channel_archives where channel_id = ?1").map_err(failed)?.execute([channel_id]).map_err(failed)?;
        tx.commit().map_err(failed)?;
        self.packed.write().unwrap_or_else(|p| p.into_inner()).remove(channel_id);
        Ok(true)
    }

    /// Returns `channel_id -> max(messages.at)` for all non-archived channels that have at least one message.
    /// Uses one point lookup per active channel via `messages_by_channel (channel_id, seq)` instead of scanning all messages.
    pub fn latest_message_times(&self) -> Result<HashMap<String, i64>> {
        let db = self.read_lock();
        let mut stmt = db
            .prepare_cached(
                "select c.id, (select m.at from messages m where m.channel_id = c.id order by m.seq desc limit 1)
                 from channels c
                 where c.archived = 0",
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
    }

    /// Channel ids that have any task currently working (0), paused (5), queued (6), or reviewing (7).
    pub fn open_task_channel_ids(&self) -> Result<HashSet<String>> {
        let db = self.read_lock();
        let mut stmt = db.prepare_cached("select distinct channel_id from tasks where status in (0, 5, 6, 7)").map_err(failed)?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0)).map_err(failed)?;
        rows.collect::<rusqlite::Result<_>>().map_err(failed)
    }

    /// Channel ids that own at least one automation (which would cascade-delete with the channel).
    pub fn automation_channel_ids(&self) -> Result<HashSet<String>> {
        let db = self.read_lock();
        let mut stmt = db.prepare_cached("select distinct channel_id from automations").map_err(failed)?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0)).map_err(failed)?;
        rows.collect::<rusqlite::Result<_>>().map_err(failed)
    }

    /// Size in bytes of the compressed blob stored for `channel_id`, if packed.
    #[cfg(test)]
    pub fn archive_blob_len(&self, channel_id: &str) -> Result<Option<usize>> {
        let db = self.read_lock();
        let len: Option<i64> = db
            .prepare_cached("select length(data) from channel_archives where channel_id = ?1")
            .map_err(failed)?
            .query_row([channel_id], |row| row.get(0))
            .optional()
            .map_err(failed)?;
        Ok(len.map(|n| n.max(0) as usize))
    }

    #[cfg(test)]
    pub(crate) fn exec_test_sql(&self, sql: &str) {
        self.lock().execute_batch(sql).unwrap();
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
                        if snap.paused_tasks.contains_key(id) {
                            Arc::make_mut(&mut snap.paused_tasks).remove(id);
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
        db.prepare_cached("update channels set draft = ?2 where id = ?1").map_err(failed)?.execute(params![id, value]).map_err(failed)?;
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
        let tx = db.unchecked_transaction().map_err(failed)?;
        match raw {
            Some(data) => {
                tx.prepare_cached(
                    "insert into channel_draft_images (channel_id, data) values (?1, ?2)
                     on conflict (channel_id) do update set data = excluded.data",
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
        self.patch_channel(id, |ws| ws.draft_images = has);
        Ok(())
    }

    /// The images kept with a channel's unsent draft, as `data:` URLs with their media types; none for a channel that
    /// has none or is gone.
    pub fn draft_images(&self, id: &str) -> Result<Vec<ImageAttachment>> {
        let raw: Option<String> = self
            .read_lock()
            .prepare_cached("select data from channel_draft_images where channel_id = ?1")
            .map_err(failed)?
            .query_row([id], |row| row.get(0))
            .optional()
            .map_err(failed)?;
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
        db.prepare_cached("update channels set landing = ?2 where id = ?1").map_err(failed)?.execute(params![id, raw]).map_err(failed)?;
        self.patch_channel(id, |ws| ws.landing = landing.cloned());
        Ok(())
    }

    /// Updates the message `seq` boundary marking the start of the active conversation session.
    pub fn set_session_boundary(&self, id: &str, seq: i64) -> Result<()> {
        let db = self.lock();
        db.prepare_cached("update channels set session_boundary_seq = ?2 where id = ?1").map_err(failed)?.execute(params![id, seq]).map_err(failed)?;
        self.patch_channel(id, |ws| ws.session_boundary_seq = seq);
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

    /// Whether what a usage limit paused in a channel goes on by itself once the limit resets.
    pub fn set_auto_continue(&self, id: &str, on: bool) -> Result<()> {
        let db = self.lock();
        db.prepare_cached("update channels set auto_continue = ?2 where id = ?1").map_err(failed)?.execute(params![id, on]).map_err(failed)?;
        self.patch_channel(id, |channel| channel.auto_continue = on);
        Ok(())
    }

    /// Keeps the next message that the reply `seq` suggests, unless something was said in the channel since.
    pub fn set_suggestion(&self, id: &str, seq: i64, suggestion: &str) -> Result<()> {
        let db = self.lock();
        let kept = db
            .prepare_cached("update channels set suggestion = ?3 where id = ?1 and last_seq = ?2")
            .map_err(failed)?
            .execute(params![id, seq, suggestion])
            .map_err(failed)?;
        if kept > 0 {
            self.patch_channel(id, |channel| channel.suggestion = Some(suggestion.to_owned()));
        }
        Ok(())
    }

    fn may_have_draft_images(&self, id: &str) -> bool {
        match self.snapshot_read().as_ref().and_then(|cached| cached.channels.iter().find(|ws| ws.id == id)) {
            Some(ws) => ws.draft_images,
            None => true,
        }
    }

    fn ensure_authors_loaded_in(&self, db: &Connection) -> Result<()> {
        if self.authors.read().unwrap_or_else(|p| p.into_inner()).loaded {
            return Ok(());
        }
        let reloaded = Self::load_authors_in(db)?;
        let mut guard = self.authors.write().unwrap_or_else(|p| p.into_inner());
        if !guard.loaded {
            *guard = reloaded;
        }
        Ok(())
    }

    fn resolve_author_in_tx(&self, tx: &Connection, author: &Author) -> Result<(i64, Option<(AuthorKey, i64)>)> {
        self.ensure_authors_loaded_in(tx)?;
        let key = AuthorKey::of(author);
        if let Some(&id) = self.authors.read().unwrap_or_else(|p| p.into_inner()).by_key.get(&key) {
            return Ok((id, None));
        }
        tx.prepare_cached("insert or ignore into authors (name, role, provider, model, effort) values (?1, ?2, ?3, ?4, ?5)")
            .map_err(failed)?
            .execute(params![key.name, key.role, key.provider, key.model, key.effort])
            .map_err(failed)?;
        let id: i64 = tx
            .prepare_cached("select id from authors where name = ?1 and role = ?2 and provider = ?3 and model = ?4 and effort = ?5")
            .map_err(failed)?
            .query_row(params![key.name, key.role, key.provider, key.model, key.effort], |row| row.get(0))
            .map_err(failed)?;
        Ok((id, Some((key, id))))
    }

    fn cache_author(&self, added: Option<(AuthorKey, i64)>) {
        let Some((key, id)) = added else { return };
        let mut reg = self.authors.write().unwrap_or_else(|p| p.into_inner());
        let author = key.clone().into_template();
        reg.by_key.insert(key, id);
        reg.by_id.insert(id, author);
    }

    fn author_from_registry(authors: &AuthorRegistry, db: &Connection, author_id: i64, speed: Option<f64>) -> rusqlite::Result<Author> {
        if let Some(template) = authors.by_id.get(&author_id) {
            return Ok(template.clone().at(speed));
        }
        db.prepare_cached("select name, role, provider, model, effort from authors where id = ?1")?.query_row([author_id], |row| {
            let effort: String = row.get(4)?;
            Ok(Author {
                name: row.get(0)?,
                role: role_from_code(row.get(1)?),
                provider: provider_from_code(row.get(2)?),
                model: row.get(3)?,
                effort: (!effort.is_empty()).then_some(effort),
                speed,
            })
        })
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
        self.add_task_with_status(channel_id, handle, title, TaskStatus::Working, writes, request, author, root_seq, skills)
    }

    /// Keeps a new queued task waiting for a free worker seat.
    #[allow(clippy::too_many_arguments)]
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
        self.add_task_with_status(channel_id, handle, title, TaskStatus::Queued, writes, request, author, root_seq, skills)
    }

    #[allow(clippy::too_many_arguments)]
    fn add_task_with_status(
        &self,
        channel_id: &str,
        handle: &str,
        title: &str,
        status: TaskStatus,
        writes: bool,
        request: &str,
        author: &Author,
        root_seq: i64,
        skills: &[String],
    ) -> Result<StoredTask> {
        let skills_json = (!skills.is_empty()).then(|| serde_json::to_string(skills).unwrap_or_default());
        let at = now();
        let db = self.lock();
        let tx = db.unchecked_transaction().map_err(failed)?;
        let (author_id, new_author) = self.resolve_author_in_tx(&tx, author)?;
        let number: i64 = tx
            .prepare_cached("update channels set last_task_id = last_task_id + 1 where id = ?1 returning last_task_id")
            .map_err(failed)?
            .query_row([channel_id], |row| row.get(0))
            .optional()
            .map_err(failed)?
            .ok_or_else(|| "That channel no longer exists.".to_owned())?;
        let id = number.to_string();
        tx.prepare_cached(
            "insert into tasks (channel_id, id, handle, title, status, writes, request, author_id, author_speed, root_seq, skills, created_at, updated_at)
             values (?1, ?2, ?3, ?4, ?12, ?5, ?6, ?7, ?8, ?9, ?11, ?10, ?10)",
        )
        .map_err(failed)?
        .execute(params![channel_id, number, handle, title, writes, request, author_id, author.speed, root_seq, at, skills_json, task_status_code(status)])
        .map_err(failed)?;
        tx.commit().map_err(failed)?;
        self.cache_author(new_author);
        Ok(StoredTask {
            task: Task {
                id,
                channel_id: channel_id.to_owned(),
                handle: handle.to_owned(),
                title: title.to_owned(),
                status,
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

    /// Assigns a queued task to the worker seat that picked it up and marks it working.
    pub fn assign_task_worker(&self, channel_id: &str, id: &str, handle: &str, author: &Author) -> Result<()> {
        let Some(task_id) = parse_task_id(id) else {
            return Ok(());
        };
        let at = now();
        let db = self.lock();
        let tx = db.unchecked_transaction().map_err(failed)?;
        let (author_id, new_author) = self.resolve_author_in_tx(&tx, author)?;
        tx.prepare_cached("update tasks set handle = ?3, author_id = ?4, author_speed = ?5, status = 0, updated_at = ?6 where channel_id = ?1 and id = ?2")
            .map_err(failed)?
            .execute(params![channel_id, task_id, handle, author_id, author.speed, at])
            .map_err(failed)?;
        tx.commit().map_err(failed)?;
        self.sync_paused_task_in(&db, channel_id);
        self.cache_author(new_author);
        Ok(())
    }

    const TASKS_BY_CHANNEL: &'static str =
        "select id, handle, title, status, writes, request, author_id, author_speed, replies, root_seq, created_at, updated_at,
           session, worktree, base, reviews, channel_id, land_from, land_to, landing, resumes_at, seat, skills from tasks
           where channel_id = ?1 order by id";
    const TASK_ONE: &'static str = "select id, handle, title, status, writes, request, author_id, author_speed, replies, root_seq, created_at, updated_at,
           session, worktree, base, reviews, channel_id, land_from, land_to, landing, resumes_at, seat, skills from tasks
           where channel_id = ?1 and id = ?2";
    const BOARD_TASKS_OPEN: &'static str =
        "select id, handle, title, status, writes, request, author_id, author_speed, replies, root_seq, created_at, updated_at,
           session, worktree, base, reviews, channel_id, land_from, land_to, landing, resumes_at, seat, skills from tasks
           where status in (0, 1, 5, 6, 7) order by updated_at desc limit ?1";
    const BOARD_TASKS_DONE: &'static str =
        "select id, handle, title, status, writes, request, author_id, author_speed, replies, root_seq, created_at, updated_at,
           session, worktree, base, reviews, channel_id, land_from, land_to, landing, resumes_at, seat, skills from tasks
           where status in (2, 3, 4) and updated_at >= ?2 order by updated_at desc limit ?1";
    const BOARD_VIEW_OPEN: &'static str =
        "select id, handle, title, status, writes, request, author_id, author_speed, replies, root_seq, created_at, updated_at,
           channel_id, landing, resumes_at from tasks
           where status in (0, 1, 5, 6, 7) order by updated_at desc limit ?1";
    const BOARD_VIEW_DONE: &'static str =
        "select id, handle, title, status, writes, request, author_id, author_speed, replies, root_seq, created_at, updated_at,
           channel_id, landing, resumes_at from tasks
           where status in (2, 3, 4) and updated_at >= ?2 order by updated_at desc limit ?1";
    const TASKS_PAUSED: &'static str = "select id, handle, title, status, writes, request, author_id, author_speed, replies, root_seq, created_at, updated_at,
           session, worktree, base, reviews, channel_id, land_from, land_to, landing, resumes_at, seat, skills from tasks
           where status = 5 and status in (0, 5, 6, 7)";

    fn task_row(authors: &AuthorRegistry, db: &Connection, row: &Row) -> rusqlite::Result<StoredTask> {
        let id_num: i64 = row.get(0)?;
        let status: i64 = row.get(3)?;
        let author_id: i64 = row.get(6)?;
        let author_speed: Option<f64> = row.get(7)?;
        let author = Self::author_from_registry(authors, db, author_id, author_speed)?;
        let landing = col_opt_str(row, 19)?;
        let seat = col_opt_str(row, 21)?;
        let skills = col_opt_str(row, 22)?;
        Ok(StoredTask {
            task: Task {
                id: id_num.to_string(),
                channel_id: row.get(16)?,
                handle: row.get(1)?,
                title: row.get(2)?,
                status: task_status_from_code(status),
                writes: row.get(4)?,
                request: row.get(5)?,
                author,
                replies: row.get(8)?,
                root_seq: row.get(9)?,
                landing: landing.and_then(|raw| serde_json::from_str(raw).ok()),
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
            seat: seat.and_then(|raw| serde_json::from_str(raw).ok()),
            skills: skills.and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default(),
        })
    }

    fn tasks_in(&self, db: &Connection, channel_id: &str) -> Result<Vec<StoredTask>> {
        self.ensure_authors_loaded_in(db)?;
        let authors = self.authors.read().unwrap_or_else(|p| p.into_inner());
        let mut query = db.prepare_cached(Self::TASKS_BY_CHANNEL).map_err(failed)?;
        let mut rows = query.query([channel_id]).map_err(failed)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(failed)? {
            out.push(Self::task_row(&authors, db, row).map_err(failed)?);
        }
        Ok(out)
    }

    /// Every task of a channel, oldest first.
    pub fn tasks(&self, channel_id: &str) -> Result<Vec<StoredTask>> {
        self.tasks_in(&self.read_lock(), channel_id)
    }

    fn paused_task_channels_in(db: &Connection) -> Result<HashMap<String, i64>> {
        // Literal `status in (0, 5, 6, 7)` lets SQLite satisfy this with a covering seek on `tasks_by_status` and no temp B-tree.
        let mut query = db
            .prepare_cached("select channel_id, min(coalesce(resumes_at, 0)) from tasks where status = 5 and status in (0, 5, 6, 7) group by channel_id")
            .map_err(failed)?;
        let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?))).map_err(failed)?;
        rows.collect::<rusqlite::Result<_>>().map_err(failed)
    }

    fn channel_paused_task_in(db: &Connection, channel_id: &str) -> Result<Option<i64>> {
        let mut query = db.prepare_cached("select min(coalesce(resumes_at, 0)) from tasks where channel_id = ?1 and status = 5").map_err(failed)?;
        query.query_row([channel_id], |row| row.get(0)).map_err(failed)
    }

    /// Refreshes one channel's entry in the cached snapshot's `paused_tasks` map. Must be called while holding `self.inner`.
    fn sync_paused_task_in(&self, db: &Connection, channel_id: &str) {
        let next = Self::channel_paused_task_in(db, channel_id).unwrap_or_default();
        self.mutate_snapshot(|slot| {
            if let Some(cached) = slot.as_mut() {
                let current = cached.paused_tasks.get(channel_id).copied();
                if current == next {
                    return;
                }
                let snap = Arc::make_mut(cached);
                let map = Arc::make_mut(&mut snap.paused_tasks);
                match next {
                    Some(at) => {
                        map.insert(channel_id.to_owned(), at);
                    }
                    None => {
                        map.remove(channel_id);
                    }
                }
            }
        });
    }

    /// When the first of a channel's tasks paused at a usage limit may go on; `None` when it has none.
    pub fn channel_paused_task(&self, channel_id: &str) -> Result<Option<i64>> {
        Self::channel_paused_task_in(&self.read_lock(), channel_id)
    }

    /// Every channel that has a task paused at a usage limit, with when the first of them may go on.
    pub fn paused_task_channels(&self) -> Result<HashMap<String, i64>> {
        Self::paused_task_channels_in(&self.read_lock())
    }

    pub fn task(&self, channel_id: &str, id: &str) -> Result<Option<StoredTask>> {
        let Some(task_id) = parse_task_id(id) else {
            return Ok(None);
        };
        let db = self.read_lock();
        self.ensure_authors_loaded_in(&db)?;
        let authors = self.authors.read().unwrap_or_else(|p| p.into_inner());
        let mut query = db.prepare_cached(Self::TASK_ONE).map_err(failed)?;
        query.query_row(params![channel_id, task_id], |row| Self::task_row(&authors, &db, row)).optional().map_err(failed)
    }

    pub fn set_task_status(&self, channel_id: &str, id: &str, status: TaskStatus) -> Result<()> {
        let Some(task_id) = parse_task_id(id) else {
            return Ok(());
        };
        // Clear a stale blocked landing when the task moves on (working, reviewing, or ended) so a later
        // question for the lead is not mistaken for needing the person. Leave applied/pushed/undone intact.
        let sql = if matches!(status, TaskStatus::Waiting | TaskStatus::Paused) {
            "update tasks set status = ?3, resumes_at = null, updated_at = ?4 where channel_id = ?1 and id = ?2"
        } else {
            "update tasks set status = ?3, resumes_at = null, landing = case when json_extract(landing, '$.status') = 'blocked' then null else landing end, updated_at = ?4 where channel_id = ?1 and id = ?2"
        };
        let db = self.lock();
        db.prepare_cached(sql).map_err(failed)?.execute(params![channel_id, task_id, task_status_code(status), now()]).map_err(failed)?;
        self.sync_paused_task_in(&db, channel_id);
        Ok(())
    }

    /// Pauses a task until `resumes_at`, in milliseconds since 1970.
    pub fn pause_task(&self, channel_id: &str, id: &str, resumes_at: i64) -> Result<()> {
        let Some(task_id) = parse_task_id(id) else {
            return Ok(());
        };
        let db = self.lock();
        db.prepare_cached("update tasks set status = 5, resumes_at = ?3, updated_at = ?4 where channel_id = ?1 and id = ?2")
            .map_err(failed)?
            .execute(params![channel_id, task_id, resumes_at, now()])
            .map_err(failed)?;
        self.sync_paused_task_in(&db, channel_id);
        Ok(())
    }

    fn board_task_row(authors: &AuthorRegistry, db: &Connection, row: &Row) -> rusqlite::Result<Task> {
        let id_num: i64 = row.get(0)?;
        let status: i64 = row.get(3)?;
        let author_id: i64 = row.get(6)?;
        let author_speed: Option<f64> = row.get(7)?;
        let author = Self::author_from_registry(authors, db, author_id, author_speed)?;
        let landing = col_opt_str(row, 13)?;
        Ok(Task {
            id: id_num.to_string(),
            channel_id: row.get(12)?,
            handle: row.get(1)?,
            title: row.get(2)?,
            status: task_status_from_code(status),
            writes: row.get(4)?,
            request: row.get(5)?,
            author,
            replies: row.get(8)?,
            root_seq: row.get(9)?,
            landing: landing.and_then(|raw| serde_json::from_str(raw).ok()),
            resumes_at: row.get(14)?,
            created_at: row.get(10)?,
            updated_at: row.get(11)?,
        })
    }

    /// Slim variant of `board_tasks` returning only the fields sent to the Board UI, avoiding selecting and parsing
    /// internal columns (`session`, `worktree`, `base`, `reviews`, `land_from`, `land_to`, `seat`, `skills`).
    pub fn board_tasks_view(&self, since: i64, most: usize) -> Result<Vec<Task>> {
        let db = self.read_lock();
        self.ensure_authors_loaded_in(&db)?;
        let authors = self.authors.read().unwrap_or_else(|p| p.into_inner());
        let mut out = Vec::with_capacity(most.min(64));
        {
            let mut query = db.prepare_cached(Self::BOARD_VIEW_OPEN).map_err(failed)?;
            let mut rows = query.query([most as i64]).map_err(failed)?;
            while let Some(row) = rows.next().map_err(failed)? {
                out.push(Self::board_task_row(&authors, &db, row).map_err(failed)?);
            }
        }
        {
            let mut query = db.prepare_cached(Self::BOARD_VIEW_DONE).map_err(failed)?;
            let mut rows = query.query(params![most as i64, since]).map_err(failed)?;
            while let Some(row) = rows.next().map_err(failed)? {
                out.push(Self::board_task_row(&authors, &db, row).map_err(failed)?);
            }
        }
        Ok(out)
    }

    /// What the Board shows, in every channel, newest change first: every task that is not over, and those over since
    /// `since`, in milliseconds since 1970. At most `most` of each.
    pub fn board_tasks(&self, since: i64, most: usize) -> Result<Vec<StoredTask>> {
        let db = self.read_lock();
        self.ensure_authors_loaded_in(&db)?;
        let authors = self.authors.read().unwrap_or_else(|p| p.into_inner());
        let mut out = Vec::with_capacity(most.min(64));
        {
            let mut query = db.prepare_cached(Self::BOARD_TASKS_OPEN).map_err(failed)?;
            let mut rows = query.query([most as i64]).map_err(failed)?;
            while let Some(row) = rows.next().map_err(failed)? {
                out.push(Self::task_row(&authors, &db, row).map_err(failed)?);
            }
        }
        {
            let mut query = db.prepare_cached(Self::BOARD_TASKS_DONE).map_err(failed)?;
            let mut rows = query.query(params![most as i64, since]).map_err(failed)?;
            while let Some(row) = rows.next().map_err(failed)? {
                out.push(Self::task_row(&authors, &db, row).map_err(failed)?);
            }
        }
        Ok(out)
    }

    /// Every paused task, in every channel: what goes on at its time, also after a restart.
    pub fn paused_tasks(&self) -> Result<Vec<StoredTask>> {
        let db = self.read_lock();
        self.ensure_authors_loaded_in(&db)?;
        let authors = self.authors.read().unwrap_or_else(|p| p.into_inner());
        let mut query = db.prepare_cached(Self::TASKS_PAUSED).map_err(failed)?;
        let mut rows = query.query([]).map_err(failed)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(failed)? {
            out.push(Self::task_row(&authors, &db, row).map_err(failed)?);
        }
        Ok(out)
    }

    /// Moves a task's worker onto `seat`, as `author`; `None` puts it back on its handle's seat.
    pub fn set_task_seat(&self, channel_id: &str, id: &str, seat: Option<&Seat>, author: &Author) -> Result<()> {
        let Some(task_id) = parse_task_id(id) else {
            return Ok(());
        };
        let seat = seat.map(serde_json::to_string).transpose().map_err(|error| error.to_string())?;
        let db = self.lock();
        let tx = db.unchecked_transaction().map_err(failed)?;
        let (author_id, new_author) = self.resolve_author_in_tx(&tx, author)?;
        tx.prepare_cached("update tasks set seat = ?3, author_id = ?4, author_speed = ?5, updated_at = ?6 where channel_id = ?1 and id = ?2")
            .map_err(failed)?
            .execute(params![channel_id, task_id, seat, author_id, author.speed, now()])
            .map_err(failed)?;
        tx.commit().map_err(failed)?;
        self.sync_paused_task_in(&db, channel_id);
        self.cache_author(new_author);
        Ok(())
    }

    /// Keeps the CLI session a task's worker continues.
    pub fn set_task_session(&self, channel_id: &str, id: &str, session: Option<&str>) -> Result<()> {
        let Some(task_id) = parse_task_id(id) else {
            return Ok(());
        };
        self.lock()
            .prepare_cached("update tasks set session = ?3 where channel_id = ?1 and id = ?2")
            .map_err(failed)?
            .execute(params![channel_id, task_id, session])
            .map_err(failed)?;
        Ok(())
    }

    /// Keeps the worktree a writing task works in, and the commit its diff is taken against.
    pub fn set_task_worktree(&self, channel_id: &str, id: &str, worktree: Option<&str>, base: Option<&str>) -> Result<()> {
        let Some(task_id) = parse_task_id(id) else {
            return Ok(());
        };
        self.lock()
            .prepare_cached("update tasks set worktree = ?3, base = ?4 where channel_id = ?1 and id = ?2")
            .map_err(failed)?
            .execute(params![channel_id, task_id, worktree, base])
            .map_err(failed)?;
        Ok(())
    }

    pub fn set_task_reviews(&self, channel_id: &str, id: &str, reviews: u32) -> Result<()> {
        let Some(task_id) = parse_task_id(id) else {
            return Ok(());
        };
        self.lock()
            .prepare_cached("update tasks set reviews = ?3 where channel_id = ?1 and id = ?2")
            .map_err(failed)?
            .execute(params![channel_id, task_id, reviews])
            .map_err(failed)?;
        Ok(())
    }

    /// Keeps where a writing task's work stands in the channel's worktree: `from` only the first time it is given.
    pub fn set_task_land_range(&self, channel_id: &str, id: &str, from: &str, to: &str) -> Result<()> {
        let Some(task_id) = parse_task_id(id) else {
            return Ok(());
        };
        self.lock()
            .prepare_cached("update tasks set land_from = coalesce(land_from, ?3), land_to = ?4 where channel_id = ?1 and id = ?2")
            .map_err(failed)?
            .execute(params![channel_id, task_id, from, to])
            .map_err(failed)?;
        Ok(())
    }

    /// Keeps where a task's changes went.
    pub fn set_task_landing(&self, channel_id: &str, id: &str, landing: Option<&TaskLanding>) -> Result<()> {
        let Some(task_id) = parse_task_id(id) else {
            return Ok(());
        };
        let raw = landing.map(serde_json::to_string).transpose().map_err(|error| error.to_string())?;
        self.lock()
            .prepare_cached("update tasks set landing = ?3, updated_at = ?4 where channel_id = ?1 and id = ?2")
            .map_err(failed)?
            .execute(params![channel_id, task_id, raw, now()])
            .map_err(failed)?;
        Ok(())
    }

    /// Points a task at the message of the main conversation its thread hangs from.
    pub fn set_task_root(&self, channel_id: &str, id: &str, root_seq: i64) -> Result<()> {
        let Some(task_id) = parse_task_id(id) else {
            return Ok(());
        };
        self.lock()
            .prepare_cached("update tasks set root_seq = ?3 where channel_id = ?1 and id = ?2")
            .map_err(failed)?
            .execute(params![channel_id, task_id, root_seq])
            .map_err(failed)?;
        Ok(())
    }

    pub fn seat_state(&self, channel_id: &str, handle: &str) -> Result<Option<(SeatState, Option<String>)>> {
        self.read_lock()
            .prepare_cached("select state, last_commit from worktree_seats where channel_id = ?1 and handle = ?2")
            .map_err(failed)?
            .query_row(params![channel_id, handle], |row| {
                let state: i64 = row.get(0)?;
                let last_commit: Option<String> = row.get(1)?;
                Ok((SeatState::from_code(state), last_commit))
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
        .execute(params![channel_id, handle, state.as_code(), last_commit])
        .map_err(failed)?;
        Ok(())
    }

    pub fn clear_worktree_seats(&self, channel_id: &str) -> Result<()> {
        let db = self.lock();
        db.prepare_cached("delete from worktree_seats where channel_id = ?1").map_err(failed)?.execute([channel_id]).map_err(failed)?;
        Ok(())
    }

    pub fn mark_read(&self, id: &str) -> Result<bool> {
        let db = self.lock();
        let changed = db
            .prepare_cached("update channels set read_seq = last_seq, unread_count = 0 where id = ?1 and (read_seq < last_seq or unread_count > 0)")
            .map_err(failed)?
            .execute([id])
            .map_err(failed)?;
        if changed > 0 {
            self.patch_channel(id, |ws| ws.unread = 0);
        }
        Ok(changed > 0)
    }

    pub fn post(&self, draft: Draft) -> Result<Message> {
        let at = now();
        // A quiet line in the main chat, as a skill saved, is not a reply: the person has nothing new to read or answer.
        // Nor is an automation's run, which asks the lead as the person would, nor the person's answers to its questions.
        let reply = draft.main && !matches!(draft.kind, MessageKind::Skill | MessageKind::Automation | MessageKind::Scheduled) && draft.from != ANSWERS;
        let next_waiting = if reply && draft.from != USER { team::waiting(draft.kind, draft.body) } else { None };
        let next_question = (next_waiting == Some(Waiting::Question)).then(|| team::question_line(draft.body));
        let recipients_encoded = encode_recipients(&draft.to);
        let images_json = (!draft.images.is_empty()).then(|| serde_json::to_string(&draft.images).ok()).flatten();
        let thread_id = draft.thread.and_then(parse_task_id);
        let id = random_id(8);

        self.ensure_unpacked(draft.channel_id)?;
        let db = self.lock();
        let tx = db.unchecked_transaction().map_err(failed)?;
        let (author_id, new_author) = match &draft.author {
            Some(author) => {
                let (aid, added) = self.resolve_author_in_tx(&tx, author)?;
                (Some(aid), added)
            }
            None => (None, None),
        };
        let author_speed = draft.author.as_ref().and_then(|author| author.speed);
        let (seq, updated_unread): (i64, u32) = if draft.main && draft.from == USER {
            tx.prepare_cached(
                "update channels
                 set last_seq = last_seq + 1, draft = null, has_draft_images = 0, waiting = null, question = null, suggestion = null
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
                     question = ?4,
                     suggestion = null
                 where id = ?1
                 returning last_seq, unread_count",
            )
            .map_err(failed)?
            .query_row(params![draft.channel_id, at, next_waiting.map(waiting_code), next_question.as_deref()], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()
            .map_err(failed)?
            .ok_or_else(|| "That channel no longer exists.".to_owned())?
        } else {
            tx.prepare_cached(
                "update channels
                 set last_seq = last_seq + 1,
                     waiting = case when ?2 = 'user' then null else waiting end,
                     question = case when ?2 = 'user' then null else question end,
                     suggestion = case when ?2 = 'user' then null else suggestion end
                 where id = ?1
                 returning last_seq, unread_count",
            )
            .map_err(failed)?
            .query_row(params![draft.channel_id, draft.from], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()
            .map_err(failed)?
            .ok_or_else(|| "That channel no longer exists.".to_owned())?
        };
        if draft.main && draft.from == USER && self.may_have_draft_images(draft.channel_id) {
            tx.prepare_cached("delete from channel_draft_images where channel_id = ?1").map_err(failed)?.execute([draft.channel_id]).map_err(failed)?;
        }

        tx.prepare_cached(
            "insert into messages (id, channel_id, run_id, seq, sender, recipients, kind, main, body, verdict, author_id, author_speed, at, images, thread)
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        )
        .map_err(failed)?
        .execute(params![
            id,
            draft.channel_id,
            draft.run_id,
            seq,
            draft.from,
            recipients_encoded,
            message_kind_code(draft.kind),
            draft.main,
            draft.body,
            draft.verdict.map(verdict_code),
            author_id,
            author_speed,
            at,
            images_json,
            thread_id,
        ])
        .map_err(failed)?;
        if let Some(tid) = thread_id {
            // Only subagent replies (workers/reviewer) count as replies on a task row — not the lead's prompt or
            // follow-up instructions, user messages, or move notices.
            let subagent_reply = i64::from(!matches!(draft.kind, MessageKind::Moved | MessageKind::Task) && draft.from != LEAD && draft.from != USER);
            tx.prepare_cached("update tasks set replies = replies + ?4, updated_at = ?3 where channel_id = ?1 and id = ?2")
                .map_err(failed)?
                .execute(params![draft.channel_id, tid, at, subagent_reply])
                .map_err(failed)?;
        }
        tx.commit().map_err(failed)?;
        self.cache_author(new_author);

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
        self.patch_channel(&message.channel_id, |ws| {
            ws.last_seq = seq;
            if message.from == USER {
                if message.main {
                    ws.draft = None;
                    ws.draft_images = false;
                }
                ws.waiting = None;
                ws.question = None;
                ws.suggestion = None;
            } else if reply {
                ws.unread = updated_unread;
                ws.replied_at = Some(at);
                ws.waiting = next_waiting;
                ws.question = next_question;
                ws.suggestion = None;
            }
        });
        Ok(message)
    }

    /// Removes one message from a channel (used when cancelling or editing a queued user message before a run reads it)
    /// and returns its original body if it existed.
    pub fn delete_message(&self, channel_id: &str, message_id: &str) -> Result<Option<String>> {
        self.ensure_unpacked(channel_id)?;
        self.lock()
            .prepare_cached("delete from messages where channel_id = ?1 and id = ?2 returning body")
            .map_err(failed)?
            .query_row(params![channel_id, message_id], |row| row.get(0))
            .optional()
            .map_err(failed)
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
        self.ensure_unpacked(channel_id)?;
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
                    let mut produced: Vec<Step> = Vec::with_capacity(batch.len());
                    let mut last_tool_idx: HashMap<(String, String), usize> = HashMap::new();
                    let mut counts: HashMap<String, i64> = HashMap::new();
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
                                            step_kind_code(item.did.kind),
                                            item.did.body,
                                            item.did.detail,
                                            item.at,
                                            item.did.call,
                                            item.did.within,
                                            item.did.act.map(step_act_code),
                                            images_json(&item.images)
                                        ])
                                        .map_err(failed)
                                    {
                                        Ok(_) => {
                                            let step_id = tx.last_insert_rowid();
                                            let idx = produced.len();
                                            if item.did.kind == StepKind::Tool {
                                                last_tool_idx.insert((item.channel_id.clone(), item.handle.clone()), idx);
                                            }
                                            *counts.entry(item.channel_id.clone()).or_default() += 1;
                                            produced.push(step_of(
                                                step_id,
                                                &item.channel_id,
                                                &item.run_id,
                                                &item.handle,
                                                item.after,
                                                item.at,
                                                item.did,
                                                item.images,
                                            ));
                                        }
                                        Err(err) => {
                                            failed_err = Some(err);
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                        if failed_err.is_none() && !last_tool_idx.is_empty() {
                            match tx.prepare_cached(UPSERT_LAST_TOOL_STEP).map_err(failed) {
                                Err(err) => failed_err = Some(err),
                                Ok(mut upsert) => {
                                    for idx in last_tool_idx.into_values() {
                                        let step = &produced[idx];
                                        if let Err(err) = upsert
                                            .execute(params![
                                                step.channel_id,
                                                step.handle,
                                                step.id,
                                                step.run_id,
                                                step.after,
                                                step.body,
                                                step.detail,
                                                step.at,
                                                step.call,
                                                step.within,
                                                step.act.map(step_act_code),
                                                images_json(&step.images)
                                            ])
                                            .map_err(failed)
                                        {
                                            failed_err = Some(err);
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                        if failed_err.is_none() && !counts.is_empty() {
                            match tx.prepare_cached("update channels set step_count = step_count + ?2 where id = ?1").map_err(failed) {
                                Err(err) => failed_err = Some(err),
                                Ok(mut bump) => {
                                    for (ch, delta) in counts {
                                        if let Err(err) = bump.execute(params![ch, delta]).map_err(failed) {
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
        let _committing_guard = CommittingGuard(lock);
        let own_result = {
            let db = self.lock();
            let res = match db.unchecked_transaction().map_err(failed) {
                Err(err) => Err(err),
                Ok(tx) => {
                    let img_json = images_json(&images);
                    let inserted = tx
                        .prepare_cached(INSERT_STEP)
                        .map_err(failed)
                        .and_then(|mut stmt| {
                            stmt.execute(params![
                                channel_id,
                                run_id,
                                handle,
                                after,
                                step_kind_code(did.kind),
                                did.body,
                                did.detail,
                                at,
                                did.call,
                                did.within,
                                did.act.map(step_act_code),
                                img_json
                            ])
                            .map_err(failed)
                        })
                        .map(|_| tx.last_insert_rowid())
                        .and_then(|step_id| {
                            if did.kind == StepKind::Tool {
                                tx.prepare_cached(UPSERT_LAST_TOOL_STEP)
                                    .map_err(failed)?
                                    .execute(params![
                                        channel_id,
                                        handle,
                                        step_id,
                                        run_id,
                                        after,
                                        did.body,
                                        did.detail,
                                        at,
                                        did.call,
                                        did.within,
                                        did.act.map(step_act_code),
                                        img_json
                                    ])
                                    .map_err(failed)?;
                            }
                            tx.prepare_cached("update channels set step_count = step_count + 1 where id = ?1")
                                .map_err(failed)?
                                .execute([channel_id])
                                .map_err(failed)?;
                            Ok(step_of(step_id, channel_id, run_id, handle, after, at, did, images))
                        });
                    match inserted {
                        Ok(step) => tx.commit().map_err(failed).map(|()| step),
                        Err(err) => Err(err),
                    }
                }
            };
            res
        };

        let mut rounds = 0usize;
        loop {
            let batch: Vec<PendingStep> = {
                let mut batcher = lock.lock().unwrap_or_else(|p| p.into_inner());
                if batcher.queue.is_empty() {
                    batcher.committing = false;
                    break;
                }
                let take = if rounds >= 2 { batcher.queue.len() } else { batcher.queue.len().min(256) };
                batcher.queue.drain(..take).collect()
            };
            self.commit_pending_steps(batch);
            rounds += 1;
        }

        own_result
    }

    /// Inserts a heterogeneous batch of steps (across channels and agents) in a single SQLite WAL transaction.
    /// Copies any referenced picture files to disk before acquiring the writer mutex. If the combined transaction
    /// fails (for example, because one channel was deleted mid-turn), falls back per-channel so live channels' steps
    /// are still persisted.
    pub fn add_steps_multi(&self, items: Vec<QueuedStep>) -> Vec<Step> {
        if items.is_empty() {
            return Vec::new();
        }
        let prepared: Vec<(QueuedStep, Vec<MessageImage>)> = items
            .into_iter()
            .map(|mut item| {
                let images = self.keep_pictures(&item.channel_id, std::mem::take(&mut item.did.seen));
                (item, images)
            })
            .collect();
        let db = self.lock();
        if let Ok(steps) = Self::insert_steps_tx(&db, &prepared) {
            return steps;
        }
        // Retry channel-by-channel so a single deleted channel cannot discard steps for concurrent live channels.
        let mut by_channel: HashMap<&str, Vec<usize>> = HashMap::new();
        for (idx, (item, _)) in prepared.iter().enumerate() {
            by_channel.entry(item.channel_id.as_str()).or_default().push(idx);
        }
        let mut ordered: Vec<(usize, Step)> = Vec::with_capacity(prepared.len());
        for indices in by_channel.into_values() {
            if let Ok(steps) = Self::insert_steps_slice_tx(&db, &prepared, &indices) {
                for (idx, step) in indices.into_iter().zip(steps.into_iter()) {
                    ordered.push((idx, step));
                }
            }
        }
        ordered.sort_by_key(|(idx, _)| *idx);
        ordered.into_iter().map(|(_, step)| step).collect()
    }

    fn insert_steps_tx(db: &Connection, prepared: &[(QueuedStep, Vec<MessageImage>)]) -> Result<Vec<Step>> {
        let all: Vec<usize> = (0..prepared.len()).collect();
        Self::insert_steps_slice_tx(db, prepared, &all)
    }

    fn insert_steps_slice_tx(db: &Connection, prepared: &[(QueuedStep, Vec<MessageImage>)], indices: &[usize]) -> Result<Vec<Step>> {
        let tx = db.unchecked_transaction().map_err(failed)?;
        let mut produced: Vec<Step> = Vec::with_capacity(indices.len());
        let mut last_tool_idx: HashMap<(&str, &str), usize> = HashMap::new();
        let mut counts: HashMap<&str, i64> = HashMap::new();
        {
            let mut stmt = tx.prepare_cached(INSERT_STEP).map_err(failed)?;
            for &pos in indices {
                let (item, images) = &prepared[pos];
                stmt.execute(params![
                    item.channel_id,
                    item.run_id,
                    item.handle,
                    item.after,
                    step_kind_code(item.did.kind),
                    item.did.body,
                    item.did.detail,
                    item.at,
                    item.did.call,
                    item.did.within,
                    item.did.act.map(step_act_code),
                    images_json(images)
                ])
                .map_err(failed)?;
                let step_id = tx.last_insert_rowid();
                let out_idx = produced.len();
                if item.did.kind == StepKind::Tool {
                    last_tool_idx.insert((item.channel_id.as_str(), item.handle.as_str()), out_idx);
                }
                *counts.entry(item.channel_id.as_str()).or_default() += 1;
                produced.push(step_of(
                    step_id,
                    &item.channel_id,
                    &item.run_id,
                    &item.handle,
                    item.after,
                    item.at,
                    Did {
                        kind: item.did.kind,
                        body: item.did.body.clone(),
                        detail: item.did.detail.clone(),
                        call: item.did.call.clone(),
                        within: item.did.within.clone(),
                        act: item.did.act,
                        seen: Vec::new(),
                    },
                    images.clone(),
                ));
            }
        }
        if !last_tool_idx.is_empty() {
            let mut upsert = tx.prepare_cached(UPSERT_LAST_TOOL_STEP).map_err(failed)?;
            for idx in last_tool_idx.into_values() {
                let step = &produced[idx];
                upsert
                    .execute(params![
                        step.channel_id,
                        step.handle,
                        step.id,
                        step.run_id,
                        step.after,
                        step.body,
                        step.detail,
                        step.at,
                        step.call,
                        step.within,
                        step.act.map(step_act_code),
                        images_json(&step.images)
                    ])
                    .map_err(failed)?;
            }
        }
        if !counts.is_empty() {
            let mut bump = tx.prepare_cached("update channels set step_count = step_count + ?2 where id = ?1").map_err(failed)?;
            for (ch, delta) in counts {
                bump.execute(params![ch, delta]).map_err(failed)?;
            }
        }
        tx.commit().map_err(failed)?;
        Ok(produced)
    }

    /// Keeps a batch of steps from one agent turn in a single SQLite transaction and lock acquisition.
    pub fn add_steps_batch(&self, channel_id: &str, run_id: &str, handle: &str, after: i64, items: Vec<Did>) -> Result<Vec<Step>> {
        self.ensure_unpacked(channel_id)?;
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
        let mut last_tool: Option<usize> = None;
        {
            let mut stmt = tx.prepare_cached(INSERT_STEP).map_err(failed)?;
            for (did, images) in items {
                stmt.execute(params![
                    channel_id,
                    run_id,
                    handle,
                    after,
                    step_kind_code(did.kind),
                    did.body,
                    did.detail,
                    at,
                    did.call,
                    did.within,
                    did.act.map(step_act_code),
                    images_json(&images)
                ])
                .map_err(failed)?;
                let idx = out.len();
                if did.kind == StepKind::Tool {
                    last_tool = Some(idx);
                }
                out.push(step_of(tx.last_insert_rowid(), channel_id, run_id, handle, after, at, did, images));
            }
        }
        if let Some(idx) = last_tool {
            let step = &out[idx];
            tx.prepare_cached(UPSERT_LAST_TOOL_STEP)
                .map_err(failed)?
                .execute(params![
                    step.channel_id,
                    step.handle,
                    step.id,
                    step.run_id,
                    step.after,
                    step.body,
                    step.detail,
                    step.at,
                    step.call,
                    step.within,
                    step.act.map(step_act_code),
                    images_json(&step.images)
                ])
                .map_err(failed)?;
        }
        tx.prepare_cached("update channels set step_count = step_count + ?2 where id = ?1")
            .map_err(failed)?
            .execute(params![channel_id, out.len() as i64])
            .map_err(failed)?;
        tx.commit().map_err(failed)?;
        Ok(out)
    }

    /// Bounds long-term step-log growth for a channel: when stored steps exceed `max_steps + 500`, deletes the
    /// oldest steps beyond `max_steps` (never deleting steps from `keep_run_id`) and reclaims freed pages.
    pub fn prune_steps(&self, channel_id: &str, keep_run_id: Option<&str>, max_steps: usize) -> Result<usize> {
        let max_steps = max_steps as i64;
        {
            let reader = self.read_lock();
            let count: i64 = reader
                .prepare_cached("select step_count from channels where id = ?1")
                .map_err(failed)?
                .query_row([channel_id], |row| row.get(0))
                .optional()
                .map_err(failed)?
                .unwrap_or(0);
            if count <= max_steps + 500 {
                return Ok(0);
            }
            if let Some(keep) = keep_run_id {
                let has_other: bool = reader
                    .prepare_cached("select exists(select 1 from steps where channel_id = ?1 and run_id <> ?2 limit 1)")
                    .map_err(failed)?
                    .query_row(params![channel_id, keep], |row| row.get(0))
                    .map_err(failed)?;
                if !has_other {
                    return Ok(0);
                }
            }
        }
        let pictures: Vec<Option<String>> = {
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
            if !pictures.is_empty() {
                let _ = db
                    .prepare_cached("update channels set step_count = (select count(*) from steps where channel_id = ?1) where id = ?1")
                    .map_err(failed)?
                    .execute([channel_id])
                    .map_err(failed)?;
                Self::reclaim_freelist(&db, Some(256));
            }
            pictures
        };
        let deleted = pictures.len();
        // Remove orphaned image files after releasing the SQLite writer mutex.
        for raw in pictures.into_iter().flatten() {
            for image in serde_json::from_str::<Vec<MessageImage>>(&raw).unwrap_or_default() {
                let _ = std::fs::remove_file(&image.path);
            }
        }
        if deleted > 0 {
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
        self.ensure_unpacked(channel_id)?;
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

    /// The files outside its folder that a chat's agents read or changed and whose path ends in `reference`, by the full
    /// paths their CLIs gave, the newest first.
    pub fn files_touched(&self, channel_id: &str, reference: &str) -> Result<Vec<PathBuf>> {
        self.ensure_unpacked(channel_id)?;
        // Looked up by name alone: a reply writes `notes/a.md` where Windows has `notes\a.md`.
        let name = Path::new(reference).file_name().and_then(|name| name.to_str()).unwrap_or(reference);
        let db = self.read_lock();
        // Literal `act in (0, 1) and detail is not null` matches the `steps_files_touched` partial index.
        let mut query = db
            .prepare_cached(
                "select detail from steps where channel_id = ?1 and act in (0, 1) and detail is not null and instr(detail, ?2) > 0 order by id desc",
            )
            .map_err(failed)?;
        let rows = query.query_map(params![channel_id, name], |row| row.get::<_, String>(0)).map_err(failed)?;
        let details = rows.collect::<rusqlite::Result<Vec<_>>>().map_err(failed)?;
        // `ends_with` compares whole names, and a full path only with itself.
        Ok(details.iter().flat_map(|detail| detail.lines()).map(PathBuf::from).filter(|path| path.is_absolute() && path.ends_with(reference)).collect())
    }

    fn last_steps_in(db: &Connection, channel_id: &str) -> Result<Vec<Step>> {
        let mut query = db
            .prepare_cached(
                "select step_id, run_id, handle, after_seq, 1, body, detail, at, call_id, within_call, act, images
                 from agent_last_steps
                 where channel_id = ?1",
            )
            .map_err(failed)?;
        let rows = query.query_map([channel_id], |row| map_step_row(channel_id, row)).map_err(failed)?;
        let mut out: Vec<Step> = rows.collect::<rusqlite::Result<_>>().map_err(failed)?;
        out.sort_unstable_by_key(|step| step.id);
        Ok(out)
    }

    /// The last tool each agent of a channel used, in any run.
    pub fn last_steps(&self, channel_id: &str) -> Result<Vec<Step>> {
        Self::last_steps_in(&self.read_lock(), channel_id)
    }

    fn map_message_row(authors: &AuthorRegistry, db: &Connection, channel_id: &str, row: &Row) -> rusqlite::Result<Message> {
        let recipients = col_str(row, 4)?;
        let kind: i64 = row.get(5)?;
        let verdict: Option<i64> = row.get(8)?;
        let author_id: Option<i64> = row.get(9)?;
        let author_speed: Option<f64> = row.get(10)?;
        let images = col_opt_str(row, 12)?;
        let thread: Option<i64> = row.get(13)?;
        let author = match author_id {
            Some(aid) => Some(Self::author_from_registry(authors, db, aid, author_speed)?),
            None => None,
        };
        Ok(Message {
            id: row.get(0)?,
            channel_id: channel_id.to_owned(),
            run_id: row.get(1)?,
            seq: row.get(2)?,
            from: row.get(3)?,
            to: decode_recipients(recipients),
            kind: message_kind_from_code(kind),
            main: row.get(6)?,
            body: row.get(7)?,
            images: images.and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default(),
            verdict: verdict.and_then(verdict_from_code),
            author,
            thread: thread.map(|id| id.to_string()),
            at: row.get(11)?,
        })
    }

    fn messages_in(&self, db: &Connection, channel_id: &str) -> Result<Vec<Message>> {
        self.ensure_authors_loaded_in(db)?;
        let authors = self.authors.read().unwrap_or_else(|p| p.into_inner());
        let mut query = db
            .prepare_cached("select id, run_id, seq, sender, recipients, kind, main, body, verdict, author_id, author_speed, at, images, thread from messages where channel_id = ?1 order by seq")
            .map_err(failed)?;
        let mut rows = query.query([channel_id]).map_err(failed)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(failed)? {
            out.push(Self::map_message_row(&authors, db, channel_id, row).map_err(failed)?);
        }
        Ok(out)
    }

    fn messages_after_in(&self, db: &Connection, channel_id: &str, after_seq: i64) -> Result<Vec<Message>> {
        self.ensure_authors_loaded_in(db)?;
        let authors = self.authors.read().unwrap_or_else(|p| p.into_inner());
        let mut query = db
            .prepare_cached(
                "select id, run_id, seq, sender, recipients, kind, main, body, verdict, author_id, author_speed, at, images, thread
                 from messages where channel_id = ?1 and seq > ?2 order by seq",
            )
            .map_err(failed)?;
        let mut rows = query.query(params![channel_id, after_seq]).map_err(failed)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(failed)? {
            out.push(Self::map_message_row(&authors, db, channel_id, row).map_err(failed)?);
        }
        Ok(out)
    }

    /// Loads the newest `limit` messages of a channel (oldest first) via `(channel_id, seq)` descending scan,
    /// returning `(messages, has_more)` without an extra `COUNT(*)` query.
    fn messages_tail_in(&self, db: &Connection, channel_id: &str, limit: usize) -> Result<(Vec<Message>, bool)> {
        self.ensure_authors_loaded_in(db)?;
        let authors = self.authors.read().unwrap_or_else(|p| p.into_inner());
        let fetch = (limit.saturating_add(1)) as i64;
        let mut query = db
            .prepare_cached(
                "select id, run_id, seq, sender, recipients, kind, main, body, verdict, author_id, author_speed, at, images, thread
                 from messages where channel_id = ?1 order by seq desc limit ?2",
            )
            .map_err(failed)?;
        let mut rows = query.query(params![channel_id, fetch]).map_err(failed)?;
        let mut out = Vec::with_capacity(limit.min(512));
        while let Some(row) = rows.next().map_err(failed)? {
            out.push(Self::map_message_row(&authors, db, channel_id, row).map_err(failed)?);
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
        self.ensure_unpacked(channel_id)?;
        let limit = limit.clamp(1, 2000);
        let fetch = (limit.saturating_add(1)) as i64;
        let db = self.read_lock();
        self.ensure_authors_loaded_in(&db)?;
        let authors = self.authors.read().unwrap_or_else(|p| p.into_inner());
        let mut query = db
            .prepare_cached(
                "select id, run_id, seq, sender, recipients, kind, main, body, verdict, author_id, author_speed, at, images, thread
                 from messages where channel_id = ?1 and seq < ?2 order by seq desc limit ?3",
            )
            .map_err(failed)?;
        let mut rows = query.query(params![channel_id, before_seq, fetch]).map_err(failed)?;
        let mut out = Vec::with_capacity(limit.min(512));
        while let Some(row) = rows.next().map_err(failed)? {
            out.push(Self::map_message_row(&authors, &db, channel_id, row).map_err(failed)?);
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
        self.ensure_unpacked(channel_id)?;
        let Some(thread_id) = parse_task_id(thread) else {
            return Ok(Vec::new());
        };
        let db = self.read_lock();
        self.ensure_authors_loaded_in(&db)?;
        let authors = self.authors.read().unwrap_or_else(|p| p.into_inner());
        let mut query = db
            .prepare_cached(
                "select id, run_id, seq, sender, recipients, kind, main, body, verdict, author_id, author_speed, at, images, thread
                 from messages where channel_id = ?1 and thread = ?2 order by seq",
            )
            .map_err(failed)?;
        let mut rows = query.query(params![channel_id, thread_id]).map_err(failed)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(failed)? {
            out.push(Self::map_message_row(&authors, &db, channel_id, row).map_err(failed)?);
        }
        Ok(out)
    }

    // ---- Automations

    const AUTOMATIONS_ALL: &'static str =
        "select id, channel_id, title, prompt, schedule, skills, model, last_channel_id, next_run, last_run, paused, created_at from automations order by created_at, rowid";
    const AUTOMATION_ONE: &'static str =
        "select id, channel_id, title, prompt, schedule, skills, model, last_channel_id, next_run, last_run, paused, created_at from automations where id = ?1";

    fn automation_row(row: &Row) -> rusqlite::Result<Automation> {
        let schedule = col_str(row, 4)?;
        let skills = col_str(row, 5)?;
        let model: Option<String> = row.get(6)?;
        Ok(Automation {
            id: row.get(0)?,
            channel_id: row.get(1)?,
            title: row.get(2)?,
            prompt: row.get(3)?,
            schedule: serde_json::from_str(schedule)
                .map_err(|error| rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(error)))?,
            skills: serde_json::from_str(skills).unwrap_or_default(),
            model: model.and_then(|json| serde_json::from_str(&json).ok()),
            last_channel_id: row.get(7)?,
            next_run: row.get(8)?,
            last_run: row.get(9)?,
            paused: row.get(10)?,
            created_at: row.get(11)?,
        })
    }

    /// Maximum kept "Always allow" rules; oldest rows are evicted when exceeded.
    pub const MAX_APPROVALS: usize = 500;

    fn approval_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredApproval> {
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
    }

    fn read_approvals(conn: &Connection) -> rusqlite::Result<Vec<StoredApproval>> {
        let mut query = conn.prepare_cached(
            "select id, kind, key, project_id, name, detail, icon, created_at
             from approvals
             order by created_at desc, rowid desc",
        )?;
        let rows = query.query_map([], Self::approval_row)?;
        rows.collect()
    }

    /// Every kept "Always allow" rule, newest first.
    pub fn approvals(&self) -> Result<Vec<StoredApproval>> {
        let db = self.read_lock();
        Self::read_approvals(&db).map_err(failed)
    }

    /// Keeps an "Always allow" rule (upserting by `(kind, key, project_id)`), evicts the oldest past
    /// `MAX_APPROVALS`, and returns the full newest-first list.
    pub fn add_approval(
        &self,
        kind: &str,
        key: &str,
        project_id: Option<&str>,
        name: &str,
        detail: Option<&str>,
        icon: Option<&str>,
    ) -> Result<Vec<StoredApproval>> {
        let id = random_id(8);
        let created_at = now();
        let db = self.lock();
        let tx = db.unchecked_transaction().map_err(failed)?;
        tx.prepare_cached(
            "insert into approvals (id, kind, key, project_id, name, detail, icon, created_at)
             values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             on conflict (kind, key, coalesce(project_id, '')) do update set
               name = excluded.name,
               detail = excluded.detail,
               icon = excluded.icon,
               created_at = excluded.created_at",
        )
        .map_err(failed)?
        .execute(params![id, kind, key, project_id, name, detail, icon, created_at])
        .map_err(failed)?;
        tx.prepare_cached(
            "delete from approvals where id not in (
               select id from approvals order by created_at desc, rowid desc limit ?1
             )",
        )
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
        let model = automation.model.as_ref().map(serde_json::to_string).transpose().map_err(|error| error.to_string())?;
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

    pub fn messages(&self, channel_id: &str) -> Result<Vec<Message>> {
        self.ensure_unpacked(channel_id)?;
        self.messages_in(&self.read_lock(), channel_id)
    }

    pub fn latest_main_seq_before(&self, channel_id: &str, sender: &str, before_seq: i64) -> Result<i64> {
        self.ensure_unpacked(channel_id)?;
        self.read_lock()
            .prepare_cached("select coalesce(max(seq), 0) from messages where channel_id = ?1 and main = 1 and sender = ?2 and seq < ?3")
            .map_err(failed)?
            .query_row(params![channel_id, sender, before_seq], |row| row.get(0))
            .map_err(failed)
    }

    /// The run of the channel's newest main message, if it has one.
    pub fn newest_main_run(&self, channel_id: &str) -> Result<Option<String>> {
        self.ensure_unpacked(channel_id)?;
        self.read_lock()
            .prepare_cached("select run_id from messages where channel_id = ?1 and main = 1 order by seq desc limit 1")
            .map_err(failed)?
            .query_row(params![channel_id], |row| row.get(0))
            .optional()
            .map_err(failed)
    }

    /// Returns up to `limit` newest main-thread messages in `(after_seq, up_to_seq]`, ordered oldest first.
    pub fn main_messages_between(&self, channel_id: &str, after_seq: i64, up_to_seq: i64, limit: usize) -> Result<Vec<Message>> {
        if limit == 0 || up_to_seq <= after_seq {
            return Ok(Vec::new());
        }
        self.ensure_unpacked(channel_id)?;
        let db = self.read_lock();
        self.ensure_authors_loaded_in(&db)?;
        let authors = self.authors.read().unwrap_or_else(|p| p.into_inner());
        let mut query = db
            .prepare_cached(
                "select id, run_id, seq, sender, recipients, kind, main, body, verdict, author_id, author_speed, at, images, thread
                 from messages where channel_id = ?1 and main = 1 and seq > ?2 and seq <= ?3
                 order by seq desc limit ?4",
            )
            .map_err(failed)?;
        let mut rows = query.query(params![channel_id, after_seq, up_to_seq, limit as i64]).map_err(failed)?;
        let mut out = Vec::with_capacity(limit.min(32));
        while let Some(row) = rows.next().map_err(failed)? {
            out.push(Self::map_message_row(&authors, &db, channel_id, row).map_err(failed)?);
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
            None => db.prepare_cached("delete from sessions where channel_id = ?1 and handle = ?2 and provider = ?3").map_err(failed)?.execute(params![
                channel_id,
                handle,
                provider.as_str()
            ]),
        }
        .map_err(failed)?;
        if handle == LEAD {
            let provider_key = provider.as_str();
            let needs_update = self.snapshot_read().as_ref().is_some_and(|cached| {
                let present = cached.lead_sessions.get(channel_id).is_some_and(|set| set.contains(provider_key));
                present != session.is_some()
            });
            if needs_update {
                self.mutate_snapshot(|slot| {
                    if let Some(cached) = slot.as_mut() {
                        let snap = Arc::make_mut(cached);
                        let sessions = Arc::make_mut(&mut snap.lead_sessions);
                        match session {
                            Some(_) => {
                                sessions.entry(channel_id.to_owned()).or_default().insert(provider_key.to_owned());
                            }
                            None => {
                                if let Some(set) = sessions.get_mut(channel_id) {
                                    set.remove(provider_key);
                                    if set.is_empty() {
                                        sessions.remove(channel_id);
                                    }
                                }
                            }
                        }
                    }
                });
            }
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

    #[cfg(test)]
    pub(crate) fn invalidate_snapshot_for_test(&self) {
        let _db = self.lock();
        self.mutate_snapshot(|slot| *slot = None);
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
            let (width, height) = match crate::images::dimensions(&bytes) {
                Some((w, h)) => (Some(w), Some(h)),
                None => (None, None),
            };
            let ext = extension_for_media_type(&media_type);
            let target = dir.join(format!("{}.{ext}", random_id(8)));
            if let Err(error) = std::fs::write(&target, &bytes) {
                cleanup(&saved);
                return Err(format!("Could not write image: {error}."));
            }
            saved.push(MessageImage { path: target.display().to_string(), media_type, source: None, width, height, video: None });
        }
        Ok(saved)
    }

    /// Keeps a copy of each picture a step looked at in `images/<channel_id>/`, as a message's images are kept: the
    /// bytes its tool's result held, or the file it read as it is now. One that is not a PNG, JPEG, GIF or WebP, is
    /// larger than `STEP_PICTURE_BYTES`, or cannot be read or written is left out, and the step reads as it would
    /// without it.
    fn keep_pictures(&self, channel_id: &str, seen: Vec<Seen>) -> Vec<MessageImage> {
        seen.into_iter().filter_map(|picture| self.keep_picture(channel_id, picture, STEP_PICTURE_BYTES)).collect()
    }

    /// Keeps a copy of a picture a reply shows by `source`, as `keep_pictures` does a step's: what the person sees stays
    /// as it was, and a phone can be shown it without reading the computer's files.
    pub fn keep_shown(&self, channel_id: &str, path: PathBuf, source: &str) -> Option<MessageImage> {
        self.keep_picture(channel_id, Seen::File(path), SHOWN_PICTURE_BYTES).map(|kept| MessageImage { source: Some(source.to_owned()), ..kept })
    }

    /// Keeps a copy of a video a reply shows or links to by `source`, and a still of it to draw in the chat. The copy's
    /// name ends in the video's own (`kept_video`).
    pub fn keep_video(&self, channel_id: &str, path: &Path, source: &str) -> Option<MessageImage> {
        if !crate::videos::playable(path) {
            return None;
        }
        let dir = self.images_dir.join(channel_id);
        let id = random_id(8);
        let target = dir.join(format!("{id}-{}", path.file_name()?.to_str()?));
        if let Err(error) = std::fs::create_dir_all(&dir).and_then(|_| std::fs::copy(path, &target)) {
            let _ = std::fs::remove_file(&target);
            crate::log_debug!("store", "could not keep a video: {error}");
            return None;
        }
        let still = dir.join(format!("{id}.jpg"));
        let size = crate::videos::make_still(&target, &still).then(|| std::fs::read(&still).ok().and_then(|bytes| crate::images::dimensions(&bytes))).flatten();
        Some(MessageImage {
            path: if size.is_some() { still.display().to_string() } else { String::new() },
            media_type: "image/jpeg".to_owned(),
            source: Some(source.to_owned()),
            width: size.map(|(width, _)| width),
            height: size.map(|(_, height)| height),
            video: Some(target.display().to_string()),
        })
    }

    /// A video `keep_video` kept, by its path, and the name it had. None for any other file.
    pub fn kept_video(&self, path: &str) -> Option<(PathBuf, String)> {
        if !Path::new(path).is_absolute() || !crate::videos::is_video(Path::new(path)) {
            return None;
        }
        let target = std::fs::canonicalize(path).ok()?;
        if !target.starts_with(self.canonical_images_root().ok()?) {
            return None;
        }
        let name = target.file_name()?.to_str()?.split_once('-')?.1.to_owned();
        Some((target, name))
    }

    fn keep_picture(&self, channel_id: &str, picture: Seen, most: usize) -> Option<MessageImage> {
        let dir = self.images_dir.join(channel_id);
        match picture {
            Seen::Bytes { data, .. } => {
                if data.len() > most {
                    return None;
                }
                let media_type = media_type_from_bytes(&data).filter(|kind| matches!(*kind, "image/png" | "image/jpeg" | "image/gif" | "image/webp"))?;
                let (width, height) = match crate::images::dimensions(&data) {
                    Some((w, h)) => (Some(w), Some(h)),
                    None => (None, None),
                };
                let target = dir.join(format!("{}.{}", random_id(8), extension_for_media_type(media_type)));
                match std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&target, &data)) {
                    Ok(()) => {
                        Some(MessageImage { path: target.display().to_string(), media_type: media_type.to_owned(), source: None, width, height, video: None })
                    }
                    Err(error) => {
                        crate::log_debug!("store", "could not keep a picture: {error}");
                        None
                    }
                }
            }
            Seen::File(path) => {
                let meta = std::fs::metadata(&path).ok()?;
                if !meta.is_file() || meta.len() == 0 || meta.len() > most as u64 {
                    return None;
                }
                // Inspect only the file header (up to 64 KiB) for media type & dimensions, then copy via the OS
                // (uses kernel copy_file_range / APFS CoW instead of buffering multi-megabyte screenshots in RAM).
                let mut head = Vec::with_capacity((meta.len() as usize).min(65_536));
                std::fs::File::open(&path).ok()?.take(65_536).read_to_end(&mut head).ok()?;
                let media_type = media_type_from_bytes(&head).filter(|kind| matches!(*kind, "image/png" | "image/jpeg" | "image/gif" | "image/webp"))?;
                let (width, height) = match crate::images::dimensions(&head) {
                    Some((w, h)) => (Some(w), Some(h)),
                    None => (None, None),
                };
                let target = dir.join(format!("{}.{}", random_id(8), extension_for_media_type(media_type)));
                if let Err(error) = std::fs::create_dir_all(&dir) {
                    crate::log_debug!("store", "could not keep a picture: {error}");
                    return None;
                }
                match std::fs::copy(&path, &target) {
                    Ok(copied) if copied > 0 && copied <= most as u64 => {
                        Some(MessageImage { path: target.display().to_string(), media_type: media_type.to_owned(), source: None, width, height, video: None })
                    }
                    Ok(_) => {
                        let _ = std::fs::remove_file(&target);
                        None
                    }
                    Err(error) => {
                        let _ = std::fs::remove_file(&target);
                        crate::log_debug!("store", "could not keep a picture: {error}");
                        None
                    }
                }
            }
        }
    }

    fn canonical_images_root(&self) -> Result<PathBuf> {
        let mut cached = self.canonical_images_dir.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(root) = cached.as_ref() {
            return Ok(root.clone());
        }
        let root = std::fs::canonicalize(&self.images_dir).map_err(|error| format!("Could not open image: {error}."))?;
        *cached = Some(root.clone());
        Ok(root)
    }

    /// Reads raw bytes and MIME type of a stored image inside Umbratic's `images/` folder.
    /// When `max_px` is given, downscales oversized PNG/JPEG screenshots into a cached thumbnail so inline views and
    /// remote links do not transfer multi-megabyte originals.
    pub fn read_image_bytes(&self, path: &str, max_px: Option<u32>) -> Result<(Arc<Vec<u8>>, &'static str)> {
        let root = self.canonical_images_root()?;
        let target = std::fs::canonicalize(path).map_err(|error| format!("Could not open image: {error}."))?;
        if !target.starts_with(&root) {
            return Err("That image is outside Umbratic's data folder.".to_owned());
        }
        if let Some(max_px) = max_px.filter(|&px| px > 0) {
            let bucket = crate::images::bucket_max_px(max_px);
            let key = (target.clone(), bucket);
            if let Some(hit) = self.image_cache.lock().unwrap_or_else(|p| p.into_inner()).get(&key) {
                return Ok(hit);
            }
            let bytes = std::fs::read(&target).map_err(|error| format!("Could not read image: {error}."))?;
            let media_type = media_type_from_path(&target).unwrap_or("image/png");
            let (out_bytes, out_media) = match crate::images::thumbnail(&bytes, media_type, bucket) {
                Some((thumb, thumb_media)) => (Arc::new(thumb), thumb_media),
                None => (Arc::new(bytes), media_type),
            };
            self.image_cache.lock().unwrap_or_else(|p| p.into_inner()).insert(key, Arc::clone(&out_bytes), out_media);
            return Ok((out_bytes, out_media));
        }
        let bytes = std::fs::read(&target).map_err(|error| format!("Could not read image: {error}."))?;
        let media_type = media_type_from_path(&target).unwrap_or("image/png");
        Ok((Arc::new(bytes), media_type))
    }

    /// Reads a stored image inside Umbratic's `images/` folder and returns a `data:` URL, optionally downscaled to fit
    /// `max_px` on its longer side.
    pub fn read_image_resized(&self, path: &str, max_px: Option<u32>) -> Result<String> {
        let (bytes, media_type) = self.read_image_bytes(path, max_px)?;
        Ok(format!("data:{media_type};base64,{}", encode_base64(&bytes)))
    }

    /// Reads a stored image inside Umbratic's `images/` folder and returns a `data:` URL.
    pub fn read_image(&self, path: &str) -> Result<String> {
        self.read_image_resized(path, None)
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

pub(crate) fn percent_decode(input: &str) -> String {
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

/// The bytes and media type of a picture file a project may keep.
fn project_picture(source: &str) -> Result<(Vec<u8>, &'static str)> {
    use std::io::Read;

    let meta = std::fs::metadata(source).map_err(|error| format!("Could not read project picture: {error}."))?;
    if !meta.is_file() {
        return Err("That picture path is not a file.".to_owned());
    }
    if meta.len() > MAX_PROJECT_PICTURE_BYTES as u64 {
        return Err("A project picture can be at most 5 MB.".to_owned());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(source)
        .and_then(|file| file.take(MAX_PROJECT_PICTURE_BYTES as u64 + 1).read_to_end(&mut bytes))
        .map_err(|error| format!("Could not read project picture: {error}."))?;
    if bytes.len() > MAX_PROJECT_PICTURE_BYTES {
        return Err("A project picture can be at most 5 MB.".to_owned());
    }
    let media_type = media_type_from_bytes(&bytes)
        .filter(|kind| matches!(*kind, "image/png" | "image/jpeg" | "image/gif" | "image/webp"))
        .ok_or_else(|| "A project picture must be a PNG, JPEG, GIF or WebP image.".to_owned())?;
    Ok((bytes, media_type))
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

    /// The schema this build writes: the baseline and every migration after it.
    const SCHEMA_VERSION: i64 = BASELINE + MIGRATIONS.len() as i64;
    use crate::model::{ChannelKind, LEAD};

    /// A step keeps a copy of each picture it looked at that can be shown, a missing or unreadable one is left out, and
    /// a pruned step's copies go with it.
    #[test]
    fn steps_keep_copies_of_the_pictures_they_looked_at() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        let store = Store::open(&db_path).unwrap();
        store.lock().execute_batch("insert into channels (id, kind, name, folder, created_at) values ('c1', 0, 'general', '/tmp/repo', 1);").unwrap();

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
        assert!(kept[0]
            .images
            .iter()
            .all(|image| image.media_type == "image/png" && store.read_image(&image.path).unwrap().starts_with("data:image/png;base64,")));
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
        Draft {
            channel_id,
            run_id: "r1",
            from: "user",
            to: vec![LEAD.to_owned()],
            kind: MessageKind::Message,
            main: true,
            body,
            images,
            verdict: None,
            author: None,
            thread: None,
        }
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
        let p = test_project(&store);
        let channel = store.add_channel(&p, ChannelKind::Channel, "general", Some("/tmp/repo"), None, false).unwrap();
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

    /// A brand-new database has the baseline schema, its tables strict, and makes no backup.
    #[test]
    fn a_fresh_database_has_the_baseline_and_no_backup() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        assert!(store.recovered().is_none());
        let reader = store.read_lock();
        let version: i64 = reader.query_row("pragma user_version", [], |row| row.get(0)).unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        let loose: i64 = reader
            .query_row("select count(*) from pragma_table_list where schema = 'main' and name not like 'sqlite_%' and strict = 0", [], |row| row.get(0))
            .unwrap();
        assert_eq!(loose, 0);
        drop(reader);
        assert!(!data.path().join("backups").exists());
    }

    /// 0.3.0's database (schema v27) is from before the baseline: it is backed up whole and replaced.
    #[test]
    fn a_database_from_before_the_baseline_is_backed_up_and_replaced() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        {
            let db = Connection::open(&db_path).unwrap();
            db.execute_batch(
                "pragma journal_mode = wal;
                 create table channels (id text primary key, name text not null);
                 insert into channels values ('c1', 'general');
                 pragma user_version = 27;",
            )
            .unwrap();
        }
        let store = Store::open(&db_path).unwrap();
        assert!(store.channels().unwrap().is_empty());
        assert!(store.recovered().is_none());
        let backups: Vec<_> = std::fs::read_dir(data.path().join("backups")).unwrap().flatten().collect();
        assert_eq!(backups.len(), 1);
        assert!(backups[0].file_name().to_str().unwrap().starts_with("umbratic-v27-"));
        let old = Connection::open(backups[0].path()).unwrap();
        assert_eq!(old.query_row("select name from channels", [], |row| row.get::<_, String>(0)).unwrap(), "general");
    }

    /// An upgrade from the baseline keeps what the database has, and copies it to `backups/` first; reopened, it is
    /// not upgraded or backed up again. A migration that fails leaves the database as it was.
    #[test]
    fn an_upgrade_backs_up_first_and_keeps_the_data() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        let channel = {
            let store = Store::open_with(&db_path, &[]).unwrap();
            store
                .lock()
                .execute_batch(
                    "delete from settings where key = 'first_channel';
                     insert into channels (id, kind, name, folder, created_at) values
                       ('c1', 0, 'general', null, 100),
                       ('c2', 0, 'work', '/tmp/repo', 200);",
                )
                .unwrap();
            "c2".to_owned()
        };

        // A failing step changes nothing, and says so.
        let failing: [Migration; 2] = [|tx| tx.execute_batch("alter table channels add column color text"), |tx| tx.execute_batch("select * from nowhere")];
        let error = Store::open_with(&db_path, &failing).err().expect("a failing migration is an error");
        assert!(error.starts_with("Umbratic could not read or write its data"), "{error}");
        {
            let store = Store::open_with(&db_path, &[]).unwrap();
            let columns: i64 =
                store.read_lock().query_row("select count(*) from pragma_table_info('channels') where name = 'color'", [], |row| row.get(0)).unwrap();
            assert_eq!(columns, 0);
        }

        // The real steps, then one of the test's own.
        let mut migrations: Vec<Migration> = MIGRATIONS.to_vec();
        migrations.push(|tx| tx.execute_batch("alter table channels add column color text; update channels set color = 'blue';"));
        let store = Store::open_with(&db_path, &migrations).unwrap();
        let version: i64 = store.read_lock().query_row("pragma user_version", [], |row| row.get(0)).unwrap();
        assert_eq!(version, SCHEMA_VERSION + 1);
        assert_eq!(store.channels().unwrap().len(), 2);
        assert_eq!(store.channel(&channel).unwrap().folder.as_deref(), Some("/tmp/repo"));
        let color: String = store.read_lock().query_row("select color from channels where id = ?1", [&channel], |row| row.get(0)).unwrap();
        assert_eq!(color, "blue");
        // An upgraded database is not due a first channel again.
        assert!(store.add_first_channel("General", "New chat").unwrap().is_none());
        drop(store);

        let backups = || -> Vec<PathBuf> {
            let mut found: Vec<PathBuf> = std::fs::read_dir(data.path().join("backups")).unwrap().flatten().map(|entry| entry.path()).collect();
            found.sort();
            found
        };
        // One for the failed attempt, one for the upgrade: both v28, both whole.
        let taken = backups();
        assert_eq!(taken.len(), 2, "{taken:?}");
        for backup in &taken {
            assert!(backup.file_name().unwrap().to_str().unwrap().starts_with(&format!("umbratic-v{BASELINE}-")));
            let old = Connection::open(backup).unwrap();
            assert_eq!(old.query_row("pragma user_version", [], |row| row.get::<_, i64>(0)).unwrap(), BASELINE);
            assert_eq!(old.query_row("select count(*) from channels", [], |row| row.get::<_, i64>(0)).unwrap(), 2);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                assert_eq!(std::fs::metadata(backup).unwrap().permissions().mode() & 0o777, 0o600);
            }
        }

        // At the newest schema already: nothing to do.
        drop(Store::open_with(&db_path, &migrations).unwrap());
        assert_eq!(backups().len(), 2);
        // A fresh database runs the migrations after the baseline too, and has nothing to back up.
        let fresh = tempfile::tempdir().unwrap();
        let store = Store::open_with(&fresh.path().join("umbratic.sqlite"), &migrations).unwrap();
        let columns: i64 =
            store.read_lock().query_row("select count(*) from pragma_table_info('channels') where name = 'color'", [], |row| row.get(0)).unwrap();
        assert_eq!(columns, 1);
        assert!(!fresh.path().join("backups").exists());
    }

    /// Only the newest few backups of each kind are kept.
    #[test]
    fn old_backups_are_pruned() {
        let data = tempfile::tempdir().unwrap();
        let dir = data.path().join("backups");
        std::fs::create_dir_all(&dir).unwrap();
        for at in 0..5 {
            std::fs::write(dir.join(format!("umbratic-v27-{at}.sqlite")), b"x").unwrap();
            std::fs::write(dir.join(format!("corrupt-{at}.sqlite")), b"x").unwrap();
            std::fs::write(dir.join(format!("corrupt-{at}.sqlite-wal")), b"x").unwrap();
        }
        prune_backups(&dir, "corrupt-");
        let names = || -> Vec<String> {
            let mut names: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            names
        };
        let left = names();
        assert_eq!(left.iter().filter(|name| name.starts_with("corrupt-") && name.ends_with(".sqlite")).count(), MAX_SCHEMA_BACKUPS);
        assert_eq!(left.iter().filter(|name| name.ends_with("-wal")).count(), MAX_SCHEMA_BACKUPS);
        assert_eq!(left.iter().filter(|name| name.starts_with("umbratic-v")).count(), 5);
    }

    /// Uncommitted work in the worktrees of chats only the old database knew is not swept away with it.
    #[test]
    fn the_folders_of_a_database_set_aside_are_kept() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        for sub in ["images", "worktrees", "scratch", "automations", "tmp"] {
            std::fs::create_dir_all(data.path().join(sub).join("old-chat")).unwrap();
        }
        let work = data.path().join("worktrees/old-chat/unsaved.txt");
        std::fs::write(&work, "hours of work").unwrap();
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&db_path, vec![7u8; 8192]).unwrap();
        let later = || SystemTime::now() + Duration::from_secs(60);

        let store = Store::open(&db_path).unwrap();
        assert!(store.recovered().is_some());
        assert_eq!(store.cleanup_orphans_before(later()), 1, "only the temporary folder goes");
        drop(store);

        // Nor at any later start, while folders left since are still cleaned up.
        let store = Store::open(&db_path).unwrap();
        assert!(store.recovered().is_none());
        std::thread::sleep(Duration::from_millis(20));
        std::fs::create_dir_all(data.path().join("scratch/left-since")).unwrap();
        assert_eq!(store.cleanup_orphans_before(later()), 1);
        assert_eq!(std::fs::read_to_string(&work).unwrap(), "hours of work");
        for sub in ["images", "worktrees", "scratch", "automations"] {
            assert!(data.path().join(sub).join("old-chat").is_dir(), "{sub}");
        }

        // With the old database gone for good, so may what it knew of.
        for entry in std::fs::read_dir(data.path().join("backups")).unwrap().flatten() {
            std::fs::remove_file(entry.path()).unwrap();
        }
        assert_eq!(store.cleanup_orphans_before(later()), 4);
    }

    /// A file that is no database, or a damaged one, is moved aside to `backups/corrupt-<ms>.sqlite`, and a fresh
    /// database takes its place and says so.
    #[test]
    fn an_unreadable_database_is_moved_aside_and_a_fresh_one_made() {
        // Not a database at all.
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        let junk = vec![0x5au8; 8192];
        std::fs::write(&db_path, &junk).unwrap();
        let store = Store::open(&db_path).unwrap();
        let aside = store.recovered().expect("the unreadable file was moved aside").to_path_buf();
        assert!(aside.starts_with(data.path().join("backups")));
        assert!(aside.file_name().unwrap().to_str().unwrap().starts_with("corrupt-"));
        assert_eq!(std::fs::read(&aside).unwrap(), junk);
        assert!(store.channels().unwrap().is_empty());
        assert!(store.add_first_channel("General", "New chat").unwrap().is_some());
        drop(store);
        // Opened again, the fresh one is read as it is.
        assert!(Store::open(&db_path).unwrap().recovered().is_none());

        // A database whose first page is damaged.
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        {
            let store = Store::open(&db_path).unwrap();
            let p = test_project(&store);
            store.add_channel(&p, ChannelKind::Channel, "work", None, None, false).unwrap();
            store.close_cleanly();
        }
        let mut bytes = std::fs::read(&db_path).unwrap();
        for byte in &mut bytes[100..4096] {
            *byte = 0xff;
        }
        std::fs::write(&db_path, &bytes).unwrap();
        let store = Store::open(&db_path).unwrap();
        assert!(store.recovered().is_some());
        assert!(store.channels().unwrap().is_empty());

        // A newer schema is no damage: it is refused and left where it is.
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        drop(Store::open(&db_path).unwrap());
        Connection::open(&db_path).unwrap().execute_batch(&format!("pragma user_version = {};", SCHEMA_VERSION + 1)).unwrap();
        assert!(Store::open(&db_path).is_err());
        assert!(!data.path().join("backups").exists());
    }

    /// A chat is from its first message: one made and left empty is dated anew when it begins, and named then.
    #[test]
    fn a_chat_is_dated_from_when_it_begins() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        let p = test_project(&store);
        let dm = store.add_channel(&p, ChannelKind::Dm, "New chat", None, Some(&seat()), false).unwrap();
        store.lock().execute("update channels set created_at = 1 where id = ?1", [&dm.id]).unwrap();
        let before = now();
        store.begin_chat(&dm.id, Some("Fix the parser")).unwrap();
        let kept = store.channel(&dm.id).unwrap();
        assert!(kept.created_at >= before);
        assert_eq!(kept.name, "Fix the parser");
        let stored: (i64, String) =
            store.lock().query_row("select created_at, name from channels where id = ?1", [&dm.id], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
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
        let p = test_project(&store);
        let project = store.add_channel(&p, ChannelKind::Channel, "project", Some("/tmp/repo"), None, false).unwrap();
        let dm = store.add_channel(&p, ChannelKind::Dm, "New chat", None, Some(&seat()), true).unwrap();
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
        let p = test_project(&store);
        let id = store.add_channel(&p, ChannelKind::Channel, "general", Some("/tmp/repo"), None, false).unwrap().id;
        let _warm = store.snapshot_data("settings", "current").unwrap();

        store.set_channel_git(&id, "umbratic/general", "release/1.2", "deadbeef").unwrap();
        let kept = store.channel(&id).unwrap();
        assert_eq!(
            (kept.branch.as_deref(), kept.base_branch.as_deref(), kept.base_commit.as_deref()),
            (Some("umbratic/general"), Some("release/1.2"), Some("deadbeef"))
        );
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
        assert_eq!(
            store.session_info(&id, LEAD, ProviderId::Codex).unwrap(),
            Some(StoredSession { session: "codex-s1".into(), model: "gpt".into(), roster: Some(String::new()) })
        );
        store.set_session(&id, LEAD, ProviderId::Codex, None, "", "").unwrap();
        assert_eq!(store.session_info(&id, LEAD, ProviderId::Codex).unwrap(), None);
        store.clear_sessions(&id).unwrap();
        assert!(!store.has_session(&id, LEAD, ProviderId::Claude).unwrap());
        assert!(!store.snapshot_data("settings", "current").unwrap().lead_sessions.contains_key(&id));

        store.set_session_boundary(&id, 7).unwrap();
        assert_eq!(store.snapshot_data("settings", "current").unwrap().channels[0].session_boundary_seq, 7);

        // Tasks are numbered per channel; the lead's prompt and follow-ups and user messages are not replies; subagent messages are.
        let author = Author {
            name: "worker-1".into(),
            role: crate::model::Role::Worker,
            provider: ProviderId::Codex,
            model: "gpt".into(),
            effort: None,
            speed: Some(142.5),
        };
        let first = store.add_task(&id, "worker-1", "Fix login", true, "Fix the login.", &author, 4, &[]).unwrap();
        let second = store.add_task(&id, "worker-2", "Read docs", false, "Read the docs.", &author, 4, &[]).unwrap();
        assert_eq!((first.task.id.as_str(), second.task.id.as_str()), ("1", "2"));
        store
            .post(Draft {
                channel_id: &id,
                run_id: "task-1",
                from: LEAD,
                to: vec!["worker-1".into()],
                kind: MessageKind::Task,
                main: false,
                body: "Fix the login.",
                images: Vec::new(),
                verdict: None,
                author: None,
                thread: Some("1"),
            })
            .unwrap();
        store
            .post(Draft {
                channel_id: &id,
                run_id: "task-1",
                from: LEAD,
                to: vec!["worker-1".into()],
                kind: MessageKind::Message,
                main: false,
                body: "Also check tests.",
                images: Vec::new(),
                verdict: None,
                author: None,
                thread: Some("1"),
            })
            .unwrap();
        store
            .post(Draft {
                channel_id: &id,
                run_id: "task-1",
                from: USER,
                to: vec!["worker-1".into()],
                kind: MessageKind::Message,
                main: false,
                body: "Make sure it is fast.",
                images: Vec::new(),
                verdict: None,
                author: None,
                thread: Some("1"),
            })
            .unwrap();
        assert_eq!(store.task(&id, "1").unwrap().unwrap().task.replies, 0);
        store
            .post(Draft {
                channel_id: &id,
                run_id: "task-1",
                from: "worker-1",
                to: vec![LEAD.into()],
                kind: MessageKind::Report,
                main: false,
                body: "Fixed.",
                images: Vec::new(),
                verdict: None,
                author: Some(author.clone()),
                thread: Some("1"),
            })
            .unwrap();
        store.set_task_status(&id, "1", TaskStatus::Waiting).unwrap();
        store.set_task_session(&id, "1", Some("codex-w1")).unwrap();
        store.set_task_worktree(&id, "1", Some("/tmp/wt"), Some("abc")).unwrap();
        let kept = store.task(&id, "1").unwrap().unwrap();
        assert_eq!(
            (kept.task.status, kept.task.replies, kept.session.as_deref(), kept.base.as_deref()),
            (TaskStatus::Waiting, 1, Some("codex-w1"), Some("abc"))
        );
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
        let p = test_project(&store);
        let one = store.add_channel(&p, ChannelKind::Channel, "one", Some("/tmp/one"), None, false).unwrap().id;
        let two = store.add_channel(&p, ChannelKind::Channel, "two", Some("/tmp/two"), None, false).unwrap().id;
        let author =
            Author { name: "Codex".into(), role: crate::model::Role::Worker, provider: ProviderId::Codex, model: "gpt".into(), effort: None, speed: None };
        for (channel, title) in [(&one, "Open"), (&one, "Done lately"), (&two, "Waiting"), (&two, "Done long ago"), (&two, "Old but open")] {
            store.add_task(channel, "worker-1", title, true, "Do it.", &author, 0, &["weekly-update".to_owned()]).unwrap();
        }
        store.set_task_status(&one, "2", TaskStatus::Done).unwrap();
        store.set_task_status(&two, "1", TaskStatus::Waiting).unwrap();
        store.set_task_status(&two, "2", TaskStatus::Failed).unwrap();
        let long_ago = now() - 30 * 24 * 60 * 60 * 1000;
        store
            .lock()
            .execute("update tasks set updated_at = ?1 where (channel_id = ?2 and id = 2) or (channel_id = ?2 and id = 3)", params![long_ago, two])
            .unwrap();

        let board = store.board_tasks(now() - 7 * 24 * 60 * 60 * 1000, 200).unwrap();
        let mut titles: Vec<&str> = board.iter().map(|kept| kept.task.title.as_str()).collect();
        titles.sort_unstable();
        assert_eq!(titles, ["Done lately", "Old but open", "Open", "Waiting"]);
        assert_eq!(board[0].skills, ["weekly-update"]);
        assert_eq!(store.board_tasks(0, 1).unwrap().len(), 2, "at most one of each");
    }

    /// The next message a reply suggests stays with its channel until either writes again, and across a restart. One that
    /// comes after something else was said is late, and is not kept.
    #[test]
    fn a_suggestion_lasts_until_someone_writes() {
        let data = tempfile::tempdir().unwrap();
        let file = data.path().join("umbratic.sqlite");
        let store = Store::open(&file).unwrap();
        let p = test_project(&store);
        let id = store.add_channel(&p, ChannelKind::Channel, "one", None, None, false).unwrap().id;
        let offered = |store: &Store| (store.channel(&id).unwrap().suggestion, store.channels().unwrap()[0].suggestion.clone());
        let say = |store: &Store, from: &str, body: &str| {
            let draft = Draft {
                channel_id: &id,
                run_id: "r1",
                from,
                to: vec!["user".into()],
                kind: MessageKind::Message,
                main: true,
                body,
                images: Vec::new(),
                verdict: None,
                author: None,
                thread: None,
            };
            store.post(draft).unwrap()
        };
        let run = Some("Run the tests".to_owned());
        let reply = say(&store, LEAD, "Done.");
        store.set_suggestion(&id, reply.seq, "Run the tests").unwrap();
        assert_eq!(offered(&store), (run.clone(), run.clone()));
        drop(store);
        let store = Store::open(&file).unwrap();
        assert_eq!(offered(&store), (run.clone(), run));
        say(&store, USER, "Something else");
        assert_eq!(offered(&store), (None, None));
        store.set_suggestion(&id, reply.seq, "Run the tests").unwrap();
        assert_eq!(offered(&store), (None, None), "late");
        let reply = say(&store, LEAD, "Done.");
        store.set_suggestion(&id, reply.seq, "Go on").unwrap();
        say(&store, LEAD, "One more thing.");
        assert_eq!(offered(&store), (None, None));
    }

    /// A lead's question is kept as its asking line; a skill's quiet line is no reply, and leaves the question be.
    #[test]
    fn a_question_is_kept_and_a_skill_line_is_quiet() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        let p = test_project(&store);
        let id = store.add_channel(&p, ChannelKind::Channel, "general", Some("/tmp/repo"), None, false).unwrap().id;
        let lead = |kind, body| Draft {
            channel_id: &id,
            run_id: "r1",
            from: LEAD,
            to: vec!["user".into()],
            kind,
            main: true,
            body,
            images: Vec::new(),
            verdict: None,
            author: None,
            thread: None,
        };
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
        let p = test_project(&store);
        let ws = store.add_channel(&p, ChannelKind::Channel, "Shot", Some("/tmp/repo"), None, false).unwrap().id;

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
        let p = test_project(&store);
        let ws = store.add_channel(&p, ChannelKind::Channel, "general", Some("/tmp/repo"), None, false).unwrap().id;
        let mut ids = Vec::new();
        for i in 1..=12 {
            let step = store
                .add_step(
                    &ws,
                    "r1",
                    "worker-1",
                    1,
                    Did { kind: StepKind::Tool, body: format!("step {i}"), detail: None, call: None, within: None, act: None, seen: Vec::new() },
                )
                .unwrap();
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
        let msg_plan = plan("select coalesce(max(seq), 0) from messages where channel_id = 'w' and main = 1 and sender = 'lead' and seq < 99");
        assert!(msg_plan.iter().any(|line| line.contains("messages_main_sender")), "{msg_plan:?}");
        let lead_sess_plan = plan("select channel_id, provider from sessions where handle = 'lead'");
        assert!(lead_sess_plan.iter().any(|line| line.contains("sessions_lead")), "{lead_sess_plan:?}");
        let board_open_plan = plan("select id from tasks where status in (0, 1, 5, 6, 7) order by updated_at desc limit 200");
        assert!(board_open_plan.iter().any(|line| line.contains("tasks_board_open")), "{board_open_plan:?}");
        assert!(!board_open_plan.iter().any(|line| line.contains("TEMP B-TREE")), "{board_open_plan:?}");
        let board_done_plan = plan("select id from tasks where status in (2, 3, 4) and updated_at >= 100 order by updated_at desc limit 200");
        assert!(board_done_plan.iter().any(|line| line.contains("tasks_board_done")), "{board_done_plan:?}");
        assert!(!board_done_plan.iter().any(|line| line.contains("TEMP B-TREE")), "{board_done_plan:?}");
        let prune_plan = plan("select id from steps where channel_id = 'w' order by id desc limit 1 offset 200");
        assert!(prune_plan.iter().any(|line| line.contains("steps_by_channel_id")), "{prune_plan:?}");
        let last_tool_plan = plan("select step_id, run_id, handle, after_seq, 1, body, detail, at, call_id, within_call, act, images from agent_last_steps where channel_id = 'w' order by step_id");
        assert!(last_tool_plan.iter().any(|line| line.contains("agent_last_steps")), "{last_tool_plan:?}");
        let thread_plan = plan("select id from messages where channel_id = 'w' and thread = 1 order by seq");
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
        let allowed = [
            "agent_last_steps",
            "approvals",
            "authors",
            "automations",
            "channel_archives",
            "channel_draft_images",
            "channels",
            "messages",
            "projects",
            "sessions",
            "settings",
            "sqlite_sequence",
            "sqlite_stat1",
            "sqlite_stat4",
            "steps",
            "tasks",
            "worktree_seats",
        ];
        for table in &tables {
            assert!(
                allowed.contains(&table.as_str()),
                "Unexpected SQLite table `{table}`; credentials, limits, accounts, and CLI extensions must stay out of SQLite."
            );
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
            let p = test_project(&store);
            let ws = store.add_channel(&p, ChannelKind::Channel, "Draft", Some("/tmp/repo"), None, false).unwrap().id;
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
            let p = test_project(&store);
            let ws = store.add_channel(&p, ChannelKind::Channel, "Draft", Some("/tmp/repo"), None, false).unwrap().id;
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
    /// made again. So is one that replaced an earlier version's data.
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
        let (first_project, first) = store.add_first_channel("General", "New chat").unwrap().expect("a brand-new database gets its first channel");
        assert_eq!((first_project.name.as_str(), first_project.folder.as_deref()), ("General", None));
        assert_eq!(
            (first.name.as_str(), first.kind, first.folder.as_deref(), first.project_id.as_str()),
            ("New chat", ChannelKind::Channel, None, first_project.id.as_str())
        );
        assert!(store.scratch(&first.id).is_dir());
        let cached: Vec<String> = store.snapshot_data("settings", "current").unwrap().channels.iter().map(|kept| kept.id.clone()).collect();
        assert_eq!(cached, std::slice::from_ref(&first.id));
        assert!(store.add_first_channel("General", "New chat").unwrap().is_none());
        store.remove_channel(&first.id).unwrap();
        drop(store);

        let store = Store::open(&db_path).unwrap();
        assert!(store.add_first_channel("General", "New chat").unwrap().is_none());
        assert!(store.channels().unwrap().is_empty());
        // No scratch folder is left behind by the refused attempt.
        assert_eq!(std::fs::read_dir(data.path().join("scratch")).unwrap().count(), 0);

        // A database from before the baseline is replaced and starts afresh, so it is due one.
        for (version, schema) in [(27, "create table channels (id text primary key);"), (13, "create table folders (id text primary key);")] {
            let older = tempfile::tempdir().unwrap();
            let older_path = older.path().join("umbratic.sqlite");
            {
                let db = Connection::open(&older_path).unwrap();
                db.execute_batch(schema).unwrap();
                db.execute_batch(&format!("pragma user_version = {version};")).unwrap();
            }
            let store = Store::open(&older_path).unwrap();
            assert!(store.add_first_channel("General", "New chat").unwrap().is_some(), "schema v{version}");
            assert_eq!(store.channels().unwrap().len(), 1, "schema v{version}");
        }
    }

    /// The upgrade marks the chats automations made, and leaves the ones the person began.
    #[test]
    fn an_upgrade_marks_the_chats_automations_made() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        {
            let store = Store::open_with(&db_path, &MIGRATIONS[..3]).unwrap();
            store
                .lock()
                .execute_batch(
                    "insert into channels (id, kind, name, created_at) values
                       ('c', 0, 'general', 1), ('made', 1, 'Nightly', 2), ('empty', 1, 'Weekly', 3), ('mine', 1, 'Claude', 4);
                     insert into messages (id, channel_id, run_id, seq, sender, recipients, kind, main, body, at) values
                       ('m1', 'made', 'r', 1, 'automation', '[]', 7, 1, '{}', 1),
                       ('m2', 'mine', 'r', 1, 'user', '[]', 0, 1, 'Hi', 1),
                       ('m3', 'mine', 'r', 2, 'automation', '[]', 7, 1, '{}', 2);
                     insert into automations (id, channel_id, title, prompt, schedule, skills, last_channel_id, next_run, paused, created_at) values
                       ('a1', 'c', 'Weekly', 'p', '{}', '[]', 'empty', 0, 1, 1), ('a2', 'c', 'Old', 'p', '{}', '[]', 'mine', 0, 1, 1);",
                )
                .unwrap();
        }
        // The first three migrations are what a v32 database has had; `channel` reads the columns of the newest.
        let store = Store::open(&db_path).unwrap();
        for (id, made) in [("c", false), ("made", true), ("empty", true), ("mine", false)] {
            assert_eq!(store.channel(id).unwrap().automation, made, "{id}");
        }
    }

    /// A step kept with no act says none, and a new tool step keeps its own.
    #[test]
    fn steps_say_what_they_did() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        let store = Store::open(&db_path).unwrap();
        store
            .lock()
            .execute_batch(
                "insert into channels (id, kind, name, created_at) values ('c1', 1, 'Claude', 1);
                 insert into steps (channel_id, run_id, handle, after_seq, kind, body, detail, at) values ('c1', 'r1', 'lead', 1, 1, 'Reading a.rs', null, 5);",
            )
            .unwrap();
        assert_eq!(store.steps("c1", "r1", "lead").unwrap()[0].act, None);
        let did = |act| Did { kind: StepKind::Tool, body: "Added task Ship it".to_owned(), detail: None, call: None, within: None, act, seen: Vec::new() };
        store.add_steps_batch("c1", "r1", "lead", 2, vec![did(Some(StepAct::TaskAdded)), did(Some(StepAct::TaskStarted))]).unwrap();
        store.add_step("c1", "r1", "lead", 2, did(Some(StepAct::Run))).unwrap();
        drop(store);
        let store = Store::open(&db_path).unwrap();
        let acts: Vec<Option<StepAct>> = store.steps("c1", "r1", "lead").unwrap().into_iter().map(|step| step.act).collect();
        assert_eq!(acts, [None, Some(StepAct::TaskAdded), Some(StepAct::TaskStarted), Some(StepAct::Run)]);
    }

    /// Chats of either kind can be archived and brought back, outlasting a restart.
    #[test]
    fn chats_can_be_archived() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        let store = Store::open(&db_path).unwrap();
        let p = test_project(&store);
        store
            .lock()
            .execute_batch(&format!(
                "insert into channels (id, project_id, kind, name, created_at) values ('d1', '{p}', 1, 'Fix the build', 1);
                 insert into channels (id, project_id, kind, name, created_at) values ('d2', '{p}', 1, 'Write the docs', 2);
                 insert into channels (id, project_id, kind, name, created_at) values ('c1', '{p}', 0, 'general', 3);
                 insert into messages (id, channel_id, run_id, seq, sender, recipients, kind, main, body, at)
                   values ('m1', 'd1', 'r1', 1, 'user', 'lead', 0, 1, 'Fix it', 2);"
            ))
            .unwrap();
        assert!(!data.path().join("backups").exists());
        assert!(store.channels().unwrap().iter().all(|kept| !kept.archived));
        let warm = store.snapshot_data("settings", "current").unwrap();
        assert!(warm.channels.iter().all(|kept| !kept.archived));

        let ids = ["d1".to_owned(), "c1".to_owned(), "gone".to_owned()];
        assert_eq!(store.set_archived(&ids, true).unwrap(), ["d1", "c1"]);
        // Again changes nothing.
        assert_eq!(store.set_archived(&ids, true).unwrap(), Vec::<String>::new());
        let cached = store.snapshot_data("settings", "current").unwrap();
        let archived = |channels: &[Arc<StoredChannel>]| channels.iter().filter(|kept| kept.archived).map(|kept| kept.id.clone()).collect::<Vec<_>>();
        assert_eq!(archived(&cached.channels), ["d1", "c1"]);
        assert!(store.channel("d1").unwrap().archived);
        assert!(store.channel("c1").unwrap().archived);
        // What it had is kept.
        assert_eq!(store.messages("d1").unwrap().len(), 1);
        drop(cached);
        drop(store);

        let store = Store::open(&db_path).unwrap();
        assert!(store.channel("d1").unwrap().archived);
        assert!(store.channel("c1").unwrap().archived);
        assert_eq!(store.set_archived(&["d1".to_owned(), "c1".to_owned()], false).unwrap(), ["d1", "c1"]);
        assert!(!store.channel("d1").unwrap().archived);
        assert!(!store.channel("c1").unwrap().archived);
        assert!(!store.snapshot_data("settings", "current").unwrap().channels.iter().any(|kept| kept.archived));
    }

    /// A channel has no extra folders until it is given some, and those outlast a restart.
    #[test]
    fn channels_keep_extra_folders() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        let store = Store::open(&db_path).unwrap();
        let p = test_project(&store);
        store
            .lock()
            .execute_batch(&format!(
                "insert into channels (id, project_id, kind, name, folder, created_at) values ('c1', '{p}', 0, 'general', '/tmp/repo', 1);"
            ))
            .unwrap();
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

    /// Channels keep their own team setups across restarts.
    #[test]
    fn channels_keep_their_own_team() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        let store = Store::open(&db_path).unwrap();
        let p = test_project(&store);
        store
            .lock()
            .execute_batch(&format!(
                "insert into channels (id, project_id, kind, name, folder, created_at) values ('c1', '{p}', 0, 'one', '/tmp/one', 1);
                 insert into channels (id, project_id, kind, name, folder, created_at) values ('c2', '{p}', 0, 'two', '/tmp/two', 2);"
            ))
            .unwrap();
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
        let p = test_project(&store);
        let ws = store.add_channel(&p, ChannelKind::Channel, "general", Some("/tmp/repo"), None, false).unwrap().id;
        let dm = store.add_channel(&p, ChannelKind::Dm, "New chat", None, Some(&seat()), false).unwrap().id;

        let old_batch: Vec<Did> = (0..600)
            .map(|i| Did { kind: StepKind::Tool, body: format!("old {i}"), detail: None, call: None, within: None, act: None, seen: Vec::new() })
            .collect();
        let kept_old = store.add_steps_batch(&ws, "old-run", LEAD, 1, old_batch).unwrap();
        assert_eq!(kept_old.len(), 600);
        let new_batch: Vec<Did> = (0..100)
            .map(|i| Did { kind: StepKind::Tool, body: format!("new {i}"), detail: None, call: None, within: None, act: None, seen: Vec::new() })
            .collect();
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
        let p = test_project(&store);
        let w1 = store.add_channel(&p, ChannelKind::Channel, "W1", Some("/tmp/f1"), None, false).unwrap().id;
        let w2 = store.add_channel(&p, ChannelKind::Channel, "W2", Some("/tmp/f2"), None, false).unwrap().id;
        let big = "x".repeat(4000);
        for ws in [&w1, &w2] {
            let batch: Vec<Did> = (0..300)
                .map(|_| Did { kind: StepKind::Output, body: big.clone(), detail: None, call: None, within: None, act: None, seen: Vec::new() })
                .collect();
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
        let p = test_project(&store);
        let ch = store.add_channel(&p, ChannelKind::Channel, "long", Some("/tmp/long"), None, false).unwrap().id;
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

    #[test]
    fn add_steps_multi_and_deferred_open_stay_consistent() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        let p = test_project(&store);
        let c1 = store.add_channel(&p, ChannelKind::Channel, "one", Some("/tmp/one"), None, false).unwrap().id;
        let c2 = store.add_channel(&p, ChannelKind::Channel, "two", Some("/tmp/two"), None, false).unwrap().id;
        let did = |body: &str| Did { kind: StepKind::Tool, body: body.into(), detail: None, call: None, within: None, act: None, seen: Vec::new() };
        let steps = store.add_steps_multi(vec![
            QueuedStep { channel_id: c1.clone(), run_id: "r1".into(), handle: LEAD.into(), after: 1, at: 10, did: did("s1") },
            QueuedStep { channel_id: c2.clone(), run_id: "r2".into(), handle: "worker-1".into(), after: 2, at: 11, did: did("s2") },
            QueuedStep { channel_id: "deleted-channel".into(), run_id: "r3".into(), handle: LEAD.into(), after: 1, at: 12, did: did("gone") },
        ]);
        // Deleted channel falls back cleanly without dropping valid channels' steps.
        assert_eq!(steps.len(), 2);
        assert_eq!(store.steps(&c1, "r1", LEAD).unwrap().len(), 1);
        assert_eq!(store.steps(&c2, "r2", "worker-1").unwrap().len(), 1);

        // Split open: read on reader pool, then apply deferred write. If a new unread reply arrives in between,
        // `finish_open_channel` keeps the new unread count in SQLite and the snapshot cache.
        store
            .post(Draft {
                channel_id: &c1,
                run_id: "r1",
                from: LEAD,
                to: vec![USER.into()],
                kind: MessageKind::Message,
                main: true,
                body: "first",
                images: Vec::new(),
                verdict: None,
                author: None,
                thread: None,
            })
            .unwrap();
        assert_eq!(store.channel(&c1).unwrap().unread, 1);
        let (opened, write) = store.read_channel_since(&c1, "current", false, true, None, Some(50)).unwrap();
        assert_eq!(opened.messages.len(), 1);
        let write = write.expect("expected deferred write");
        assert!(write.has_unread);
        // Another unread message arrives before deferred finish runs.
        store
            .post(Draft {
                channel_id: &c1,
                run_id: "r1",
                from: LEAD,
                to: vec![USER.into()],
                kind: MessageKind::Message,
                main: true,
                body: "second",
                images: Vec::new(),
                verdict: None,
                author: None,
                thread: None,
            })
            .unwrap();
        store.finish_open_channel("current", write).unwrap();
        assert_eq!(store.channel(&c1).unwrap().unread, 1);
        let snap = store.snapshot_data("settings", "current").unwrap();
        assert_eq!(snap.channels.iter().find(|c| c.id == c1).unwrap().unread, 1);
    }

    #[test]
    fn sqlite_profiles_and_meminfo_parsing() {
        let low = sqlite_profile(true);
        assert_eq!(low.writer_cache_kib, -2000);
        assert_eq!(low.writer_mmap_bytes, 0);
        assert_eq!(low.wal_autocheckpoint, 400);
        assert_eq!(low.journal_size_limit, 4_194_304);
        assert_eq!(low.reader_cache_kib, -1000);
        assert_eq!(low.reader_mmap_bytes, 0);
        assert_eq!(low.max_readers, 2);

        let std = sqlite_profile(false);
        assert_eq!(std.writer_cache_kib, -8000);
        assert_eq!(std.writer_mmap_bytes, 67_108_864);
        assert_eq!(std.wal_autocheckpoint, 1000);
        assert_eq!(std.journal_size_limit, 16_777_216);
        assert_eq!(std.reader_cache_kib, -4000);
        assert_eq!(std.reader_mmap_bytes, 67_108_864);
        assert_eq!(std.max_readers, 3);

        let pi_meminfo = "MemTotal:        3884032 kB\nMemFree:         1234567 kB\n";
        assert_eq!(parse_meminfo_kib(pi_meminfo), Some(3_884_032));
        assert!(parse_meminfo_kib(pi_meminfo).unwrap() <= LOW_MEMORY_THRESHOLD_KIB);

        let desktop_meminfo = "MemTotal:       16384000 kB\nMemFree:         8000000 kB\n";
        assert_eq!(parse_meminfo_kib(desktop_meminfo), Some(16_384_000));
        assert!(parse_meminfo_kib(desktop_meminfo).unwrap() > LOW_MEMORY_THRESHOLD_KIB);

        assert_eq!(parse_meminfo_kib("MemFree: 1000 kB\n"), None);
    }

    #[test]
    fn paused_task_channels_track_paused_tasks_only() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        let p = test_project(&store);
        let a = store.add_channel(&p, ChannelKind::Channel, "a", None, None, true).unwrap();
        let b = store.add_channel(&p, ChannelKind::Channel, "b", None, None, true).unwrap();
        let c = store.add_channel(&p, ChannelKind::Channel, "c", None, None, true).unwrap();
        let author =
            Author { name: "worker-1".into(), role: crate::model::Role::Worker, provider: ProviderId::Codex, model: "gpt".into(), effort: None, speed: None };

        // Channel a: a task waiting on the lead is not paused.
        let t_a = store.add_task(&a.id, "worker-1", "Ask lead", true, "Need choice", &author, 1, &[]).unwrap();
        store.set_task_status(&a.id, &t_a.task.id, TaskStatus::Waiting).unwrap();

        // Channel b: a task paused at a usage limit.
        let t_b = store.add_task(&b.id, "worker-1", "Paused task", true, "Wait", &author, 1, &[]).unwrap();
        // With no snapshot kept yet, a read of one already under way must still learn that it is out of date.
        let epoch = store.snapshot_epoch.load(Ordering::Acquire);
        store.set_task_status(&b.id, &t_b.task.id, TaskStatus::Paused).unwrap();
        assert!(store.snapshot_epoch.load(Ordering::Acquire) > epoch);

        // Channel c: working, queued, reviewing and done are not paused.
        let t_c = store.add_task(&c.id, "worker-1", "Done", false, "Read", &author, 1, &[]).unwrap();
        store.set_task_status(&c.id, &t_c.task.id, TaskStatus::Done).unwrap();
        store.set_task_status(&c.id, &t_c.task.id, TaskStatus::Working).unwrap();
        store.set_task_status(&c.id, &t_c.task.id, TaskStatus::Queued).unwrap();
        store.set_task_status(&c.id, &t_c.task.id, TaskStatus::Reviewing).unwrap();

        assert_eq!(store.channel_paused_task(&a.id).unwrap(), None);
        assert_eq!(store.channel_paused_task(&b.id).unwrap(), Some(0));
        assert_eq!(store.channel_paused_task(&c.id).unwrap(), None);

        let paused = store.paused_task_channels().unwrap();
        assert!(!paused.contains_key(&a.id));
        assert!(paused.contains_key(&b.id));
        assert!(!paused.contains_key(&c.id));
    }

    fn test_project(store: &Store) -> String {
        store.add_project("Test", None, &[], "seed", None).unwrap().id
    }

    /// Migration v35 carries v34 channels (including channels sharing a folder, positioned channels, and folderless
    /// channels) and direct chats (matching an existing folder, new POSIX/Windows folder, and folderless) into projects
    /// while preserving ids, names, teams, messages, and automations.
    #[test]
    fn migration_v35_carries_channels_and_dms_into_projects() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        {
            // Build a v34 database using MIGRATIONS[..5] (v30..=v34).
            let store = Store::open_with(&db_path, &MIGRATIONS[..5]).unwrap();
            store
                .lock()
                .execute_batch(
                    "delete from settings where key = 'first_channel';
                     insert into channels (id, kind, name, folder, extra_folders, position, created_at) values
                       ('ch-shared-old', 0, 'Repo Old', '/work/repo', '[\"/work/docs\"]', 1, 100),
                       ('ch-shared-new', 0, 'Repo New', '/work/repo', '[]', 2, 200),
                       ('ch-first',      0, 'First',    '/work/first', '[]', 0, 300),
                       ('ch-scratch-1',  0, 'Notes 1',  null, '[]', null, 150),
                       ('ch-scratch-2',  0, 'Notes 2',  null, '[]', null, 250),
                       ('dm-shared',     1, 'DM Repo',  '/work/repo', '[]', null, 400),
                       ('dm-posix',      1, 'DM Posix', '/home/ada/my-app/', '[]', null, 410),
                       ('dm-win',        1, 'DM Win',   'C:\\Users\\ada\\win-app\\', '[]', null, 420),
                       ('dm-scratch',    1, 'DM Loose', null, '[]', null, 430);
                     insert into messages (id, channel_id, run_id, seq, sender, recipients, kind, main, body, at) values
                       ('m1', 'ch-shared-old', 'r1', 1, 'user', '[\"lead\"]', 0, 1, 'hello', 100);
                     insert into automations (id, channel_id, title, prompt, schedule, skills, next_run, created_at) values
                       ('a1', 'ch-shared-old', 'Daily', 'Check', '{\"kind\":\"daily\",\"time\":\"09:00\"}', '[]', 999, 100);",
                )
                .unwrap();
        }
        let store = Store::open(&db_path).unwrap();
        let projects = store.projects().unwrap();
        // Order: First (pos 0), Repo Old (pos 1, shared by ch-shared-old & ch-shared-new), Notes 1 (null pos, age 150),
        // Notes 2 (null pos, age 250), my-app (from dm-posix), win-app (from dm-win).
        let names: Vec<&str> = projects.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["First", "Repo Old", "Notes 1", "Notes 2", "my-app", "win-app"]);
        for project in &projects {
            assert_eq!(project.seed.len(), 16, "hex seed expected: {}", project.seed);
        }
        let by_name = |name: &str| projects.iter().find(|p| p.name == name).unwrap();
        assert_eq!(by_name("Repo Old").extra_folders, vec!["/work/docs"]);
        assert_eq!(store.channel("ch-shared-old").unwrap().project_id, by_name("Repo Old").id);
        assert_eq!(store.channel("ch-shared-new").unwrap().project_id, by_name("Repo Old").id);
        assert_eq!(store.channel("dm-shared").unwrap().project_id, by_name("Repo Old").id);
        assert_eq!(store.channel("dm-posix").unwrap().project_id, by_name("my-app").id);
        assert_eq!(store.channel("dm-win").unwrap().project_id, by_name("win-app").id);
        // Folderless DM goes into the oldest folderless project ("Notes 1", created_at 150).
        assert_eq!(store.channel("dm-scratch").unwrap().project_id, by_name("Notes 1").id);
        // Messages and automations stayed intact.
        assert_eq!(store.messages("ch-shared-old").unwrap().len(), 1);
        assert_eq!(store.automations().unwrap().len(), 1);

        // When there is no folderless channel at all, a folderless DM gets a new project named "General".
        let data2 = tempfile::tempdir().unwrap();
        let db2 = data2.path().join("umbratic.sqlite");
        {
            let store = Store::open_with(&db2, &MIGRATIONS[..5]).unwrap();
            store
                .lock()
                .execute_batch(
                    "delete from settings where key = 'first_channel';
                     insert into channels (id, kind, name, folder, created_at) values ('dm-only', 1, 'Hello', null, 500);",
                )
                .unwrap();
        }
        let store2 = Store::open(&db2).unwrap();
        let projects2 = store2.projects().unwrap();
        assert_eq!(projects2.len(), 1);
        assert_eq!((projects2[0].name.as_str(), projects2[0].folder.as_deref()), ("General", None));
        assert_eq!(store2.channel("dm-only").unwrap().project_id, projects2[0].id);
    }

    /// Migration v36 brings what the channels' Notes said to their projects, several under their channels' names.
    #[test]
    fn migration_v36_carries_notes_into_projects() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        {
            let store = Store::open_with(&db_path, &MIGRATIONS[..5]).unwrap();
            store
                .lock()
                .execute_batch(
                    "delete from settings where key = 'first_channel';
                     insert into channels (id, kind, name, folder, extra_folders, notes, created_at) values
                       ('a', 0, 'Site',   '/work/site', '[]', 'Ships Fridays.', 100),
                       ('b', 0, 'Blog',   '/work/site', '[]', '  ', 200),
                       ('c', 0, 'App',    '/work/app',  '[]', 'Use tabs.', 300),
                       ('d', 0, 'Server', '/work/app',  '[]', 'Port 4100.', 400),
                       ('e', 0, 'Copy',   '/work/app',  '[]', 'Use tabs.', 500),
                       ('f', 0, 'Bare',   '/work/bare', '[]', '', 600);",
                )
                .unwrap();
        }
        let store = Store::open(&db_path).unwrap();
        let mut notes: Vec<(String, String)> = store.projects().unwrap().into_iter().map(|project| (project.name, project.notes)).collect();
        notes.sort();
        assert_eq!(
            notes,
            [
                ("App".to_owned(), "## App\n\nUse tabs.\n\n## Server\n\nPort 4100.".to_owned()),
                ("Bare".to_owned(), String::new()),
                ("Site".to_owned(), "Ships Fridays.".to_owned()),
            ]
        );
        assert!(store.channels().unwrap().iter().all(|channel| channel.auto_continue));
    }

    /// Migration v35 compares folders without trailing separators (keeping roots `/` and `C:\` intact) and keeps the
    /// first stored folder unchanged on the resulting project.
    #[test]
    fn migration_v35_merges_folders_ignoring_trailing_separators() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        {
            let store = Store::open_with(&db_path, &MIGRATIONS[..5]).unwrap();
            store
                .lock()
                .execute_batch(
                    "delete from settings where key = 'first_channel';
                     insert into channels (id, kind, name, folder, extra_folders, position, created_at) values
                       ('ch-slash-first', 0, 'Repo New', '/work/repo/', '[]', 0, 200),
                       ('ch-noslash-old', 0, 'Repo Old', '/work/repo', '[\"/work/extra\"]', 1, 100),
                       ('dm-repo',        1, 'DM Repo',  '/work/repo//', '[]', null, 300),
                       ('ch-win',         0, 'Win App',  'C:\\Users\\ada\\app', '[]', 2, 150),
                       ('dm-win',         1, 'DM Win',   'C:\\Users\\ada\\app\\', '[]', null, 350),
                       ('ch-root',        0, 'Root',     '/', '[]', 3, 160),
                       ('dm-root',        1, 'DM Root',  '/', '[]', null, 360),
                       ('ch-drive',       0, 'Drive',    'C:\\', '[]', 4, 170),
                       ('dm-drive',       1, 'DM Drive', 'C:\\', '[]', null, 370);",
                )
                .unwrap();
        }
        let store = Store::open(&db_path).unwrap();
        let projects = store.projects().unwrap();
        let names: Vec<&str> = projects.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["Repo Old", "Win App", "Root", "Drive"]);
        let by_name = |name: &str| projects.iter().find(|p| p.name == name).unwrap();

        let repo = by_name("Repo Old");
        assert_eq!(repo.folder.as_deref(), Some("/work/repo/"));
        assert_eq!(repo.extra_folders, vec!["/work/extra"]);
        assert_eq!(store.channel("ch-slash-first").unwrap().project_id, repo.id);
        assert_eq!(store.channel("ch-noslash-old").unwrap().project_id, repo.id);
        assert_eq!(store.channel("dm-repo").unwrap().project_id, repo.id);

        let win = by_name("Win App");
        assert_eq!(win.folder.as_deref(), Some("C:\\Users\\ada\\app"));
        assert_eq!(store.channel("ch-win").unwrap().project_id, win.id);
        assert_eq!(store.channel("dm-win").unwrap().project_id, win.id);

        let root = by_name("Root");
        assert_eq!(root.folder.as_deref(), Some("/"));
        assert_eq!(store.channel("ch-root").unwrap().project_id, root.id);
        assert_eq!(store.channel("dm-root").unwrap().project_id, root.id);

        let drive = by_name("Drive");
        assert_eq!(drive.folder.as_deref(), Some("C:\\"));
        assert_eq!(store.channel("ch-drive").unwrap().project_id, drive.id);
        assert_eq!(store.channel("dm-drive").unwrap().project_id, drive.id);
    }

    /// Project picture files are validated by magic bytes and size, copied under `images/<project_id>/`, never swept
    /// by `cleanup_orphans`, and removed when the project is removed.
    #[test]
    fn project_pictures_are_validated_copied_kept_from_orphan_sweep_and_removed() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        let src_dir = tempfile::tempdir().unwrap();
        let png = src_dir.path().join("logo.png");
        let png_bytes = b"\x89PNG\r\n\x1a\nfake-png-body";
        std::fs::write(&png, png_bytes).unwrap();
        let bad = src_dir.path().join("not-image.png");
        std::fs::write(&bad, b"plain text").unwrap();

        assert!(store.add_project("Bad", None, &[], "s1", Some(bad.to_str().unwrap())).is_err());
        let project = store.add_project("Good", None, &[], "s2", Some(png.to_str().unwrap())).unwrap();
        let kept = project.picture.clone().expect("picture path kept");
        assert!(Path::new(&kept).starts_with(data.path().join("images").join(&project.id)));
        assert!(store.read_image(&kept).unwrap().starts_with("data:image/png;base64,"));

        // Orphan cleanup does not sweep a live project's images folder.
        assert_eq!(store.cleanup_orphans_before(SystemTime::now() + Duration::from_secs(60)), 0);
        assert!(Path::new(&kept).is_file());

        // Removing the project removes its images folder.
        assert!(store.remove_project_fast(&project.id).unwrap());
        assert!(!data.path().join("images").join(&project.id).exists());
    }

    /// `remove_project_fast` leaves `images/<id>` alone when no project row was deleted.
    #[test]
    fn remove_project_fast_keeps_images_when_no_project_was_deleted() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        let kept_dir = data.path().join("images").join("other-id");
        std::fs::create_dir_all(&kept_dir).unwrap();
        let kept_file = kept_dir.join("keep.png");
        std::fs::write(&kept_file, b"\x89PNG\r\n\x1a\nkeep").unwrap();

        assert!(!store.remove_project_fast("other-id").unwrap());
        assert!(kept_file.is_file());
    }

    #[test]
    fn files_touched_uses_partial_index() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        let p = test_project(&store);
        let ch = store.add_channel(&p, ChannelKind::Channel, "idx", None, None, false).unwrap().id;
        let db = store.read_lock();
        let mut stmt = db
            .prepare("explain query plan select detail from steps where channel_id = ?1 and act in (0, 1) and detail is not null and instr(detail, ?2) > 0 order by id desc")
            .unwrap();
        let plan: Vec<String> = stmt.query_map(params![ch, "notes.md"], |row| row.get::<_, String>(3)).unwrap().map(std::result::Result::unwrap).collect();
        assert!(plan.iter().any(|line| line.contains("steps_files_touched")), "expected steps_files_touched partial index in plan: {plan:?}");
    }

    #[test]
    fn task_thread_user_reply_preserves_main_chat_draft_waiting_and_suggestion() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        let p = test_project(&store);
        let ch = store.add_channel(&p, ChannelKind::Channel, "chat", None, None, false).unwrap().id;
        let lead_msg = store
            .post(Draft {
                channel_id: &ch,
                run_id: "r1",
                from: LEAD,
                to: vec![USER.into()],
                kind: MessageKind::Message,
                main: true,
                body: "QUESTION: Should we proceed?",
                images: Vec::new(),
                verdict: None,
                author: None,
                thread: None,
            })
            .unwrap();
        store.set_suggestion(&ch, lead_msg.seq, "Yes, go ahead").unwrap();
        store.set_draft(&ch, "unsent main draft").unwrap();
        store
            .set_draft_images(
                &ch,
                &[ImageAttachment {
                    uri: "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgYGD4DwABBAEAwS2OUAAAAABJRU5ErkJggg==".into(),
                    media_type: Some("image/png".into()),
                }],
            )
            .unwrap();

        let author = Author { name: "worker-1".into(), role: Role::Worker, provider: ProviderId::Codex, model: "gpt".into(), effort: None, speed: None };
        let task = store.add_task(&ch, "worker-1", "Task", false, "Check", &author, lead_msg.seq, &[]).unwrap();

        // Replying in the task thread answers any waiting question on the channel, but must not clear the main chat's
        // unsent composer draft or pasted draft images.
        store
            .post(Draft {
                channel_id: &ch,
                run_id: "task-1",
                from: USER,
                to: vec!["worker-1".into()],
                kind: MessageKind::Message,
                main: false,
                body: "Also check edge cases.",
                images: Vec::new(),
                verdict: None,
                author: None,
                thread: Some(&task.task.id),
            })
            .unwrap();

        let after_thread = store.channel(&ch).unwrap();
        assert_eq!(after_thread.draft.as_deref(), Some("unsent main draft"));
        assert!(after_thread.draft_images);
        assert_eq!(store.draft_images(&ch).unwrap().len(), 1);
        assert_eq!(after_thread.waiting, None);
        assert_eq!(after_thread.suggestion, None);

        // Sending in the main chat clears the main draft and pasted images.
        store
            .post(Draft {
                channel_id: &ch,
                run_id: "r2",
                from: USER,
                to: vec![LEAD.into()],
                kind: MessageKind::Message,
                main: true,
                body: "Yes, go ahead",
                images: Vec::new(),
                verdict: None,
                author: None,
                thread: None,
            })
            .unwrap();
        let after_main = store.channel(&ch).unwrap();
        assert_eq!(after_main.draft, None);
        assert!(!after_main.draft_images);
        assert!(store.draft_images(&ch).unwrap().is_empty());
    }

    #[test]
    fn finish_open_channel_recount_ignores_non_reply_messages() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        let p = test_project(&store);
        let ch = store.add_channel(&p, ChannelKind::Channel, "chat", None, None, false).unwrap().id;
        store
            .post(Draft {
                channel_id: &ch,
                run_id: "r1",
                from: LEAD,
                to: vec![USER.into()],
                kind: MessageKind::Message,
                main: true,
                body: "First reply",
                images: Vec::new(),
                verdict: None,
                author: None,
                thread: None,
            })
            .unwrap();
        let (_, write) = store.read_channel_since(&ch, "current", false, true, None, Some(50)).unwrap();
        let write = write.expect("deferred write");

        // Quiet messages arriving before `finish_open_channel` must not inflate `unread_count`.
        for (from, kind) in [(ANSWERS, MessageKind::Message), (LEAD, MessageKind::Skill), (LEAD, MessageKind::Scheduled)] {
            store
                .post(Draft {
                    channel_id: &ch,
                    run_id: "r1",
                    from,
                    to: vec![USER.into()],
                    kind,
                    main: true,
                    body: "quiet",
                    images: Vec::new(),
                    verdict: None,
                    author: None,
                    thread: None,
                })
                .unwrap();
        }
        store.finish_open_channel("current", write).unwrap();
        assert_eq!(store.channel(&ch).unwrap().unread, 0);
    }

    #[test]
    fn remove_project_fast_cleans_cascaded_channel_folders_and_update_project_sets_notes() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        let p = store.add_project("Proj", None, &[], "seed", None).unwrap();
        let updated = store.update_project(&p.id, "Proj 2", None, &[], "seed", None, Some("Keep it simple.")).unwrap();
        assert_eq!(updated.name, "Proj 2");
        assert_eq!(updated.notes, "Keep it simple.");

        let ch = store.add_channel(&p.id, ChannelKind::Channel, "chat", None, None, false).unwrap();
        let img_dir = data.path().join("images").join(&ch.id);
        let auto_dir = store.automation_files(&ch.id);
        std::fs::create_dir_all(&img_dir).unwrap();
        std::fs::create_dir_all(&auto_dir).unwrap();
        assert!(store.scratch(&ch.id).is_dir());

        assert!(store.remove_project_fast(&p.id).unwrap());
        assert!(!img_dir.exists());
        assert!(!auto_dir.exists());
        assert!(!store.scratch(&ch.id).exists());
        assert!(store.channel(&ch.id).is_err());
    }

    #[test]
    fn reader_pool_lock_all_does_not_deadlock_under_concurrent_checkouts() {
        let data = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open(&data.path().join("umbratic.sqlite")).unwrap());
        let done = Arc::new(AtomicBool::new(false));
        let mut threads = Vec::new();
        for _ in 0..4 {
            let store = Arc::clone(&store);
            let done = Arc::clone(&done);
            threads.push(std::thread::spawn(move || {
                while !done.load(Ordering::Relaxed) {
                    let reader = store.read_lock();
                    let _: i64 = reader.query_row("select 1", [], |row| row.get(0)).unwrap();
                    std::thread::yield_now();
                }
            }));
        }
        for _ in 0..25 {
            let guard = store.readers.lock_all();
            std::thread::yield_now();
            drop(guard);
        }
        done.store(true, Ordering::Relaxed);
        for handle in threads {
            handle.join().unwrap();
        }
    }

    /// Upgrading a pre-0.5.1 database that already has projects or chats marks `fresh_start`, while a brand-new
    /// database (or an empty upgraded one) skips it.
    #[test]
    fn migration_v39_marks_upgraded_databases_with_existing_data_for_fresh_start() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        {
            // Build a v38 database with an existing project and chat.
            let pre = Store::open_with(&db_path, &MIGRATIONS[..9]).unwrap();
            let _ = pre.add_first_channel("General", "New chat").unwrap();
        }
        let upgraded = Store::open(&db_path).unwrap();
        assert!(upgraded.snapshot_data("settings", "current").unwrap().fresh_start);

        // Brand-new database has fresh_start = false.
        let fresh_dir = tempfile::tempdir().unwrap();
        let fresh = Store::open(&fresh_dir.path().join("umbratic.sqlite")).unwrap();
        assert!(!fresh.snapshot_data("settings", "current").unwrap().fresh_start);
    }

    #[test]
    fn migration_v40_backfills_archived_at_for_existing_archived_chats() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        {
            // Build a v39 database (v30..=v39 = MIGRATIONS[..10]).
            let pre = Store::open_with(&db_path, &MIGRATIONS[..10]).unwrap();
            let p = test_project(&pre);
            pre.lock()
                .execute_batch(&format!(
                    "insert into channels (id, project_id, kind, name, archived, created_at) values ('old_arch', '{p}', 1, 'Archived before v40', 1, 100);
                     insert into channels (id, project_id, kind, name, archived, created_at) values ('active', '{p}', 0, 'Still open', 0, 200);"
                ))
                .unwrap();
        }
        let before = now();
        let upgraded = Store::open(&db_path).unwrap();
        let after = now();
        let arch = upgraded.channel("old_arch").unwrap();
        assert!(arch.archived);
        let at = arch.archived_at.expect("already-archived chat must get archived_at during v40 migration");
        assert!(at >= before && at <= after, "archived_at={at} should be within migration window [{before}, {after}]");
        let active = upgraded.channel("active").unwrap();
        assert!(!active.archived);
        assert_eq!(active.archived_at, None);
        assert_eq!(active.unarchived_at, None);
    }

    #[test]
    fn pack_and_unpack_round_trip_and_step_id_collision() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        let p = test_project(&store);
        let c1 = store.add_channel(&p, ChannelKind::Channel, "c1", Some("/tmp/c1"), None, false).unwrap().id;
        let c2 = store.add_channel(&p, ChannelKind::Channel, "c2", Some("/tmp/c2"), None, false).unwrap().id;

        for i in 1..=5 {
            store
                .post(Draft {
                    channel_id: &c1,
                    run_id: "r1",
                    from: if i % 2 == 1 { USER } else { LEAD },
                    to: vec![if i % 2 == 1 { LEAD } else { USER }.into()],
                    kind: MessageKind::Message,
                    main: true,
                    body: &format!("message-{i}"),
                    images: Vec::new(),
                    verdict: None,
                    author: None,
                    thread: None,
                })
                .unwrap();
        }
        let batch1: Vec<Did> = (0..5)
            .map(|i| Did {
                kind: StepKind::Tool,
                body: format!("step-{i}"),
                detail: Some(format!("/tmp/c1/file-{i}.rs")),
                call: Some(format!("call-{i}")),
                within: None,
                act: Some(StepAct::Read),
                seen: Vec::new(),
            })
            .collect();
        let orig_steps = store.add_steps_batch(&c1, "r1", LEAD, 1, batch1).unwrap();
        let orig_msgs = store.messages(&c1).unwrap();
        let orig_last_step_id = store.last_steps(&c1).unwrap()[0].id;
        assert_eq!(orig_last_step_id, orig_steps.last().unwrap().id);

        // Archive and pack c1.
        store.set_archived(std::slice::from_ref(&c1), true).unwrap();
        assert!(store.pack_channel(&c1).unwrap());
        assert!(store.is_packed(&c1));
        assert!(!store.pack_channel(&c1).unwrap());

        // Raw tables must hold zero rows for c1 while packed.
        let (msg_rows, step_rows): (i64, i64) = {
            let db = store.read_lock();
            let m: i64 = db.query_row("select count(*) from messages where channel_id = ?1", [&c1], |r| r.get(0)).unwrap();
            let s: i64 = db.query_row("select count(*) from steps where channel_id = ?1", [&c1], |r| r.get(0)).unwrap();
            (m, s)
        };
        assert_eq!((msg_rows, step_rows), (0, 0));

        // Insert steps in c2 reusing the freed step ids.
        let batch2: Vec<Did> = (0..8)
            .map(|i| Did { kind: StepKind::Output, body: format!("other-{i}"), detail: None, call: None, within: None, act: None, seen: Vec::new() })
            .collect();
        let c2_steps = store.add_steps_batch(&c2, "r2", LEAD, 1, batch2).unwrap();
        let c2_ids: HashSet<i64> = c2_steps.iter().map(|s| s.id).collect();
        assert!(orig_steps.iter().any(|s| c2_ids.contains(&s.id)), "expected c2 to reuse freed step ids");

        // Unpack c1 and verify identical messages, steps, order, zero id collision, and updated agent_last_steps.
        assert!(store.unpack_channel(&c1).unwrap());
        assert!(!store.is_packed(&c1));

        let restored_msgs = store.messages(&c1).unwrap();
        assert_eq!(serde_json::to_value(&restored_msgs).unwrap(), serde_json::to_value(&orig_msgs).unwrap());

        let restored_steps = store.steps(&c1, "r1", LEAD).unwrap();
        assert_eq!(restored_steps.len(), orig_steps.len());
        for (orig, rest) in orig_steps.iter().zip(restored_steps.iter()) {
            assert!(!c2_ids.contains(&rest.id), "restored step id {} collided with c2", rest.id);
            assert_eq!(rest.body, orig.body);
            assert_eq!(rest.detail, orig.detail);
            assert_eq!(rest.call, orig.call);
            assert_eq!(rest.act, orig.act);
            assert_eq!(rest.after, orig.after);
        }
        for pair in restored_steps.windows(2) {
            assert!(pair[0].id < pair[1].id, "restored step ordering must be preserved");
        }
        let restored_last = store.last_steps(&c1).unwrap();
        assert_eq!(restored_last.len(), 1);
        assert_eq!(restored_last[0].id, restored_steps.last().unwrap().id);
        assert_eq!(store.steps(&c2, "r2", LEAD).unwrap().len(), 8);
    }

    /// A chat put away while a task of it is open, or paused at a limit, still writes: it is not packed yet.
    #[test]
    fn a_chat_with_open_work_is_not_packed() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        let p = test_project(&store);
        let id = store.add_channel(&p, ChannelKind::Channel, "c", None, None, false).unwrap().id;
        let step = || Did { kind: StepKind::Output, body: "a".into(), detail: None, call: None, within: None, act: None, seen: Vec::new() };
        store.add_steps_batch(&id, "r1", LEAD, 1, vec![step(), step()]).unwrap();
        store.set_archived(std::slice::from_ref(&id), true).unwrap();
        store.exec_test_sql(&format!(
            "insert or ignore into authors (id, name, role, provider, model, effort) values (1, 'worker', 1, 0, 'opus', '');
             insert into tasks (channel_id, id, handle, title, status, writes, request, author_id, created_at, updated_at)
               values ('{id}', 1, 'worker-1', 'Open', 5, 0, 'req', 1, 1, 1);"
        ));
        assert!(!store.pack_channel(&id).unwrap());
        store.exec_test_sql("update tasks set status = 2;");
        store.exec_test_sql("update channels set paused_until = 5;");
        assert!(!store.pack_channel(&id).unwrap());
        store.exec_test_sql("update channels set paused_until = null;");
        assert!(store.pack_channel(&id).unwrap());
        // A late step lands after those packed before it.
        store.add_steps_batch(&id, "r1", LEAD, 1, vec![step(), step()]).unwrap();
        assert!(!store.is_packed(&id));
        assert_eq!(store.steps(&id, "r1", LEAD).unwrap().len(), 4);
    }

    #[test]
    fn pack_reclaims_disk_space_and_survives_restart() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        let store = Store::open(&db_path).unwrap();
        let p = test_project(&store);
        let w1 = store.add_channel(&p, ChannelKind::Channel, "W1", Some("/tmp/f1"), None, false).unwrap().id;
        let w2 = store.add_channel(&p, ChannelKind::Channel, "W2", Some("/tmp/f2"), None, false).unwrap().id;
        let big = "the quick brown fox jumps over the lazy dog ".repeat(90);
        for ws in [&w1, &w2] {
            let batch: Vec<Did> = (0..300)
                .map(|i| Did { kind: StepKind::Output, body: format!("{i}: {big}"), detail: None, call: None, within: None, act: None, seen: Vec::new() })
                .collect();
            store.add_steps_batch(ws, "r1", LEAD, 1, batch).unwrap();
        }
        store.close_cleanly();
        let before = std::fs::metadata(&db_path).unwrap().len();

        store.set_archived(std::slice::from_ref(&w1), true).unwrap();
        assert!(store.pack_channel(&w1).unwrap());
        let blob_len = store.archive_blob_len(&w1).unwrap().unwrap();
        store.reclaim_removed_channel();
        store.close_cleanly();
        let after = std::fs::metadata(&db_path).unwrap().len();
        eprintln!("archive pack sample: before={before} after={after} blob={blob_len}");
        assert!(after < before * 7 / 10, "expected disk space reclamation after packing: before={before} after={after} blob={blob_len}");
        drop(store);

        // Survives restart: packed set is reloaded from channel_archives.
        let reopened = Store::open(&db_path).unwrap();
        assert!(reopened.is_packed(&w1));
        assert!(reopened.channel(&w1).unwrap().archived);
        assert!(reopened.channel(&w1).unwrap().archived_at.is_some());
        assert_eq!(reopened.steps(&w1, "r1", LEAD).unwrap().len(), 300);
        assert!(!reopened.is_packed(&w1));
    }

    #[test]
    fn corrupt_archive_blob_errors_and_keeps_blob() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        let p = test_project(&store);
        let ch = store.add_channel(&p, ChannelKind::Dm, "corrupt", None, None, false).unwrap().id;
        store
            .post(Draft {
                channel_id: &ch,
                run_id: "r1",
                from: USER,
                to: vec![LEAD.into()],
                kind: MessageKind::Message,
                main: true,
                body: "keep me safe",
                images: Vec::new(),
                verdict: None,
                author: None,
                thread: None,
            })
            .unwrap();
        store.set_archived(std::slice::from_ref(&ch), true).unwrap();
        assert!(store.pack_channel(&ch).unwrap());

        // Corrupt the compressed blob.
        store.lock().execute("update channel_archives set data = x'deadbeef' where channel_id = ?1", [&ch]).unwrap();

        assert!(store.unpack_channel(&ch).is_err());
        assert!(store.messages(&ch).is_err());
        assert!(store.set_archived(std::slice::from_ref(&ch), false).is_err());
        // Blob stays and chat stays archived.
        assert!(store.is_packed(&ch));
        assert!(store.archive_blob_len(&ch).unwrap().is_some());
        assert!(store.channel(&ch).unwrap().archived);
    }

    #[test]
    fn kept_pictures_record_dimensions_and_serve_cached_thumbnails() {
        let data = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("umbratic.sqlite")).unwrap();
        let p = test_project(&store);
        let ch = store.add_channel(&p, ChannelKind::Dm, "pics", None, None, false).unwrap().id;

        // Build a textured 1600x900 PNG large enough to trigger thumbnail downscaling.
        let (w, h) = (1600u32, 900u32);
        let mut pixels = vec![0u8; (w * h) as usize * 3];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) as usize) * 3;
                let v = ((x.wrapping_mul(31) ^ y.wrapping_mul(17) ^ (x.wrapping_add(y) >> 2)) & 0xff) as u8;
                pixels[i] = v;
                pixels[i + 1] = v.wrapping_add(50);
                pixels[i + 2] = v.wrapping_add(100);
            }
        }
        let mut raw_png = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut raw_png, w, h);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            enc.set_compression(png::Compression::Fast);
            let mut writer = enc.write_header().unwrap();
            writer.write_image_data(&pixels).unwrap();
        }
        let src_file = data.path().join("shot.png");
        std::fs::write(&src_file, &raw_png).unwrap();

        let kept = store.keep_shown(&ch, src_file, "shot.png").expect("keep shown picture");
        assert_eq!(kept.width, Some(1600));
        assert_eq!(kept.height, Some(900));
        assert_eq!(kept.source.as_deref(), Some("shot.png"));

        let (full_bytes, full_media) = store.read_image_bytes(&kept.path, None).unwrap();
        assert_eq!(full_media, "image/png");
        assert_eq!(full_bytes.len(), raw_png.len());

        let (thumb_bytes, thumb_media) = store.read_image_bytes(&kept.path, Some(512)).unwrap();
        assert_eq!(thumb_media, "image/png");
        assert_eq!(crate::images::dimensions(&thumb_bytes), Some((512, 288)));
        assert!(thumb_bytes.len() < full_bytes.len() / 3);

        // Second request hits the in-memory thumbnail LRU and returns the identical Arc allocation.
        let (thumb_hit, _) = store.read_image_bytes(&kept.path, Some(480)).unwrap();
        assert!(Arc::ptr_eq(&thumb_bytes, &thumb_hit));

        // Base64 resized RPC returns the compact thumbnail data URL.
        let thumb_url = store.read_image_resized(&kept.path, Some(512)).unwrap();
        assert!(thumb_url.starts_with("data:image/png;base64,"));
        assert!(thumb_url.len() < store.read_image(&kept.path).unwrap().len() / 3);
    }

    #[test]
    fn approvals_migrate_from_v41_and_cap_and_cascade() {
        let data = tempfile::tempdir().unwrap();
        let db_path = data.path().join("umbratic.sqlite");
        // Build a v41 database (drop the v42 approvals table and roll user_version back to 41).
        {
            let store = Store::open(&db_path).unwrap();
            store.exec_test_sql("drop table approvals; pragma user_version = 41;");
        }
        // Reopening migrates old v41 database cleanly to v42.
        let store = Store::open(&db_path).unwrap();
        assert!(store.approvals().unwrap().is_empty());

        let p1 = store.add_project("One", None, &[], "s1", None).unwrap().id;
        let p2 = store.add_project("Two", None, &[], "s2", None).unwrap().id;

        // Global (NULL project_id) upsert is unique, not duplicated.
        store.add_approval("app", "/System/Applications/Calculator.app", None, "Calculator", None, Some("data:image/png;base64,AA==")).unwrap();
        let after_dup = store.add_approval("app", "/System/Applications/Calculator.app", None, "Calculator", None, Some("data:image/png;base64,BB==")).unwrap();
        assert_eq!(after_dup.len(), 1);
        assert_eq!(after_dup[0].icon.as_deref(), Some("data:image/png;base64,BB=="));

        // Project-scoped rows cascade on project removal, leaving global and other-project rows intact.
        store.add_approval("command", "git push", Some(&p1), "git push", None, None).unwrap();
        store.add_approval("command", "git push", Some(&p2), "git push", None, None).unwrap();
        assert_eq!(store.approvals().unwrap().len(), 3);
        assert!(store.remove_project_fast(&p1).unwrap());
        let remaining = store.approvals().unwrap();
        assert_eq!(remaining.len(), 2);
        assert!(remaining.iter().all(|r| r.project_id.as_deref() != Some(p1.as_str())));

        // Cap at MAX_APPROVALS (500): oldest rows go.
        for i in 0..(Store::MAX_APPROVALS + 5) {
            store.add_approval("command", &format!("cmd-{i}"), Some(&p2), &format!("cmd-{i}"), None, None).unwrap();
        }
        let capped = store.approvals().unwrap();
        assert_eq!(capped.len(), Store::MAX_APPROVALS);
        assert_eq!(capped[0].key, format!("cmd-{}", Store::MAX_APPROVALS + 4));

        // reset_all clears every approval.
        store.reset_all("Default", "New chat", "current").unwrap();
        assert!(store.approvals().unwrap().is_empty());
    }
}
