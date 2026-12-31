use super::schema::{prune_backups, remove_old_database, Migration, BASELINE, MAX_SCHEMA_BACKUPS, MIGRATIONS};
use super::*;
use crate::model::{ChannelKind, ImageAttachment, Landing, LandingStatus, Role, ANSWERS, LEAD, USER};
use crate::providers::Seen;

const SCHEMA_VERSION: i64 = BASELINE + MIGRATIONS.len() as i64;
const ONE_PX_PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgYGD4DwABBAEAwS2OUAAAAABJRU5ErkJggg==";

fn open_temp() -> (tempfile::TempDir, PathBuf, Store) {
    let data = tempfile::tempdir().unwrap();
    let db_path = data.path().join("umbratic.sqlite");
    let store = Store::open(&db_path).unwrap();
    (data, db_path, store)
}

fn test_project(store: &Store) -> String {
    store.add_project("Test", None, &[], "seed", None).unwrap().id
}

fn add_ch(store: &Store, project_id: &str, name: &str, folder: Option<&str>) -> String {
    store.add_channel(project_id, ChannelKind::Channel, name, folder, None, false).unwrap().id
}

fn seat() -> Seat {
    Seat { provider: ProviderId::Claude, model: "m".into(), effort: "default".into(), fast: false }
}

fn did(kind: StepKind, body: impl Into<String>) -> Did {
    Did { kind, body: body.into(), detail: None, call: None, within: None, act: None, seen: Vec::new() }
}

fn user_message<'a>(channel_id: &'a str, body: &'a str, images: Vec<MessageImage>) -> Draft<'a> {
    Draft {
        channel_id,
        run_id: "r1",
        from: USER,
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

fn lead_message<'a>(channel_id: &'a str, kind: MessageKind, body: &'a str) -> Draft<'a> {
    Draft {
        channel_id,
        run_id: "r1",
        from: LEAD,
        to: vec![USER.to_owned()],
        kind,
        main: true,
        body,
        images: Vec::new(),
        verdict: None,
        author: None,
        thread: None,
    }
}

fn all_steps(store: &Store, ch: &str, run: &str, handle: &str) -> Vec<Step> {
    store.steps_page(ch, run, handle, None, None).unwrap()
}

fn explain(store: &Store, sql: &str) -> Vec<String> {
    store
        .with_reader(|db| {
            let mut stmt = db.prepare(&format!("explain query plan {sql}")).unwrap();
            Ok(stmt.query_map([], |r| r.get::<_, String>(3)).unwrap().map(std::result::Result::unwrap).collect())
        })
        .unwrap()
}

#[test]
fn steps_keep_copies_of_the_pictures_they_looked_at() {
    let (data, _, store) = open_temp();
    store.exec_test_sql("insert into channels (id, kind, name, folder, created_at) values ('c1', 0, 'general', '/tmp/repo', 1);");
    let png = decode_base64(ONE_PX_PNG_B64).unwrap();
    let file = data.path().join("shot.png");
    std::fs::write(&file, &png).unwrap();
    let looked = |seen: Vec<Seen>| Did { act: Some(StepAct::Read), seen, ..did(StepKind::Tool, "Reading shot.png") };
    let steps = store
        .add_steps_batch(
            "c1",
            "r1",
            "lead",
            0,
            vec![
                looked(vec![Seen::Bytes { data: png.clone(), media_type: "image/png".into() }, Seen::File(file.clone())]),
                looked(vec![Seen::File(data.path().join("gone.png")), Seen::Bytes { data: b"not a picture".to_vec(), media_type: "image/png".into() }]),
            ],
        )
        .unwrap();
    assert_eq!(steps[0].images.len(), 2);
    assert!(steps[1].images.is_empty());
    std::fs::remove_file(&file).unwrap();
    let kept = all_steps(&store, "c1", "r1", "lead");
    assert_eq!(kept[0].images, steps[0].images);
    assert!(kept[0].images.iter().all(|img| img.media_type == "image/png" && store.read_image(&img.path).unwrap().starts_with("data:image/png;base64,")));
    assert!(serde_json::to_value(&kept[1]).unwrap().get("images").is_none());

    let one = store.add_step("c1", "r1", "lead", 0, looked(vec![Seen::Bytes { data: png, media_type: "image/png".into() }])).unwrap();
    assert_eq!(one.images.len(), 1);
    let filler: Vec<Did> = (0..600).map(|i| Did { body: format!("step {i}"), ..looked(Vec::new()) }).collect();
    store.add_steps_batch("c1", "r2", "lead", 0, filler).unwrap();
    store.prune_steps("c1", None, 100).unwrap();
    assert!(all_steps(&store, "c1", "r1", "lead").is_empty());
    assert!(kept[0].images.iter().chain(&one.images).all(|img| !Path::new(&img.path).exists()));
}

#[test]
fn an_earlier_database_is_backed_up_and_replaced() {
    let data = tempfile::tempdir().unwrap();
    let db_path = data.path().join("umbratic.sqlite");
    Connection::open(&db_path)
        .unwrap()
        .execute_batch(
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
    std::fs::create_dir_all(data.path().join("worktrees/w1/team")).unwrap();
    std::fs::create_dir_all(data.path().join("logs")).unwrap();

    let store = Store::open(&db_path).unwrap();
    let version: i64 = store.with_reader(|db| Ok(db.query_row("pragma user_version", [], |r| r.get(0)).unwrap())).unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    assert!(store.channels().unwrap().is_empty());
    assert_eq!(store.setting("settings").unwrap(), None);
    let tables: Vec<String> = store
        .with_reader(|db| {
            let mut stmt = db.prepare("select name from sqlite_master where type = 'table'").unwrap();
            Ok(stmt.query_map([], |r| r.get(0)).unwrap().map(std::result::Result::unwrap).collect())
        })
        .unwrap();
    assert!(!tables.iter().any(|n| n == "folders" || n == "workstreams"), "{tables:?}");
    assert!(data.path().join("worktrees/w1/team").is_dir());
    assert_eq!(store.cleanup_orphans_before(SystemTime::now() + Duration::from_secs(60)), 1);
    assert!(!data.path().join("worktrees/w1").exists());
    assert!(data.path().join("logs").is_dir());
    let backups: Vec<_> = std::fs::read_dir(data.path().join("backups")).unwrap().flatten().collect();
    assert_eq!(backups.len(), 1);
    assert!(backups[0].file_name().to_str().unwrap().starts_with("umbratic-v13-"));
    let old = Connection::open(backups[0].path()).unwrap();
    assert_eq!(old.query_row("select name from workstreams", [], |r| r.get::<_, String>(0)).unwrap(), "Default");
    drop(old);

    let p = test_project(&store);
    let channel_id = add_ch(&store, &p, "general", Some("/tmp/repo"));
    drop(store);
    let store = Store::open(&db_path).unwrap();
    assert_eq!(store.channels().unwrap().iter().map(|c| c.id.clone()).collect::<Vec<_>>(), vec![channel_id]);
    let sqlite = |e: &std::fs::DirEntry| e.file_name().to_string_lossy().ends_with(".sqlite");
    assert_eq!(std::fs::read_dir(data.path().join("backups")).unwrap().flatten().filter(sqlite).count(), 1);
}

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
        return;
    }
    let error = refused.unwrap_err();
    assert!(error.starts_with(&format!("Umbratic could not replace its old database at {}: ", file.display())), "{error}");
    assert!(error.ends_with(". Quit any other Umbratic and try again."), "{error}");
    remove_old_database(&file).unwrap();
    assert!(!file.exists());
}

#[test]
fn refuses_database_from_newer_schema_version() {
    let (_data, db_path, store) = open_temp();
    store.exec_test_sql(&format!("pragma user_version = {};", SCHEMA_VERSION + 1));
    drop(store);
    let err = Store::open(&db_path).err().expect("newer schema version should fail");
    assert!(err.contains("newer version"), "unexpected error: {err}");
}

#[test]
fn a_fresh_database_has_the_baseline_and_no_backup() {
    let (data, _, store) = open_temp();
    assert!(store.recovered().is_none());
    let (version, loose): (i64, i64) = store
        .with_reader(|db| {
            let v = db.query_row("pragma user_version", [], |r| r.get(0)).unwrap();
            let l = db
                .query_row("select count(*) from pragma_table_list where schema = 'main' and name not like 'sqlite_%' and strict = 0", [], |r| r.get(0))
                .unwrap();
            Ok((v, l))
        })
        .unwrap();
    assert_eq!((version, loose), (SCHEMA_VERSION, 0));
    assert!(!data.path().join("backups").exists());
}

#[test]
fn a_database_from_before_the_baseline_is_backed_up_and_replaced() {
    let data = tempfile::tempdir().unwrap();
    let db_path = data.path().join("umbratic.sqlite");
    Connection::open(&db_path)
        .unwrap()
        .execute_batch("pragma journal_mode = wal; create table channels (id text primary key, name text not null); insert into channels values ('c1', 'general'); pragma user_version = 27;")
        .unwrap();
    let store = Store::open(&db_path).unwrap();
    assert!(store.channels().unwrap().is_empty());
    assert!(store.recovered().is_none());
    let backups: Vec<_> = std::fs::read_dir(data.path().join("backups")).unwrap().flatten().collect();
    assert_eq!(backups.len(), 1);
    assert!(backups[0].file_name().to_str().unwrap().starts_with("umbratic-v27-"));
    let old = Connection::open(backups[0].path()).unwrap();
    assert_eq!(old.query_row("select name from channels", [], |r| r.get::<_, String>(0)).unwrap(), "general");
}

#[test]
fn an_upgrade_backs_up_first_and_keeps_the_data() {
    let data = tempfile::tempdir().unwrap();
    let db_path = data.path().join("umbratic.sqlite");
    {
        let store = Store::open_with(&db_path, &[]).unwrap();
        store.exec_test_sql(
            "delete from settings where key = 'first_channel';
             insert into channels (id, kind, name, folder, created_at) values ('c1', 0, 'general', null, 100), ('c2', 0, 'work', '/tmp/repo', 200);",
        );
    }
    let failing: [Migration; 2] = [|tx| tx.execute_batch("alter table channels add column color text"), |tx| tx.execute_batch("select * from nowhere")];
    let error = Store::open_with(&db_path, &failing).err().expect("failing migration is an error");
    assert!(error.starts_with("Umbratic could not read or write its data"), "{error}");
    let cols = |s: &Store| {
        s.with_reader(|db| Ok(db.query_row("select count(*) from pragma_table_info('channels') where name = 'color'", [], |r| r.get::<_, i64>(0)).unwrap()))
            .unwrap()
    };
    assert_eq!(cols(&Store::open_with(&db_path, &[]).unwrap()), 0);

    let mut migrations: Vec<Migration> = MIGRATIONS.to_vec();
    migrations.push(|tx| tx.execute_batch("alter table channels add column color text; update channels set color = 'blue';"));
    let store = Store::open_with(&db_path, &migrations).unwrap();
    let version: i64 = store.with_reader(|db| Ok(db.query_row("pragma user_version", [], |r| r.get(0)).unwrap())).unwrap();
    assert_eq!(version, SCHEMA_VERSION + 1);
    assert_eq!(store.channels().unwrap().len(), 2);
    assert_eq!(store.channel("c2").unwrap().folder.as_deref(), Some("/tmp/repo"));
    let color: String = store.with_reader(|db| Ok(db.query_row("select color from channels where id = 'c2'", [], |r| r.get(0)).unwrap())).unwrap();
    assert_eq!(color, "blue");
    assert!(store.add_first_channel("General", "New chat").unwrap().is_none());
    drop(store);

    let backups = || -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = std::fs::read_dir(data.path().join("backups")).unwrap().flatten().map(|e| e.path()).collect();
        found.sort();
        found
    };
    let taken = backups();
    assert_eq!(taken.len(), 2, "{taken:?}");
    for backup in &taken {
        assert_baseline_backup(backup);
    }
    drop(Store::open_with(&db_path, &migrations).unwrap());
    assert_eq!(backups().len(), 2);

    let fresh = tempfile::tempdir().unwrap();
    let store = Store::open_with(&fresh.path().join("umbratic.sqlite"), &migrations).unwrap();
    assert_eq!(cols(&store), 1);
    assert!(!fresh.path().join("backups").exists());
}

fn assert_baseline_backup(backup: &Path) {
    assert!(backup.file_name().unwrap().to_str().unwrap().starts_with(&format!("umbratic-v{BASELINE}-")));
    let old = Connection::open(backup).unwrap();
    assert_eq!(old.query_row("pragma user_version", [], |r| r.get::<_, i64>(0)).unwrap(), BASELINE);
    assert_eq!(old.query_row("select count(*) from channels", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(backup).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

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
    let left: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(left.iter().filter(|n| n.starts_with("corrupt-") && n.ends_with(".sqlite")).count(), MAX_SCHEMA_BACKUPS);
    assert_eq!(left.iter().filter(|n| n.ends_with("-wal")).count(), MAX_SCHEMA_BACKUPS);
    assert_eq!(left.iter().filter(|n| n.starts_with("umbratic-v")).count(), 5);
}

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

    let store = Store::open(&db_path).unwrap();
    assert!(store.recovered().is_none());
    std::thread::sleep(Duration::from_millis(20));
    std::fs::create_dir_all(data.path().join("scratch/left-since")).unwrap();
    assert_eq!(store.cleanup_orphans_before(later()), 1);
    assert_eq!(std::fs::read_to_string(&work).unwrap(), "hours of work");
    for sub in ["images", "worktrees", "scratch", "automations"] {
        assert!(data.path().join(sub).join("old-chat").is_dir(), "{sub}");
    }
    for entry in std::fs::read_dir(data.path().join("backups")).unwrap().flatten() {
        std::fs::remove_file(entry.path()).unwrap();
    }
    assert_eq!(store.cleanup_orphans_before(later()), 4);
}

#[test]
fn an_unreadable_database_is_moved_aside_and_a_fresh_one_made() {
    let data = tempfile::tempdir().unwrap();
    let db_path = data.path().join("umbratic.sqlite");
    let junk = vec![0x5au8; 8192];
    std::fs::write(&db_path, &junk).unwrap();
    let store = Store::open(&db_path).unwrap();
    let aside = store.recovered().expect("unreadable file moved aside").to_path_buf();
    assert!(aside.starts_with(data.path().join("backups")));
    assert!(aside.file_name().unwrap().to_str().unwrap().starts_with("corrupt-"));
    assert_eq!(std::fs::read(&aside).unwrap(), junk);
    assert!(store.channels().unwrap().is_empty());
    assert!(store.add_first_channel("General", "New chat").unwrap().is_some());
    drop(store);
    assert!(Store::open(&db_path).unwrap().recovered().is_none());

    let (_d2, db2, store2) = open_temp();
    let p = test_project(&store2);
    add_ch(&store2, &p, "work", None);
    store2.close_cleanly();
    drop(store2);
    let mut bytes = std::fs::read(&db2).unwrap();
    bytes[100..4096].fill(0xff);
    std::fs::write(&db2, &bytes).unwrap();
    let store2 = Store::open(&db2).unwrap();
    assert!(store2.recovered().is_some());
    assert!(store2.channels().unwrap().is_empty());

    let (d3, db3, store3) = open_temp();
    drop(store3);
    Connection::open(&db3).unwrap().execute_batch(&format!("pragma user_version = {};", SCHEMA_VERSION + 1)).unwrap();
    assert!(Store::open(&db3).is_err());
    assert!(!d3.path().join("backups").exists());
}

#[test]
fn a_chat_is_dated_from_when_it_begins() {
    let (_d, _, store) = open_temp();
    let p = test_project(&store);
    let dm = store.add_channel(&p, ChannelKind::Dm, "New chat", None, Some(&seat()), false).unwrap();
    store.lock().execute("update channels set created_at = 1 where id = ?1", [&dm.id]).unwrap();
    let before = now();
    store.begin_chat(&dm.id, Some("Fix the parser")).unwrap();
    let kept = store.channel(&dm.id).unwrap();
    assert!(kept.created_at >= before);
    assert_eq!(kept.name, "Fix the parser");
    let stored: (i64, String) =
        store.lock().query_row("select created_at, name from channels where id = ?1", [&dm.id], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(stored, (kept.created_at, "Fix the parser".to_owned()));
    store.begin_chat(&dm.id, None).unwrap();
    assert_eq!(store.channel(&dm.id).unwrap().name, "Fix the parser");
}

#[test]
fn channels_keep_their_folder_or_a_scratch_one() {
    let (_d, _, store) = open_temp();
    assert!(store.snapshot_data("settings", "current").unwrap().channels.is_empty());
    let p = test_project(&store);
    let project = store.add_channel(&p, ChannelKind::Channel, "project", Some("/tmp/repo"), None, false).unwrap();
    let dm = store.add_channel(&p, ChannelKind::Dm, "New chat", None, Some(&seat()), true).unwrap();
    assert!(!store.scratch(&project.id).exists());
    assert!(store.scratch(&dm.id).is_dir());
    assert_eq!(store.snapshot_data("settings", "current").unwrap().channels.len(), 2);
    let kept = store.channel(&dm.id).unwrap();
    assert_eq!((kept.kind, kept.folder, kept.model, kept.worktree), (ChannelKind::Dm, None, Some(seat()), true));

    store.rename_channel(&dm.id, "Fix the parser").unwrap();
    store.set_channel_worktree(&dm.id, false).unwrap();
    let faster = Seat { effort: "high".into(), fast: true, ..seat() };
    store.set_channel_model(&dm.id, &faster).unwrap();
    let cached = store.snapshot_data("settings", "current").unwrap();
    let cached = cached.channels.iter().find(|c| c.id == dm.id).unwrap();
    assert_eq!((cached.name.as_str(), cached.worktree, cached.model.as_ref()), ("Fix the parser", false, Some(&faster)));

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
fn keeps_git_landing_seats_and_sessions_of_a_channel() {
    let (_d, _, store) = open_temp();
    let p = test_project(&store);
    let id = add_ch(&store, &p, "general", Some("/tmp/repo"));
    let _warm = store.snapshot_data("settings", "current").unwrap();

    store.set_channel_git(&id, "umbratic/general", "release/1.2", "deadbeef").unwrap();
    let kept = store.channel(&id).unwrap();
    assert_eq!(
        (kept.branch.as_deref(), kept.base_branch.as_deref(), kept.base_commit.as_deref()),
        (Some("umbratic/general"), Some("release/1.2"), Some("deadbeef"))
    );
    assert_eq!(store.snapshot_data("settings", "current").unwrap().channels[0].branch.as_deref(), Some("umbratic/general"));

    let landing = Landing {
        status: LandingStatus::Ready,
        run_id: "run-1".into(),
        branch: "umbratic/general".into(),
        base_branch: "main".into(),
        remote_label: Some("GitHub".into()),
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
    assert_eq!(store.seat_state(&id, "worker-1").unwrap(), Some((SeatState::Dirty, Some("abc123".into()))));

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
    store.remove_channel(&id).unwrap();
    assert_eq!(store.seat_state(&id, "worker-1").unwrap(), None);
}

#[test]
fn keeps_tasks_and_subagent_replies_of_a_channel() {
    let (_d, _, store) = open_temp();
    let p = test_project(&store);
    let id = add_ch(&store, &p, "general", Some("/tmp/repo"));
    let author = Author { name: "worker-1".into(), role: Role::Worker, provider: ProviderId::Codex, model: "gpt".into(), effort: None, speed: Some(142.5) };
    let first = store.add_task(&id, "worker-1", "Fix login", true, "Fix the login.", &author, 4, &[]).unwrap();
    let second = store.add_task(&id, "worker-2", "Read docs", false, "Read the docs.", &author, 4, &[]).unwrap();
    assert_eq!((first.task.id.as_str(), second.task.id.as_str()), ("1", "2"));
    for (from, kind, body, auth) in [
        (LEAD, MessageKind::Task, "Fix the login.", None),
        (LEAD, MessageKind::Message, "Also check tests.", None),
        (USER, MessageKind::Message, "Make sure it is fast.", None),
    ] {
        store
            .post(Draft {
                channel_id: &id,
                run_id: "task-1",
                from,
                to: vec!["worker-1".into()],
                kind,
                main: false,
                body,
                images: Vec::new(),
                verdict: None,
                author: auth,
                thread: Some("1"),
            })
            .unwrap();
    }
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
}

#[test]
fn the_board_has_open_and_recent_tasks_across_channels() {
    let (_d, _, store) = open_temp();
    let p = test_project(&store);
    let (one, two) = (add_ch(&store, &p, "one", Some("/tmp/one")), add_ch(&store, &p, "two", Some("/tmp/two")));
    let author = Author { name: "Codex".into(), role: Role::Worker, provider: ProviderId::Codex, model: "gpt".into(), effort: None, speed: None };
    for (ch, title) in [(&one, "Open"), (&one, "Done lately"), (&two, "Waiting"), (&two, "Done long ago"), (&two, "Old but open")] {
        store.add_task(ch, "worker-1", title, true, "Do it.", &author, 0, &["weekly-update".into()]).unwrap();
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
    let mut titles: Vec<&str> = board.iter().map(|k| k.task.title.as_str()).collect();
    titles.sort_unstable();
    assert_eq!(titles, ["Done lately", "Old but open", "Open", "Waiting"]);
    assert_eq!(board[0].skills, ["weekly-update"]);
    assert_eq!(store.board_tasks(0, 1).unwrap().len(), 2, "at most one of each");
}

#[test]
fn a_suggestion_lasts_until_someone_writes() {
    let (_d, file, store) = open_temp();
    let p = test_project(&store);
    let id = add_ch(&store, &p, "one", None);
    let offered = |s: &Store| (s.channel(&id).unwrap().suggestion, s.channels().unwrap()[0].suggestion.clone());
    let say = |s: &Store, from: &str, body: &str| {
        s.post(Draft {
            channel_id: &id,
            run_id: "r1",
            from,
            to: vec![USER.into()],
            kind: MessageKind::Message,
            main: true,
            body,
            images: Vec::new(),
            verdict: None,
            author: None,
            thread: None,
        })
        .unwrap()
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

#[test]
fn a_question_is_kept_and_a_skill_line_is_quiet() {
    let (_d, _, store) = open_temp();
    let p = test_project(&store);
    let id = add_ch(&store, &p, "general", Some("/tmp/repo"));
    store.post(lead_message(&id, MessageKind::Message, "Two ways.\n\nQUESTION: Ship it today?\n- Yes\n- No")).unwrap();
    let cached = (*store.snapshot_data("settings", "current").unwrap().channels[0]).clone();
    assert_eq!((cached.waiting, cached.question.as_deref(), cached.unread), (Some(Waiting::Question), Some("Ship it today?"), 1));
    store.post(lead_message(&id, MessageKind::Skill, "weekly-update")).unwrap();
    for ch in [store.channel(&id).unwrap(), (*store.snapshot_data("settings", "current").unwrap().channels[0]).clone()] {
        assert_eq!((ch.waiting, ch.question.as_deref(), ch.unread), (Some(Waiting::Question), Some("Ship it today?"), 1));
    }
    assert_eq!(store.messages(&id).unwrap()[1].kind, MessageKind::Skill);
    store.post(user_message(&id, "Yes", Vec::new())).unwrap();
    assert_eq!(store.channel(&id).unwrap().question, None);
}

#[test]
fn saves_reads_and_deletes_channel_images_in_data_folder() {
    let (data, _, store) = open_temp();
    let p = test_project(&store);
    let ws = add_ch(&store, &p, "Shot", Some("/tmp/repo"));
    let png_bytes = b"\x89PNG\r\n\x1a\nhello";
    let data_url = format!("data:image/png;base64,{}", encode_base64(png_bytes));
    let saved = store.save_images(&ws, &[ImageAttachment { uri: data_url.clone(), media_type: None }]).unwrap();
    assert_eq!(saved.len(), 1);
    assert!(Path::new(&saved[0].path).starts_with(data.path().join("images").join(&ws)));
    assert_eq!(std::fs::read(&saved[0].path).unwrap(), png_bytes);
    assert_eq!(store.read_image(&saved[0].path).unwrap(), data_url);
    assert_eq!(store.post(user_message(&ws, "", saved.clone())).unwrap().images, saved);
    assert_eq!(store.messages(&ws).unwrap()[0].images, saved);
    store.remove_channel(&ws).unwrap();
    assert!(!Path::new(&saved[0].path).exists());
    assert!(!data.path().join("images").join(&ws).exists());
}

#[test]
fn steps_page_fetches_tail_and_earlier_pages_in_order_via_index() {
    let (_d, _, store) = open_temp();
    let p = test_project(&store);
    let ws = add_ch(&store, &p, "general", Some("/tmp/repo"));
    let ids: Vec<i64> = (1..=12).map(|i| store.add_step(&ws, "r1", "worker-1", 1, did(StepKind::Tool, format!("step {i}"))).unwrap().id).collect();
    assert_eq!(all_steps(&store, &ws, "r1", "worker-1").iter().map(|s| s.id).collect::<Vec<_>>(), ids);
    let tail = store.steps_page(&ws, "r1", "worker-1", Some(5), None).unwrap();
    assert_eq!(tail.iter().map(|s| s.id).collect::<Vec<_>>(), ids[7..12]);
    let earlier = store.steps_page(&ws, "r1", "worker-1", Some(5), Some(tail[0].id)).unwrap();
    assert_eq!(earlier.iter().map(|s| s.id).collect::<Vec<_>>(), ids[2..7]);
    let oldest = store.steps_page(&ws, "r1", "worker-1", Some(5), Some(earlier[0].id)).unwrap();
    assert_eq!(oldest.iter().map(|s| s.id).collect::<Vec<_>>(), ids[0..2]);

    for (sql, idx, no_btree) in [
        ("select id, run_id, handle, after_seq, kind, body, detail, at, call_id, within_call, act, images from steps where channel_id = 'w' and run_id = 'r' and handle = 'h' and id < 99 order by id desc limit 40", "steps_by_agent", false),
        ("select coalesce(max(seq), 0) from messages where channel_id = 'w' and main = 1 and sender = 'lead' and seq < 99", "messages_main_sender", false),
        ("select channel_id, provider from sessions where handle = 'lead'", "sessions_lead", false),
        ("select id from tasks where status in (0, 1, 5, 6, 7) order by updated_at desc limit 200", "tasks_board_open", true),
        ("select id from tasks where status in (2, 3, 4) and updated_at >= 100 order by updated_at desc limit 200", "tasks_board_done", true),
        ("select id from steps where channel_id = 'w' order by id desc limit 1 offset 200", "steps_by_channel_id", false),
        ("select step_id, run_id, handle, after_seq, 1, body, detail, at, call_id, within_call, act, images from agent_last_steps where channel_id = 'w' order by step_id", "agent_last_steps", false),
        ("select id from messages where channel_id = 'w' and thread = 1 order by seq", "messages_by_thread", false),
        ("select id from automations where channel_id = 'w'", "automations_by_channel", false),
    ] {
        let plan = explain(&store, sql);
        assert!(plan.iter().any(|l| l.contains(idx)), "{idx}: {plan:?}");
        if no_btree {
            assert!(!plan.iter().any(|l| l.contains("TEMP B-TREE")), "{plan:?}");
        }
    }
}

#[test]
fn schema_contains_only_allowed_tables_and_no_credentials_or_ephemeral_state() {
    let (_d, _, store) = open_temp();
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
    let forbidden = ["token", "secret", "password", "credential", "api_key", "apikey", "limit", "plugin", "connector", "skill"];
    store
        .with_reader(|db| {
            let mut stmt = db.prepare("select name from sqlite_master where type = 'table' order by name").unwrap();
            let tables: Vec<String> = stmt.query_map([], |r| r.get(0)).unwrap().map(std::result::Result::unwrap).collect();
            for table in &tables {
                assert!(allowed.contains(&table.as_str()), "Unexpected SQLite table `{table}`");
                if table.starts_with("sqlite_") {
                    continue;
                }
                let mut pragma = db.prepare(&format!("pragma table_info({table})")).unwrap();
                let cols: Vec<String> = pragma.query_map([], |r| r.get(1)).unwrap().map(std::result::Result::unwrap).collect();
                for col in cols {
                    if (table == "tasks" || table == "automations") && col == "skills" {
                        continue;
                    }
                    let lower = col.to_ascii_lowercase();
                    assert!(!forbidden.iter().any(|f| lower.contains(f)), "Unexpected column `{table}.{col}`");
                }
            }
            Ok(())
        })
        .unwrap();
}

#[test]
fn drafts_persist_across_reopen_and_clear_atomically_on_user_post() {
    let (_d, db_path, store) = open_temp();
    let p = test_project(&store);
    let ws = add_ch(&store, &p, "Draft", Some("/tmp/repo"));
    assert_eq!(store.snapshot_data("settings", "current").unwrap().channels[0].draft, None);
    store.set_draft(&ws, "Unsent prompt").unwrap();
    let snap1 = store.snapshot_data("settings", "current").unwrap();
    assert_eq!(snap1.channels[0].draft.as_deref(), Some("Unsent prompt"));
    store.set_draft(&ws, "Unsent prompt").unwrap();
    let snap2 = store.snapshot_data("settings", "current").unwrap();
    assert!(Arc::ptr_eq(&snap1, &snap2));
    drop(store);

    let store = Store::open(&db_path).unwrap();
    assert_eq!(store.snapshot_data("settings", "current").unwrap().channels[0].draft.as_deref(), Some("Unsent prompt"));
    store.post(user_message(&ws, "Unsent prompt", vec![])).unwrap();
    assert_eq!(store.snapshot_data("settings", "current").unwrap().channels[0].draft, None);
    store.set_draft(&ws, "   \n  ").unwrap();
    assert_eq!(store.channel(&ws).unwrap().draft, None);
}

#[test]
fn draft_images_are_kept_as_data_urls_and_go_with_the_persons_message() {
    let (data, db_path, store) = open_temp();
    let png_url = format!("data:image/png;base64,{}", encode_base64(b"\x89PNG\r\n\x1a\nhello"));
    let pasted = data.path().join("pasted shot.jpg");
    std::fs::write(&pasted, b"\xff\xd8\xffjpeg").unwrap();
    let file_url = format!("file://{}", pasted.display().to_string().replace(' ', "%20"));
    let p = test_project(&store);
    let ws = add_ch(&store, &p, "Draft", Some("/tmp/repo"));
    assert!(store.draft_images(&ws).unwrap().is_empty());
    assert!(!store.snapshot_data("settings", "current").unwrap().channels[0].draft_images);

    store.set_draft_images(&ws, &[ImageAttachment { uri: png_url.clone(), media_type: None }, ImageAttachment { uri: file_url, media_type: None }]).unwrap();
    std::fs::remove_file(&pasted).unwrap();
    assert!(store.snapshot_data("settings", "current").unwrap().channels[0].draft_images);
    drop(store);

    let store = Store::open(&db_path).unwrap();
    let kept = store.draft_images(&ws).unwrap();
    assert_eq!(kept.len(), 2);
    assert_eq!(kept[0], ImageAttachment { uri: png_url.clone(), media_type: Some("image/png".into()) });
    assert!(kept[1].uri.starts_with("data:image/jpeg;base64,"));
    store.post(user_message(&ws, "send", Vec::new())).unwrap();
    assert!(store.draft_images(&ws).unwrap().is_empty());
    assert!(!store.channel(&ws).unwrap().draft_images);

    assert_draft_image_limits(&store, &ws, &png_url);
    store.remove_channel(&ws).unwrap();
    assert!(store.draft_images(&ws).unwrap().is_empty());
}

fn assert_draft_image_limits(store: &Store, ws: &str, png_url: &str) {
    let one = ImageAttachment { uri: png_url.to_owned(), media_type: None };
    store.set_draft_images(ws, std::slice::from_ref(&one)).unwrap();
    assert!(store.channel(ws).unwrap().draft_images);
    store.set_draft_images(ws, &[]).unwrap();
    assert!(store.draft_images(ws).unwrap().is_empty());

    store.set_draft_images(ws, std::slice::from_ref(&one)).unwrap();
    assert_eq!(store.set_draft_images(ws, &vec![one.clone(); MAX_DRAFT_IMAGES + 1]).unwrap_err(), "A draft can keep at most 16 images.");
    let big = ImageAttachment { uri: format!("data:image/png;base64,{}", encode_base64(&vec![7u8; 13 << 20])), media_type: None };
    assert_eq!(
        store.set_draft_images(ws, &[big.clone(), big.clone(), big.clone(), big]).unwrap_err(),
        "The images in this draft are too large to keep. Remove one and try again."
    );
    assert!(store.set_draft_images(ws, &[ImageAttachment { uri: "data:image/png;base64,".into(), media_type: None }]).is_err());
    let html = ImageAttachment { uri: format!("data:text/html;base64,{}", encode_base64(b"<b>hi</b>")), media_type: None };
    assert_eq!(store.set_draft_images(ws, &[html]).unwrap_err(), "Only images can be kept with a draft.");
    assert_eq!(store.draft_images(ws).unwrap(), [ImageAttachment { uri: png_url.to_owned(), media_type: Some("image/png".into()) }]);
}

#[test]
fn only_a_fresh_database_gets_a_first_channel_once() {
    let (data, db_path, store) = open_temp();
    assert!(store.channels().unwrap().is_empty());
    drop(store);
    let store = Store::open(&db_path).unwrap();
    assert!(store.snapshot_data("settings", "current").unwrap().channels.is_empty());
    let (first_project, first) = store.add_first_channel("General", "New chat").unwrap().expect("first channel");
    assert_eq!((first_project.name.as_str(), first_project.folder.as_deref()), ("General", None));
    assert_eq!(
        (first.name.as_str(), first.kind, first.folder.as_deref(), first.project_id.as_str()),
        ("New chat", ChannelKind::Channel, None, first_project.id.as_str())
    );
    assert!(store.scratch(&first.id).is_dir());
    assert_eq!(store.snapshot_data("settings", "current").unwrap().channels.iter().map(|c| c.id.clone()).collect::<Vec<_>>(), vec![first.id.clone()]);
    assert!(store.add_first_channel("General", "New chat").unwrap().is_none());
    store.remove_channel(&first.id).unwrap();
    drop(store);

    let store = Store::open(&db_path).unwrap();
    assert!(store.add_first_channel("General", "New chat").unwrap().is_none());
    assert!(store.channels().unwrap().is_empty());
    assert_eq!(std::fs::read_dir(data.path().join("scratch")).unwrap().count(), 0);

    for (version, schema) in [(27, "create table channels (id text primary key);"), (13, "create table folders (id text primary key);")] {
        let older = tempfile::tempdir().unwrap();
        let older_path = older.path().join("umbratic.sqlite");
        Connection::open(&older_path).unwrap().execute_batch(&format!("{schema} pragma user_version = {version};")).unwrap();
        let store = Store::open(&older_path).unwrap();
        assert!(store.add_first_channel("General", "New chat").unwrap().is_some(), "schema v{version}");
        assert_eq!(store.channels().unwrap().len(), 1, "schema v{version}");
    }
}

#[test]
fn an_upgrade_marks_the_chats_automations_made() {
    let data = tempfile::tempdir().unwrap();
    let db_path = data.path().join("umbratic.sqlite");
    Store::open_with(&db_path, &MIGRATIONS[..3]).unwrap().exec_test_sql(
        "insert into channels (id, kind, name, created_at) values ('c', 0, 'general', 1), ('made', 1, 'Nightly', 2), ('empty', 1, 'Weekly', 3), ('mine', 1, 'Claude', 4);
         insert into messages (id, channel_id, run_id, seq, sender, recipients, kind, main, body, at) values
           ('m1', 'made', 'r', 1, 'automation', '[]', 7, 1, '{}', 1), ('m2', 'mine', 'r', 1, 'user', '[]', 0, 1, 'Hi', 1), ('m3', 'mine', 'r', 2, 'automation', '[]', 7, 1, '{}', 2);
         insert into automations (id, channel_id, title, prompt, schedule, skills, last_channel_id, next_run, paused, created_at) values
           ('a1', 'c', 'Weekly', 'p', '{}', '[]', 'empty', 0, 1, 1), ('a2', 'c', 'Old', 'p', '{}', '[]', 'mine', 0, 1, 1);",
    );
    let store = Store::open(&db_path).unwrap();
    for (id, made) in [("c", false), ("made", true), ("empty", true), ("mine", false)] {
        assert_eq!(store.channel(id).unwrap().automation, made, "{id}");
    }
}

#[test]
fn steps_say_what_they_did() {
    let (_d, db_path, store) = open_temp();
    store.exec_test_sql(
        "insert into channels (id, kind, name, created_at) values ('c1', 1, 'Claude', 1);
         insert into steps (channel_id, run_id, handle, after_seq, kind, body, detail, at) values ('c1', 'r1', 'lead', 1, 1, 'Reading a.rs', null, 5);",
    );
    assert_eq!(all_steps(&store, "c1", "r1", "lead")[0].act, None);
    let act_did = |act| Did { act, ..did(StepKind::Tool, "Added task Ship it") };
    store.add_steps_batch("c1", "r1", "lead", 2, vec![act_did(Some(StepAct::TaskAdded)), act_did(Some(StepAct::TaskStarted))]).unwrap();
    store.add_step("c1", "r1", "lead", 2, act_did(Some(StepAct::Run))).unwrap();
    drop(store);
    let store = Store::open(&db_path).unwrap();
    let acts: Vec<Option<StepAct>> = all_steps(&store, "c1", "r1", "lead").into_iter().map(|s| s.act).collect();
    assert_eq!(acts, [None, Some(StepAct::TaskAdded), Some(StepAct::TaskStarted), Some(StepAct::Run)]);
}

#[test]
fn chats_can_be_archived() {
    let (data, db_path, store) = open_temp();
    let p = test_project(&store);
    store.exec_test_sql(&format!(
        "insert into channels (id, project_id, kind, name, created_at) values ('d1', '{p}', 1, 'Fix', 1), ('d2', '{p}', 1, 'Docs', 2), ('c1', '{p}', 0, 'general', 3);
         insert into messages (id, channel_id, run_id, seq, sender, recipients, kind, main, body, at) values ('m1', 'd1', 'r1', 1, 'user', 'lead', 0, 1, 'Fix it', 2);"
    ));
    assert!(!data.path().join("backups").exists());
    assert!(store.snapshot_data("settings", "current").unwrap().channels.iter().all(|c| !c.archived));

    let ids = ["d1".into(), "c1".into(), "gone".into()];
    assert_eq!(store.set_archived(&ids, true).unwrap(), ["d1", "c1"]);
    assert!(store.set_archived(&ids, true).unwrap().is_empty());
    let archived: Vec<String> = store.snapshot_data("settings", "current").unwrap().channels.iter().filter(|c| c.archived).map(|c| c.id.clone()).collect();
    assert_eq!(archived, ["d1", "c1"]);
    assert_eq!(store.messages("d1").unwrap().len(), 1);
    drop(store);

    let store = Store::open(&db_path).unwrap();
    assert!(store.channel("d1").unwrap().archived && store.channel("c1").unwrap().archived);
    assert_eq!(store.set_archived(&["d1".into(), "c1".into()], false).unwrap(), ["d1", "c1"]);
    assert!(!store.channel("d1").unwrap().archived && !store.channel("c1").unwrap().archived);
    assert!(!store.snapshot_data("settings", "current").unwrap().channels.iter().any(|c| c.archived));
}

#[test]
fn channels_keep_extra_folders_and_their_own_team() {
    let (_d, db_path, store) = open_temp();
    let p = test_project(&store);
    let c1 = add_ch(&store, &p, "one", Some("/tmp/one"));
    let c2 = add_ch(&store, &p, "two", Some("/tmp/two"));
    let extra = ["/tmp/docs".into(), "/tmp/api".into()];
    store.set_extra_folders(&c1, &extra).unwrap();
    assert_eq!(store.channel(&c1).unwrap().extra_folders, extra);
    assert_eq!(store.snapshot_data("settings", "current").unwrap().channels[0].extra_folders, extra);

    let custom = TeamSetup {
        lead: Some(Seat { provider: ProviderId::Claude, model: "opus".into(), effort: "high".into(), fast: false }),
        workers: vec![None, Some(Seat { provider: ProviderId::Codex, model: "gpt".into(), effort: "medium".into(), fast: false })],
        reviewer: None,
        review: false,
        access: crate::model::Access::Auto,
    };
    store.set_channel_team(&c1, &custom).unwrap();
    assert_eq!(store.channel(&c1).unwrap().team.as_ref(), Some(&custom));
    assert_eq!(store.channel(&c2).unwrap().team, None);
    drop(store);

    let store = Store::open(&db_path).unwrap();
    let kept = store.channel(&c1).unwrap();
    assert_eq!((kept.extra_folders.as_slice(), kept.team.as_ref()), (extra.as_slice(), Some(&custom)));
    assert_eq!(store.channel(&c2).unwrap().team, None);
}

#[test]
fn only_a_folder_inside_its_own_is_removed() {
    let scratch = tempfile::tempdir().unwrap();
    let (own, theirs) = (scratch.path().join("data/images"), scratch.path().join("project"));
    for dir in [own.join("w1"), own.join("w2"), theirs.join("src")] {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("kept"), "kept").unwrap();
    }
    for id in ["", ".", "..", "../..", "w1/../..", theirs.to_str().unwrap()] {
        remove_own_folder(&own, &own.join(id));
    }
    remove_own_folder(&own, &own);
    remove_own_folder(&own, &theirs);
    for dir in [own.join("w1"), own.join("w2"), theirs.join("src")] {
        assert!(dir.join("kept").is_file());
    }
    remove_own_folder(&own, &own.join("w1"));
    assert!(!own.join("w1").exists() && own.join("w2/kept").is_file());

    let store = Store::open(&scratch.path().join("data/umbratic.sqlite")).unwrap();
    for bad in ["", "..", theirs.to_str().unwrap()] {
        store.remove_channel(bad).unwrap();
    }
    assert!(own.join("w2/kept").is_file() && theirs.join("src/kept").is_file());
}

#[test]
fn batches_steps_prunes_old_runs_and_cleans_orphans() {
    let (data, _, store) = open_temp();
    let p = test_project(&store);
    let ws = add_ch(&store, &p, "general", Some("/tmp/repo"));
    let dm = store.add_channel(&p, ChannelKind::Dm, "New chat", None, Some(&seat()), false).unwrap().id;
    let old_batch: Vec<Did> = (0..600).map(|i| did(StepKind::Tool, format!("old {i}"))).collect();
    assert_eq!(store.add_steps_batch(&ws, "old-run", LEAD, 1, old_batch).unwrap().len(), 600);
    let new_batch: Vec<Did> = (0..100).map(|i| did(StepKind::Tool, format!("new {i}"))).collect();
    store.add_steps_batch(&ws, "active-run", LEAD, 2, new_batch).unwrap();

    assert_eq!(store.prune_steps(&ws, Some("active-run"), 100).unwrap(), 600);
    assert_eq!(all_steps(&store, &ws, "old-run", LEAD).len(), 0);
    assert_eq!(all_steps(&store, &ws, "active-run", LEAD).len(), 100);

    for rel in [format!("images/{ws}"), "images/dead-ws".into(), "worktrees/dead-ws-2".into(), "scratch/dead-ws-3".into()] {
        std::fs::create_dir_all(data.path().join(rel)).unwrap();
    }
    assert_eq!(store.cleanup_orphans(), 0);
    assert_eq!(store.cleanup_orphans_before(SystemTime::now() + Duration::from_secs(60)), 3);
    assert!(data.path().join("images").join(&ws).is_dir() && store.scratch(&dm).is_dir());
    assert!(!data.path().join("images/dead-ws").exists());
    store.close_cleanly();
}

#[test]
fn remove_channel_reclaims_disk_space() {
    let (_d, db_path, store) = open_temp();
    let p = test_project(&store);
    let (w1, w2) = (add_ch(&store, &p, "W1", Some("/tmp/f1")), add_ch(&store, &p, "W2", Some("/tmp/f2")));
    let big = "x".repeat(4000);
    for ws in [&w1, &w2] {
        store.add_steps_batch(ws, "r1", LEAD, 1, (0..300).map(|_| did(StepKind::Output, big.clone())).collect()).unwrap();
    }
    store.close_cleanly();
    let before = std::fs::metadata(&db_path).unwrap().len();
    store.remove_channel(&w1).unwrap();
    let after = std::fs::metadata(&db_path).unwrap().len();
    assert!(after < before * 7 / 10, "before={before} after={after}");
}

#[test]
fn paginated_open_and_messages_before() {
    let (_d, _, store) = open_temp();
    let p = test_project(&store);
    let ch = add_ch(&store, &p, "long", Some("/tmp/long"));
    for i in 1..=25 {
        let body = format!("msg-{i}");
        let draft = if i % 2 == 1 { user_message(&ch, &body, Vec::new()) } else { lead_message(&ch, MessageKind::Message, &body) };
        store.post(draft).unwrap();
    }
    let opened = store.open_channel_since(&ch, "current", false, true, None, Some(10)).unwrap();
    assert!(opened.has_more);
    let seqs: Vec<i64> = opened.messages.iter().map(|m| m.seq).collect();
    assert_eq!(seqs, (16..=25).collect::<Vec<_>>());
    let (page2, more2) = store.messages_before(&ch, seqs[0], 10).unwrap();
    assert!(more2);
    assert_eq!(page2.iter().map(|m| m.seq).collect::<Vec<_>>(), (6..=15).collect::<Vec<_>>());
    let (page3, more3) = store.messages_before(&ch, page2[0].seq, 10).unwrap();
    assert!(!more3);
    assert_eq!(page3.iter().map(|m| m.seq).collect::<Vec<_>>(), (1..=5).collect::<Vec<_>>());
    let all = store.open_channel_since(&ch, "current", false, false, None, None).unwrap();
    assert!(!all.has_more && all.messages.len() == 25);
}

#[test]
fn add_steps_multi_and_deferred_open_stay_consistent() {
    let (_d, _, store) = open_temp();
    let p = test_project(&store);
    let (c1, c2) = (add_ch(&store, &p, "one", Some("/tmp/one")), add_ch(&store, &p, "two", Some("/tmp/two")));
    let steps = store.add_steps_multi(vec![
        QueuedStep { channel_id: c1.clone(), run_id: "r1".into(), handle: LEAD.into(), after: 1, at: 10, did: did(StepKind::Tool, "s1") },
        QueuedStep { channel_id: c2.clone(), run_id: "r2".into(), handle: "worker-1".into(), after: 2, at: 11, did: did(StepKind::Tool, "s2") },
        QueuedStep { channel_id: "deleted-channel".into(), run_id: "r3".into(), handle: LEAD.into(), after: 1, at: 12, did: did(StepKind::Tool, "gone") },
    ]);
    assert_eq!(steps.len(), 2);
    assert_eq!(all_steps(&store, &c1, "r1", LEAD).len(), 1);
    assert_eq!(all_steps(&store, &c2, "r2", "worker-1").len(), 1);

    store.post(lead_message(&c1, MessageKind::Message, "first")).unwrap();
    assert_eq!(store.channel(&c1).unwrap().unread, 1);
    let (opened, write) = store.read_channel_since(&c1, "current", false, true, None, Some(50)).unwrap();
    assert_eq!(opened.messages.len(), 1);
    let write = write.expect("deferred write");
    assert!(write.has_unread);
    store.post(lead_message(&c1, MessageKind::Message, "second")).unwrap();
    store.finish_open_channel("current", write).unwrap();
    assert_eq!(store.channel(&c1).unwrap().unread, 1);
    assert_eq!(store.snapshot_data("settings", "current").unwrap().channels.iter().find(|c| c.id == c1).unwrap().unread, 1);
}

#[test]
fn sqlite_profiles_and_meminfo_parsing() {
    assert_eq!(sqlite_profile(true), LOW_MEM_PROFILE);
    assert_eq!(sqlite_profile(false), STD_MEM_PROFILE);
    let pi = "MemTotal:        3884032 kB\nMemFree:         1234567 kB\n";
    assert_eq!(parse_meminfo_kib(pi), Some(3_884_032));
    assert!(parse_meminfo_kib(pi).unwrap() <= LOW_MEMORY_THRESHOLD_KIB);
    let desktop = "MemTotal:       16384000 kB\nMemFree:         8000000 kB\n";
    assert!(parse_meminfo_kib(desktop).unwrap() > LOW_MEMORY_THRESHOLD_KIB);
    assert_eq!(parse_meminfo_kib("MemFree: 1000 kB\n"), None);
}

#[test]
fn paused_task_channels_track_paused_tasks_only() {
    let (_d, _, store) = open_temp();
    let p = test_project(&store);
    let (a, b, c) = (add_ch(&store, &p, "a", None), add_ch(&store, &p, "b", None), add_ch(&store, &p, "c", None));
    let author = Author { name: "worker-1".into(), role: Role::Worker, provider: ProviderId::Codex, model: "gpt".into(), effort: None, speed: None };

    let t_a = store.add_task(&a, "worker-1", "Ask", true, "Need choice", &author, 1, &[]).unwrap();
    store.set_task_status(&a, &t_a.task.id, TaskStatus::Waiting).unwrap();
    let t_b = store.add_task(&b, "worker-1", "Paused", true, "Wait", &author, 1, &[]).unwrap();
    let epoch = store.snapshot_epoch.load(Ordering::Acquire);
    store.set_task_status(&b, &t_b.task.id, TaskStatus::Paused).unwrap();
    assert!(store.snapshot_epoch.load(Ordering::Acquire) > epoch);
    let t_c = store.add_task(&c, "worker-1", "Done", false, "Read", &author, 1, &[]).unwrap();
    for st in [TaskStatus::Done, TaskStatus::Working, TaskStatus::Queued, TaskStatus::Reviewing] {
        store.set_task_status(&c, &t_c.task.id, st).unwrap();
    }
    let paused = store.paused_task_channels().unwrap();
    assert_eq!(paused.get(&a), None);
    assert_eq!(paused.get(&b), Some(&0));
    assert_eq!(paused.get(&c), None);
}

#[test]
fn migration_v35_and_v36_carry_channels_dms_and_notes_into_projects() {
    let data = tempfile::tempdir().unwrap();
    let db_path = data.path().join("umbratic.sqlite");
    Store::open_with(&db_path, &MIGRATIONS[..5]).unwrap().exec_test_sql(
        "delete from settings where key = 'first_channel';
         insert into channels (id, kind, name, folder, extra_folders, position, notes, created_at) values
           ('ch-shared-old', 0, 'Repo Old', '/work/repo', '[\"/work/docs\"]', 1, 'Use tabs.', 100),
           ('ch-shared-new', 0, 'Repo New', '/work/repo/', '[]', 2, 'Port 4100.', 200),
           ('ch-first',      0, 'First',    '/work/first', '[]', 0, 'Ships Fridays.', 300),
           ('ch-scratch-1',  0, 'Notes 1',  null, '[]', null, '', 150),
           ('ch-scratch-2',  0, 'Notes 2',  null, '[]', null, '', 250),
           ('dm-shared',     1, 'DM Repo',  '/work/repo//', '[]', null, '', 400),
           ('dm-posix',      1, 'DM Posix', '/home/ada/my-app/', '[]', null, '', 410),
           ('dm-win',        1, 'DM Win',   'C:\\Users\\ada\\win-app\\', '[]', null, '', 420),
           ('dm-scratch',    1, 'DM Loose', null, '[]', null, '', 430);
         insert into messages (id, channel_id, run_id, seq, sender, recipients, kind, main, body, at) values ('m1', 'ch-shared-old', 'r1', 1, 'user', '[\"lead\"]', 0, 1, 'hello', 100);
         insert into automations (id, channel_id, title, prompt, schedule, skills, next_run, created_at) values ('a1', 'ch-shared-old', 'Daily', 'Check', '{\"kind\":\"daily\",\"time\":\"09:00\"}', '[]', 999, 100);",
    );
    let store = Store::open(&db_path).unwrap();
    let projects = store.projects().unwrap();
    let names: Vec<&str> = projects.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["First", "Repo Old", "Notes 1", "Notes 2", "my-app", "win-app"]);
    let by_name = |name: &str| projects.iter().find(|p| p.name == name).unwrap();
    assert_eq!(by_name("Repo Old").extra_folders, vec!["/work/docs"]);
    assert_eq!(by_name("Repo Old").notes, "## Repo Old\n\nUse tabs.\n\n## Repo New\n\nPort 4100.");
    assert_eq!(by_name("First").notes, "Ships Fridays.");
    assert_eq!(store.channel("ch-shared-old").unwrap().project_id, by_name("Repo Old").id);
    assert_eq!(store.channel("ch-shared-new").unwrap().project_id, by_name("Repo Old").id);
    assert_eq!(store.channel("dm-shared").unwrap().project_id, by_name("Repo Old").id);
    assert_eq!(store.channel("dm-posix").unwrap().project_id, by_name("my-app").id);
    assert_eq!(store.channel("dm-win").unwrap().project_id, by_name("win-app").id);
    assert_eq!(store.channel("dm-scratch").unwrap().project_id, by_name("Notes 1").id);
    assert_eq!((store.messages("ch-shared-old").unwrap().len(), store.automations().unwrap().len()), (1, 1));
    assert!(store.channels().unwrap().iter().all(|c| c.auto_continue));

    // Folderless DM with no folderless channel gets a "General" project.
    let d2 = tempfile::tempdir().unwrap();
    let db2 = d2.path().join("umbratic.sqlite");
    Store::open_with(&db2, &MIGRATIONS[..5]).unwrap().exec_test_sql(
        "delete from settings where key = 'first_channel'; insert into channels (id, kind, name, folder, created_at) values ('dm-only', 1, 'Hello', null, 500);",
    );
    let store2 = Store::open(&db2).unwrap();
    let p2 = store2.projects().unwrap();
    assert_eq!((p2.len(), p2[0].name.as_str(), p2[0].folder.as_deref()), (1, "General", None));
    assert_eq!(store2.channel("dm-only").unwrap().project_id, p2[0].id);
}

#[test]
fn project_pictures_and_remove_project_fast_behave_safely() {
    let (data, _, store) = open_temp();
    let src_dir = tempfile::tempdir().unwrap();
    let (png, bad) = (src_dir.path().join("logo.png"), src_dir.path().join("not-image.png"));
    std::fs::write(&png, b"\x89PNG\r\n\x1a\nfake-png-body").unwrap();
    std::fs::write(&bad, b"plain text").unwrap();
    assert!(store.add_project("Bad", None, &[], "s1", Some(bad.to_str().unwrap())).is_err());

    let project = store.add_project("Good", None, &[], "s2", Some(png.to_str().unwrap())).unwrap();
    let kept = project.picture.clone().expect("picture kept");
    assert!(Path::new(&kept).starts_with(data.path().join("images").join(&project.id)));
    assert!(store.read_image(&kept).unwrap().starts_with("data:image/png;base64,"));
    assert_eq!(store.cleanup_orphans_before(SystemTime::now() + Duration::from_secs(60)), 0);

    let updated = store.update_project(&project.id, "Proj 2", None, &[], "s2", Some(&kept), Some("Keep it simple.")).unwrap();
    assert_eq!((updated.name.as_str(), updated.notes.as_str()), ("Proj 2", "Keep it simple."));
    let ch = add_ch(&store, &project.id, "chat", None);
    let (img_dir, auto_dir) = (data.path().join("images").join(&ch), store.automation_files(&ch));
    std::fs::create_dir_all(&img_dir).unwrap();
    std::fs::create_dir_all(&auto_dir).unwrap();
    assert!(store.remove_project_fast(&project.id).unwrap());
    assert!(!data.path().join("images").join(&project.id).exists() && !img_dir.exists() && !auto_dir.exists() && !store.scratch(&ch).exists());

    // Non-existent project deletion leaves unrelated images alone.
    let kept_dir = data.path().join("images/other-id");
    std::fs::create_dir_all(&kept_dir).unwrap();
    let kept_file = kept_dir.join("keep.png");
    std::fs::write(&kept_file, b"\x89PNG\r\n\x1a\nkeep").unwrap();
    assert!(!store.remove_project_fast("other-id").unwrap());
    assert!(kept_file.is_file());
}

#[test]
fn files_touched_uses_partial_index() {
    let (_d, _, store) = open_temp();
    let plan = explain(
        &store,
        "select detail from steps where channel_id = 'c' and act in (0, 1) and detail is not null and instr(detail, 'notes.md') > 0 order by id desc",
    );
    assert!(plan.iter().any(|l| l.contains("steps_files_touched")), "{plan:?}");
}

#[test]
fn task_thread_user_reply_preserves_main_chat_draft_and_clears_waiting() {
    let (_d, _, store) = open_temp();
    let p = test_project(&store);
    let ch = add_ch(&store, &p, "chat", None);
    let lead_msg = store.post(lead_message(&ch, MessageKind::Message, "QUESTION: Should we proceed?")).unwrap();
    store.set_suggestion(&ch, lead_msg.seq, "Yes, go ahead").unwrap();
    store.set_draft(&ch, "unsent main draft").unwrap();
    store.set_draft_images(&ch, &[ImageAttachment { uri: format!("data:image/png;base64,{ONE_PX_PNG_B64}"), media_type: Some("image/png".into()) }]).unwrap();
    let author = Author { name: "worker-1".into(), role: Role::Worker, provider: ProviderId::Codex, model: "gpt".into(), effort: None, speed: None };
    let task = store.add_task(&ch, "worker-1", "Task", false, "Check", &author, lead_msg.seq, &[]).unwrap();

    store
        .post(Draft {
            channel_id: &ch,
            run_id: "task-1",
            from: USER,
            to: vec!["worker-1".into()],
            kind: MessageKind::Message,
            main: false,
            body: "Edge cases.",
            images: Vec::new(),
            verdict: None,
            author: None,
            thread: Some(&task.task.id),
        })
        .unwrap();
    let after_thread = store.channel(&ch).unwrap();
    assert_eq!(
        (after_thread.draft.as_deref(), after_thread.draft_images, after_thread.waiting, after_thread.suggestion),
        (Some("unsent main draft"), true, None, None)
    );
    assert_eq!(store.draft_images(&ch).unwrap().len(), 1);

    store.post(user_message(&ch, "Yes, go ahead", Vec::new())).unwrap();
    let after_main = store.channel(&ch).unwrap();
    assert_eq!((after_main.draft, after_main.draft_images), (None, false));
    assert!(store.draft_images(&ch).unwrap().is_empty());
}

#[test]
fn finish_open_channel_recount_ignores_non_reply_messages() {
    let (_d, _, store) = open_temp();
    let p = test_project(&store);
    let ch = add_ch(&store, &p, "chat", None);
    store.post(lead_message(&ch, MessageKind::Message, "First reply")).unwrap();
    let (_, write) = store.read_channel_since(&ch, "current", false, true, None, Some(50)).unwrap();
    let write = write.expect("deferred write");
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
fn reader_pool_drain_does_not_deadlock_under_concurrent_reads() {
    let (_d, _, store) = open_temp();
    let store = Arc::new(store);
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

#[test]
fn migrations_v39_and_v40_mark_fresh_start_and_backfill_archived_at() {
    let d1 = tempfile::tempdir().unwrap();
    let p1 = d1.path().join("umbratic.sqlite");
    Store::open_with(&p1, &MIGRATIONS[..9]).unwrap().add_first_channel("General", "New chat").unwrap();
    assert!(Store::open(&p1).unwrap().snapshot_data("settings", "current").unwrap().fresh_start);
    let (_d_fresh, _, fresh) = open_temp();
    assert!(!fresh.snapshot_data("settings", "current").unwrap().fresh_start);

    let d2 = tempfile::tempdir().unwrap();
    let p2 = d2.path().join("umbratic.sqlite");
    {
        let pre = Store::open_with(&p2, &MIGRATIONS[..10]).unwrap();
        let proj = test_project(&pre);
        pre.exec_test_sql(&format!(
            "insert into channels (id, project_id, kind, name, archived, created_at) values ('old_arch', '{proj}', 1, 'Arch', 1, 100), ('active', '{proj}', 0, 'Open', 0, 200);"
        ));
    }
    let before = now();
    let upgraded = Store::open(&p2).unwrap();
    let after = now();
    let arch = upgraded.channel("old_arch").unwrap();
    assert!(arch.archived && arch.archived_at.is_some_and(|at| at >= before && at <= after));
    let active = upgraded.channel("active").unwrap();
    assert!(!active.archived && active.archived_at.is_none() && active.unarchived_at.is_none());
}

#[test]
fn pack_and_unpack_round_trip_and_step_id_collision() {
    let (_d, _, store) = open_temp();
    let p = test_project(&store);
    let (c1, c2) = (add_ch(&store, &p, "c1", Some("/tmp/c1")), add_ch(&store, &p, "c2", Some("/tmp/c2")));
    for i in 1..=5 {
        let body = format!("message-{i}");
        let draft = if i % 2 == 1 { user_message(&c1, &body, Vec::new()) } else { lead_message(&c1, MessageKind::Message, &body) };
        store.post(draft).unwrap();
    }
    let batch1: Vec<Did> = (0..5)
        .map(|i| Did {
            detail: Some(format!("/tmp/c1/file-{i}.rs")),
            call: Some(format!("call-{i}")),
            act: Some(StepAct::Read),
            ..did(StepKind::Tool, format!("step-{i}"))
        })
        .collect();
    let orig_steps = store.add_steps_batch(&c1, "r1", LEAD, 1, batch1).unwrap();
    let orig_msgs = store.messages(&c1).unwrap();
    assert_eq!(store.last_steps(&c1).unwrap()[0].id, orig_steps.last().unwrap().id);

    store.set_archived(std::slice::from_ref(&c1), true).unwrap();
    assert!(store.pack_channel(&c1).unwrap() && store.is_packed(&c1) && !store.pack_channel(&c1).unwrap());
    let (m_rows, s_rows): (i64, i64) = store
        .with_reader(|db| {
            Ok((
                db.query_row("select count(*) from messages where channel_id = ?1", [&c1], |r| r.get(0)).unwrap(),
                db.query_row("select count(*) from steps where channel_id = ?1", [&c1], |r| r.get(0)).unwrap(),
            ))
        })
        .unwrap();
    assert_eq!((m_rows, s_rows), (0, 0));

    let c2_steps = store.add_steps_batch(&c2, "r2", LEAD, 1, (0..8).map(|i| did(StepKind::Output, format!("other-{i}"))).collect()).unwrap();
    let c2_ids: HashSet<i64> = c2_steps.iter().map(|s| s.id).collect();
    assert!(orig_steps.iter().any(|s| c2_ids.contains(&s.id)));

    assert!(store.unpack_channel(&c1).unwrap() && !store.is_packed(&c1));
    assert_eq!(serde_json::to_value(store.messages(&c1).unwrap()).unwrap(), serde_json::to_value(&orig_msgs).unwrap());
    let restored = all_steps(&store, &c1, "r1", LEAD);
    assert_eq!(restored.len(), orig_steps.len());
    for (o, r) in orig_steps.iter().zip(&restored) {
        assert!(!c2_ids.contains(&r.id) && (r.body.as_str(), &r.detail, &r.call, r.act, r.after) == (o.body.as_str(), &o.detail, &o.call, o.act, o.after));
    }
    assert!(restored.windows(2).all(|w| w[0].id < w[1].id));
    assert_eq!(store.last_steps(&c1).unwrap()[0].id, restored.last().unwrap().id);
    assert_eq!(all_steps(&store, &c2, "r2", LEAD).len(), 8);
}

#[test]
fn pack_guards_reclaims_space_survives_restart_and_handles_corruption() {
    let (_d, db_path, store) = open_temp();
    let p = test_project(&store);
    let (w1, w2) = (add_ch(&store, &p, "W1", Some("/tmp/f1")), add_ch(&store, &p, "W2", Some("/tmp/f2")));
    let big = "the quick brown fox jumps over the lazy dog ".repeat(90);
    for ws in [&w1, &w2] {
        store.add_steps_batch(ws, "r1", LEAD, 1, (0..300).map(|i| did(StepKind::Output, format!("{i}: {big}"))).collect()).unwrap();
    }
    store.close_cleanly();
    let before = std::fs::metadata(&db_path).unwrap().len();
    store.set_archived(std::slice::from_ref(&w1), true).unwrap();
    // Open task or paused lead blocks packing.
    store.exec_test_sql(&format!(
        "insert or ignore into authors (id, name, role, provider, model, effort) values (1, 'worker', 1, 0, 'opus', '');
         insert into tasks (channel_id, id, handle, title, status, writes, request, author_id, created_at, updated_at) values ('{w1}', 1, 'worker-1', 'Open', 5, 0, 'req', 1, 1, 1);"
    ));
    assert!(!store.pack_channel(&w1).unwrap());
    store.exec_test_sql("update tasks set status = 2; update channels set paused_until = 5;");
    assert!(!store.pack_channel(&w1).unwrap());
    store.exec_test_sql("update channels set paused_until = null;");
    assert!(store.pack_channel(&w1).unwrap());
    store.reclaim_removed_channel();
    store.close_cleanly();
    let after = std::fs::metadata(&db_path).unwrap().len();
    assert!(after < before * 7 / 10, "before={before} after={after}");
    drop(store);

    let reopened = Store::open(&db_path).unwrap();
    assert!(reopened.is_packed(&w1) && reopened.channel(&w1).unwrap().archived && reopened.channel(&w1).unwrap().archived_at.is_some());
    assert_eq!(all_steps(&reopened, &w1, "r1", LEAD).len(), 300);
    assert!(!reopened.is_packed(&w1));

    // Corrupt blob errors and keeps blob intact.
    reopened.pack_channel(&w1).unwrap();
    reopened.lock().execute("update channel_archives set data = x'deadbeef' where channel_id = ?1", [&w1]).unwrap();
    assert!(reopened.unpack_channel(&w1).is_err() && reopened.messages(&w1).is_err() && reopened.set_archived(std::slice::from_ref(&w1), false).is_err());
    assert!(reopened.is_packed(&w1) && reopened.archive_blob_len(&w1).unwrap().is_some() && reopened.channel(&w1).unwrap().archived);
}

#[test]
fn kept_pictures_record_dimensions_and_serve_cached_thumbnails() {
    let (data, _, store) = open_temp();
    let p = test_project(&store);
    let ch = store.add_channel(&p, ChannelKind::Dm, "pics", None, None, false).unwrap().id;
    let (w, h) = (1600u32, 900u32);
    let mut pixels = vec![0u8; (w * h) as usize * 3];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) as usize) * 3;
            let v = ((x.wrapping_mul(31) ^ y.wrapping_mul(17) ^ (x.wrapping_add(y) >> 2)) & 0xff) as u8;
            pixels[i..i + 3].copy_from_slice(&[v, v.wrapping_add(50), v.wrapping_add(100)]);
        }
    }
    let mut raw_png = Vec::new();
    let mut enc = png::Encoder::new(&mut raw_png, w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Fast);
    enc.write_header().unwrap().write_image_data(&pixels).unwrap();
    let src_file = data.path().join("shot.png");
    std::fs::write(&src_file, &raw_png).unwrap();

    let kept = store.keep_shown(&ch, src_file, "shot.png").expect("keep shown");
    assert_eq!((kept.width, kept.height, kept.source.as_deref()), (Some(1600), Some(900), Some("shot.png")));
    let (full_bytes, full_media) = store.read_image_bytes(&kept.path, None).unwrap();
    assert_eq!((full_media, full_bytes.len()), ("image/png", raw_png.len()));
    let (thumb_bytes, thumb_media) = store.read_image_bytes(&kept.path, Some(512)).unwrap();
    assert_eq!((thumb_media, crate::images::dimensions(&thumb_bytes)), ("image/png", Some((512, 288))));
    assert!(thumb_bytes.len() < full_bytes.len() / 3);
    let (thumb_hit, _) = store.read_image_bytes(&kept.path, Some(480)).unwrap();
    assert!(Arc::ptr_eq(&thumb_bytes, &thumb_hit));
    let thumb_url = store.read_image_resized(&kept.path, Some(512)).unwrap();
    assert!(thumb_url.starts_with("data:image/png;base64,") && thumb_url.len() < store.read_image(&kept.path).unwrap().len() / 3);
}

#[test]
fn approvals_migrate_from_v41_and_cap_and_cascade() {
    let (_d, db_path, store) = open_temp();
    store.exec_test_sql("drop table approvals; pragma user_version = 41;");
    drop(store);
    let store = Store::open(&db_path).unwrap();
    assert!(store.approvals().unwrap().is_empty());

    let p1 = store.add_project("One", None, &[], "s1", None).unwrap().id;
    let p2 = store.add_project("Two", None, &[], "s2", None).unwrap().id;
    store.add_approval("app", "/System/Applications/Calculator.app", None, "Calculator", None, Some("data:image/png;base64,AA==")).unwrap();
    let dup = store.add_approval("app", "/System/Applications/Calculator.app", None, "Calculator", None, Some("data:image/png;base64,BB==")).unwrap();
    assert_eq!((dup.len(), dup[0].icon.as_deref()), (1, Some("data:image/png;base64,BB==")));

    store.add_approval("command", "git push", Some(&p1), "git push", None, None).unwrap();
    store.add_approval("command", "git push", Some(&p2), "git push", None, None).unwrap();
    assert_eq!(store.approvals().unwrap().len(), 3);
    assert!(store.remove_project_fast(&p1).unwrap());
    let rem = store.approvals().unwrap();
    assert_eq!(rem.len(), 2);
    assert!(rem.iter().all(|r| r.project_id.as_deref() != Some(p1.as_str())));

    for i in 0..(Store::MAX_APPROVALS + 5) {
        store.add_approval("command", &format!("cmd-{i}"), Some(&p2), &format!("cmd-{i}"), None, None).unwrap();
    }
    let capped = store.approvals().unwrap();
    assert_eq!((capped.len(), capped[0].key.as_str()), (Store::MAX_APPROVALS, format!("cmd-{}", Store::MAX_APPROVALS + 4).as_str()));
    store.reset_all("Default", "New chat", "current").unwrap();
    assert!(store.approvals().unwrap().is_empty());
}
