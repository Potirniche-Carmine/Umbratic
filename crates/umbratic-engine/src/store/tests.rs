use super::schema::*;
use super::*;
use crate::model::{ImageAttachment, Landing, LandingStatus, Role, ANSWERS, USER};
use crate::providers::Seen;

/// The schema this build writes: the baseline and every migration after it.
const SCHEMA_VERSION: i64 = BASELINE + MIGRATIONS.len() as i64;
use crate::model::{ChannelKind, LEAD};

impl Store {
    fn read_lock(&self) -> Connection {
        Self::open_reader(&self.file, self.profile).unwrap()
    }

    /// Everything one agent did in a run, oldest first.
    fn steps(&self, channel_id: &str, run_id: &str, handle: &str) -> Result<Vec<Step>> {
        self.steps_page(channel_id, run_id, handle, None, None)
    }
}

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
    let columns: i64 = store.read_lock().query_row("select count(*) from pragma_table_info('channels') where name = 'color'", [], |row| row.get(0)).unwrap();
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

    store.exec_test_sql("update channels set session_boundary_seq = 7");
    store.invalidate_snapshot_for_test();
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
    let p = test_project(&store);
    let one = store.add_channel(&p, ChannelKind::Channel, "one", Some("/tmp/one"), None, false).unwrap().id;
    let two = store.add_channel(&p, ChannelKind::Channel, "two", Some("/tmp/two"), None, false).unwrap().id;
    let author = Author { name: "Codex".into(), role: crate::model::Role::Worker, provider: ProviderId::Codex, model: "gpt".into(), effort: None, speed: None };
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
        assert!(store.snapshot_data("settings", "current").unwrap().channels[0].draft_images);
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
        .execute_batch(&format!("insert into channels (id, project_id, kind, name, folder, created_at) values ('c1', '{p}', 0, 'general', '/tmp/repo', 1);"))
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

    let old_batch: Vec<Did> =
        (0..600).map(|i| Did { kind: StepKind::Tool, body: format!("old {i}"), detail: None, call: None, within: None, act: None, seen: Vec::new() }).collect();
    let kept_old = store.add_steps_batch(&ws, "old-run", LEAD, 1, old_batch).unwrap();
    assert_eq!(kept_old.len(), 600);
    let new_batch: Vec<Did> =
        (0..100).map(|i| Did { kind: StepKind::Tool, body: format!("new {i}"), detail: None, call: None, within: None, act: None, seen: Vec::new() }).collect();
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
        let batch: Vec<Did> =
            (0..300).map(|_| Did { kind: StepKind::Output, body: big.clone(), detail: None, call: None, within: None, act: None, seen: Vec::new() }).collect();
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

    let paused = store.paused_task_channels().unwrap();
    assert!(!paused.contains_key(&a.id));
    assert_eq!(paused.get(&b.id), Some(&0));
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
fn reader_pool_drain_does_not_deadlock_under_concurrent_reads() {
    let data = tempfile::tempdir().unwrap();
    let store = Arc::new(Store::open(&data.path().join("umbratic.sqlite")).unwrap());
    let done = Arc::new(AtomicBool::new(false));
    let threads: Vec<_> = (0..4)
        .map(|_| {
            let (store, done) = (Arc::clone(&store), Arc::clone(&done));
            std::thread::spawn(move || {
                while !done.load(Ordering::Relaxed) {
                    let _: i64 = store.with_reader(|db| Ok(db.query_row("select 1", [], |r| r.get(0)).unwrap())).unwrap();
                    std::thread::yield_now();
                }
            })
        })
        .collect();
    for _ in 0..25 {
        let guard = store.readers.write().unwrap();
        std::thread::yield_now();
        drop(guard);
    }
    done.store(true, Ordering::Relaxed);
    for h in threads {
        h.join().unwrap();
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
