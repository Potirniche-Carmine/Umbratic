//! Reproducible before/after benchmarks modeling real user-experienced operations in Umbratic:
//! - Cold startup (`Store::open` + initial `snapshot_data`) on a populated database
//! - Sending a message & lead replying (`post` + sidebar `snapshot_data`)
//! - Switching channels (`open_channel`)
//! - Opening & scrolling agent activity logs (`steps_page`)
//! - Parallel 4-worker step storm with concurrent UI reads
//! - Handoff queries (`latest_main_seq_before`, `main_messages_between`)
//! - Disk footprint after deleting channels (SQLite + WAL + SHM bytes)
//! - App <-> Engine AES-256-GCM WebSocket link sealing/opening
//! - End-to-end Engine <-> CLI stdout stream parsing + step persistence (mock CLI subprocess)

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::json;
use umbratic_engine::link::Key;
use umbratic_engine::model::{
    Access, Author, ChannelKind, MessageKind, ProviderId, Role, StepKind, LEAD, USER,
};
use umbratic_engine::providers::{self, Did, Heard, Paths, Turn};
use umbratic_engine::store::{Draft, Store};

const SETTINGS_KEY: &str = "settings";
const CURRENT_KEY: &str = "current";

fn fmt_us(d: Duration) -> String {
    let us = d.as_secs_f64() * 1_000_000.0;
    if us >= 1_000_000.0 {
        format!("{:.2} s", us / 1_000_000.0)
    } else if us >= 1_000.0 {
        format!("{:.2} ms", us / 1_000.0)
    } else {
        format!("{:.1} us", us)
    }
}

fn percentile(sorted: &[Duration], p: f64) -> Duration {
    if sorted.is_empty() {
        return Duration::ZERO;
    }
    let idx = (((sorted.len() - 1) as f64) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn db_disk_bytes(db_path: &Path) -> u64 {
    let mut total = 0u64;
    for suffix in ["", "-wal", "-shm"] {
        let p = if suffix.is_empty() {
            db_path.to_path_buf()
        } else {
            let mut os = db_path.as_os_str().to_os_string();
            os.push(suffix);
            os.into()
        };
        if let Ok(meta) = fs::metadata(&p) {
            total += meta.len();
        }
    }
    total
}

/// Seeds a realistic power-user database:
/// - 50 channels in 10 folders (5 per folder)
/// - 20,000 messages (400 per channel: 25% main, 75% internal tasks/reports/reviews)
/// - 80,000 steps (1,600 per channel across 20 runs × 4 agents)
/// - 100 sessions across channels
///
/// Uses direct SQL inside a single transaction for fast deterministic fixture setup, then reopens via `Store::open`.
fn seed_realistic_db(db_path: &Path) -> Vec<String> {
    // Initialize schema via Store::open first so schema is always current.
    let store = Store::open(db_path).expect("open empty store");
    drop(store);

    let conn = Connection::open(db_path).expect("open raw conn");
    conn.execute_batch("pragma journal_mode = wal; pragma synchronous = normal; pragma foreign_keys = on;")
        .expect("pragmas");
    let tx = conn.unchecked_transaction().expect("begin tx");
    tx.execute_batch(
        "insert into authors (id, name, role, provider, model, effort) values
           (1, 'Claude', 0, 0, 'opus', ''),
           (2, 'Antigravity', 1, 2, 'gemini-4-hydrogen', ''),
           (3, 'Codex', 2, 1, 'gpt-6.2-astra', '');",
    )
    .unwrap();
    let lead_author: i64 = 1;
    let worker_author: i64 = 2;
    let reviewer_author: i64 = 3;

    let long_reply = "Implemented the requested changes across the storage layer and verified every check passes. ".repeat(16);
    let long_question = format!("{long_reply}\nQUESTION: Should we also enable incremental cleanup on startup?\n- Yes, keep it automatic (Recommended)\n- No, leave it manual");
    let tool_detail = "crates/umbratic-engine/src/store.rs -- lines 1..800 with index analysis and query plan verification ".repeat(6);
    let cmd_output = "running 42 tests\ntest store::tests::steps_page ... ok\ntest result: ok. 42 passed; 0 failed\n".repeat(12);

    tx.execute(
        "insert into projects (id, name, folder, extra_folders, seed, picture, created_at)
         values ('proj-000', 'Bench', '/workspace/project-0', '[]', '0000000000000000', null, 1750000000000)",
        [],
    )
    .unwrap();

    let mut ws_ids = Vec::with_capacity(50);

    {
        let mut ins_ws = tx
            .prepare(
                "insert into channels (id, project_id, kind, name, folder, read_seq, last_seq, last_task_id, step_count, created_at, draft)
                 values (?1, 'proj-000', 0, ?2, ?3, ?4, 400, 20, 1600, ?5, ?6)",
            )
            .unwrap();
        let mut ins_msg = tx
            .prepare(
                "insert into messages (id, channel_id, run_id, seq, sender, recipients, kind, main, body, verdict, author_id, at, images)
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, null)",
            )
            .unwrap();
        let mut ins_sess = tx
            .prepare("insert into sessions (channel_id, handle, provider, session, roster, model) values (?1, ?2, ?3, ?4, ?5, ?6)")
            .unwrap();
        let mut ins_step = tx
            .prepare(
                "insert into steps (channel_id, run_id, handle, after_seq, kind, body, detail, at)
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )
            .unwrap();
        let mut ins_last_step = tx
            .prepare(
                "insert or replace into agent_last_steps (channel_id, handle, step_id, run_id, after_seq, body, detail, at)
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )
            .unwrap();

        let mut ins_task = tx
            .prepare(
                "insert into tasks (channel_id, id, handle, title, status, writes, request, author_id, replies, root_seq, created_at, updated_at)
                 values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 2, ?9, ?10, ?11)",
            )
            .unwrap();
        let mut ins_auto = tx
            .prepare(
                "insert into automations (id, channel_id, title, prompt, schedule, skills, next_run, last_run, paused, created_at)
                 values (?1, ?2, ?3, 'Check status', '{\"kind\":\"daily\",\"time\":\"09:00\"}', '[]', ?4, null, 0, ?5)",
            )
            .unwrap();

        let base_ts: i64 = 1_750_000_000_000;
        let mut msg_counter = 0u64;

        for f in 0..10 {
            let folder = format!("/workspace/project-{f}");

            for w in 0..5 {
                let idx = f * 5 + w;
                let wid = format!("ws-{idx:03}");
                let read_seq = if idx % 3 == 0 { 360 } else { 400 };
                let draft = if idx % 5 == 0 { Some("WIP follow-up prompt") } else { None };
                ins_ws
                    .execute(rusqlite::params![wid, format!("Channel {idx}"), folder, read_seq, base_ts + idx as i64, draft])
                    .unwrap();
                ws_ids.push(wid.clone());

                // 20 tasks per channel (1,000 total: mix of working/waiting/paused/done/failed)
                for t in 1..=20 {
                    let status = match t % 10 {
                        0 => 0i64, // working
                        1 => 1,    // waiting
                        2 => 5,    // paused
                        3 => 3,    // failed
                        _ => 2,    // done
                    };
                    let created = base_ts + (t * 1_000) as i64;
                    let updated = base_ts + (idx * 100 + t * 5_000) as i64;
                    ins_task
                        .execute(rusqlite::params![
                            wid,
                            t as i64,
                            format!("worker-{}", (t % 3) + 1),
                            format!("Refactor subsystem {t}"),
                            status,
                            t % 2 == 0,
                            "Update storage queries and verify benchmarks pass.",
                            worker_author,
                            (t * 16) as i64,
                            created,
                            updated
                        ])
                        .unwrap();
                }
                // 2 automations per channel (100 total)
                for a in 0..2 {
                    ins_auto
                        .execute(rusqlite::params![
                            format!("auto-{idx:03}-{a}"),
                            wid,
                            format!("Daily check {idx}-{a}"),
                            base_ts + 86_400_000,
                            base_ts + idx as i64
                        ])
                        .unwrap();
                }

                // 400 messages per channel = 50 runs × 8 messages (2 main, 6 internal)
                for run in 0..50 {
                    let run_id = format!("run-{idx:03}-{run:03}");
                    let seq_base = (run * 8) as i64;
                    let ts = base_ts + (run * 10_000) as i64;

                    // 1. User message (main)
                    msg_counter += 1;
                    ins_msg
                        .execute(rusqlite::params![
                            format!("m-{msg_counter}"),
                            wid,
                            run_id,
                            seq_base + 1,
                            USER,
                            "lead",
                            0i64,
                            1,
                            format!("Please refactor module {run} and add tests."),
                            Option::<i64>::None,
                            Option::<i64>::None,
                            ts
                        ])
                        .unwrap();

                    // 2..7. Internal team traffic (task, task, report, review, report, review)
                    for step_m in 0..6 {
                        msg_counter += 1;
                        let (sender, recip, kind, verdict, author) = match step_m {
                            0 => (LEAD, "worker-1", 1i64, None, lead_author),
                            1 => (LEAD, "worker-2", 1, None, lead_author),
                            2 => ("worker-1", "reviewer", 2, None, worker_author),
                            3 => ("reviewer", "worker-1", 3, Some(0i64), reviewer_author),
                            4 => ("worker-2", "reviewer", 2, None, worker_author),
                            _ => ("reviewer", "worker-2", 3, Some(0i64), reviewer_author),
                        };
                        ins_msg
                            .execute(rusqlite::params![
                                format!("m-{msg_counter}"),
                                wid,
                                run_id,
                                seq_base + 2 + step_m as i64,
                                sender,
                                recip,
                                kind,
                                0,
                                &long_reply,
                                verdict,
                                author,
                                ts + 1000 + step_m as i64 * 100
                            ])
                            .unwrap();
                    }

                    // 8. Lead final reply (main)
                    msg_counter += 1;
                    let body = if run == 49 && idx % 4 == 0 { &long_question } else { &long_reply };
                    ins_msg
                        .execute(rusqlite::params![
                            format!("m-{msg_counter}"),
                            wid,
                            run_id,
                            seq_base + 8,
                            LEAD,
                            "user",
                            0i64,
                            1,
                            body,
                            Option::<i64>::None,
                            lead_author,
                            ts + 8000
                        ])
                        .unwrap();
                }

                // 2 sessions per channel (lead + worker-1)
                ins_sess
                    .execute(rusqlite::params![wid, LEAD, "claude", format!("sess-lead-{idx}"), "roster", "opus"])
                    .unwrap();
                ins_sess
                    .execute(rusqlite::params![wid, "worker-1", "antigravity", format!("sess-w1-{idx}"), "roster", "gemini"])
                    .unwrap();

                // 1,600 steps per channel: 20 runs × 4 handles × 20 steps (mix of tool, output, text)
                for run in 30..50 {
                    let run_id = format!("run-{idx:03}-{run:03}");
                    let after_seq = (run * 8 + 1) as i64;
                    let ts = base_ts + (run * 10_000) as i64;
                    for handle in [LEAD, "worker-1", "worker-2", "reviewer"] {
                        let mut last_tool: Option<(i64, i64)> = None;
                        for s in 0..20 {
                            let (kind, body, detail): (i64, &str, Option<&str>) = match s % 3 {
                                0 => (1, "Reading store.rs", Some(tool_detail.as_str())),
                                1 => (2, cmd_output.as_str(), None),
                                _ => (0, "Analyzing query plans and index selectivity before making edits.", None),
                            };
                            let step_at = ts + s as i64 * 50;
                            ins_step
                                .execute(rusqlite::params![wid, run_id, handle, after_seq, kind, body, detail, step_at])
                                .unwrap();
                            if kind == 1 {
                                last_tool = Some((tx.last_insert_rowid(), step_at));
                            }
                        }
                        if run == 49 {
                            if let Some((step_id, step_at)) = last_tool {
                                ins_last_step
                                    .execute(rusqlite::params![wid, handle, step_id, run_id, after_seq, "Reading store.rs", tool_detail.as_str(), step_at])
                                    .unwrap();
                            }
                        }
                    }
                }
            }
        }
    }
    tx.execute("insert or replace into settings (key, value) values (?1, ?2)", rusqlite::params![CURRENT_KEY, ws_ids[0]])
        .unwrap();
    tx.commit().expect("commit seed");
    drop(conn);

    ws_ids
}

fn bench_database() {
    println!("=== 1. DATABASE BENCHMARKS (50 channels, 20,000 messages, 80,000 steps) ===");
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("umbratic.sqlite");
    let ws_ids = seed_realistic_db(&db_path);
    let initial_bytes = db_disk_bytes(&db_path);

    // 1a. Cold startup: Store::open + first snapshot_data
    let first_open_start = Instant::now();
    let store = Store::open(&db_path).expect("initial open");
    let first_open = first_open_start.elapsed();
    drop(store);

    let mut open_times = Vec::new();
    let mut cold_snap_times = Vec::new();
    for _ in 0..5 {
        let t0 = Instant::now();
        let s = Store::open(&db_path).expect("reopen");
        open_times.push(t0.elapsed());
        let t1 = Instant::now();
        let snap = s.snapshot_data(SETTINGS_KEY, CURRENT_KEY).expect("cold snap");
        cold_snap_times.push(t1.elapsed());
        assert_eq!(snap.channels.len(), 50);
    }
    open_times.sort();
    cold_snap_times.sort();
    println!(
        "  First open:                          {:>10}",
        fmt_us(first_open)
    );
    println!(
        "  Cold Store::open (p50):              {:>10}",
        fmt_us(percentile(&open_times, 0.5))
    );
    println!(
        "  Cold snapshot_data (p50):            {:>10}",
        fmt_us(percentile(&cold_snap_times, 0.5))
    );

    let store = Arc::new(Store::open(&db_path).expect("open bench store"));
    let _ = store.snapshot_data(SETTINGS_KEY, CURRENT_KEY).unwrap();

    // 1b. Warm snapshot_data (cache hit)
    let t0 = Instant::now();
    for _ in 0..500 {
        let _ = store.snapshot_data(SETTINGS_KEY, CURRENT_KEY).unwrap();
    }
    println!(
        "  Warm snapshot_data cache hit (avg):  {:>10}",
        fmt_us(t0.elapsed() / 500)
    );

    // 1c. User sends message + sidebar snapshot refresh (post + snapshot_data)
    let mut send_refresh = Vec::with_capacity(50);
    for i in 0..50 {
        let ws = &ws_ids[i % ws_ids.len()];
        let t0 = Instant::now();
        let _ = store
            .post(Draft {
                channel_id: ws,
                run_id: "bench-run",
                from: USER,
                to: vec![LEAD.into()],
                kind: MessageKind::Message,
                main: true,
                body: "Can you optimize the query plans and add benchmarks?",
                images: vec![],
                verdict: None,
                author: None,
                thread: None,
            })
            .unwrap();
        let _ = store.snapshot_data(SETTINGS_KEY, CURRENT_KEY).unwrap();
        send_refresh.push(t0.elapsed());
    }
    send_refresh.sort();
    println!(
        "  Send msg + snapshot_data (p50/p95):  {:>10} / {:>10}",
        fmt_us(percentile(&send_refresh, 0.5)),
        fmt_us(percentile(&send_refresh, 0.95))
    );

    // 1d. Lead replies + sidebar snapshot refresh
    let lead_author = Author { name: "Claude".into(), role: Role::Lead, provider: ProviderId::Claude, model: "opus".into(), effort: None, speed: None };
    let mut reply_refresh = Vec::with_capacity(50);
    for i in 0..50 {
        let ws = &ws_ids[i % ws_ids.len()];
        let t0 = Instant::now();
        let _ = store
            .post(Draft {
                channel_id: ws,
                run_id: "bench-run",
                from: LEAD,
                to: vec![USER.into()],
                kind: MessageKind::Message,
                main: true,
                body: "Done — all benchmarks are green and latency dropped significantly.",
                images: vec![],
                verdict: None,
                author: Some(lead_author.clone()),
                thread: None,
            })
            .unwrap();
        let _ = store.snapshot_data(SETTINGS_KEY, CURRENT_KEY).unwrap();
        reply_refresh.push(t0.elapsed());
    }
    reply_refresh.sort();
    println!(
        "  Lead reply + snapshot_data (p50/p95):{:>10} / {:>10}",
        fmt_us(percentile(&reply_refresh, 0.5)),
        fmt_us(percentile(&reply_refresh, 0.95))
    );

    // 1e. Switching channels (`open_channel`, 400+ msgs, clearing unread)
    let mut switch_times = Vec::with_capacity(50);
    for ws in &ws_ids {
        let t0 = Instant::now();
        let opened = store.open_channel(ws, CURRENT_KEY, false, true).unwrap();
        switch_times.push(t0.elapsed());
        assert!(opened.messages.len() >= 400);
    }
    switch_times.sort();
    println!(
        "  Switch channel open (p50/p95):       {:>10} / {:>10}",
        fmt_us(percentile(&switch_times, 0.5)),
        fmt_us(percentile(&switch_times, 0.95))
    );

    // 1f. Opening & paginating agent activity log (`steps_page`)
    // Seed one heavy run with 2,000 steps for realistic log pagination
    let heavy_ws = &ws_ids[0];
    for i in 0..2000 {
        let _ = store.add_step(heavy_ws, "heavy-run", "worker-1", 400, did(StepKind::Tool, "Running cargo test", Some("cargo test --workspace"))).unwrap();
        if i % 10 == 0 {
            let _ = store.add_step(heavy_ws, "heavy-run", "worker-1", 400, did(StepKind::Output, "test result: ok", None)).unwrap();
        }
    }
    let mut step_page_times = Vec::with_capacity(100);
    for _ in 0..100 {
        let t0 = Instant::now();
        let tail = store.steps_page(heavy_ws, "heavy-run", "worker-1", Some(40), None).unwrap();
        let earlier = store.steps_page(heavy_ws, "heavy-run", "worker-1", Some(40), Some(tail[0].id)).unwrap();
        step_page_times.push(t0.elapsed());
        assert_eq!(tail.len(), 40);
        assert_eq!(earlier.len(), 40);
    }
    step_page_times.sort();
    println!(
        "  Agent log tail+prev page (p50/p95):  {:>10} / {:>10}",
        fmt_us(percentile(&step_page_times, 0.5)),
        fmt_us(percentile(&step_page_times, 0.95))
    );

    // 1g. Handoff queries (`latest_main_seq_before`, `main_messages_between`)
    let mut handoff_times = Vec::with_capacity(200);
    for i in 0..200 {
        let ws = &ws_ids[i % ws_ids.len()];
        let t0 = Instant::now();
        let last_rep = store.latest_main_seq_before(ws, LEAD, 390).unwrap();
        let msgs = store.main_messages_between(ws, 0, last_rep, 24).unwrap();
        handoff_times.push(t0.elapsed());
        assert!(!msgs.is_empty());
    }
    handoff_times.sort();
    println!(
        "  Handoff queries (p50/p95):           {:>10} / {:>10}",
        fmt_us(percentile(&handoff_times, 0.5)),
        fmt_us(percentile(&handoff_times, 0.95))
    );

    // 1h. Parallel 4-worker step storm (4 × 250 = 1,000 steps) + concurrent UI reads
    let stop = Arc::new(AtomicBool::new(false));
    let ui_store = Arc::clone(&store);
    let ui_stop = Arc::clone(&stop);
    let ui_ws = ws_ids[1].clone();
    let ui_heavy = heavy_ws.clone();
    let ui_thread = thread::spawn(move || {
        let mut snap_lat = Vec::new();
        let mut open_lat = Vec::new();
        while !ui_stop.load(Ordering::Relaxed) {
            let t0 = Instant::now();
            let _ = ui_store.snapshot_data(SETTINGS_KEY, CURRENT_KEY).unwrap();
            snap_lat.push(t0.elapsed());

            let t1 = Instant::now();
            let _ = ui_store.open_channel(&ui_ws, CURRENT_KEY, false, false).unwrap();
            open_lat.push(t1.elapsed());

            let _ = ui_store.steps_page(&ui_heavy, "heavy-run", "worker-1", Some(40), None).unwrap();
        }
        (snap_lat, open_lat)
    });

    let storm_start = Instant::now();
    let mut workers = Vec::new();
    for w in 0..4 {
        let w_store = Arc::clone(&store);
        let ws = ws_ids[w + 2].clone();
        let handle = format!("worker-{}", w + 1);
        workers.push(thread::spawn(move || {
            for s in 0..250 {
                let kind = if s % 2 == 0 { StepKind::Tool } else { StepKind::Output };
                let detail = (kind == StepKind::Tool).then_some("crates/umbratic-engine/src/engine.rs");
                let _ = w_store.add_step(&ws, "storm-run", &handle, 400, did(kind, "Running build check", detail)).unwrap();
            }
        }));
    }
    for w in workers {
        w.join().unwrap();
    }
    let storm_elapsed = storm_start.elapsed();
    stop.store(true, Ordering::Relaxed);
    let (mut snap_lat, mut open_lat) = ui_thread.join().unwrap();
    snap_lat.sort();
    open_lat.sort();
    println!(
        "  4-worker storm (1,000 steps total):  {:>10} ({:.0} steps/s)",
        fmt_us(storm_elapsed),
        1000.0 / storm_elapsed.as_secs_f64()
    );
    println!(
        "    Concurrent UI snapshot (p50/p95/max): {:>9} / {:>9} / {:>9} (n={})",
        fmt_us(percentile(&snap_lat, 0.5)),
        fmt_us(percentile(&snap_lat, 0.95)),
        fmt_us(percentile(&snap_lat, 1.0)),
        snap_lat.len()
    );
    println!(
        "    Concurrent UI open_ws  (p50/p95/max): {:>9} / {:>9} / {:>9} (n={})",
        fmt_us(percentile(&open_lat, 0.5)),
        fmt_us(percentile(&open_lat, 0.95)),
        fmt_us(percentile(&open_lat, 1.0)),
        open_lat.len()
    );

    // 1g2. Board tasks query (1,000 tasks across 50 channels)
    let cutoff = 1_750_000_000_000i64 - 7 * 24 * 60 * 60 * 1000;
    let mut board_times = Vec::with_capacity(200);
    for _ in 0..200 {
        let t0 = Instant::now();
        let rows = store.board_tasks(cutoff, 200).unwrap();
        board_times.push(t0.elapsed());
        assert!(!rows.is_empty());
    }
    board_times.sort();
    println!(
        "  Board tasks query (p50/p95):         {:>10} / {:>10}",
        fmt_us(percentile(&board_times, 0.5)),
        fmt_us(percentile(&board_times, 0.95))
    );

    // 1g3. Last tool step per agent (`last_steps`)
    let mut last_step_times = Vec::with_capacity(200);
    for i in 0..200 {
        let ws = &ws_ids[i % ws_ids.len()];
        let t0 = Instant::now();
        let last = store.last_steps(ws).unwrap();
        last_step_times.push(t0.elapsed());
        assert!(!last.is_empty());
    }
    last_step_times.sort();
    println!(
        "  Last tool steps per ch (p50/p95):    {:>10} / {:>10}",
        fmt_us(percentile(&last_step_times, 0.5)),
        fmt_us(percentile(&last_step_times, 0.95))
    );

    // 1g4. Prune old steps (`prune_steps` keeping latest 200 steps on 10 channels)
    let mut prune_times = Vec::with_capacity(10);
    for ws in &ws_ids[40..50] {
        let t0 = Instant::now();
        let _ = store.prune_steps(ws, None, 200).unwrap();
        prune_times.push(t0.elapsed());
    }
    prune_times.sort();
    println!(
        "  Prune steps per channel (p50/p95):   {:>10} / {:>10}",
        fmt_us(percentile(&prune_times, 0.5)),
        fmt_us(percentile(&prune_times, 0.95))
    );

    // 1i. Disk footprint before & after deleting half the channels
    let before_del_bytes = db_disk_bytes(&db_path);
    let del_start = Instant::now();
    for id in &ws_ids[..25] {
        store.remove_channel(id).unwrap();
    }
    let del_elapsed = del_start.elapsed();
    drop(store);
    let after_del_bytes = db_disk_bytes(&db_path);
    println!(
        "  Delete 25 channels (50% data):       {:>10}",
        fmt_us(del_elapsed)
    );
    println!(
        "  Disk footprint (seed -> pre-del -> post-del): {:.2} MiB -> {:.2} MiB -> {:.2} MiB",
        initial_bytes as f64 / (1024.0 * 1024.0),
        before_del_bytes as f64 / (1024.0 * 1024.0),
        after_del_bytes as f64 / (1024.0 * 1024.0)
    );
}

fn bench_engine_rpc() {
    println!("\n=== 1B. ENGINE RPC END-TO-END (DB + STRUCT BUILD + WIRE JSON SERIALIZE) ===");
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    rt.block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("umbratic.sqlite");
        let ws_ids = seed_realistic_db(&db_path);

        let engine = umbratic_engine::engine::Engine::start(dir.path(), false).expect("start engine");
        let empty = json!({});
        // Warm provider resolution once (outside steady-state RPC timings)
        let _ = engine.call("snapshot", &empty).await.unwrap();

        // snapshot RPC + wire serialization (both legacy Value path and direct call_wire used by server.rs)
        let mut snap_times = Vec::with_capacity(100);
        let mut snap_wire_times = Vec::with_capacity(100);
        for _ in 0..100 {
            let t0 = Instant::now();
            let val = engine.call("snapshot", &empty).await.unwrap();
            let wire = json!({"id": 1, "ok": true, "result": val}).to_string();
            snap_times.push(t0.elapsed());
            assert!(wire.len() > 1000);

            let t1 = Instant::now();
            let direct_wire = engine.call_wire(&json!(1), "snapshot", &empty).await;
            snap_wire_times.push(t1.elapsed());
            assert!(direct_wire.len() > 1000);
        }
        snap_times.sort();
        snap_wire_times.sort();
        println!(
            "  RPC snapshot + wire JSON (p50/p95):  {:>10} / {:>10}",
            fmt_us(percentile(&snap_times, 0.5)),
            fmt_us(percentile(&snap_times, 0.95))
        );
        println!(
            "  RPC snapshot call_wire (p50/p95):    {:>10} / {:>10}",
            fmt_us(percentile(&snap_wire_times, 0.5)),
            fmt_us(percentile(&snap_wire_times, 0.95))
        );

        // channels.open RPC + wire serialization (400 msgs full + paginated limit=120 + warm afterSeq delta sync)
        let mut open_times = Vec::with_capacity(50);
        let mut open_wire_times = Vec::with_capacity(50);
        let mut open_paged_times = Vec::with_capacity(50);
        let mut open_delta_times = Vec::with_capacity(50);
        for ws in &ws_ids {
            let params = json!({"id": ws});
            let t0 = Instant::now();
            let val = engine.call("channels.open", &params).await.unwrap();
            let wire = json!({"id": 2, "ok": true, "result": val}).to_string();
            open_times.push(t0.elapsed());
            assert!(wire.len() > 50_000);

            let t1 = Instant::now();
            let direct_wire = engine.call_wire(&json!(2), "channels.open", &params).await;
            open_wire_times.push(t1.elapsed());
            assert!(direct_wire.len() > 50_000);

            let paged_params = json!({"id": ws, "includeLast": false, "limit": 120});
            let tp = Instant::now();
            let paged_wire = engine.call_wire(&json!(2), "channels.open", &paged_params).await;
            open_paged_times.push(tp.elapsed());
            assert!(paged_wire.contains("\"hasMore\":true"));

            let delta_params = json!({"id": ws, "afterSeq": 400});
            let t2 = Instant::now();
            let delta_wire = engine.call_wire(&json!(2), "channels.open", &delta_params).await;
            open_delta_times.push(t2.elapsed());
            assert!(delta_wire.len() > 20);
        }
        open_times.sort();
        open_wire_times.sort();
        open_paged_times.sort();
        open_delta_times.sort();
        println!(
            "  RPC channels.open + wire (p50/p95):  {:>10} / {:>10}",
            fmt_us(percentile(&open_times, 0.5)),
            fmt_us(percentile(&open_times, 0.95))
        );
        println!(
            "  RPC channels.open call_wire (p50/p95):{:>9} / {:>10}",
            fmt_us(percentile(&open_wire_times, 0.5)),
            fmt_us(percentile(&open_wire_times, 0.95))
        );
        println!(
            "  RPC channels.open limit=120 (p50/p95):{:>9} / {:>10}",
            fmt_us(percentile(&open_paged_times, 0.5)),
            fmt_us(percentile(&open_paged_times, 0.95))
        );
        println!(
            "  RPC channels.open afterSeq (p50/p95): {:>9} / {:>10}",
            fmt_us(percentile(&open_delta_times, 0.5)),
            fmt_us(percentile(&open_delta_times, 0.95))
        );

        // board RPC + wire serialization
        let mut board_times = Vec::with_capacity(100);
        let mut board_wire_times = Vec::with_capacity(100);
        for _ in 0..100 {
            let t0 = Instant::now();
            let val = engine.call("board", &empty).await.unwrap();
            let wire = json!({"id": 3, "ok": true, "result": val}).to_string();
            board_times.push(t0.elapsed());
            assert!(wire.len() > 1000);

            let t1 = Instant::now();
            let direct_wire = engine.call_wire(&json!(3), "board", &empty).await;
            board_wire_times.push(t1.elapsed());
            assert!(direct_wire.len() > 1000);
        }
        board_times.sort();
        board_wire_times.sort();
        println!(
            "  RPC board + wire JSON (p50/p95):     {:>10} / {:>10}",
            fmt_us(percentile(&board_times, 0.5)),
            fmt_us(percentile(&board_times, 0.95))
        );
        println!(
            "  RPC board call_wire (p50/p95):       {:>10} / {:>10}",
            fmt_us(percentile(&board_wire_times, 0.5)),
            fmt_us(percentile(&board_wire_times, 0.95))
        );
    });
}

fn bench_link() {
    println!("\n=== 2. COMMUNICATION LAYER: AES-256-GCM WEBSOCKET LINK ===");
    let key = Key::new();
    let salt_hex = "11".repeat(32);
    let opening = json!({"umbratic": 1, "salt": salt_hex}).to_string();
    let (_reply, mut sealer, _opener) = key.accept(&opening).unwrap();

    let small_step = json!({
        "event": "step",
        "data": {
            "id": 12345,
            "channelId": "ws-001",
            "runId": "run-001",
            "handle": "worker-1",
            "after": 400,
            "kind": "tool",
            "body": "Reading crates/umbratic-engine/src/store.rs",
            "detail": "crates/umbratic-engine/src/store.rs",
            "at": 1750000000000i64
        }
    })
    .to_string();

    let t0 = Instant::now();
    let mut total_bytes = 0usize;
    for _ in 0..2_000 {
        let sealed = sealer.seal(&small_step);
        total_bytes += sealed.len();
    }
    let d_small = t0.elapsed();
    println!(
        "  Seal 2,000 step frames (hex):        {:>10} ({:>8}/frame, {:.1} MiB wire)",
        fmt_us(d_small),
        fmt_us(d_small / 2_000),
        total_bytes as f64 / (1024.0 * 1024.0)
    );

    let t0b = Instant::now();
    let mut total_bin_bytes = 0usize;
    for _ in 0..2_000 {
        let sealed = sealer.seal_bytes(&small_step);
        total_bin_bytes += sealed.len();
    }
    let d_small_bin = t0b.elapsed();
    println!(
        "  Seal 2,000 step frames (binary):     {:>10} ({:>8}/frame, {:.1} MiB wire)",
        fmt_us(d_small_bin),
        fmt_us(d_small_bin / 2_000),
        total_bin_bytes as f64 / (1024.0 * 1024.0)
    );

    let large_payload = format!(r#"{{"id":1,"ok":true,"result":{{"messages":"{}"}}}}"#, "x".repeat(64 * 1024));
    let t1 = Instant::now();
    for _ in 0..100 {
        let _ = sealer.seal(&large_payload);
    }
    let d_large = t1.elapsed();
    println!(
        "  Seal 100 × 64 KiB payloads (hex):    {:>10} ({:>8}/frame)",
        fmt_us(d_large),
        fmt_us(d_large / 100)
    );

    let t1b = Instant::now();
    for _ in 0..100 {
        let _ = sealer.seal_bytes(&large_payload);
    }
    let d_large_bin = t1b.elapsed();
    println!(
        "  Seal 100 × 64 KiB payloads (binary): {:>10} ({:>8}/frame)",
        fmt_us(d_large_bin),
        fmt_us(d_large_bin / 100)
    );
}

fn bench_cli_stream() {
    println!("\n=== 3. COMMUNICATION LAYER: ENGINE <-> CLI STREAM + STEP PERSISTENCE ===");
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    rt.block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let bin_dir = dir.path().join("bin");
        let work_dir = dir.path().join("repo");
        fs::create_dir_all(&bin_dir).unwrap();
        fs::create_dir_all(&work_dir).unwrap();

        // Generate a realistic 2,000-line Claude stream-json payload:
        // 500 large (24 KiB) `user` tool_result file reads (ignored unless Bash),
        // 500 `assistant` tool_use (Read/Edit/Bash), 250 `user` Bash outputs, 250 thinking/text, plus system/result.
        let stream_file = dir.path().join("stream.jsonl");
        let mut lines = String::with_capacity(16 * 1024 * 1024);
        lines.push_str(r#"{"type":"system","session_id":"bench-sess-1"}"#);
        lines.push('\n');
        let big_file_content = "fn example_code_line(x: usize) -> usize { x + 1 }\n".repeat(480); // ~24 KiB
        for i in 0..250 {
            // Read tool_use + big file tool_result (should be skippable when no Bash pending)
            lines.push_str(&format!(
                r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","id":"read-{i}","name":"Read","input":{{"file_path":"src/mod_{i}.rs"}}}}]}}}}"#
            ));
            lines.push('\n');
            lines.push_str(&json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": format!("read-{i}"), "content": big_file_content}]}
            }).to_string());
            lines.push('\n');
            // Second big Read result
            lines.push_str(&json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "tool_use_id": format!("read-extra-{i}"), "content": big_file_content}]}
            }).to_string());
            lines.push('\n');
            // Bash tool_use + command output
            lines.push_str(&format!(
                r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","id":"bash-{i}","name":"Bash","input":{{"command":"cargo test --quiet","description":"Running tests"}}}}]}}}}"#
            ));
            lines.push('\n');
            lines.push_str(&format!(
                r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"bash-{i}","content":"running 12 tests\ntest ok\n"}}]}}}}"#
            ));
            lines.push('\n');
        }
        lines.push_str(r#"{"type":"result","session_id":"bench-sess-1","result":"All 250 checks completed."}"#);
        lines.push('\n');
        fs::write(&stream_file, &lines).unwrap();
        let stream_mb = lines.len() as f64 / (1024.0 * 1024.0);

        // Mock `claude` script that drains stdin, prints noisy stderr (~512 KiB), and streams stream.jsonl
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let script = bin_dir.join("claude");
            let body = format!(
                "#!/bin/sh\ncat >/dev/null\nhead -c 524288 /dev/zero | tr '\\0' 'x' >&2\ncat \"{}\"\n",
                stream_file.display()
            );
            fs::write(&script, body).unwrap();
            let mut perms = fs::metadata(&script).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&script, perms).unwrap();
        }

        let old_path = std::env::var_os("PATH").unwrap_or_default();
        let mut new_path = std::ffi::OsString::from(&bin_dir);
        new_path.push(":");
        new_path.push(&old_path);
        std::env::set_var("PATH", &new_path);

        let paths = Paths::resolve(false).await;
        let db_path = dir.path().join("cli-bench.sqlite");
        let store = Store::open(&db_path).unwrap();
        let proj = store.add_project("CLI Bench", Some(work_dir.to_str().unwrap()), &[], "seed", None).unwrap();
        let ws = store.add_channel(&proj.id, ChannelKind::Channel, "CLI Bench", Some(work_dir.to_str().unwrap()), None, false).unwrap().id;

        let mut run_times = Vec::new();
        let mut step_count = 0usize;
        for iter in 0..3 {
            let run_id = format!("cli-run-{iter}");
            let mut persisted = 0usize;
            let t0 = Instant::now();
            let turn = Turn {
                provider: ProviderId::Claude,
                model: "opus",
                effort: "default",
                fast: false,
                access: Access::Auto,
                folder: &work_dir,
                extra_folders: &[],
                session: None,
                prompt: "Benchmark prompt",
                images: &[],
                browser: None,
                browser_mcp_config: None,
                bridge: None,
                computer: None,
                live: None,
                teammates: false,
                system: None,
                apart: false,
                asks: false,
                sandbox: None,
            };
            let reply = providers::run(&paths, turn, |heard| {
                if let Heard::Did(batch) = heard {
                    let count = batch.len();
                    let _ = store.add_steps_batch(&ws, &run_id, LEAD, 1, batch).unwrap();
                    persisted += count;
                }
            })
            .await
            .expect("mock claude run");
            assert_eq!(reply.text, "All 250 checks completed.");
            run_times.push(t0.elapsed());
            step_count = persisted;
        }
        run_times.sort();
        println!(
            "  Mock Claude turn ({:.1} MiB JSONL, {} steps, p50): {:>10}",
            stream_mb,
            step_count,
            fmt_us(percentile(&run_times, 0.5))
        );
    });
}

fn bench_images() {
    println!("\n=== 4. SCREENSHOTS & THUMBNAIL PIPELINE ===");
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("images-bench.sqlite")).unwrap();
    let proj = store.add_project("Img", None, &[], "seed", None).unwrap();
    let ch = store.add_channel(&proj.id, ChannelKind::Dm, "Img", None, None, false).unwrap().id;

    // Realistic 2560x1440 HiDPI screenshot PNG with UI bands + textured detail.
    let (w, h) = (2560u32, 1440u32);
    let mut pixels = vec![0u8; (w * h) as usize * 3];
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) as usize) * 3;
            if y < 64 || x < 240 {
                pixels[i] = 28;
                pixels[i + 1] = 28;
                pixels[i + 2] = 32;
            } else {
                let v = ((x.wrapping_mul(13) ^ y.wrapping_mul(7) ^ ((x + y) >> 3)) & 0xff) as u8;
                pixels[i] = v;
                pixels[i + 1] = v.wrapping_add(24);
                pixels[i + 2] = v.wrapping_add(48);
            }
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
    let src_path = dir.path().join("hidpi-shot.png");
    fs::write(&src_path, &raw_png).unwrap();

    let t_keep = Instant::now();
    let kept = store.keep_shown(&ch, src_path, "hidpi-shot.png").unwrap();
    let d_keep = t_keep.elapsed();
    assert_eq!((kept.width, kept.height), (Some(w), Some(h)));

    let t_legacy = Instant::now();
    let full_b64 = store.read_image(&kept.path).unwrap();
    let d_legacy = t_legacy.elapsed();

    let t_cold = Instant::now();
    let (thumb_reply, _) = store.read_image_bytes(&kept.path, Some(1280)).unwrap();
    let d_cold = t_cold.elapsed();

    let t_warm = Instant::now();
    for _ in 0..200 {
        let _ = store.read_image_bytes(&kept.path, Some(1280)).unwrap();
    }
    let d_warm = t_warm.elapsed() / 200;

    let t_step = Instant::now();
    let (thumb_step, _) = store.read_image_bytes(&kept.path, Some(512)).unwrap();
    let d_step = t_step.elapsed();

    println!(
        "  keep_shown 2560x1440 ({:.1} KiB):     {:>10}",
        raw_png.len() as f64 / 1024.0,
        fmt_us(d_keep)
    );
    println!(
        "  Legacy full base64 RPC ({:.1} KiB):   {:>10}",
        full_b64.len() as f64 / 1024.0,
        fmt_us(d_legacy)
    );
    println!(
        "  Reply thumb 1280px cold ({:.1} KiB):  {:>10} ({:.1}x smaller vs b64)",
        thumb_reply.len() as f64 / 1024.0,
        fmt_us(d_cold),
        full_b64.len() as f64 / thumb_reply.len() as f64
    );
    println!(
        "  Reply thumb 1280px warm cache (avg): {:>10}",
        fmt_us(d_warm)
    );
    println!(
        "  Step thumb 512px cold ({:.1} KiB):    {:>10} ({:.1}x smaller vs b64)",
        thumb_step.len() as f64 / 1024.0,
        fmt_us(d_step),
        full_b64.len() as f64 / thumb_step.len() as f64
    );
}

fn main() {
    println!("Umbratic User-Experience Benchmark Suite\n");
    bench_database();
    bench_engine_rpc();
    bench_link();
    bench_cli_stream();
    bench_images();
}

/// One step of an agent's own, as a CLI tells it.
fn did(kind: StepKind, body: &str, detail: Option<&str>) -> Did {
    Did { kind, body: body.to_owned(), detail: detail.map(str::to_owned), call: None, within: None, act: None, seen: Vec::new() }
}
