use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection};

use super::{failed, now, Result};

/// The schema 0.3.2 started from. A database older than it is backed up and replaced by a fresh one; from it on,
/// upgrades keep what a database has.
pub(super) const BASELINE: i64 = 29;
pub(super) const MAX_SCHEMA_BACKUPS: usize = 3;

/// The `settings` key a fresh database is made with, until the app's engine gives it its first channel.
pub(super) const FIRST_CHANNEL: &str = "first_channel";
/// The `settings` key set once when upgrading an existing pre-0.5.1 database until the person accepts the 0.5.1 reset.
pub(super) const FRESH_START_0_5_1: &str = "fresh_start_0_5_1";

/// The tables of the baseline schema, v29. Never change it: a change to the schema is a new entry in `MIGRATIONS`,
/// which a fresh database runs after it as an upgraded one does.
pub(super) const SCHEMA: &str = "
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
pub(super) type Migration = fn(&rusqlite::Transaction<'_>) -> rusqlite::Result<()>;

/// The steps after the baseline, in order: the first brings v29 to v30, the next v30 to v31. Only ever append. Before
/// any of them runs on a database that has data, it is copied whole to `backups/`.
pub(super) const MIGRATIONS: &[Migration] = &[
    |tx| {
        // v30: widen tasks.status check constraint to include Queued (6) and Reviewing (7) and refresh partial indexes.
        tx.execute_batch(
            "create table tasks_new (
           channel_id text not null references channels(id) on delete cascade,
           id integer not null, handle text not null, title text not null,
           status integer not null check (status between 0 and 7),
           writes integer not null check (writes in (0, 1)),
           request text not null, author_id integer not null references authors(id),
           author_speed real, replies integer not null default 0, root_seq integer not null default 0,
           session text, worktree text, base text, reviews integer not null default 0,
           land_from text, land_to text, landing text, resumes_at integer, seat text, skills text,
           created_at integer not null, updated_at integer not null,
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
    |tx| tx.execute_batch("alter table automations add column model text;"),
    |tx| tx.execute_batch("alter table automations add column last_channel_id text;"),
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
    |tx| tx.execute_batch("alter table channels add column position integer;"),
    migrate_v35,
    migrate_v36,
    |tx| tx.execute_batch("alter table channels add column suggestion text;"),
    |tx| tx.execute_batch("create index steps_files_touched on steps (channel_id, id desc) where act in (0, 1) and detail is not null;"),
    |tx| {
        // v39: mark databases upgraded from before 0.5.1 as due the one-time clean-slate disclaimer when they already
        // hold projects or chats. A brand-new database has `first_channel = 'due'` and skips it.
        let fresh: bool = tx.query_row("select exists(select 1 from settings where key = 'first_channel')", [], |row| row.get(0))?;
        let has_data: bool = !fresh && tx.query_row("select exists(select 1 from projects) or exists(select 1 from channels)", [], |row| row.get(0))?;
        if has_data {
            tx.execute("insert or replace into settings (key, value) values ('fresh_start_0_5_1', 'due')", [])?;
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
           format integer not null, data blob not null, packed_at integer not null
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
           id text primary key, kind text not null, key text not null,
           project_id text references projects(id) on delete cascade,
           name text not null, detail text, icon text, created_at integer not null
         ) strict;
         create unique index approvals_unique on approvals (kind, key, coalesce(project_id, ''));
         create index approvals_created on approvals (created_at desc);
         create index approvals_project on approvals (project_id) where project_id is not null;",
    )
}

/// The last path segment of a folder path (handling both `/` and `\`), or `"General"` when empty.
fn path_basename(path: &str) -> String {
    path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).find(|p| !p.is_empty()).unwrap_or("General").to_owned()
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

struct NewProject<'a> {
    name: &'a str,
    folder: Option<&'a str>,
    extra_folders: &'a str,
    position: i64,
    created_at: i64,
}

fn insert_migrated_project(tx: &rusqlite::Transaction<'_>, p: &NewProject<'_>) -> rusqlite::Result<String> {
    let id: String = tx.query_row("select lower(hex(randomblob(8)))", [], |r| r.get(0))?;
    let seed: String = tx.query_row("select lower(hex(randomblob(8)))", [], |r| r.get(0))?;
    tx.execute(
        "insert into projects (id, name, folder, extra_folders, seed, picture, position, created_at) values (?1, ?2, ?3, ?4, ?5, null, ?6, ?7)",
        params![id, p.name, p.folder, p.extra_folders, seed, p.position, p.created_at],
    )?;
    Ok(id)
}

/// v35: projects table and `channels.project_id`, carrying existing channels and direct chats over.
fn migrate_v35(tx: &rusqlite::Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "create table projects (
           id text primary key, name text not null, folder text,
           extra_folders text not null default '[]', seed text not null,
           picture text, position integer, created_at integer not null
         ) strict;
         alter table channels add column project_id text references projects(id) on delete cascade;
         create index channels_by_project on channels (project_id);",
    )?;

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

    let mut state = V35State::default();

    let team_channels: Vec<(String, String, Option<String>, String, i64)> = {
        let mut stmt = tx.prepare(
            "select id, name, folder, extra_folders, created_at from channels where kind = 0 order by position is null, position, created_at, rowid",
        )?;
        let out = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?.collect::<rusqlite::Result<_>>()?;
        out
    };
    for (ch_id, ch_name, ch_folder, ch_extra, ch_created) in team_channels {
        let pid = migrate_v35_team_channel(tx, &oldest_by_folder, &mut state, (&ch_name, ch_folder.as_deref(), &ch_extra, ch_created))?;
        tx.execute("update channels set project_id = ?2 where id = ?1", params![ch_id, pid])?;
    }

    let dms: Vec<(String, Option<String>, i64)> = {
        let mut stmt = tx.prepare("select id, folder, created_at from channels where kind = 1 order by created_at, rowid")?;
        let out = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<rusqlite::Result<_>>()?;
        out
    };
    for (dm_id, dm_folder, dm_created) in dms {
        let pid = migrate_v35_dm(tx, &mut state, dm_folder.as_deref(), dm_created)?;
        tx.execute("update channels set project_id = ?2 where id = ?1", params![dm_id, pid])?;
    }
    Ok(())
}

#[derive(Default)]
struct V35State {
    project_by_folder: HashMap<String, String>,
    oldest_folderless: Option<(i64, String)>,
    next_pos: i64,
}

fn migrate_v35_team_channel(
    tx: &rusqlite::Transaction<'_>,
    oldest_by_folder: &HashMap<String, (String, String, i64)>,
    state: &mut V35State,
    ch: (&str, Option<&str>, &str, i64),
) -> rusqlite::Result<String> {
    let (ch_name, ch_folder, ch_extra, ch_created) = ch;
    match ch_folder {
        Some(folder) => {
            let key = folder_key(folder).to_owned();
            if let Some(existing) = state.project_by_folder.get(&key) {
                return Ok(existing.clone());
            }
            let (name, extra, created) = oldest_by_folder.get(&key).cloned().unwrap_or_else(|| (ch_name.to_owned(), ch_extra.to_owned(), ch_created));
            let pid = insert_migrated_project(
                tx,
                &NewProject { name: &name, folder: Some(folder), extra_folders: &extra, position: state.next_pos, created_at: created },
            )?;
            state.next_pos += 1;
            state.project_by_folder.insert(key, pid.clone());
            Ok(pid)
        }
        None => {
            let pid = insert_migrated_project(
                tx,
                &NewProject { name: ch_name, folder: None, extra_folders: ch_extra, position: state.next_pos, created_at: ch_created },
            )?;
            state.next_pos += 1;
            if state.oldest_folderless.as_ref().is_none_or(|(at, _)| ch_created < *at) {
                state.oldest_folderless = Some((ch_created, pid.clone()));
            }
            Ok(pid)
        }
    }
}

fn migrate_v35_dm(tx: &rusqlite::Transaction<'_>, state: &mut V35State, dm_folder: Option<&str>, dm_created: i64) -> rusqlite::Result<String> {
    match dm_folder {
        Some(folder) => {
            let key = folder_key(folder).to_owned();
            if let Some(existing) = state.project_by_folder.get(&key) {
                return Ok(existing.clone());
            }
            let name = path_basename(folder);
            let pid = insert_migrated_project(
                tx,
                &NewProject { name: &name, folder: Some(folder), extra_folders: "[]", position: state.next_pos, created_at: dm_created },
            )?;
            state.next_pos += 1;
            state.project_by_folder.insert(key, pid.clone());
            Ok(pid)
        }
        None => match &state.oldest_folderless {
            Some((_, existing)) => Ok(existing.clone()),
            None => {
                let pid = insert_migrated_project(
                    tx,
                    &NewProject { name: "General", folder: None, extra_folders: "[]", position: state.next_pos, created_at: dm_created },
                )?;
                state.next_pos += 1;
                state.oldest_folderless = Some((dm_created, pid.clone()));
                Ok(pid)
            }
        },
    }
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

// ---- Backups and recovery

/// `file` with `suffix` after its name: its `-wal` or `-shm` file.
fn companion(file: &Path, suffix: &str) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Deletes a backed-up old database file with its WAL and shared-memory files, so a fresh one can be made in its
/// place. One that cannot be deleted (on Windows, another process has it open) is a plain error rather than a fresh
/// schema run against the old file.
pub(super) fn remove_old_database(file: &Path) -> Result<()> {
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

/// Keeps the `MAX_SCHEMA_BACKUPS` newest `<prefix>….sqlite` files in `dir`, with their WAL and shared-memory files.
pub(super) fn prune_backups(dir: &Path, prefix: &str) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let name = name.to_str()?;
            (name.starts_with(prefix) && name.ends_with(".sqlite")).then(|| {
                let modified = entry.metadata().ok().and_then(|m| m.modified().ok()).unwrap_or(UNIX_EPOCH);
                (modified, entry.path())
            })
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
pub(super) fn back_up(db: &Connection, file: &Path, version: i64) -> bool {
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
pub(super) fn move_aside(file: &Path) -> Result<PathBuf> {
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
pub(super) fn last_set_aside(dir: &Path) -> Option<SystemTime> {
    let names = std::fs::read_dir(dir).ok()?.flatten().filter_map(|e| e.file_name().into_string().ok());
    let at = names.filter_map(|n| n.strip_prefix("corrupt-")?.strip_suffix(".sqlite")?.parse::<u64>().ok()).max()?;
    Some(UNIX_EPOCH + Duration::from_millis(at))
}

/// Why a database could not be made ready.
pub(super) enum Opening {
    /// It cannot be read as a database: it is moved aside and a fresh one made.
    Unreadable(rusqlite::Error),
    /// Anything else, said to the person as it is.
    Failed(String),
}

impl From<rusqlite::Error> for Opening {
    fn from(error: rusqlite::Error) -> Self {
        let unreadable = matches!(
            &error,
            rusqlite::Error::SqliteFailure(f, _) if matches!(f.code, rusqlite::ErrorCode::NotADatabase | rusqlite::ErrorCode::DatabaseCorrupt)
        );
        if unreadable {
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
