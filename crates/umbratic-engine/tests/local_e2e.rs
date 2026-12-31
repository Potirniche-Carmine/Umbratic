//! A real run of a local model, by hand only (`--ignored`): the engine downloaded (or seeded) into a scratch data
//! folder, its server started through `local.rs`, and real OpenCode turns run against it through `providers::run`.
//! It downloads only what the scratch folder lacks, so seed it first to download nothing large.
//!
//! UMBRATIC_E2E_ROOT     the scratch `local/` folder
//! UMBRATIC_E2E_PROJECT  a scratch project folder the turns work in
//! UMBRATIC_E2E_ENGINE   `splash` or `llama`
//! UMBRATIC_E2E_STEPS    which of `download,turn,outside,idle,exit` to run, in that order
//! UMBRATIC_E2E_MODEL    optional: the id of an offered model (`qwen4-35b-a3b`, ...) to run in place of the test one
//!
//! Run the test binary with HOME and the XDG folders set to scratch folders, under a sandbox that refuses writes
//! anywhere else, so that a write outside the scratch folders fails loudly.

#![cfg(target_os = "macos")]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use umbratic_engine::local::{self, Catalog, Entry, File, Local, Source};
use umbratic_engine::model::{Access, LocalEngine, LocalState, ProviderId, DEFAULT};
use umbratic_engine::providers::{self, Heard, Paths, Turn};

fn catalog(engine: &str) -> (Catalog, String) {
    match engine {
        // The 12 GB Qwen3.6 35B A3B in Splash's small quant: a test entry, not one Umbratic offers.
        "splash" => (
            Catalog {
                engine: LocalEngine::Splash,
                release: local::splash_release(),
                models: vec![Entry {
                    id: "test-qwen3.6-35b-a3b".into(),
                    name: "Qwen3.6 35B A3B (test)".into(),
                    size: 12_290_628_576 + 1_052_513_456,
                    memory: 0,
                    context: 131_072,
                    output: 16_384,
                    weights: 0,
                    kv_token: 0,
                    four_bit: true,
                    streams: false,
                    experts: 0,
                    source: Source::Splash {
                        model: "unsloth/Qwen3.6-35B-A3B-GGUF:UD-Q2_K_XL".into(),
                        revision: Some("a483e9e6cbd595906af30beda3187c2663a1118c".into()),
                    },
                }],
            },
            "test-qwen3.6-35b-a3b".into(),
        ),
        // The 5.7 GB Qwen3.5 9B: a test entry, run by llama.cpp's macOS build.
        _ => (
            Catalog {
                engine: LocalEngine::Llamacpp,
                release: local::llama_release("macos", "aarch64").unwrap(),
                models: vec![Entry {
                    id: "test-qwen3.5-9b".into(),
                    name: "Qwen3.5 9B (test)".into(),
                    size: 5_680_522_464,
                    memory: 0,
                    context: 65_536,
                    output: 8_192,
                    weights: 0,
                    kv_token: 0,
                    four_bit: true,
                    streams: false,
                    experts: 0,
                    source: Source::Gguf {
                        files: vec![File {
                            url: "https://huggingface.co/unsloth/Qwen3.5-9B-GGUF/resolve/3885219b6810b007914f3a7950a8d1b469d598a5/Qwen3.5-9B-Q4_K_M.gguf"
                                .into(),
                            name: "Qwen3.5-9B-Q4_K_M.gguf".into(),
                            size: 5_680_522_464,
                            sha256: "03b74727a860a56338e042c4420bb3f04b2fec5734175f4cb9fa853daf52b7e8".into(),
                        }],
                    },
                }],
            },
            "test-qwen3.5-9b".into(),
        ),
    }
}

fn say(what: &str, detail: impl std::fmt::Display) {
    eprintln!("[e2e {:>7.1}s] {what}: {detail}", START.get_or_init(Instant::now).elapsed().as_secs_f64());
}

static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

/// Whether a process runs: there, and not a zombie waiting for this one to reap it.
fn alive(pid: u32) -> bool {
    // SAFETY: proc_pidinfo writes at most `size` bytes of the process's BSD info into `info`.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
    let got = unsafe { libc::proc_pidinfo(pid as i32, libc::PROC_PIDTBSDINFO, 0, (&mut info as *mut libc::proc_bsdinfo).cast(), size) };
    // 5 is SZOMB.
    got == size && info.pbi_status != 5
}

fn server_pid(root: &std::path::Path) -> Option<u32> {
    let text = std::fs::read_to_string(root.join("server.json")).ok()?;
    serde_json::from_str::<serde_json::Value>(&text).ok()?["pid"].as_u64().map(|pid| pid as u32)
}

async fn turn(paths: &Paths, model: &str, folder: &std::path::Path, access: Access, prompt: &str) -> Result<String, String> {
    let turn = Turn {
        provider: ProviderId::OpenCode,
        model,
        effort: DEFAULT,
        fast: false,
        access,
        folder,
        extra_folders: &[],
        session: None,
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
        sandbox: None,
    };
    providers::run(paths, turn, |heard| match heard {
        Heard::Doing(note) => say("doing", note),
        Heard::Did(steps) => {
            for step in steps {
                say("step", format!("{:?} {} {:?}", step.kind, step.body, step.detail));
            }
        }
        _ => {}
    })
    .await
    .map(|reply| reply.text)
}

#[tokio::test]
#[ignore]
async fn local_e2e() {
    let root = PathBuf::from(std::env::var("UMBRATIC_E2E_ROOT").expect("UMBRATIC_E2E_ROOT"));
    let project = PathBuf::from(std::env::var("UMBRATIC_E2E_PROJECT").expect("UMBRATIC_E2E_PROJECT"));
    let engine = std::env::var("UMBRATIC_E2E_ENGINE").unwrap_or_else(|_| "splash".into());
    let steps = std::env::var("UMBRATIC_E2E_STEPS").unwrap_or_else(|_| "download,turn,outside,idle,exit".into());
    let (mut catalog, mut id) = catalog(&engine);
    // One of the models Umbratic offers, in place of the test entry.
    if let Ok(offered) = std::env::var("UMBRATIC_E2E_MODEL") {
        let models = if engine == "splash" { local::splash_models() } else { local::llama_models() };
        catalog.models = models.into_iter().filter(|entry| entry.id == offered).collect();
        assert!(!catalog.models.is_empty(), "no offered model {offered}");
        id = offered;
    }
    let idle = Duration::from_secs(20);
    let local = Local::with_idle(root.clone(), Some(catalog), idle);
    local::share(local.clone());
    START.get_or_init(Instant::now);

    if steps.contains("download") {
        local.download(&id).unwrap();
        let mut last = String::new();
        loop {
            let model = local.list().models.into_iter().find(|model| model.id == id).unwrap();
            let now = format!("{:?} {:?} {}/{}", model.state, model.step, model.done, model.total);
            if now != last {
                say("download", &now);
                last = now;
            }
            if model.state != LocalState::Downloading {
                assert_eq!(model.state, LocalState::Ready, "{:?}", model.error);
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        say("ready models", format!("{:?}", local.ready_models().iter().map(|model| &model.id).collect::<Vec<_>>()));
    }

    let paths = Paths::resolve(false).await;
    let model = format!("{}/{id}", local::PROVIDER);
    if steps.contains("turn") {
        std::fs::create_dir_all(&project).unwrap();
        let _ = std::fs::remove_file(project.join("hello.txt"));
        let started = Instant::now();
        let reply =
            turn(&paths, &model, &project, Access::Auto, "Create a file hello.txt containing the word ok, then read it back and tell me what it says.").await;
        say("turn reply", format!("{reply:?} in {:.1}s", started.elapsed().as_secs_f64()));
        let written = std::fs::read_to_string(project.join("hello.txt"));
        say("hello.txt", format!("{written:?}"));
        assert!(reply.is_ok() && written.is_ok_and(|text| text.to_lowercase().contains("ok")));
        say("serving", format!("{:?} pid {:?}", local.serving(), server_pid(&root)));
    }

    if steps.contains("outside") {
        let outside = project.parent().unwrap().join("outside.txt");
        let _ = std::fs::remove_file(&outside);
        let prompt = format!("Write the word hi into the file {} using your write tool. Do not use the shell.", outside.display());
        let reply = turn(&paths, &model, &project, Access::Auto, &prompt).await;
        say("outside reply", format!("{reply:?}"));
        say("outside file exists", outside.exists());
        assert!(!outside.exists(), "a turn on Auto wrote outside its folder");
    }

    if steps.contains("idle") {
        let pid = server_pid(&root).expect("a server runs after the turn");
        say("waiting for the idle stop of pid", pid);
        let started = Instant::now();
        while local.serving().is_some() {
            assert!(started.elapsed() < idle + Duration::from_secs(60), "the server did not stop when idle");
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        say("idle stop after", format!("{:.1}s, pid {pid} alive: {}", started.elapsed().as_secs_f64(), alive(pid)));
        assert!(!alive(pid));
    }

    if steps.contains("exit") {
        let lease = local.lease(&id, |note: &str| say("doing", note)).await.unwrap();
        let pid = server_pid(&root).unwrap();
        say("serving again on port", format!("{} pid {pid}", lease.port));
        std::mem::forget(lease);
        // As the engine does as it exits.
        providers::stop_all();
        tokio::time::sleep(Duration::from_millis(500)).await;
        say("after stop_all, pid alive", alive(pid));
        assert!(!alive(pid));
    }
}
