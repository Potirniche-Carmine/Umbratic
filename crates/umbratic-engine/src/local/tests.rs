// Local models with stand-ins: a source of `file://` addresses for the downloads, and small Python servers for the
// engines. Nothing here reaches the network or runs a real engine. The tests that start a server bind ports on
// 127.0.0.1, which the command sandbox refuses.

use super::catalog::*;
use super::install::*;
use super::scan::*;
use super::server::*;
use super::*;
use crate::model::*;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub(super) fn sha(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(super) fn url(path: &Path) -> String {
    format!("file://{}", path.display())
}

pub(super) fn script(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

pub(super) async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(30), "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn state(local: &Local, id: &str) -> LocalModel {
    local.list().models.into_iter().find(|model| model.id == id).unwrap()
}

fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 only asks whether the process is there.
    if unsafe { libc::kill(pid as libc::pid_t, 0) != 0 } {
        return false;
    }
    // In container PID namespaces, reparented grandchildren remain as zombies (`State: Z`) after being killed.
    #[cfg(target_os = "linux")]
    if let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) {
        return !status.lines().any(|line| line.starts_with("State:") && line.contains('Z'));
    }
    true
}

/// The same three models on a Mac and on Windows, and on a Mac Muse Glimmer too, which only Splash runs; each
/// pinned to a commit, with no CUDA build among the engines.
#[test]
fn the_offer_is_the_same_three_models_and_muse_glimmer_on_a_mac() {
    let ids = |models: &[Entry]| models.iter().map(|entry| (entry.id.clone(), entry.name.clone())).collect::<Vec<_>>();
    assert_eq!(ids(&splash_models())[..3], ids(&llama_models())[..]);
    assert_eq!(
        ids(&splash_models()).iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
        ["qwen4-35b-a3b", "qwen3.6-27b", "qwen4-35b-a3b-uncensored", "muse-glimmer-1.5-30b"]
    );
    for entry in llama_models() {
        let Source::Gguf { files } = &entry.source else { panic!("llama.cpp takes GGUF files") };
        assert_eq!(entry.size, files.iter().map(|file| file.size).sum::<u64>());
        for file in files {
            assert!(file.url.starts_with("https://huggingface.co/") && file.url.contains("/resolve/") && file.sha256.len() == 64, "{file:?}");
            assert!(!file.url.contains("/resolve/main/"));
        }
    }
    for entry in splash_models() {
        let Source::Splash { revision, .. } = &entry.source else { panic!("Splash takes its own model ids") };
        assert_eq!(revision.as_deref().map(str::len), Some(40));
    }
    assert!(llama_release("windows", "x86_64").unwrap().url.ends_with("win-vulkan-x64.zip"));
    assert!(llama_release("windows", "aarch64").unwrap().url.ends_with("win-cpu-arm64.zip"));
    // Linux has no local models, but dictation's model runs there, in the CPU build.
    assert!(llama_release("linux", "x86_64").unwrap().url.ends_with("ubuntu-x64.tar.gz"));
    assert!(llama_release("linux", "aarch64").unwrap().url.ends_with("ubuntu-arm64.tar.gz"));
    assert!(llama_release("macos", "x86_64").is_none());
    assert_eq!(named("umbratic/qwen4-35b-a3b"), Some("qwen4-35b-a3b"));
    assert_eq!(named("umbratic/"), None);
    assert_eq!(named("ollama/qwen"), None);
}

#[test]
fn splash_progress_is_read_from_its_lines() {
    assert_eq!(
        splash_downloading("Downloading unsloth/Qwen3.6-35B-A3B-GGUF: 4.26 of 12.29 GB (34%)"),
        Some(("unsloth/Qwen3.6-35B-A3B-GGUF".into(), 4_260_000_000))
    );
    assert_eq!(splash_downloading("Fetching 1 file(s), 3.85 GB, from incoai/Qwen3.8-27B-DFlash2@015e795645c7; cached files are reused."), None);
    let arguments: Vec<String> = splash_arguments("a/b:Q4", Some("c0ffee"), 1234).iter().map(|argument| argument.to_string_lossy().into_owned()).collect();
    assert_eq!(arguments.join(" "), "-s -u install/launcher.py serve --model a/b:Q4 --revision c0ffee --language-only --host 127.0.0.1 --port 1234 --offline");
}

/// OpenCode is told the server as a provider of Umbratic's, with the model's limits and no key.
#[tokio::test]
async fn opencode_is_told_the_server() {
    let dir = tempfile::tempdir().unwrap();
    let local = Local::new(dir.path().to_owned(), None);
    let mut lease = Lease {
        local: local.clone(),
        id: "qwen4-35b-a3b".into(),
        name: "Qwen4 35B A3B".into(),
        port: 4321,
        context: 131_072,
        output: 16_384,
        efforts: Vec::new(),
        rejected: Vec::new(),
        mark: 0,
        live: Mutex::default(),
    };
    assert_eq!(
        lease.provider(false),
        json!({"name": "Umbratic", "package": "@opencode/ai/providers/openai-compatible", "settings": {"baseURL": "http://127.0.0.1:4321/v1"},
            "models": {"qwen4-35b-a3b": {"name": "Qwen4 35B A3B", "limit": {"context": 131_072, "output": 16_384}}}})
    );
    assert_eq!(lease.provider(true)["npm"], "@ai-sdk/openai-compatible");
    assert_eq!(lease.provider(true)["options"]["baseURL"], "http://127.0.0.1:4321/v1");
    // Each effort the model takes is a variant that sends it: a list for OpenCode 2, by name for OpenCode 1.
    lease.efforts = vec!["none".into(), "high".into()];
    assert_eq!(
        lease.provider(false)["models"]["qwen4-35b-a3b"]["variants"],
        json!([{"id": "none", "settings": {"reasoningEffort": "none"}}, {"id": "high", "settings": {"reasoningEffort": "high"}}])
    );
    let v1 = lease.provider(true);
    assert_eq!(v1["models"]["qwen4-35b-a3b"]["variants"], json!({"none": {"reasoningEffort": "none"}, "high": {"reasoningEffort": "high"}}));
    assert_eq!(v1["models"]["qwen4-35b-a3b"]["reasoning"], true);
    // An effort the model's chat template refuses is sent as the nearest it takes, a lesser one first.
    lease.efforts = EFFORTS.iter().map(|effort| (*effort).to_owned()).collect();
    lease.rejected = vec!["xhigh".into(), "max".into()];
    let sent: Vec<Value> = lease.provider(false)["models"]["qwen4-35b-a3b"]["variants"]
        .as_array()
        .unwrap()
        .iter()
        .map(|variant| variant["settings"]["reasoningEffort"].clone())
        .collect();
    assert_eq!(sent, ["none", "low", "medium", "high", "high", "high"]);
    let refused = |efforts: &[&str]| efforts.iter().map(|effort| (*effort).to_owned()).collect::<Vec<String>>();
    assert_eq!(taken("low", &refused(&["low"])), Some("medium"));
    assert_eq!(taken("none", &refused(&["none"])), None);
    assert_eq!(taken("high", &refused(&["low", "medium", "high", "xhigh", "max"])), None);

    // What the server printed since the turn began says how fast it wrote.
    std::fs::write(dir.path().join(SERVER_LOG), "12:00:00 Done · request 1 · input 9 · output 500 · TTFT 0.1s · 250.0 tok/s\n").unwrap();
    assert_eq!(lease.speed(), Some(250.0));
    lease.mark = std::fs::metadata(dir.path().join(SERVER_LOG)).unwrap().len();
    assert_eq!(lease.speed(), None);
}

/// How fast a server wrote is the tokens of all its answers by the time they took, in Splash's log and llama.cpp's.
#[test]
fn speed_is_read_from_the_servers_log() {
    let splash = "12:36:04 Done · request 1 · input 915 · cached 0 · output 100 · TTFT 0.2s · 100.0 tok/s · 3.8 tok/cycle\n\
        12:36:05 Engine restarted\n\
        12:36:06 Done · request 2 · input 7,679 · cached 0 · output 1,200 · tools 15·ef50d63a · TTFT 2.2s · 400.0 tok/s · 2.8 tok/cycle\n";
    assert_eq!(speed_said(splash), Some(1300.0 / 4.0));
    let llama = "slot print_timing: id  0 | task 0 | \n\
        prompt eval time =     120.00 ms /    30 tokens (    4.00 ms per token,   250.00 tokens per second)\n       \
        eval time =    2000.00 ms /   100 tokens (   20.00 ms per token,    50.00 tokens per second)\n      \
        total time =    2120.00 ms /   130 tokens\n";
    assert_eq!(speed_said(llama), Some(50.0));
    assert_eq!(speed_said("12:36:04 Loading\n"), None);

    // Live speed reads only complete new lines incrementally from the server log.
    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join(SERVER_LOG);
    std::fs::write(&log_path, "prior run · Done · request 0 · output 50 · 10.0 tok/s\n").unwrap();
    let mark = std::fs::metadata(&log_path).unwrap().len();
    let local = Local::new(dir.path().to_owned(), None);
    let lease = Lease {
        local,
        id: "qwen4".into(),
        name: "Qwen4".into(),
        port: 0,
        context: 65_536,
        output: 16_384,
        efforts: Vec::new(),
        rejected: Vec::new(),
        mark,
        live: Mutex::new(LiveSpeed { offset: mark, ..LiveSpeed::default() }),
    };
    assert_eq!(lease.live_speed(), None);
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().append(true).open(&log_path).unwrap();
    writeln!(f, "12:36:04 Done · request 1 · input 915 · cached 0 · output 100 · TTFT 0.2s · 100.0 tok/s · 3.8 tok/cycle").unwrap();
    assert_eq!(lease.live_speed(), Some(100.0));
    // Partial trailing line is ignored until newline arrives.
    write!(f, "12:36:06 Done · request 2 · output 1200 · 400.0 tok/s").unwrap();
    assert_eq!(lease.live_speed(), Some(100.0));
    writeln!(f, " · done").unwrap();
    assert_eq!(lease.live_speed(), Some(325.0));
}

/// A model's efforts are those Splash recorded as it installed it, with none first where it thinks unasked.
#[test]
fn efforts_are_read_from_what_splash_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let record = |digest: &str, said: Value| {
        let at = splash_models_dir(dir.path()).join(".resolved").join(digest);
        std::fs::create_dir_all(&at).unwrap();
        std::fs::write(at.join("model.json"), said.to_string()).unwrap();
    };
    assert!(splash_efforts(dir.path(), "a/b:Q4").is_empty());
    record("1", json!({"model": "a/b:Q4", "reasoning": {"default": "high", "efforts": ["low", "high", "xhigh"], "thinks": true}}));
    record("2", json!({"model": "a/quiet:Q4", "reasoning": {"default": null, "efforts": ["low", "high"], "thinks": false}}));
    record("3", json!({"model": "a/plain:Q4", "reasoning": {"default": null, "efforts": [], "thinks": null}}));
    record("4", json!({"model": "a/odd:Q4", "reasoning": {"efforts": ["low", "--flag", "none"], "thinks": true}}));
    record("5", json!({"model": "a/old:Q4"}));
    assert_eq!(splash_efforts(dir.path(), "a/b:Q4"), ["none", "low", "high", "xhigh"]);
    assert_eq!(splash_efforts(dir.path(), "a/quiet:Q4"), ["low", "high"]);
    assert!(splash_efforts(dir.path(), "a/plain:Q4").is_empty());
    assert_eq!(splash_efforts(dir.path(), "a/odd:Q4"), ["none", "low"]);
    assert!(splash_efforts(dir.path(), "a/old:Q4").is_empty() && splash_efforts(dir.path(), "a/other:Q4").is_empty());
}

/// A model the person brought, and any that llama.cpp runs, is offered every effort.
#[test]
fn a_model_of_unknown_efforts_is_offered_them_all() {
    let dir = tempfile::tempdir().unwrap();
    let local = Local::new(dir.path().to_owned(), None);
    let entry = |source: Source| Entry {
        id: "m".into(),
        name: "M".into(),
        size: 0,
        memory: 0,
        context: 4096,
        output: 1024,
        weights: 0,
        kv_token: 0,
        four_bit: true,
        streams: false,
        experts: 0,
        source,
    };
    assert_eq!(local.efforts(&entry(Source::Brought { files: Vec::new(), detail: None })), EFFORTS);
    assert_eq!(local.efforts(&entry(Source::Gguf { files: Vec::new() })), EFFORTS);
    assert!(local.efforts(&entry(Source::Splash { model: "a/b:Q4".into(), revision: None })).is_empty());
}

/// An engine archive and a model fetched from a stand-in source: checked, unpacked, kept, listed, gone on with from
/// a part already on disk, refused when its checksum is not the published one, and removed.
#[tokio::test]
async fn downloads_check_unpack_resume_and_remove() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    script(&source.join("pack/llama-b1/llama-server"), "#!/bin/sh\n");
    let archive = source.join("llama.tar.gz");
    let packed = std::process::Command::new("/usr/bin/tar").arg("-czf").arg(&archive).arg("-C").arg(source.join("pack")).arg("llama-b1").status().unwrap();
    assert!(packed.success());
    let archive_bytes = std::fs::read(&archive).unwrap();
    let model: Vec<u8> = (0..300_000u32).flat_map(|n| n.to_le_bytes()).collect();
    std::fs::write(source.join("m.gguf"), &model).unwrap();
    let release = Release { name: "llama-b1".into(), url: url(&archive), size: archive_bytes.len() as u64, sha256: sha(&archive_bytes) };
    let file = |sha256: String| File { url: url(&source.join("m.gguf")), name: "m.gguf".into(), size: model.len() as u64, sha256 };
    let entry = |id: &str, sha256: String| Entry {
        id: id.into(),
        name: id.to_uppercase(),
        size: model.len() as u64,
        memory: 0,
        context: 4096,
        output: 1024,
        weights: 0,
        kv_token: 0,
        four_bit: true,
        streams: false,
        experts: 0,
        source: Source::Gguf { files: vec![file(sha256)] },
    };
    let catalog = Catalog { engine: LocalEngine::Llamacpp, release, models: vec![entry("good", sha(&model)), entry("bad", "0".repeat(64))] };
    let root = dir.path().join("local");
    let local = Local::new(root.clone(), Some(catalog));
    let readies = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = readies.clone();
    local.when_changed(move |ready| {
        if ready {
            counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    });
    assert!(!local.list().engine_ready);
    assert_eq!(state(&local, "good").state, LocalState::Absent);

    // Half of the model is on disk from a download that was stopped: the next goes on from it.
    std::fs::create_dir_all(root.join("models/good")).unwrap();
    std::fs::write(root.join("models/good/m.gguf.part"), &model[..model.len() / 2]).unwrap();
    assert_eq!(state(&local, "good").done, (model.len() / 2) as u64);
    local.download("good").unwrap();
    until("the download", || state(&local, "good").state != LocalState::Downloading).await;
    let good = state(&local, "good");
    assert_eq!((good.state, good.error.clone()), (LocalState::Ready, None));
    assert!(root.join("engines/llama-b1/llama-server").is_file() && root.join("engines/llama-b1/.ready").is_file());
    assert_eq!(std::fs::read(root.join("models/good/m.gguf")).unwrap(), model);
    assert!(!root.join("downloads/llama.tar.gz").exists() && !root.join("engines/llama-b1.tmp").exists());
    assert_eq!(local.ready_models().iter().map(|model| (model.id.as_str(), model.local)).collect::<Vec<_>>(), [("umbratic/good", true)]);
    assert_eq!(readies.load(std::sync::atomic::Ordering::Relaxed), 1);

    // A file whose checksum is not the published one is not kept.
    local.download("bad").unwrap();
    until("the failed download", || state(&local, "bad").state != LocalState::Downloading).await;
    let bad = state(&local, "bad");
    assert_eq!(bad.state, LocalState::Failed);
    assert!(bad.error.unwrap().contains("checksum"));
    assert!(!root.join("models/bad/m.gguf").exists() && !root.join("models/bad/m.gguf.part").exists());
    assert_eq!(local.ready_models().len(), 1);

    local.remove("good").await.unwrap();
    assert_eq!(state(&local, "good").state, LocalState::Absent);
    assert!(!root.join("models/good").exists() && root.join("engines/llama-b1").is_dir());
    assert!(local.ready_models().is_empty());
    assert!(local.download("nothing").is_err());
}

/// When Umbratic comes with a newer engine than the one a downloaded model ran on, it is fetched as Umbratic opens,
/// and the model stays ready on it; the earlier engine's folder goes.
#[tokio::test]
async fn a_newer_engine_umbratic_comes_with_is_fetched_for_the_models_here() {
    if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    script(&source.join("pack/llama-b3/llama-server"), "#!/bin/sh\n");
    let archive = source.join("llama-b3-bin-macos-arm64.tar.gz");
    assert!(std::process::Command::new("/usr/bin/tar")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(source.join("pack"))
        .arg("llama-b3")
        .status()
        .unwrap()
        .success());
    let bytes = std::fs::read(&archive).unwrap();
    let model = Entry {
        id: "m".into(),
        name: "M".into(),
        size: 0,
        memory: 0,
        context: 4096,
        output: 1024,
        weights: 0,
        kv_token: 0,
        four_bit: true,
        streams: false,
        experts: 0,
        source: Source::Gguf { files: Vec::new() },
    };
    let catalog = Catalog {
        engine: LocalEngine::Llamacpp,
        release: Release { name: "llama-b3".into(), url: url(&archive), size: bytes.len() as u64, sha256: sha(&bytes) },
        models: vec![model],
    };
    let root = dir.path().join("local");
    script(&root.join("engines/llama-b1/llama-server"), "#!/bin/sh\n");
    std::fs::write(root.join("engines/llama-b1").join(READY), "").unwrap();
    std::fs::create_dir_all(root.join("models/m")).unwrap();
    std::fs::write(root.join("models/m").join(READY), "").unwrap();

    let local = Local::new(root.clone(), Some(catalog));
    until("the engine", || !local.list().engine.unwrap().updating).await;
    let listed = local.list();
    assert!(listed.engine_ready && listed.engine.unwrap().error.is_none());
    assert_eq!(listed.models[0].state, LocalState::Ready);
    assert!(root.join("engines/llama-b3/llama-server").is_file() && !root.join("engines/llama-b1").exists());
}

/// The engine is brought up to the newest release its makers publish, which for llama.cpp a numbered release names
/// by its build: asked, fetched, checked, used from then on and on the next start, and left again for the one
/// Umbratic comes with. A release whose archive is not what its makers say of it is not used.
#[tokio::test]
async fn the_engine_is_brought_up_to_date_and_back() {
    if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let pack = |build: &str| {
        script(&source.join(format!("pack/llama-{build}/llama-server")), "#!/bin/sh\n");
        let archive = source.join(format!("llama-{build}-bin-macos-arm64.tar.gz"));
        let packed = std::process::Command::new("/usr/bin/tar")
            .arg("-czf")
            .arg(&archive)
            .arg("-C")
            .arg(source.join("pack"))
            .arg(format!("llama-{build}"))
            .status()
            .unwrap();
        assert!(packed.success());
        let bytes = std::fs::read(&archive).unwrap();
        (archive, bytes.len() as u64, sha(&bytes))
    };
    let (old, old_size, old_sha) = pack("b1");
    let (new, new_size, new_sha) = pack("b3");
    let catalog = || Catalog {
        engine: LocalEngine::Llamacpp,
        release: Release { name: "llama-b1".into(), url: url(&old), size: old_size, sha256: old_sha.clone() },
        models: Vec::new(),
    };
    let root = dir.path().join("local");
    let local = Local::new(root.clone(), Some(catalog()));
    let engine = |local: &Local| local.list().engine.unwrap();
    assert_eq!((engine(&local).version.as_str(), engine(&local).tested.as_str(), engine(&local).latest), ("b1", "b1", None));

    // Its makers cannot be asked: that is said, and nothing changes.
    let releases = source.join("api/repos/ggml-org/llama.cpp/releases");
    std::fs::create_dir_all(releases.join("tags")).unwrap();
    local.held().published = Some(url(&source.join("api")));
    local.check_engine();
    until("the check", || !engine(&local).checking).await;
    assert!(engine(&local).error.unwrap().contains("could not be looked up"));
    assert!(local.update_engine().is_ok() && !engine(&local).updating);

    // The newest release names its build in a file; the build has the archive, of a size and a SHA-256.
    std::fs::write(source.join("nightly-tag.txt"), "b3\n").unwrap();
    let asset =
        |name: &str, at: &Path, size: u64, sum: &str| json!({"name": name, "browser_download_url": url(at), "size": size, "digest": format!("sha256:{sum}")});
    std::fs::write(
        releases.join("latest"),
        json!({"tag_name": "v1.2.0", "assets": [asset("nightly-tag.txt", &source.join("nightly-tag.txt"), 3, &"0".repeat(64))]}).to_string(),
    )
    .unwrap();
    let build = |sum: &str| {
        json!({"tag_name": "b3", "assets": [asset("llama-b3-bin-win-vulkan-x64.zip", &old, old_size, &old_sha), asset("llama-b3-bin-macos-arm64.tar.gz", &new, new_size, sum)]}).to_string()
    };
    std::fs::write(releases.join("tags/b3"), build(&"0".repeat(64))).unwrap();
    local.check_engine();
    until("the check", || !engine(&local).checking).await;
    let found = engine(&local);
    assert_eq!((found.latest.as_deref(), found.newer, found.error), (Some("b3"), true, None));

    // An archive that is not the one its makers say is not kept, and the engine in use stays.
    local.update_engine().unwrap();
    until("the update", || !engine(&local).updating).await;
    assert!(engine(&local).error.unwrap().contains("checksum"));
    assert!(engine(&local).version == "b1" && !root.join("engines/llama-b3").exists() && !root.join(CHOSEN).exists());

    std::fs::write(releases.join("tags/b3"), build(&new_sha)).unwrap();
    local.check_engine();
    until("the check", || !engine(&local).checking).await;
    local.update_engine().unwrap();
    until("the update", || !engine(&local).updating).await;
    let updated = engine(&local);
    assert_eq!((updated.version.as_str(), updated.tested.as_str(), updated.newer, updated.error), ("b3", "b1", false, None));
    assert!(local.list().engine_ready && root.join("engines/llama-b3/llama-server").is_file());
    assert_eq!(local.engine_dir(), Some(root.join("engines/llama-b3")));

    // The next start uses it too, until Umbratic comes with one as new.
    drop(local);
    let local = Local::new(root.clone(), Some(catalog()));
    assert_eq!(engine(&local).version, "b3");
    drop(local);
    let newer = Catalog { release: Release { name: "llama-b3".into(), ..catalog().release }, ..catalog() };
    let local = Local::new(root.clone(), Some(newer));
    assert!(engine(&local).version == "b3" && !root.join(CHOSEN).exists() && root.join("engines/llama-b3").is_dir());
    drop(local);

    // Going back leaves the newer one's folder for the one Umbratic comes with.
    std::fs::write(root.join(CHOSEN), json!({"name": "llama-b3", "url": url(&new), "size": new_size, "sha256": new_sha}).to_string()).unwrap();
    let local = Local::new(root.clone(), Some(catalog()));
    assert_eq!(engine(&local).version, "b3");
    local.reset_engine().await.unwrap();
    assert!(engine(&local).version == "b1" && !root.join(CHOSEN).exists() && !root.join("engines/llama-b3").exists());
    // A record that names no engine's folder is not taken.
    std::fs::write(root.join(CHOSEN), json!({"name": "../../x", "url": "u", "size": 1, "sha256": "s"}).to_string()).unwrap();
    assert!(kept_release(&root).is_none());
}

/// Strata is offered for an NVIDIA card and for the AMD chips its Windows engines are built for, told by their PCI
/// ids or, for one Strata's table does not list, by their names; Intel's graphics and older Radeons keep llama.cpp.
#[test]
fn strata_is_offered_for_the_cards_it_runs_on() {
    let card = |vendor: u16, device: u16, name: &str| Adapter { vendor, device, name: name.into(), memory: 16 * GIB };
    assert_eq!(pci_ids(r"pci\ven_10de&dev_2684&subsys_16f310de"), Some((NVIDIA, 0x2684)));
    assert_eq!(pci_ids("ROOT\\BasicDisplay"), None);
    assert!(strata_runs(&[card(NVIDIA, 0x2684, "NVIDIA GeForce RTX 4090")]));
    assert!(strata_runs(&[card(AMD, 0x744C, "AMD Radeon RX 7900 XTX")]));
    assert!(strata_runs(&[card(AMD, 0x7550, "AMD Radeon RX 9070 XT")]));
    assert!(strata_runs(&[card(AMD, 0x1586, "AMD Radeon(TM) 8060S Graphics")]));
    // Not in Strata's table, but its name says an architecture Strata runs.
    assert!(strata_runs(&[card(AMD, 0x7499, "AMD Radeon RX 7600 XT")]));
    assert!(strata_runs(&[card(AMD, 0x150F, "AMD Radeon 890M Graphics")]));
    // An integrated Radeon of an architecture Strata has no Windows engine for, an RX 6500, and Intel.
    assert!(!strata_runs(&[card(AMD, 0x15BF, "AMD Radeon 780M Graphics")]));
    assert!(!strata_runs(&[card(AMD, 0x743F, "AMD Radeon RX 6500 XT")]));
    assert!(!strata_runs(&[card(0x8086, 0xE20B, "Intel(R) Arc(TM) B580 Graphics"), card(0x8086, 0x7D55, "Intel(R) Arc(TM) Graphics")]));
    assert!(!strata_runs(&[]));
    // One card Strata runs among others is enough.
    assert!(strata_runs(&[card(0x8086, 0x7D55, "Intel(R) UHD Graphics"), card(NVIDIA, 0x28E0, "NVIDIA GeForce RTX 4060 Laptop GPU")]));
}

/// The archive of a release is picked by this computer, and taken only with a size and a SHA-256 from GitHub.
#[test]
fn a_published_release_is_read() {
    let names =
        ["SHA256SUMS", "splash-1.9.0-arm64-macos26.tar.gz", "splash-1.9.0-arm64-macos27.tar.gz", "splash-1.9.0-arm64-macos26.tar.gz.sha256", "Splash.dmg"];
    assert_eq!(splash_asset(names.into_iter(), "1.9.0", 27), Some("splash-1.9.0-arm64-macos27.tar.gz"));
    assert_eq!(splash_asset(names.into_iter(), "1.9.0", 26), Some("splash-1.9.0-arm64-macos26.tar.gz"));
    assert_eq!(splash_asset(names.into_iter(), "1.9.0", 15), None);
    let strata = [
        "Strata-0.2.35-windows-x64-setup.exe",
        "strata-control-0.1.85-macos-arm64.tar.gz",
        "strata-control-0.1.85-windows-x86_64.zip",
        "strata-engine-0.1.85-windows-x86_64-cuda-cuda13.tar.gz",
    ];
    assert_eq!(strata_asset(strata.into_iter()), Some(("strata-control-0.1.85-windows-x86_64.zip", "0.1.85")));
    assert_eq!(strata_asset(["strata-control-..-windows-x86_64.zip", "strata-control-1.x-windows-x86_64.zip"].into_iter()), None);
    assert!(later(version(&Release { name: "strata-0.1.85".into(), ..strata_release() }), version(&strata_release())));
    assert_eq!(llama_asset("b9", "windows", "x86_64").as_deref(), Some("llama-b9-bin-win-vulkan-x64.zip"));
    assert_eq!(llama_asset("b9", "windows", "aarch64").as_deref(), Some("llama-b9-bin-win-cpu-arm64.zip"));
    assert_eq!(llama_asset("b9", "linux", "x86_64").as_deref(), Some("llama-b9-bin-ubuntu-x64.tar.gz"));
    assert_eq!(llama_asset("b9", "macos", "x86_64"), None);
    assert!(later("b13368", "b13361") && !later("b13361", "b13361") && later("1.10.0", "1.8.2") && !later("1.8.2", "1.8.2"));
    assert!(is_build("b13368") && !is_build("v1.2.0") && !is_build("b") && !is_build("b1x"));

    let sum = "8C".repeat(32);
    let said =
        |url: &str, digest: Value| json!({"tag_name": "1.9.0", "assets": [{"name": "a.tar.gz", "browser_download_url": url, "size": 9, "digest": digest}]});
    let read = |said: &Value, from: &str| published(said, "splash-1.9.0".into(), from, |name| name == "a.tar.gz");
    let release = read(&said("https://github.com/incoai/splash/releases/download/1.9.0/a.tar.gz", json!(format!("sha256:{sum}"))), GITHUB).unwrap();
    assert_eq!((release.name.as_str(), release.size, release.sha256), ("splash-1.9.0", 9, sum.to_lowercase()));
    // Not from elsewhere, not a file of this computer, and not without the SHA-256 to check it against.
    assert!(read(&said("https://example.com/a.tar.gz", json!(format!("sha256:{sum}"))), GITHUB).is_err());
    assert!(read(&said("file:///etc/a.tar.gz", json!(format!("sha256:{sum}"))), GITHUB).is_err());
    assert!(read(&said("https://github.com/a.tar.gz", Value::Null), GITHUB).is_err());
    assert!(read(&said("https://github.com/a.tar.gz", json!("sha256:abc")), GITHUB).is_err());
    assert!(read(&json!({"assets": []}), GITHUB).unwrap_err().contains("no download for this computer"));
    assert_eq!(tag_of(&json!({"tag_name": "1.9.0"})), Ok("1.9.0"));
    assert!(tag_of(&json!({"tag_name": "../x"})).is_err() && tag_of(&json!({"tag_name": "a/b"})).is_err() && tag_of(&json!({})).is_err());
}

/// A stand-in for llama-server and Splash's server: it answers once loaded, and writes down how it was started.
const FAKE_SERVER: &str = r#"#!/usr/bin/python3 -I
import http.server, json, os, sys, time
args = sys.argv[1:]
port = int(args[args.index('--port') + 1])
here = os.path.dirname(os.path.abspath(__file__))
with open(os.path.join(here, 'started.log'), 'a') as log:
    log.write(json.dumps({'pid': os.getpid(), 'args': args, 'cwd': os.getcwd(), 'env': dict(os.environ)}) + '\n')
began = time.time()
class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_GET(self):
        loaded = time.time() - began > 0.3
        body = {'/health': {'status': 'ok'}, '/ready': {'status': 'ready'}, '/status': {'capabilities': {'max_context_tokens': 2048}}}.get(self.path)
        if not loaded or body is None:
            self.send_response(503); self.end_headers(); return
        data = json.dumps(body).encode()
        self.send_response(200); self.send_header('Content-Length', str(len(data))); self.end_headers(); self.wfile.write(data)
http.server.HTTPServer(('127.0.0.1', port), Handler).serve_forever()
"#;

/// A stand-in for Strata's Control: `strata.py` says whether an engine is installed and installs one, `setup.py`
/// installs a model as Strata's does, telling it in JSON lines, and `serve/server.py` answers at once and says it
/// has loaded a moment later. Each writes down how it was started.
const FAKE_STRATA: &str = r#"import json, os, sys, time
here = os.path.dirname(os.path.abspath(__file__))
if os.path.basename(here) == 'serve':
    here = os.path.dirname(here)
args = sys.argv[1:]
with open(os.path.join(here, 'ran.log'), 'a') as log:
    log.write(json.dumps({'program': os.path.basename(__file__), 'args': args, 'cwd': os.getcwd(), 'env': dict(os.environ)}) + '\n')
def say(**said):
    print(json.dumps(dict(schema_version=1, **said)), flush=True)
engine = os.path.join(os.environ['STRATA_COMPONENTS_DIR'], 'engine', 'ok')
name = os.path.basename(__file__)
if name == 'strata.py' and args[:2] == ['components', 'engine']:
    print(json.dumps({'schema_version': 1, 'ok': os.path.exists(engine)}))
    sys.exit(0 if os.path.exists(engine) else 5)
elif name == 'strata.py' and args[0] == 'update':
    say(event='progress', phase='download', component='engine', label='strata-engine', done=500, total=1000)
    os.makedirs(os.path.dirname(engine), exist_ok=True)
    open(engine, 'w').close()
    say(event='progress', phase='download', component='engine', label='strata-engine', done=1000, total=1000)
    say(ok=True, results=[{'component': 'engine', 'status': 'installed', 'changed': True}], exit_code=0)
elif name == 'setup.py':
    model = args[args.index('--model') + 1]
    data = args[args.index('--data-dir') + 1]
    say(event='step', n=1, title='Download')
    if model == 'Ultra':
        say(event='error', message='There is not enough room on the disk.', hint='Free 41 GB and try again.', exit_code=3, kind='no_space')
        sys.exit(3)
    folder = os.path.join(data, 'models', 'qwen4-35b-a3b')
    os.makedirs(folder, exist_ok=True)
    with open(os.path.join(folder, model + '.strata'), 'wb') as pack:
        pack.write(b'x' * 2000)
    say(event='progress', label=model + '.strata', done_bytes=2000, total_bytes=2000)
    say(event='progress', label='Verifying ' + model + '.strata', done_bytes=2000, total_bytes=2000)
    config = os.path.join(os.environ['STRATA_INSTALL_DIR'], 'strata-qwen4-35b-a3b-' + model.lower() + '.json')
    with open(config, 'w') as made:
        json.dump({'model_name': 'qwen4-35b-a3b', 'args': ['--context', args[args.index('--context') + 1]]}, made)
    say(event='done', exit_code=0, run_config=config)
elif name == 'server.py':
    import http.server
    port = int(args[args.index('--port') + 1])
    began = time.time()
    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *a): pass
        def do_GET(self):
            body = {'/health': {'status': 'ok', 'loaded': time.time() - began > 0.3, 'max_context': 65536, 'service': 'strata'}}.get(self.path)
            if body is None:
                self.send_response(404); self.end_headers(); return
            data = json.dumps(body).encode()
            self.send_response(200); self.send_header('Content-Length', str(len(data))); self.end_headers(); self.wfile.write(data)
    http.server.HTTPServer(('127.0.0.1', port), Handler).serve_forever()
"#;

/// On Windows with a graphics card Strata runs on, Strata's Control is fetched once and checked, installs the
/// engine for the card once, and installs each model with its setup into the model's own folder, with all Strata
/// keeps of its own in Umbratic's folder; what its setup says of a failure is what the row says. The model is then
/// served by Strata's server, offline, from the configuration its setup wrote, once its health says it has loaded.
/// A GGUF of the person's own is not run.
#[tokio::test]
async fn strata_installs_its_engine_and_models_then_serves() {
    if !Path::new("/usr/bin/python3").exists() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let pack = source.join("pack");
    script(&pack.join("python/bin/python3"), "#!/bin/sh\nexec /usr/bin/python3 -I \"$@\"\n");
    for program in ["strata.py", "setup.py", "serve/server.py"] {
        std::fs::create_dir_all(pack.join(program).parent().unwrap()).unwrap();
        std::fs::write(pack.join(program), FAKE_STRATA).unwrap();
    }
    // Strata's archive holds its files with no folder around them.
    let archive = source.join("strata-control-0.1.84-windows-x86_64.zip");
    let packed = std::process::Command::new("/usr/bin/tar")
        .arg("-czf")
        .arg(&archive)
        .arg("-C")
        .arg(&pack)
        .args(["python", "strata.py", "setup.py", "serve"])
        .status()
        .unwrap();
    assert!(packed.success());
    let bytes = std::fs::read(&archive).unwrap();
    let release = Release { name: "strata-0.1.84".into(), url: url(&archive), size: bytes.len() as u64, sha256: sha(&bytes) };
    let root = dir.path().join("local");
    let local = Local::new(root.clone(), Some(Catalog { engine: LocalEngine::Strata, release, models: strata_models() }));
    local.held().graphics = Some(16 * GIB);

    // What is offered: the three packs, recommended by the card each is made for, with selectable contexts up to 128K.
    let compact = state(&local, "qwen4-35b-a3b-compact");
    assert_eq!(
        (compact.name.as_str(), compact.fit, compact.contexts.clone(), compact.kvs.clone()),
        ("Qwen4 35B A3B Compact", LocalFit::Good, vec![16_384, 32_768, 65_536, STRATA_CONTEXT], vec![8])
    );
    assert_eq!(state(&local, "qwen4-35b-a3b-ultra").fit, LocalFit::Slow);
    local.held().graphics = Some(4 * GIB);
    assert_eq!(state(&local, "qwen4-35b-a3b-compact").fit, LocalFit::None);
    assert!(local.download("qwen4-35b-a3b-compact").unwrap_err().contains("at least 6 GB"));
    local.held().graphics = Some(16 * GIB);

    local.download("qwen4-35b-a3b-compact").unwrap();
    until("the install", || state(&local, "qwen4-35b-a3b-compact").state != LocalState::Downloading).await;
    let compact = state(&local, "qwen4-35b-a3b-compact");
    assert_eq!((compact.state, compact.error), (LocalState::Ready, None));
    let control = root.join("engines/strata-0.1.84");
    assert!(control.join("setup.py").is_file() && control.join(READY).is_file());
    let model_dir = root.join("models/qwen4-35b-a3b-compact");
    assert!(model_dir.join("models/qwen4-35b-a3b/Compact.strata").is_file() && model_dir.join("strata-qwen4-35b-a3b-compact.json").is_file());
    let ran = started(&control.join("ran.log"));
    let programs: Vec<(&str, &str)> = ran.iter().map(|run| (run["program"].as_str().unwrap(), run["args"][0].as_str().unwrap())).collect();
    assert_eq!(programs, [("strata.py", "components"), ("strata.py", "update"), ("setup.py", "--yes")]);
    let update: Vec<&str> = ran[1]["args"].as_array().unwrap().iter().map(|arg| arg.as_str().unwrap()).collect();
    assert_eq!(update, ["update", "--output", "jsonl", "--no-control", "--want-engine", "--yes"]);
    let setup: Vec<&str> = ran[2]["args"].as_array().unwrap().iter().map(|arg| arg.as_str().unwrap()).collect();
    assert_eq!(
        setup,
        [
            "--yes",
            "--no-start",
            "--output",
            "jsonl",
            "--family",
            "qwen4-35b-a3b",
            "--model",
            "Compact",
            "--data-dir",
            model_dir.to_str().unwrap(),
            "--context",
            "131072"
        ]
    );
    // Strata keeps all of its own in Umbratic's folder, and may download only while it installs.
    let env = &ran[2]["env"];
    assert_eq!(env["STRATA_COMPONENTS_DIR"], root.join("strata/components").to_str().unwrap());
    assert_eq!(env["LOCALAPPDATA"], root.join("strata/local").to_str().unwrap());
    assert_eq!(env["STRATA_INSTALL_DIR"], model_dir.to_str().unwrap());
    assert_eq!(ran[2]["cwd"], std::fs::canonicalize(&control).unwrap().to_str().unwrap());
    assert!(env.get("STRATA_NO_ACQUIRE").is_none() && ran[0]["env"]["STRATA_NO_ACQUIRE"] == "1");

    // The engine is here now: the next model is installed without it.
    local.download("qwen4-35b-a3b-balanced").unwrap();
    until("the second install", || state(&local, "qwen4-35b-a3b-balanced").state != LocalState::Downloading).await;
    assert_eq!(state(&local, "qwen4-35b-a3b-balanced").state, LocalState::Ready);
    let programs: Vec<String> = started(&control.join("ran.log")).iter().map(|run| run["args"][0].as_str().unwrap().to_owned()).collect();
    assert_eq!(programs[3..], ["components", "--yes"]);

    // What setup says of a failure is what the row says.
    local.download("qwen4-35b-a3b-ultra").unwrap();
    until("the failed install", || state(&local, "qwen4-35b-a3b-ultra").state != LocalState::Downloading).await;
    let ultra = state(&local, "qwen4-35b-a3b-ultra");
    assert_eq!(ultra.state, LocalState::Failed);
    assert_eq!(ultra.error.as_deref(), Some("Strata could not install the model: There is not enough room on the disk. Free 41 GB and try again."));

    // Served from its configuration, offline, once its health says it has loaded.
    let lease = local.lease("qwen4-35b-a3b-compact", |_: &str| {}).await.unwrap();
    assert_eq!((lease.context, lease.efforts.clone()), (65_536, vec!["none".to_owned(), "low".into(), "medium".into(), "high".into()]));
    let served = started(&control.join("ran.log")).into_iter().find(|run| run["program"] == "server.py").unwrap();
    let args: Vec<&str> = served["args"].as_array().unwrap().iter().map(|arg| arg.as_str().unwrap()).collect();
    let config = model_dir.join("strata-qwen4-35b-a3b-compact.json");
    assert_eq!(args, ["--engine", "strata", "--config", config.to_str().unwrap(), "--host", "127.0.0.1", "--port", &lease.port.to_string(), "--offline"]);
    assert_eq!(served["env"]["STRATA_NO_ACQUIRE"], "1");
    drop(lease);
    local.unload("qwen4-35b-a3b-compact").await.unwrap();

    // A GGUF of the person's own is not run by Strata.
    std::fs::write(source.join("mine.gguf"), b"GGUF").unwrap();
    assert_eq!(local.import(&source.join("mine.gguf")).unwrap_err(), STRATA_OWN);
}

fn started(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path).unwrap_or_default().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

/// One server at a time: turns on its model share it, a turn on another model waits for them to end and replaces it,
/// and it stops once idle.
#[tokio::test]
async fn one_server_at_a_time() {
    if !Path::new("/usr/bin/python3").exists() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("local");
    let engine = root.join("engines/llama-b1");
    script(&engine.join("llama-server"), FAKE_SERVER);
    std::fs::write(engine.join(READY), b"").unwrap();
    let entry = |id: &str| Entry {
        id: id.into(),
        name: id.to_uppercase(),
        size: 1,
        memory: 0,
        context: 4096,
        output: 1024,
        weights: 0,
        kv_token: 0,
        four_bit: true,
        streams: false,
        experts: 0,
        source: Source::Gguf { files: vec![File { url: String::new(), name: format!("{id}.gguf"), size: 1, sha256: String::new() }] },
    };
    for id in ["a", "b"] {
        std::fs::create_dir_all(root.join("models").join(id)).unwrap();
        std::fs::write(root.join("models").join(id).join(READY), b"").unwrap();
    }
    let release = Release { name: "llama-b1".into(), url: String::new(), size: 1, sha256: String::new() };
    let local = Local::with_idle(
        root.clone(),
        Some(Catalog { engine: LocalEngine::Llamacpp, release, models: vec![entry("a"), entry("b")] }),
        Duration::from_millis(400),
    );

    let mut notes = Vec::new();
    let first = local.lease("a", |note: &str| notes.push(note.to_owned())).await.unwrap();
    assert_eq!(notes, ["Loading the model"]);
    let second = local.lease("a", |_: &str| {}).await.unwrap();
    assert_eq!(first.port, second.port);
    assert_eq!(local.serving(), Some(("a".to_owned(), first.port, 2)));
    let log = engine.join("started.log");
    let runs = started(&log);
    assert_eq!(runs.len(), 1);
    let args: Vec<&str> = runs[0]["args"].as_array().unwrap().iter().map(|arg| arg.as_str().unwrap()).collect();
    assert_eq!(args[..2], ["-m", root.join("models/a/a.gguf").to_str().unwrap()]);
    assert!(args.windows(2).any(|pair| pair == ["--host", "127.0.0.1"]) && args.contains(&"--offline") && args.windows(2).any(|pair| pair == ["--alias", "a"]));
    assert_eq!(runs[0]["env"]["PATH"], "/usr/bin:/bin:/usr/sbin:/sbin");
    assert!(runs[0]["env"].get("HF_TOKEN").is_none() && runs[0]["env"].get("HTTPS_PROXY").is_none());
    let a_pid = runs[0]["pid"].as_u64().unwrap() as u32;

    // A turn on another model waits for both turns on this one.
    let waiting = local.clone();
    let other = tokio::spawn(async move {
        let mut notes = Vec::new();
        let lease = waiting.lease("b", |note: &str| notes.push(note.to_owned())).await.unwrap();
        (lease.port, notes, lease)
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!other.is_finished());
    drop(first);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!other.is_finished());
    drop(second);
    let (port, notes, lease) = other.await.unwrap();
    assert_eq!(notes, ["Waiting for the model", "Loading the model"]);
    assert_eq!(local.serving().map(|(id, _, users)| (id, users)), Some(("b".to_owned(), 1)));
    assert!(!alive(a_pid), "the server of the other model is stopped");
    let b_pid = started(&log)[1]["pid"].as_u64().unwrap() as u32;
    assert!(alive(b_pid) && port != 0);

    // The list says which model is loaded and whether a turn uses it, and one in use is not unloaded.
    let active = serde_json::to_value(state(&local, "b")).unwrap();
    assert_eq!(active["loaded"], true);
    assert_eq!(active["inUse"], true);
    assert!(active.get("run").is_none() && !state(&local, "a").run.loaded);
    assert!(local.unload("b").await.unwrap_err().contains("is answering"));
    assert!(local.unload_engine().await.unwrap_err().contains("is answering"));
    assert!(alive(b_pid));

    // Idle, it stops.
    drop(lease);
    assert!(state(&local, "b").run.loaded && !state(&local, "b").run.in_use);
    until("the idle stop", || local.serving().is_none()).await;
    until("the server to end", || !alive(b_pid)).await;
    assert!(!root.join(SERVER).exists() && !state(&local, "b").run.loaded);

    // Unloaded as asked, it stops at once; one that is not loaded is left as it is.
    drop(local.lease("a", |_: &str| {}).await.unwrap());
    let a_again = started(&log)[2]["pid"].as_u64().unwrap() as u32;
    local.unload("b").await.unwrap();
    assert!(state(&local, "a").run.loaded && alive(a_again));
    local.unload("a").await.unwrap();
    assert!(local.serving().is_none() && !state(&local, "a").run.loaded && !alive(a_again) && !root.join(SERVER).exists());

    // Unloading the inference engine stops whichever model is loaded without naming its id.
    drop(local.lease("a", |_: &str| {}).await.unwrap());
    let a_third = started(&log)[3]["pid"].as_u64().unwrap() as u32;
    assert!(state(&local, "a").run.loaded && alive(a_third));
    local.unload_engine().await.unwrap();
    assert!(local.serving().is_none() && !state(&local, "a").run.loaded && !alive(a_third) && !root.join(SERVER).exists());
}

/// Splash downloads a model by starting as it would serve it, online, into the model's own HOME; it is stopped as it
/// starts to load, by when it has installed the model. Its server then starts offline.
#[tokio::test]
async fn splash_installs_then_serves_offline() {
    if !Path::new("/usr/bin/python3").exists() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("local");
    let engine = root.join("engines/splash-1");
    script(&engine.join("python/bin/python3"), "#!/bin/sh\nexec /usr/bin/python3 \"$@\"\n");
    let launcher = r#"
import json, os, sys, time
args = sys.argv[1:]
port = int(args[args.index('--port') + 1])
if '--offline' in args:
    sys.argv = [os.path.join(os.getcwd(), 'install', 'server.py')] + args
    exec(open(sys.argv[0]).read())
else:
    runtime = os.path.join(os.environ['HOME'], 'Library/Application Support/Splash/runtime')
    os.makedirs(runtime, exist_ok=True)
    print('Fetching 1 file(s), 0.30 GB, from org/model@abc; cached files are reused.', flush=True)
    print('Downloading org/model: 0.15 of 0.30 GB (50%)', flush=True)
    time.sleep(1.2)
    print('Downloading org/model: 0.30 of 0.30 GB (100%)', flush=True)
    hub = os.path.join(os.environ['HOME'], '.cache/huggingface/hub')
    os.makedirs(hub, exist_ok=True)
    open(os.path.join(hub, 'blob'), 'w').write('x' * 1000)
    json.dump({'pid': os.getpid(), 'phase': 'loading'}, open(os.path.join(runtime, f'serve-{port}.json'), 'w'))
    time.sleep(60)
"#;
    script(&engine.join("install/launcher.py"), launcher);
    script(&engine.join("install/server.py"), &FAKE_SERVER.replace("os.path.dirname(os.path.abspath(__file__))", "os.getcwd()"));
    let entry = Entry {
        id: "m".into(),
        name: "M".into(),
        size: 300_000_000,
        memory: 0,
        context: 4096,
        output: 1024,
        weights: 0,
        kv_token: 0,
        four_bit: true,
        streams: false,
        experts: 0,
        source: Source::Splash { model: "org/model:Q4".into(), revision: None },
    };
    let release = Release { name: "splash-1".into(), url: String::new(), size: 1, sha256: String::new() };
    std::fs::write(engine.join(READY), b"").unwrap();
    let local = Local::new(root.clone(), Some(Catalog { engine: LocalEngine::Splash, release, models: vec![entry] }));
    local.download("m").unwrap();
    let mut seen = 0;
    until("the install", || {
        let model = state(&local, "m");
        if model.state == LocalState::Downloading && model.step == Some(LocalStep::Model) {
            seen = seen.max(model.done);
        }
        model.state != LocalState::Downloading
    })
    .await;
    let model = state(&local, "m");
    assert_eq!((model.state, model.error), (LocalState::Ready, None));
    assert!(seen >= 150_000_000, "progress was told: {seen}");
    assert!(root.join("models/m/home/.cache/huggingface/hub/blob").is_file());

    let lease = local.lease("m", |_: &str| {}).await.unwrap();
    // Splash serves the context this Mac's memory holds.
    assert_eq!((lease.context, lease.output), (2048, 512));
    let runs = started(&engine.join("started.log"));
    let args: Vec<&str> = runs[0]["args"].as_array().unwrap().iter().map(|arg| arg.as_str().unwrap()).collect();
    assert!(
        args.contains(&"--offline")
            && args.windows(2).any(|pair| pair == ["--served-model-name", "m"])
            && args.windows(2).any(|pair| pair == ["--host", "127.0.0.1"])
    );
    let home = root.join("models/m/home");
    assert_eq!(runs[0]["env"]["HOME"], home.to_str().unwrap());
    assert_eq!(runs[0]["env"]["CFFIXED_USER_HOME"], home.to_str().unwrap());
    assert_eq!(runs[0]["env"]["HF_HUB_OFFLINE"], "1");
    assert_eq!(runs[0]["cwd"].as_str().map(|cwd| std::fs::canonicalize(cwd).unwrap()), Some(std::fs::canonicalize(&engine).unwrap()));
    let pid = runs[0]["pid"].as_u64().unwrap() as u32;

    // In use, it cannot be removed; once the turn ended, removing it stops its server.
    assert!(local.remove("m").await.is_err());
    drop(lease);
    local.remove("m").await.unwrap();
    until("the server to end", || !alive(pid)).await;
    assert!(!root.join("models/m").exists());
}

/// A download that stalls is started again; one that got further starts its count anew, and one that stalls
/// `STALL_RESTARTS` times in a row without getting further fails.
#[tokio::test]
async fn stalled_downloads_start_again_until_they_give_up() {
    let tries = |script: Vec<Try>| {
        let script = Arc::new(Mutex::new(std::collections::VecDeque::from(script)));
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (left, counted) = (script.clone(), count.clone());
        let attempt = move || {
            let next = left.lock().unwrap().pop_front().expect("no more tries");
            counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            std::future::ready(next)
        };
        (attempt, count)
    };
    let stalled = |got_further| Try::Stalled { got_further };
    let (attempt, count) = tries(vec![stalled(false), stalled(true), stalled(false), stalled(false), Try::Done(Ok(()))]);
    assert_eq!(restarting(attempt).await, Ok(()));
    assert_eq!(count.load(std::sync::atomic::Ordering::Relaxed), 5);
    let (attempt, count) = tries(vec![stalled(false), stalled(false), stalled(false), Try::Done(Ok(()))]);
    assert!(restarting(attempt).await.unwrap_err().contains("stopped getting further"));
    assert_eq!(count.load(std::sync::atomic::Ordering::Relaxed), STALL_RESTARTS as usize);
    let (attempt, _) = tries(vec![stalled(true), Try::Done(Err("damaged".into()))]);
    assert_eq!(restarting(attempt).await, Err("damaged".to_owned()));
}

/// A file whose download hangs part way, as a request the network left hanging does, is fetched again from where
/// its part ends, and kept whole. The stand-in source is a pipe that sends a part and then nothing; the whole file
/// takes its place while the first try hangs on it.
#[tokio::test]
async fn a_hanging_file_download_starts_again() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("m.gguf");
    let data: Vec<u8> = (0..800).flat_map(|_| 0..=255u8).collect();
    let whole = dir.path().join("whole");
    std::fs::write(&whole, &data).unwrap();
    let fifo = std::ffi::CString::new(source.to_str().unwrap()).unwrap();
    // SAFETY: makes a named pipe at a path of this test's own folder.
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    let (pipe, part_of) = (source.clone(), data[..50_000].to_vec());
    let feeder = std::thread::spawn(move || {
        use std::io::Write;
        let mut writer = std::fs::OpenOptions::new().write(true).open(&pipe).unwrap();
        writer.write_all(&part_of).unwrap();
        writer.flush().unwrap();
        std::fs::rename(&whole, &pipe).unwrap();
        // Held open and silent: the reader waits for more that does not come.
        std::thread::sleep(Duration::from_secs(8));
    });
    let root = dir.path().join("local");
    let local = Local::with_limits(root.clone(), None, IDLE, Duration::from_millis(1500));
    let part = root.join("m.gguf.part");
    std::fs::create_dir_all(&root).unwrap();
    let size = data.len() as u64;
    let fetched = tokio::time::timeout(
        Duration::from_secs(30),
        local.curl("m", &FetchTarget { url: &url(&source), part: &part, size }, |done| Progress { done, total: size, step: Some(LocalStep::Model) }),
    )
    .await
    .expect("a hanging download was not started again");
    assert_eq!(fetched, Ok(()));
    assert_eq!(std::fs::read(&part).unwrap(), data);
    feeder.join().unwrap();
}

/// Splash getting no further is stopped and started again, and goes on from what it fetched; one that never gets
/// further fails after `STALL_RESTARTS` tries, with a plain reason, and leaves no installer running.
#[tokio::test]
async fn a_stalled_splash_install_starts_again() {
    if !Path::new("/usr/bin/python3").exists() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("local");
    let engine = root.join("engines/splash-1");
    script(&engine.join("python/bin/python3"), "#!/bin/sh\nexec /usr/bin/python3 \"$@\"\n");
    // Each start writes its pid down beside the HOME it runs with, where it is not taken for progress; the first two
    // of model "slow" fetch a little then hang, the third finishes. Model "stuck" never fetches anything.
    let launcher = r#"
import json, os, sys, time
args = sys.argv[1:]
port = int(args[args.index('--port') + 1])
model = args[args.index('--model') + 1]
home = os.environ['HOME']
log = os.path.join(os.path.dirname(home), 'starts.log')
open(log, 'a').write(f'{os.getpid()}\n')
starts = len(open(log).read().split())
if model.startswith('org/slow'):
    hub = os.path.join(home, '.cache/huggingface/hub')
    os.makedirs(hub, exist_ok=True)
    open(os.path.join(hub, f'part{starts}'), 'w').write('x' * 1000)
    if starts >= 3:
        runtime = os.path.join(home, 'Library/Application Support/Splash/runtime')
        os.makedirs(runtime, exist_ok=True)
        json.dump({'pid': os.getpid(), 'phase': 'loading'}, open(os.path.join(runtime, f'serve-{port}.json'), 'w'))
time.sleep(60)
"#;
    script(&engine.join("install/launcher.py"), launcher);
    std::fs::write(engine.join(READY), b"").unwrap();
    let entry = |id: &str| Entry {
        id: id.into(),
        name: id.to_uppercase(),
        size: 10_000,
        memory: 0,
        context: 4096,
        output: 1024,
        weights: 0,
        kv_token: 0,
        four_bit: true,
        streams: false,
        experts: 0,
        source: Source::Splash { model: format!("org/{id}:Q4"), revision: None },
    };
    let release = Release { name: "splash-1".into(), url: String::new(), size: 1, sha256: String::new() };
    let local = Local::with_limits(
        root.clone(),
        Some(Catalog { engine: LocalEngine::Splash, release, models: vec![entry("slow"), entry("stuck")] }),
        IDLE,
        Duration::from_millis(1500),
    );
    let starts = |id: &str| -> Vec<u32> {
        std::fs::read_to_string(root.join("models").join(id).join("starts.log"))
            .unwrap_or_default()
            .split_whitespace()
            .map(|pid| pid.parse().unwrap())
            .collect()
    };

    local.download("slow").unwrap();
    let mut recorded = false;
    until("the install", || {
        recorded |= root.join("models/slow").join(INSTALLER).is_file();
        state(&local, "slow").state != LocalState::Downloading
    })
    .await;
    let slow = state(&local, "slow");
    assert_eq!((slow.state, slow.error), (LocalState::Ready, None));
    assert!(recorded, "the running installer was recorded");
    assert!(!root.join("models/slow").join(INSTALLER).exists());
    assert_eq!(starts("slow").len(), 3);
    assert!(starts("slow").iter().all(|&pid| !alive(pid)));

    local.download("stuck").unwrap();
    until("the failure", || state(&local, "stuck").state != LocalState::Downloading).await;
    let stuck = state(&local, "stuck");
    assert_eq!(stuck.state, LocalState::Failed);
    assert!(stuck.error.unwrap().contains("stopped getting further"));
    assert_eq!(starts("stuck").len(), STALL_RESTARTS as usize);
    until("the installers to end", || starts("stuck").iter().all(|&pid| !alive(pid))).await;
}

/// A cancelled install stops the installer with what it started; one a run of the engine left running is stopped
/// by the next, when it runs one of this folder's engines, and only then.
#[tokio::test]
async fn installers_are_stopped_on_cancel_and_after_a_crash() {
    if !Path::new("/usr/bin/python3").exists() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("local");
    let engine = root.join("engines/splash-1");
    script(&engine.join("python/bin/python3"), "#!/bin/sh\nexec /usr/bin/python3 \"$@\"\n");
    // It starts a child, as Splash's installer does, and both write their pids down.
    let launcher = r#"
import os, subprocess, sys, time
home = os.environ['HOME']
child = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'])
open(os.path.join(home, 'pids'), 'w').write(f'{os.getpid()} {child.pid}')
time.sleep(60)
"#;
    script(&engine.join("install/launcher.py"), launcher);
    std::fs::write(engine.join(READY), b"").unwrap();
    let entry = Entry {
        id: "m".into(),
        name: "M".into(),
        size: 10_000,
        memory: 0,
        context: 4096,
        output: 1024,
        weights: 0,
        kv_token: 0,
        four_bit: true,
        streams: false,
        experts: 0,
        source: Source::Splash { model: "org/m:Q4".into(), revision: None },
    };
    let release = Release { name: "splash-1".into(), url: String::new(), size: 1, sha256: String::new() };
    let catalog = Catalog { engine: LocalEngine::Splash, release, models: vec![entry] };
    let pids = |file: &Path| -> Vec<u32> { std::fs::read_to_string(file).unwrap_or_default().split_whitespace().map(|pid| pid.parse().unwrap()).collect() };

    // Cancelled: the installer and its child stop.
    let local = Local::new(root.clone(), Some(catalog.clone()));
    local.download("m").unwrap();
    let file = root.join("models/m/home/pids");
    until("the installer and its child", || pids(&file).len() == 2).await;
    let started = pids(&file);
    assert!(root.join("models/m").join(INSTALLER).is_file());
    local.cancel("m");
    until("the installer and its child to stop", || started.iter().all(|&pid| !alive(pid))).await;
    drop(local);

    // Left running by a run that ended without stopping it: the next run stops it, child too, and not a process
    // that is not one of this folder's engines.
    std::fs::remove_file(&file).unwrap();
    let mut left = std::process::Command::new(engine.join("python/bin/python3"));
    left.arg("-s").arg("-u").arg(engine.join("install/launcher.py")).env("HOME", root.join("models/m/home"));
    std::os::unix::process::CommandExt::process_group(&mut left, 0);
    let mut left = left.spawn().unwrap();
    until("the left installer and its child", || pids(&file).len() == 2).await;
    let orphaned = pids(&file);
    std::fs::write(root.join("models/m").join(INSTALLER), json!({"pid": orphaned[0]}).to_string()).unwrap();
    let mut stranger = std::process::Command::new("/bin/sleep").arg("60").spawn().unwrap();
    std::fs::create_dir_all(root.join("models/other")).unwrap();
    std::fs::write(root.join("models/other").join(INSTALLER), json!({"pid": stranger.id()}).to_string()).unwrap();

    let _next = Local::new(root.clone(), Some(catalog));
    let _ = left.wait();
    until("the left installer and its child to stop", || orphaned.iter().all(|&pid| !alive(pid))).await;
    assert!(alive(stranger.id()), "a process not of this folder's engines is left alone");
    assert!(!root.join("models/m").join(INSTALLER).exists() && !root.join("models/other").join(INSTALLER).exists());
    let _ = stranger.kill();
    let _ = stranger.wait();
}

/// The local models that are ready take the place of those listed before among OpenCode's, and leave its own.
#[test]
fn ready_models_join_opencodes_own() {
    let model =
        |id: &str, local: bool| Model { id: id.into(), label: id.into(), efforts: Vec::new(), context_window: None, fast: false, default: false, local };
    let mut opencode = Provider {
        id: ProviderId::OpenCode,
        name: "OpenCode".into(),
        agent: String::new(),
        cli: "opencode".into(),
        installed: true,
        version: None,
        newer: None,
        connection: ProviderConnection { signed_in: false, free_only: false, was_connected: false },
        models: Vec::new(),
        install: String::new(),
        sign_in: String::new(),
        capabilities: ProviderCapabilities { can_sign_in: false, can_sign_out: false, tells_limits: false },
        account: None,
        plan_link: None,
        busy: None,
        link: None,
        needs_code: false,
        sign_in_code: None,
        error: None,
        limits: Vec::new(),
        goal: None,
        limited_until: None,
    };
    list_ready(&mut opencode, vec![model("umbratic/m", true)]);
    assert_eq!(opencode.models, vec![model("umbratic/m", true)]);
    list_ready(&mut opencode, Vec::new());
    assert!(opencode.models.is_empty());

    opencode.models = vec![model("openai/gpt", false)];
    list_ready(&mut opencode, vec![model("umbratic/m", true)]);
    list_ready(&mut opencode, Vec::new());
    assert_eq!(opencode.models, vec![model("openai/gpt", false)]);
}

fn support(memory: u64, graphics: u64) -> LocalSupport {
    LocalSupport { engine: None, supported: true, reason: None, memory, room: room(memory), graphics }
}

/// What a model needs: its weights, its cache for the context and bits chosen, and the margin; never less than
/// the share of its makers' figure a model gets. Splash's Qwen4 runs well on this 48 GB Mac, slowly (streamed)
/// on a 24 GB one, not at all on 16 GB.
#[test]
fn memory_follows_the_settings() {
    assert_eq!(room(48 * GIB), 36 * GIB);
    assert_eq!(room(36 * GIB), 24 * GIB);
    assert_eq!(room(16 * GIB), 16 * GIB / 3 * 2);
    let qwen4 = splash_models().into_iter().next().unwrap();
    let at = |context, kv| needs(&qwen4, LocalEngine::Splash, context, kv);
    let cache = |context: u64, share: f64| (QWEN4_KV as f64 * context as f64 * share) as u64;
    assert_eq!(at(65_536, 8), qwen4.weights + cache(65_536, 34.0 / 64.0) + engine_spec(LocalEngine::Splash).margin);
    assert_eq!(at(65_536, 16) - at(65_536, 8), cache(65_536, 1.0) - cache(65_536, 34.0 / 64.0));
    assert!(at(131_072, 8) > at(65_536, 8) && at(65_536, 4) < at(65_536, 8));
    assert_eq!(fit(&qwen4, LocalEngine::Splash, &support(48 * GIB, 0), at(65_536, 8)), LocalFit::Good);
    assert_eq!(fit(&qwen4, LocalEngine::Splash, &support(24 * GIB, 0), at(65_536, 8)), LocalFit::Slow);
    assert_eq!(fit(&qwen4, LocalEngine::Splash, &support(16 * GIB, 0), at(65_536, 8)), LocalFit::None);
    // A million tokens of 16 bits do not fit this Mac, streamed or not.
    assert_eq!(fit(&qwen4, LocalEngine::Splash, &support(24 * GIB, 0), at(1_048_576, 16)), LocalFit::None);
    // The makers' figure is a floor: Qwen3.6 27B needs at least a 36 GB Mac's share.
    let dense = splash_models().into_iter().nth(1).unwrap();
    assert_eq!(needs(&dense, LocalEngine::Splash, 16_384, 8), 24 * GIB);
    assert_eq!(fit(&dense, LocalEngine::Splash, &support(32 * GIB, 0), 24 * GIB), LocalFit::None);
    // Memory that could not be told stops nothing.
    let llama = llama_models().into_iter().nth(1).unwrap();
    assert_eq!(fit(&llama, LocalEngine::Llamacpp, &support(0, 0), needs(&llama, LocalEngine::Llamacpp, 65_536, 8)), LocalFit::Good);
}

/// On Windows a model has the graphics card and main memory together. One without experts runs well whole on the
/// card and slowly with part of it in main memory. One with experts runs well with the rest of it on the card,
/// its experts where there is room: Qwen4 35B A3B on a 16 GB card beside 32 GB, where Qwen3.6 27B is slow.
#[test]
fn llama_counts_the_card_and_main_memory() {
    let mut models = llama_models().into_iter();
    let (qwen4, dense, uncensored) = (models.next().unwrap(), models.next().unwrap(), models.next().unwrap());
    let at = |entry: &Entry, memory: u64, graphics: u64| {
        fit(entry, LocalEngine::Llamacpp, &support(memory, graphics), needs(entry, LocalEngine::Llamacpp, 65_536, 8))
    };
    // No figure of its makers is a floor, and the table in a Qwen4's second file is read from the disk, not held.
    assert!(llama_models().iter().all(|entry| entry.memory == 0));
    assert_eq!((qwen4.weights, qwen4.size), (23_664_328_800, 23_664_328_800 + 11_520_258_240));
    assert_eq!(
        needs(&qwen4, LocalEngine::Llamacpp, 65_536, 8),
        qwen4.weights + (QWEN4_KV as f64 * 65_536.0 * 34.0 / 64.0) as u64 + engine_spec(LocalEngine::Llamacpp).margin
    );
    // A 16 GB card beside 32 GB of main memory, which Windows says as a little under 32.
    let (memory, graphics) = (32 * GIB - 200 * (1 << 20), 16 * GIB);
    assert_eq!(at(&qwen4, memory, graphics), LocalFit::Good);
    assert_eq!(at(&uncensored, memory, graphics), LocalFit::Good);
    assert_eq!(at(&dense, memory, graphics), LocalFit::Slow);
    assert_eq!(has(LocalEngine::Llamacpp, &support(memory, graphics)), room(memory) + 15 * GIB);
    // Whole on a 24 GB card, the one without experts runs well too.
    assert_eq!(at(&dense, memory, 24 * GIB), LocalFit::Good);
    // The experts may all wait in main memory, as long as the rest is on the card: 6 GB holds it, 4 GB does not.
    assert_eq!(at(&qwen4, 64 * GIB, 6 * GIB), LocalFit::Good);
    assert_eq!(at(&qwen4, 64 * GIB, 4 * GIB), LocalFit::Slow);
    // Without a card it runs from main memory, slowly; with too little of both, not at all.
    assert_eq!(at(&qwen4, 64 * GIB, 0), LocalFit::Slow);
    assert_eq!(at(&dense, 64 * GIB, 0), LocalFit::Slow);
    assert_eq!(at(&qwen4, 16 * GIB, 8 * GIB), LocalFit::None);
    assert_eq!(at(&dense, 16 * GIB, 0), LocalFit::None);
    assert_eq!(has(LocalEngine::Splash, &support(48 * GIB, 16 * GIB)), 36 * GIB);
}

/// The context is 64K unless chosen, one of those offered and never more than the model takes; the cache 8 bits
/// unless chosen, and 4 only where the engine keeps that for the model.
#[test]
fn settings_are_chosen_within_what_the_model_takes() {
    let qwen4 = splash_models().into_iter().next().unwrap();
    let dense = splash_models().into_iter().nth(1).unwrap();
    let set = |context: Option<u64>, kv: Option<u8>| LocalModelSettings { context, kv, subagents: None };
    assert_eq!(chosen(&qwen4, None), (65_536, 8));
    assert_eq!(chosen(&qwen4, Some(&set(Some(131_072), Some(4)))), (131_072, 4));
    assert_eq!(chosen(&dense, Some(&set(Some(1_048_576), Some(4)))), (262_144, 8));
    assert_eq!(chosen(&dense, Some(&set(Some(100_000), Some(16)))), (65_536, 16));
    assert_eq!(contexts(262_144), [16_384, 32_768, 65_536, 131_072, 262_144]);
    assert_eq!(contexts(1_048_576).last(), Some(&1_048_576));
    assert_eq!(contexts(8192), [8192]);
    let small = Entry { context: 32_768, ..dense.clone() };
    assert_eq!(chosen(&small, None), (32_768, 8));
    // A 48 GiB Mac fits 128K with comfortable headroom for Qwen4; tighter memory keeps the 64K default.
    assert_eq!(default_context(&qwen4, LocalEngine::Splash, &support(48 * GIB, 0), 8), 131_072);
    assert_eq!(default_context(&qwen4, LocalEngine::Splash, &support(32 * GIB, 0), 8), 65_536);
    assert_eq!(chosen_with(&qwen4, LocalEngine::Splash, &support(48 * GIB, 0), None), (131_072, 8));
    assert_eq!(chosen_with(&qwen4, LocalEngine::Splash, &support(32 * GIB, 0), None), (65_536, 8));
    assert_eq!(chosen_with(&qwen4, LocalEngine::Splash, &support(48 * GIB, 0), Some(&set(Some(65_536), None))), (65_536, 8));
    // Strata packs offer 16K..128K, default to 128K when the card has >= 4 GiB spare above the pack's target, and 64K otherwise.
    let strata_compact = strata_models().into_iter().next().unwrap();
    assert_eq!(offered_contexts(&strata_compact), [16_384, 32_768, 65_536, 131_072]);
    assert_eq!(default_context(&strata_compact, LocalEngine::Strata, &support(32 * GIB, 16 * GIB), 8), 131_072);
    assert_eq!(default_context(&strata_compact, LocalEngine::Strata, &support(32 * GIB, 12 * GIB), 8), 65_536);
    assert_eq!(chosen_with(&strata_compact, LocalEngine::Strata, &support(32 * GIB, 16 * GIB), Some(&set(Some(65_536), None))), (65_536, 8));
    assert_eq!(kvs(&qwen4), [4, 8, 16]);
    assert_eq!(kvs(&dense), [8, 16]);
    assert!(llama_models().iter().all(|entry| kvs(entry) == [4, 8, 16]));
}

/// Settings keep each model's choices by its id, and refuse what no model takes.
#[test]
fn model_settings_round_trip() {
    let mut settings = Settings::default();
    settings.local_models.insert("qwen4-35b-a3b".into(), LocalModelSettings { context: Some(131_072), kv: Some(16), subagents: Some(false) });
    settings.local_models.insert("mine".into(), LocalModelSettings { context: None, kv: Some(4), subagents: None });
    let text = serde_json::to_string(&settings).unwrap();
    assert!(
        text.contains(r#""localModels":{"mine":{"context":null,"kv":4,"subagents":null},"qwen4-35b-a3b":{"context":131072,"kv":16,"subagents":false}}"#),
        "{text}"
    );
    let back: Settings = serde_json::from_str(&text).unwrap();
    assert_eq!(back, settings);
    assert!(back.check().is_ok());
    // Settings kept before there were any.
    let old: Settings = serde_json::from_str(r#"{"theme":"dark"}"#).unwrap();
    assert!(old.local_models.is_empty());
    for wrong in [LocalModelSettings { context: Some(10), kv: None, subagents: None }, LocalModelSettings { context: None, kv: Some(2), subagents: None }] {
        let mut bad = settings.clone();
        bad.local_models.insert("x".into(), wrong);
        assert_eq!(bad.check().unwrap_err(), "Those model settings cannot be kept.");
    }
}

fn words(arguments: &[OsString]) -> String {
    arguments.iter().map(|argument| argument.to_string_lossy().into_owned()).collect::<Vec<_>>().join(" ")
}

/// What each engine is started with for each setting.
#[test]
fn command_lines_carry_the_settings() {
    assert_eq!(words(&splash_settings(65_536, 8)), "--max-context 65536 --kv-format int8");
    assert_eq!(words(&splash_settings(131_072, 16)), "--max-context 131072 --kv-format bf16");
    assert_eq!(words(&splash_settings(16_384, 4)), "--max-context 16384 --kv-format nvfp4");
    assert_eq!(
        words(&splash_brought_arguments(Path::new("/m/Q.gguf"), "q", Some(Path::new("/d")), 7, (32_768, 8))),
        "-s -u install/launcher.py serve --model-dir /m/Q.gguf --model umbratic/q --draft-model /d --language-only --host 127.0.0.1 --port 7 --offline --served-model-name q --max-context 32768 --kv-format int8"
    );
    assert_eq!(
        words(&llama_arguments(Path::new("/m/Q-00001-of-00002.gguf"), "q", 7, 65_536, 8)),
        "-m /m/Q-00001-of-00002.gguf --alias q --jinja --host 127.0.0.1 --port 7 -c 65536 --cache-type-k q8_0 --cache-type-v q8_0 --flash-attn on --offline"
    );
    assert!(words(&llama_arguments(Path::new("/m/Q.gguf"), "q", 7, 16_384, 4)).contains("-c 16384 --cache-type-k q4_0 --cache-type-v q4_0 --flash-attn on"));
    let wide = words(&llama_arguments(Path::new("/m/Q.gguf"), "q", 7, 131_072, 16));
    assert!(wide.contains("-c 131072 --cache-type-k f16 --cache-type-v f16 --offline") && !wide.contains("flash-attn"));
}

/// `llama-server --list-devices` as this Mac's build prints it, and as the Windows Vulkan build prints it (the
/// same line of llama.cpp's, untested on Windows): the largest graphics card, never the processor or BLAS.
#[test]
fn graphics_cards_are_read_from_the_device_listing() {
    let mac = "Available devices:\n  MTL0: Apple M5 Max (36864 MiB, 36863 MiB free)\n  BLAS: Accelerate (0 MiB, 0 MiB free)\n";
    assert_eq!(graphics_memory(mac), 36_864 << 20);
    let windows = "load_backend: loaded Vulkan backend from C:\\x\\ggml-vulkan.dll\nAvailable devices:\n  Vulkan0: AMD Radeon(TM) Graphics (2048 MiB, 1900 MiB free)\n  Vulkan1: NVIDIA GeForce RTX 4070 (12282 MiB, 11520 MiB free)\n";
    assert_eq!(graphics_memory(windows), 12_282 << 20);
    assert_eq!(graphics_memory("Available devices:\n  :  (0 MiB, 0 MiB free)\n  BLAS: Accelerate (0 MiB, 0 MiB free)\n"), 0);
    assert_eq!(graphics_memory("CPU: x (64000 MiB, 1 MiB free)\ngarbage (12 MiB"), 0);
}

#[test]
fn splash_says_which_draft_it_wants() {
    let said = "cannot resolve incoai/Qwen3.6-35B-A3B-DFlash2: HF_HUB_OFFLINE is set; the Hub cache records no commit for the default branch; run 'hf download incoai/Qwen3.6-35B-A3B-DFlash2' (hf comes with 'pip install -U huggingface_hub'), or pass a local Qwen3.6-35B-A3B DFlash2 draft directory";
    assert_eq!(wanted_draft(said).as_deref(), Some("incoai/Qwen3.6-35B-A3B-DFlash2"));
    assert_eq!(wanted_draft("it is not a GGUF file"), None);
    assert_eq!(wanted_draft("run 'hf download ../etc'"), None);
}

#[test]
fn ids_and_parts_come_from_file_names() {
    assert_eq!(id_from("Qwen3.5-9B-Q4_K_M"), "qwen3.5-9b-q4-k-m");
    assert_eq!(id_from("..My  Model!!.v2.."), "my-model-.v2".replace("-.", "-"));
    assert_eq!(id_from("…"), "model");
    assert_eq!(id_from(&"a".repeat(200)).len(), 64);
    assert!(!id_from("a--b..c").contains("--") && !id_from("a--b..c").contains(".."));
    assert_eq!(split_part("Big-UD-Q4-00002-of-00003.gguf"), Some(("Big-UD-Q4", 2, 3)));
    assert_eq!(split_part("Big-00004-of-00003.gguf"), None);
    assert_eq!(split_part("Big-2-of-3.gguf"), None);
    assert_eq!(unique("a".into(), &["a".into(), "a-2".into()]), "a-3");
}

fn gguf_bytes(name: &str) -> Vec<u8> {
    gguf::tests::qwen().text("general.name", name).bytes()
}

/// The models folder as the person left it: one file, a split model whole and one missing a part, a vision
/// projector, a file that is no model, and a name a model Umbratic offers has. Each is listed once, with an id of
/// its own, and a header read only again when its file changed.
#[test]
fn the_models_folder_is_scanned() {
    let dir = tempfile::tempdir().unwrap();
    let models = dir.path();
    std::fs::write(models.join("Qwen3.5-9B-Q4_K_M.gguf"), gguf_bytes("Qwen3.5-9B")).unwrap();
    let mut first = gguf::tests::qwen().number("split.count", 2).bytes();
    first.extend([0u8; 64]);
    std::fs::write(models.join("Big-00001-of-00002.gguf"), &first).unwrap();
    std::fs::write(models.join("Big-00002-of-00002.gguf"), [0u8; 64]).unwrap();
    std::fs::write(models.join("Half-00002-of-00002.gguf"), [0u8; 64]).unwrap();
    std::fs::write(models.join("mmproj-BF16.gguf"), b"GGUF").unwrap();
    std::fs::write(models.join("notes.gguf"), b"hello").unwrap();
    std::fs::write(models.join("qwen4-35b-a3b.gguf"), gguf_bytes("Mine")).unwrap();
    std::fs::write(models.join(".hidden.gguf.part"), b"x").unwrap();
    std::fs::create_dir(models.join("qwen3.6-27b")).unwrap();
    let taken = vec!["qwen4-35b-a3b".to_owned(), "qwen3.6-27b".to_owned()];
    let found = scan(models, &taken, &[]);
    let listed: Vec<(&str, &str, usize, bool)> =
        found.iter().map(|brought| (brought.id.as_str(), brought.name.as_str(), brought.files.len(), brought.header.is_ok())).collect();
    assert_eq!(
        listed,
        [
            ("big", "Qwen3.5-9B", 2, true),
            ("half", "Half", 1, false),
            ("notes", "notes", 1, false),
            ("qwen3.5-9b-q4-k-m", "Qwen3.5-9B", 1, true),
            ("qwen4-35b-a3b-2", "Mine", 1, true),
        ]
    );
    assert_eq!(found[1].header.as_ref().unwrap_err(), "Part 1 of 2 is not in the models folder.");
    assert!(found[2].header.as_ref().unwrap_err().starts_with("It is not a model"));
    assert_eq!(found[0].size, first.len() as u64 + 64);
    // What Splash said is kept while the files stay as they were.
    let mut before = found.clone();
    before[3].prepared = Some(Prepared::Runs { draft: None, family: Some("Qwen3.6-35B-A3B".into()), drafts: 0 });
    let again = scan(models, &taken, &before);
    assert_eq!(again[3].prepared, before[3].prepared);
    assert!(again[3].entry(Some(LocalEngine::Splash)).kv_token > 0 && !again[3].entry(Some(LocalEngine::Splash)).four_bit);
    std::fs::write(models.join("Qwen3.5-9B-Q4_K_M.gguf"), gguf_bytes("Renamed inside")).unwrap();
    let changed = scan(models, &taken, &before);
    assert_eq!((changed[3].name.as_str(), &changed[3].prepared), ("Renamed inside", &None));
}

fn catalog_of(dir: &Path, engine: LocalEngine) -> (PathBuf, Catalog) {
    let root = dir.join("local");
    let name = if engine == LocalEngine::Splash { "splash-1" } else { "llama-b1" };
    let release = Release { name: name.into(), url: String::new(), size: 1, sha256: String::new() };
    (root, Catalog { engine, release, models: Vec::new() })
}

/// A session OpenCode keeps in the data folder is known; one it never had, or with no store at all, is not; a
/// store laid out in a way not known is taken to have it.
#[test]
fn opencode_sessions_are_looked_for_where_turns_keep_them() {
    let dir = tempfile::tempdir().unwrap();
    assert!(!opencode_keeps(dir.path(), "ses_a"));
    let folder = dir.path().join("opencode/data/opencode");
    std::fs::create_dir_all(&folder).unwrap();
    let db = rusqlite::Connection::open(folder.join("opencode.db")).unwrap();
    db.execute_batch("CREATE TABLE other (id TEXT)").unwrap();
    assert!(opencode_keeps(dir.path(), "ses_a"));
    db.execute_batch("CREATE TABLE session_v2 (id TEXT PRIMARY KEY); INSERT INTO session_v2 VALUES ('ses_a')").unwrap();
    assert!(opencode_keeps(dir.path(), "ses_a"));
    assert!(!opencode_keeps(dir.path(), "ses_b"));
}

/// A file brought in from another folder: refused at once when it is no model, else copied (or cloned) into
/// the models folder as a hidden part told as it goes, listed and ready once whole, and deleted with its file.
#[tokio::test]
async fn import_scan_and_delete() {
    let dir = tempfile::tempdir().unwrap();
    let (root, catalog) = catalog_of(dir.path(), LocalEngine::Llamacpp);
    std::fs::create_dir_all(root.join("engines/llama-b1")).unwrap();
    std::fs::write(root.join("engines/llama-b1").join(READY), b"").unwrap();
    let local = Local::new(root.clone(), Some(catalog));
    let elsewhere = dir.path().join("Downloads");
    std::fs::create_dir_all(&elsewhere).unwrap();

    std::fs::write(elsewhere.join("notes.txt"), b"x").unwrap();
    assert!(local.import(&elsewhere.join("notes.txt")).unwrap_err().contains(".gguf"));
    std::fs::write(elsewhere.join("fake.gguf"), b"not a model at all").unwrap();
    assert_eq!(local.import(&elsewhere.join("fake.gguf")).unwrap_err(), "It is not a model: it is not a GGUF file.");
    std::fs::write(elsewhere.join("Two-00001-of-00002.gguf"), gguf_bytes("Two")).unwrap();
    assert_eq!(local.import(&elsewhere.join("Two-00001-of-00002.gguf")).unwrap_err(), "Part 2 of 2 is not beside it.");

    let mut model = gguf_bytes("Qwen3.5-9B");
    model.extend(vec![7u8; 24 << 20]);
    std::fs::write(elsewhere.join("Qwen3.5-9B-Q4_K_M.gguf"), &model).unwrap();
    let id = local.import(&elsewhere.join("Qwen3.5-9B-Q4_K_M.gguf")).unwrap();
    assert_eq!(id, "qwen3.5-9b-q4-k-m");
    let row = state(&local, &id);
    assert_eq!((row.state, row.step, row.imported, row.name.as_str()), (LocalState::Downloading, Some(LocalStep::Importing), true, "Qwen3.5-9B"));
    until("the import", || state(&local, &id).state != LocalState::Downloading).await;
    let row = state(&local, &id);
    assert_eq!((row.state, row.error.clone(), row.size), (LocalState::Ready, None, model.len() as u64));
    assert_eq!(row.detail.as_deref(), Some("Q4_K_M"));
    let expected_ctx = default_context(
        &Entry {
            id: id.clone(),
            name: "Qwen3.5-9B".into(),
            size: model.len() as u64,
            memory: 0,
            context: 262_144,
            output: 16_384,
            weights: model.len() as u64,
            kv_token: UNKNOWN_KV,
            four_bit: true,
            streams: false,
            experts: 0,
            source: Source::Brought { files: Vec::new(), detail: None },
        },
        LocalEngine::Llamacpp,
        &local.support_now(),
        DEFAULT_KV,
    );
    assert_eq!((row.context, row.max_context, row.kv, row.kvs.clone()), (expected_ctx, 262_144, 8, vec![4, 8, 16]));
    assert_eq!(std::fs::read(root.join("models/Qwen3.5-9B-Q4_K_M.gguf")).unwrap(), model);
    assert!(std::fs::read_dir(root.join("models")).unwrap().flatten().all(|entry| !entry.file_name().to_string_lossy().ends_with(".part")));
    assert!(local.ready_models().iter().any(|model| model.id == format!("umbratic/{id}") && model.local && model.context_window == Some(expected_ctx)));
    // The same file again is refused.
    assert!(local.import(&elsewhere.join("Qwen3.5-9B-Q4_K_M.gguf")).unwrap_err().contains("already"));

    // A file put there by hand is found when the folder is looked at again.
    std::fs::write(root.join("models/byhand.gguf"), gguf_bytes("By hand")).unwrap();
    assert!(local.list().models.iter().all(|model| model.id != "byhand"));
    local.rescan();
    assert_eq!(state(&local, "byhand").state, LocalState::Ready);

    local.remove(&id).await.unwrap();
    assert!(!root.join("models/Qwen3.5-9B-Q4_K_M.gguf").exists() && elsewhere.join("Qwen3.5-9B-Q4_K_M.gguf").exists());
    assert!(local.list().models.iter().all(|model| model.id != id));
}

/// A copy is cancelled part way: nothing of it stays in the models folder.
#[tokio::test]
async fn a_cancelled_copy_leaves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("local");
    std::fs::create_dir_all(root.join("models")).unwrap();
    let local = Local::new(root.clone(), None);
    let from = dir.path().join("big.gguf");
    std::fs::write(&from, vec![1u8; 64 << 20]).unwrap();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let done = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let part = root.join("models/.big.gguf.part");
    assert_eq!(copy_counted(&from, &part, &done, &stop), Err("Cancelled.".to_owned()));
    assert!(!part.exists());
    stop.store(false, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(copy_counted(&from, &part, &done, &stop), Ok(()));
    assert_eq!(done.load(std::sync::atomic::Ordering::Relaxed), 64 << 20);
    drop(local);
}

/// A change of settings starts the server again before the next turn, never under one: a turn while another runs
/// with the old settings waits for it.
#[tokio::test]
async fn a_settings_change_restarts_the_server_between_turns() {
    if !Path::new("/usr/bin/python3").exists() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("local");
    let engine = root.join("engines/llama-b1");
    script(&engine.join("llama-server"), FAKE_SERVER);
    std::fs::write(engine.join(READY), b"").unwrap();
    std::fs::create_dir_all(root.join("models")).unwrap();
    std::fs::write(root.join("models/Mine.gguf"), gguf_bytes("Mine")).unwrap();
    let release = Release { name: "llama-b1".into(), url: String::new(), size: 1, sha256: String::new() };
    let local = Local::new(root.clone(), Some(Catalog { engine: LocalEngine::Llamacpp, release, models: Vec::new() }));
    let log = engine.join("started.log");
    let args = |run: usize| -> String {
        started(&log)[run]["args"].as_array().unwrap().iter().map(|arg| arg.as_str().unwrap().to_owned()).collect::<Vec<_>>().join(" ")
    };

    let first = local.lease("mine", |_: &str| {}).await.unwrap();
    let expected_first = first.context;
    assert!(matches!(expected_first, DEFAULT_CONTEXT | DEFAULT_LARGE_CONTEXT));
    assert!(args(0).contains(&format!("-c {expected_first} --cache-type-k q8_0 --cache-type-v q8_0 --flash-attn on")), "{}", args(0));

    let mut chosen = std::collections::BTreeMap::new();
    chosen.insert("mine".to_owned(), LocalModelSettings { context: Some(131_072), kv: Some(16), subagents: None });
    assert!(local.configure(&chosen));
    assert!(!local.configure(&chosen));
    assert_eq!(state(&local, "mine").context, 131_072);
    let waiting = local.clone();
    let next = tokio::spawn(async move {
        let mut notes = Vec::new();
        let lease = waiting.lease("mine", |note: &str| notes.push(note.to_owned())).await.unwrap();
        (notes, lease)
    });
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!next.is_finished(), "the turn with the old settings still runs");
    assert_eq!(started(&log).len(), 1);
    drop(first);
    let (notes, lease) = next.await.unwrap();
    assert_eq!(notes, ["Waiting for the model", "Loading the model"]);
    assert_eq!(started(&log).len(), 2);
    assert!(args(1).contains("-c 131072 --cache-type-k f16 --cache-type-v f16 --offline"), "{}", args(1));
    assert_eq!(lease.context, 131_072);
    let pid = started(&log)[0]["pid"].as_u64().unwrap() as u32;
    assert!(!alive(pid), "the server with the old settings stopped");
    drop(lease);
    // The same settings share the server.
    let again = local.lease("mine", |_: &str| {}).await.unwrap();
    assert_eq!(started(&log).len(), 2);
    drop(again);
    local.remove("mine").await.unwrap();
}
