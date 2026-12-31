//! A real run of a model brought into the models folder, by hand only (`--ignored`): the file imported through
//! `local.rs`, then run with each setting asked for, a real OpenCode turn on each, and the server's own figures (the
//! context it serves, its memory by `footprint`) said beside the engine's estimate.
//!
//! UMBRATIC_E2E_ROOT     the scratch `local/` folder, its engine seeded (`engines/<release>/.ready`)
//! UMBRATIC_E2E_PROJECT  a scratch project folder the turns work in
//! UMBRATIC_E2E_ENGINE   `splash` or `llama`
//! UMBRATIC_E2E_GGUF     the file to import
//! UMBRATIC_E2E_RUNS     the settings to run, in order: `kv@context,...` (`8@65536,16@32768`)
//!
//! Run the test binary with HOME and the XDG folders set to scratch folders.

#![cfg(target_os = "macos")]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use umbratic_engine::local::{self, Catalog, Local};
use umbratic_engine::model::{Access, LocalEngine, LocalModelSettings, LocalStep, ProviderId, DEFAULT};
use umbratic_engine::providers::{self, Heard, Paths, Turn};
use umbratic_engine::sandbox::Bounds;

static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

fn say(what: &str, detail: impl std::fmt::Display) {
    eprintln!("[e2e {:>7.1}s] {what}: {detail}", START.get_or_init(Instant::now).elapsed().as_secs_f64());
}

fn server_pid(root: &Path) -> Option<u32> {
    let text = std::fs::read_to_string(root.join("server.json")).ok()?;
    serde_json::from_str::<serde_json::Value>(&text).ok()?["pid"].as_u64().map(|pid| pid as u32)
}

/// The memory `footprint` gives a process and its children (Splash's engine runs under its server), in bytes.
fn footprint(pid: u32) -> Option<u64> {
    let out = std::process::Command::new("/usr/bin/pgrep").args(["-P", &pid.to_string()]).output().ok()?;
    let children: Vec<u32> = String::from_utf8_lossy(&out.stdout).lines().filter_map(|line| line.trim().parse().ok()).collect();
    Some(own_footprint(pid)? + children.into_iter().filter_map(footprint).sum::<u64>())
}

fn own_footprint(pid: u32) -> Option<u64> {
    let out = std::process::Command::new("/usr/bin/footprint").arg(pid.to_string()).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().find(|line| line.trim_start().starts_with("phys_footprint:"))?;
    let mut words = line.split_whitespace().skip(1);
    let number: f64 = words.next()?.parse().ok()?;
    let unit = match words.next()? {
        "B" => 1.0,
        "KB" => 1024.0,
        "MB" => 1024.0 * 1024.0,
        "GB" => 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((number * unit) as u64)
}

/// The context the server says it serves: Splash's `/status`, llama-server's `/props`.
async fn served(port: u16, splash: bool) -> String {
    let url = if splash { format!("http://127.0.0.1:{port}/status") } else { format!("http://127.0.0.1:{port}/props") };
    let Ok(out) = std::process::Command::new("/usr/bin/curl").args(["-s", "--max-time", "10", &url]).output() else { return "no answer".into() };
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
    if splash {
        format!(
            "max_context_tokens={} kv={}",
            value["capabilities"]["max_context_tokens"],
            value.pointer("/capabilities/kv_format").unwrap_or(&value["kv_format"])
        )
    } else {
        format!("n_ctx={} total_slots={}", value["default_generation_settings"]["n_ctx"], value["total_slots"])
    }
}

async fn turn(paths: &Paths, data: &Path, model: &str, folder: &Path, session: Option<&str>, prompt: &str) -> Result<providers::Reply, String> {
    let turn = Turn {
        provider: ProviderId::OpenCode,
        model,
        effort: DEFAULT,
        fast: false,
        access: Access::Auto,
        folder,
        extra_folders: &[],
        session,
        prompt,
        system: None,
        images: &[],
        browser: None,
        browser_mcp_config: None,
        bridge: None,
        computer: None,
        live: None,
        teammates: false,
        replies: providers::Replies::Together,
        asks: false,
        sandbox: Some(Bounds { data, internet: false }),
    };
    providers::run(paths, turn, |heard| match heard {
        Heard::Doing(note) => say("doing", note),
        Heard::Did(steps) => {
            for step in steps {
                say("step", format!("{:?} {}", step.kind, step.body.chars().take(120).collect::<String>()));
            }
        }
        _ => {}
    })
    .await
}

#[tokio::test]
#[ignore]
async fn local_import_e2e() {
    let root = PathBuf::from(std::env::var("UMBRATIC_E2E_ROOT").expect("UMBRATIC_E2E_ROOT"));
    let data = root.parent().unwrap().to_path_buf();
    let project = PathBuf::from(std::env::var("UMBRATIC_E2E_PROJECT").expect("UMBRATIC_E2E_PROJECT"));
    let gguf = PathBuf::from(std::env::var("UMBRATIC_E2E_GGUF").expect("UMBRATIC_E2E_GGUF"));
    let splash = std::env::var("UMBRATIC_E2E_ENGINE").unwrap_or_else(|_| "splash".into()) == "splash";
    let runs: Vec<(u8, u64)> = std::env::var("UMBRATIC_E2E_RUNS")
        .unwrap_or_else(|_| "8@65536".into())
        .split(',')
        .map(|run| {
            let (kv, context) = run.split_once('@').unwrap();
            (kv.parse().unwrap(), context.parse().unwrap())
        })
        .collect();
    let catalog = if splash {
        Catalog { engine: LocalEngine::Splash, release: local::splash_release(), models: Vec::new() }
    } else {
        Catalog { engine: LocalEngine::Llamacpp, release: local::llama_release("macos", "aarch64").unwrap(), models: Vec::new() }
    };
    START.get_or_init(Instant::now);
    let local = Local::with_idle(root.clone(), Some(catalog), Duration::from_secs(120));
    local::share(local.clone());
    // The device listing runs as the engine starts: given a moment.
    tokio::time::sleep(Duration::from_secs(if splash { 0 } else { 8 })).await;
    let support = local.list().support;
    say("support", format!("memory {} room {} graphics {:?}", support.memory, support.room, support.graphics));

    let started = Instant::now();
    let id = local.import(&gguf).unwrap();
    loop {
        let list = local.list();
        let row = list.models.iter().find(|model| model.id == id).cloned();
        if row.as_ref().is_some_and(|row| row.step != Some(LocalStep::Importing)) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    say("imported", format!("{id} in {:.2}s", started.elapsed().as_secs_f64()));
    // Splash then makes it ready to run: not yet listed until then.
    while local.list().models.iter().any(|model| model.id == id && model.state == umbratic_engine::model::LocalState::Downloading) {
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    say(
        "ready",
        format!("in {:.2}s, listed for OpenCode: {}", started.elapsed().as_secs_f64(), local.ready_models().iter().any(|model| model.id.ends_with(&id))),
    );
    // Imported twice, the same file is refused.
    say("imported again", format!("{:?}", local.import(&local.models_dir().join(gguf.file_name().unwrap())).err()));

    let paths = Paths::resolve(false).await;
    let model = format!("{}/{id}", local::PROVIDER);
    std::fs::create_dir_all(&project).unwrap();
    let mut pids = Vec::new();
    let mut session = None;
    for (index, (kv, context)) in runs.iter().copied().enumerate() {
        let mut settings = BTreeMap::new();
        settings.insert(id.clone(), LocalModelSettings { context: Some(context), kv: Some(kv), subagents: None });
        say("settings changed", local.configure(&settings));
        let row = local.list().models.into_iter().find(|model| model.id == id).unwrap();
        say(
            "row",
            format!(
                "state {:?} fit {:?} needs {} context {} of {:?} kv {} of {:?} detail {:?} error {:?}",
                row.state, row.fit, row.needs, row.context, row.contexts, row.kv, row.kvs, row.detail, row.error
            ),
        );
        let file = format!("note{index}.txt");
        let _ = std::fs::remove_file(project.join(&file));
        let started = Instant::now();
        let prompt = format!("Create a file {file} containing the word ok, then read it back and tell me what it says.");
        let reply = turn(&paths, &data, &model, &project, session.as_deref(), &prompt).await;
        let written = std::fs::read_to_string(project.join(&file));
        say(
            "turn",
            format!(
                "{:?} in {:.1}s, {file}: {written:?}",
                reply.as_ref().map(|reply| reply.text.chars().take(200).collect::<String>()),
                started.elapsed().as_secs_f64()
            ),
        );
        let reply = reply.unwrap();
        assert!(written.is_ok_and(|text| text.to_lowercase().contains("ok")));
        if let Some(kept) = reply.session.as_deref() {
            say("session kept where turns keep them", format!("{kept} {}", local::opencode_keeps(&data, kept)));
            assert!(local::opencode_keeps(&data, kept));
        }
        session = reply.session.clone();
        let pid = server_pid(&root).unwrap();
        let (_, port, _) = local.serving().unwrap();
        let served = served(port, splash).await;
        let memory = footprint(pid);
        say(
            "measured",
            format!(
                "kv {kv} context {context}: pid {pid} served [{served}] footprint {:.2} GB, estimated {:.2} GB",
                memory.unwrap_or(0) as f64 / 1e9,
                row.needs as f64 / 1e9
            ),
        );
        let log = std::fs::read_to_string(root.join("server.log")).unwrap_or_default();
        for line in log.lines().filter(|line| line.contains("--kv-format") || line.contains("Ready ·") || line.contains("n_ctx_slot")) {
            say("server says", line.chars().take(240).collect::<String>());
        }
        pids.push((kv, context, pid));
    }
    for pair in pids.windows(2) {
        if (pair[0].0, pair[0].1) != (pair[1].0, pair[1].1) {
            assert_ne!(pair[0].2, pair[1].2, "a settings change did not restart the server");
        }
    }
    say("unknown session", local::opencode_keeps(&data, "ses_0123456789abcdefUNKNOWN"));
    let pid = server_pid(&root);
    providers::stop_all();
    tokio::time::sleep(Duration::from_millis(500)).await;
    say("stopped server", format!("{pid:?}"));
    local.remove(&id).await.unwrap();
    let kept = local.models_dir().join(gguf.file_name().unwrap());
    say(
        "deleted",
        format!("file there: {}, listed: {}, source there: {}", kept.exists(), local.list().models.iter().any(|model| model.id == id), gguf.exists()),
    );
    assert!(!kept.exists() && gguf.exists());
    say("done", "");
}
