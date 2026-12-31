//! Local models: open models that run on this computer, through OpenCode, with nothing leaving it while they run.
//!
//! One engine serves them, the one for this computer: Splash on a Mac with Apple silicon; on Windows Strata, through
//! its Control, where the graphics card is one Strata is built for (`strata_runs`), and llama.cpp on any other. The
//! engine (a pinned release, checked against its SHA-256 before it is unpacked) and each model are downloaded only
//! when the person asks, into Umbratic's data folder and nowhere else:
//!
//! ```text
//! <data>/local/
//!   downloads/<asset>.part     the engine's archive while it downloads; gone once unpacked
//!   engines/<name>/            the engine, unpacked; `.ready` once whole
//!   models/<id>/               one model: its GGUF files for llama.cpp, for Splash the HOME it runs with, which
//!                              holds its Hugging Face cache and its own data, or for Strata its files and the run
//!                              configuration Strata's setup wrote; `.ready` once whole
//!   strata/                    what Strata keeps of its own: the engine for the graphics card, its settings
//!   dictation/                 the model that takes dictation (`dictation`), when the person turned it on
//!   tmp/                       the engine's temporary files
//!   server.log, server.json    what the running server printed, and its process, for a start after a crash
//! ```
//!
//! Nothing here reads, writes or runs anything of the person's own: no engine found on the PATH, no cache of another
//! tool. Every program starts with none of the person's environment but what is named here (`environment`).
//!
//! A turn of OpenCode on a local model (`lease`) starts the model's server on 127.0.0.1, on a free port and offline,
//! when it is not running, and waits until it answers. Turns on the same model share it; a turn on another model waits
//! until no turn uses the running one, then replaces it. It stops after `IDLE` without a turn, when the person unloads
//! it (`unload`), and with the engine. The list says which model is loaded, and the windows are told as that changes.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::Notify;

mod dictation;

use crate::gguf;
use crate::model::{
    LocalEngine, LocalEngineState, LocalFit, LocalModel, LocalModelSettings, LocalModels, LocalState, LocalStep, LocalSupport, Model, Provider, ProviderId,
};
use crate::providers::{self, Process};

/// The provider OpenCode is told the local models are of: a model is `umbratic/<id>` among OpenCode's.
pub const PROVIDER: &str = "umbratic";
/// How long a server is kept running without a turn (15 minutes, keeping KV cache warm across coding turns).
pub const IDLE: Duration = Duration::from_secs(15 * 60);
/// How long a model may take to load: a model of 36 GB read from a slow disk takes minutes.
const LOAD_LIMIT: Duration = Duration::from_secs(30 * 60);
/// How long a server is given to stop by itself before it is made to.
const STOP_GRACE: Duration = Duration::from_secs(10);
/// How long a download may get no further before it is stopped and started again: a request the network left
/// hanging otherwise holds it for half an hour.
const STALL: Duration = Duration::from_secs(3 * 60);
/// How many times in a row a download may be started again without getting any further before it fails.
const STALL_RESTARTS: u32 = 3;
const GB: u64 = 1_000_000_000;
const GIB: u64 = 1 << 30;
/// The reasoning efforts both engines take in a request, least first. A model whose own efforts are not known, one
/// the person brought or any that llama.cpp runs, is offered them all: Splash reads one its chat template does not tell
/// apart as the nearest it does, and so does llama.cpp, but for those the template refuses (`Lease::provider`).
const EFFORTS: [&str; 6] = ["none", "low", "medium", "high", "xhigh", "max"];
/// The efforts Strata's server takes as a request's `reasoning_effort`.
const STRATA_EFFORTS: [&str; 4] = ["none", "low", "medium", "high"];

/// A release of an engine: one archive, pinned by its address, size and SHA-256.
#[derive(Clone, Debug)]
pub struct Release {
    /// The folder it is unpacked to under `engines/`: "splash-1.9.0", "llama-b13361", "strata-0.1.84" (Strata's
    /// Control, which installs and serves its engine).
    pub name: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

/// One file of a model, pinned by its address (a commit of its repository), size and SHA-256.
#[derive(Clone, Debug)]
pub struct File {
    pub url: String,
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug)]
pub enum Source {
    /// What `splash serve --model` takes, at a commit of its repository. Splash downloads it and the draft model it
    /// needs itself.
    Splash { model: String, revision: Option<String> },
    /// The GGUF files llama.cpp is given, the first of a split model first.
    Gguf { files: Vec<File> },
    /// What Strata's setup installs, by its family and its model: "qwen4-35b-a3b" and "Balanced". Setup downloads its
    /// files and the engine it runs on, and checks each against the SHA-256 Strata pins.
    Strata { family: String, model: String },
    /// A GGUF the person brought into the models folder: its files, the first of a split model first.
    Brought { files: Vec<PathBuf>, detail: Option<String> },
}

/// A model as offered, or as the person brought it.
#[derive(Clone, Debug)]
pub struct Entry {
    pub id: String,
    pub name: String,
    /// What it downloads, in bytes.
    pub size: u64,
    /// The least memory a computer needs for it, in bytes, as its engine's makers say: a floor under the estimate
    /// (`needs`). 0 when they do not say. For Strata, the graphics card's memory it is made for.
    pub memory: u64,
    /// The most context it takes, in tokens: what the model was made for.
    pub context: u64,
    pub output: u64,
    /// What it holds in memory while it runs, in bytes: its weights, and for Splash its draft, but not the part
    /// Splash reads from the disk as it goes.
    pub weights: u64,
    /// What a token of context takes in its KV cache at 16 bits, in bytes.
    pub kv_token: u64,
    /// Its engine can keep its KV cache in 4 bits: llama.cpp for any model, Splash for Qwen4 35B A3B alone.
    pub four_bit: bool,
    /// Splash reads the experts it has no room for from the disk as it goes, so it runs, slowly, on a Mac of less
    /// memory than it holds.
    pub streams: bool,
    /// What of `weights` is its experts, in bytes: 0 for a model without them. A token uses a few of them, so those
    /// the graphics card has no room for llama.cpp keeps in main memory at little cost (`fit`).
    pub experts: u64,
    pub source: Source,
}

/// The engine of this computer and the models it offers.
#[derive(Clone, Debug)]
pub struct Catalog {
    pub engine: LocalEngine,
    pub release: Release,
    pub models: Vec<Entry>,
}

fn hugging_face(repo: &str, revision: &str, path: &str) -> String {
    format!("https://huggingface.co/{repo}/resolve/{revision}/{path}")
}

fn gguf(repo: &str, revision: &str, path: &str, size: u64, sha256: &str) -> File {
    File { url: hugging_face(repo, revision, path), name: path.rsplit('/').next().unwrap_or(path).to_owned(), size, sha256: sha256.to_owned() }
}

const QWEN4: &str = "unsloth/Qwen4-35B-A3B-GGUF";
const QWEN4_AT: &str = "3260a77d6f04ad2a5b227b1915b6a1d148140fad";
const QWEN36_27B: &str = "unsloth/Qwen3.6-27B-GGUF";
const QWEN36_27B_AT: &str = "82d411acf4a06cfb8d9b073a5211bf410bfc29bf";
const UNCENSORED: &str = "AtomicChat/Qwen4-35B-A3B-Uncensored-GGUF";
const UNCENSORED_AT: &str = "4facfd43a2c7e86ceca5197a7a20f86cee0939b5";
/// The draft models Splash fetches beside them: `incoai/Qwen4-35B-A3B-DFlash2` for both Qwen4 models, and
/// `incoai/Qwen3.8-27B-DFlash2` for Qwen3.6 27B, which Splash serves as its Qwen3.8 27B family.
const QWEN4_DRAFT: u64 = 790_326_328;
const QWEN27B_DRAFT: u64 = 3_848_817_896;
/// The KV a token takes at 16 bits: Qwen4 35B A3B, of Qwen3.6 35B A3B's sizes, attends in 10 of its 40 layers with 2
/// KV heads of 256; Qwen3.6 27B in 16 of 64 with 4.
const QWEN4_KV: u64 = 10 * 2 * 512 * 2;
const QWEN27B_KV: u64 = 16 * 4 * 512 * 2;
/// The experts in each Qwen4's first file, as its header lists them: the tensors `blk.N.ffn_*_exps`, 123 of them.
/// The rest of that file, under 3.2 GB, is what every token goes through.
const QWEN4_EXPERTS: u64 = 20_703_084_544;
const UNCENSORED_EXPERTS: u64 = 21_344_813_056;
/// Meta's Muse Glimmer 1.5 30B, its INT4 checkpoint as Q4_K, and the draft Splash fetches beside it, Meta's own
/// `meta-models/Muse-Glimmer-1.5-30B-assistant`. Of its 52 layers, the 13 that attend over every key keep a token's
/// KV, 2 heads of 128; the other 39 keep only their last 2,048 keys, whatever the context.
const GLIMMER: &str = "meta-models/Muse-Glimmer-1.5-30B-GGUF";
const GLIMMER_AT: &str = "916bf4e6737f6e99751310a7d4c569f21da516aa";
const GLIMMER_FILE: u64 = 15_686_273_440;
const GLIMMER_DRAFT: u64 = 5_544_328_424;
const GLIMMER_KV: u64 = 13 * 2 * 256 * 2;

/// Splash 1.9.0, for macOS 26 on Apple silicon: the first to run Muse Glimmer.
pub fn splash_release() -> Release {
    Release {
        name: "splash-1.9.0".into(),
        url: "https://github.com/incoai/splash/releases/download/1.9.0/splash-1.9.0-arm64-macos26.tar.gz".into(),
        size: 125_667_850,
        sha256: "96a41123b4618e9023dbea8360a407200884be4b99f16c18652344a395a8bfe3".into(),
    }
}

/// llama.cpp b13361 for a system and a chip: Vulkan on Windows x64, the CPU build on Windows on Arm. CUDA is not
/// used. The macOS build is for dictation, and so the llama.cpp path can be tried on a Mac; a Mac is offered Splash.
/// The Linux builds, for the CPU, are for dictation only.
pub fn llama_release(os: &str, arch: &str) -> Option<Release> {
    let (size, sha256) = match (os, arch) {
        ("windows", "x86_64") => (30_597_316, "987b5fc2058fdbefac6cd17eeafb3cc64304ecb3a9a829ea9f1f3b88ed7467e4"),
        ("windows", "aarch64") => (15_280_674, "b554f8a766b709bc2887a29148a84ed99f1c683adbf06aed0edf50153168586f"),
        ("macos", "aarch64") => (17_622_670, "37b5ee4943c0beba867aa256c050c895eaf85ba7c238afbe09a3bf4e75568dc9"),
        ("linux", "x86_64") => (24_399_106, "873e899923e62c25cf0619b2ce06af144f1442c0ebc6d80501e91a9e1f6066bb"),
        ("linux", "aarch64") => (19_857_970, "4968070211299844f27eace7a427f02d1dbd67fa1e1eac0d94360c41f1efb01d"),
        _ => return None,
    };
    Some(Release {
        name: "llama-b13361".into(),
        url: format!("https://github.com/ggml-org/llama.cpp/releases/download/b13361/{}", llama_asset("b13361", os, arch)?),
        size,
        sha256: sha256.into(),
    })
}

/// The archive of a llama.cpp build for a system and a chip, as its releases name it.
fn llama_asset(build: &str, os: &str, arch: &str) -> Option<String> {
    let made = match (os, arch) {
        ("windows", "x86_64") => "win-vulkan-x64.zip",
        ("windows", "aarch64") => "win-cpu-arm64.zip",
        ("macos", "aarch64") => "macos-arm64.tar.gz",
        ("linux", "x86_64") => "ubuntu-x64.tar.gz",
        ("linux", "aarch64") => "ubuntu-arm64.tar.gz",
        _ => return None,
    };
    Some(format!("llama-{build}-bin-{made}"))
}

/// Strata's Control 0.1.84, of Strata 0.2.34, for Windows x64: Strata's own Python with its setup, which installs the
/// engine for the graphics card and the models, and its server. Its archive holds its files with no folder around them.
pub fn strata_release() -> Release {
    Release {
        name: "strata-0.1.84".into(),
        url: "https://github.com/Niko1221/Strata/releases/download/v0.2.34/strata-control-0.1.84-windows-x86_64.zip".into(),
        size: 63_855_273,
        sha256: "f3e80c9286b5d9af1a75a136d7ce0e29d2d913447e06875acd6c6c782b18e826".into(),
    }
}

/// Strata's Control for Windows x64 among a release's archives, with its version: "strata-control-0.1.84-windows-x86_64.zip".
fn strata_asset<'a>(mut names: impl Iterator<Item = &'a str>) -> Option<(&'a str, &'a str)> {
    names.find_map(|name| {
        let version = name.strip_prefix("strata-control-")?.strip_suffix("-windows-x86_64.zip")?;
        let plain = !version.is_empty() && version.chars().all(|letter| letter.is_ascii_digit() || letter == '.') && !version.contains("..");
        plain.then_some((name, version))
    })
}

/// The family Strata installs Qwen4 35B A3B as.
const STRATA_QWEN4: &str = "qwen4-35b-a3b";
/// What each of Strata's packs downloads beside its own file: the table it reads from main memory as it goes (its PLE,
/// in 4 bits), its picture reader and its draft layer.
const STRATA_BESIDE: u64 = 11_520_226_288 + 893_190_144 + 375_226_368;
/// The context Strata's setup is asked to make room for. It is set as a model is installed.
const STRATA_CONTEXT: u64 = 131_072;

/// What Strata offers: Qwen4 35B A3B in its three packs, each made for a graphics card of a size, as Strata's own
/// catalog has them (`qwen4_family.py`). Each starts on a card of 6 GB and runs faster with more memory.
pub fn strata_models() -> Vec<Entry> {
    let pack = |model: &str, file: u64, card: u64| Entry {
        id: format!("{STRATA_QWEN4}-{}", model.to_ascii_lowercase()),
        name: format!("Qwen4 35B A3B {model}"),
        size: file + STRATA_BESIDE,
        memory: card * GIB,
        context: STRATA_CONTEXT,
        output: 16_384,
        weights: file,
        kv_token: QWEN4_KV,
        four_bit: false,
        streams: true,
        experts: 0,
        source: Source::Strata { family: STRATA_QWEN4.into(), model: model.into() },
    };
    vec![pack("Compact", 15_262_613_504, 12), pack("Balanced", 24_869_666_816, 22), pack("Ultra", 28_078_309_376, 30)]
}

/// Where the engines' makers publish their releases.
const GITHUB: &str = "https://api.github.com";
/// The engine's own place among the downloads while it is brought up to date: how far it is, and why it failed.
const ENGINE: &str = ".engine";
/// In the root: the release the person brought the engine up to.
const CHOSEN: &str = "engine.json";

/// A release's version, as the folder it is unpacked to says it: "1.9.0" of "splash-1.9.0", "b13361" of "llama-b13361".
fn version(release: &Release) -> &str {
    release.name.split_once('-').map_or(release.name.as_str(), |(_, version)| version)
}

/// Whether one version of an engine is later than another: Splash's by its numbers, llama.cpp's by its build.
fn later(version: &str, than: &str) -> bool {
    providers::later(version.trim_start_matches('b'), than.trim_start_matches('b'))
}

/// The release kept in `engine.json`, when it is one of an engine: its folder's name is taken for nothing else.
fn kept_release(root: &Path) -> Option<Release> {
    let said: Value = serde_json::from_str(&std::fs::read_to_string(root.join(CHOSEN)).ok()?).ok()?;
    let text = |name: &str| said[name].as_str().map(str::to_owned);
    let release = Release { name: text("name")?, url: text("url")?, size: said["size"].as_u64()?, sha256: text("sha256")? };
    let plain = release.name.chars().all(|letter| letter.is_ascii_alphanumeric() || matches!(letter, '-' | '.'));
    let engine = ["splash-", "llama-", "strata-"].iter().any(|front| release.name.starts_with(front));
    (engine && plain && !release.name.contains("..")).then_some(release)
}

/// The archive a published release has for this computer, as GitHub lists the release: the asset `wanted` picks,
/// with its address, its size and the SHA-256 GitHub says of it. Unpacked, it is the folder `name`.
fn published(said: &Value, name: String, from: &str, wanted: impl Fn(&str) -> bool) -> Result<Release, String> {
    let assets = said["assets"].as_array().ok_or("The newest release could not be read.")?;
    let asset = assets.iter().find(|asset| asset["name"].as_str().is_some_and(&wanted)).ok_or("The newest release has no download for this computer.")?;
    let url = asset["browser_download_url"].as_str().filter(|url| downloads_from(url, from));
    let sha256 = asset["digest"]
        .as_str()
        .and_then(|digest| digest.strip_prefix("sha256:"))
        .filter(|sum| sum.len() == 64 && sum.chars().all(|letter| letter.is_ascii_hexdigit()));
    match (url, asset["size"].as_u64(), sha256) {
        (Some(url), Some(size), Some(sha256)) => Ok(Release { name, url: url.to_owned(), size, sha256: sha256.to_ascii_lowercase() }),
        _ => Err("The newest release does not say what its download should be, so it cannot be checked.".to_owned()),
    }
}

/// Whether a download a release names is where its makers keep theirs: on GitHub, as the release was asked there.
fn downloads_from(url: &str, from: &str) -> bool {
    url.starts_with("https://github.com/") || (from.starts_with("file://") && url.starts_with("file://"))
}

/// A release's tag, when it is plain enough to name a folder.
fn tag_of(said: &Value) -> Result<&str, String> {
    said["tag_name"]
        .as_str()
        .filter(|tag| !tag.is_empty() && tag.len() <= 32 && !tag.contains("..") && tag.chars().all(|letter| letter.is_ascii_alphanumeric() || letter == '.'))
        .ok_or_else(|| "The newest release could not be read.".to_owned())
}

/// Whether a llama.cpp release is one of its builds, "b13361", which have the archives; its numbered releases only
/// name the build they are.
fn is_build(tag: &str) -> bool {
    tag.strip_prefix('b').is_some_and(|number| !number.is_empty() && number.chars().all(|digit| digit.is_ascii_digit()))
}

/// Whether an unpacked engine has the program Umbratic starts.
fn runs(engine: LocalEngine, dir: &Path) -> bool {
    match engine {
        LocalEngine::Splash => dir.join("python/bin/python3").is_file() && dir.join("install/launcher.py").is_file(),
        LocalEngine::Llamacpp => llama_server(dir).is_some(),
        LocalEngine::Strata => strata_python(dir).is_file() && dir.join("setup.py").is_file() && dir.join("serve/server.py").is_file(),
    }
}

/// Splash's archive for a Mac of this macOS, among a release's: "splash-1.9.0-arm64-macos26.tar.gz" is for macOS 26
/// and later, and the latest one this Mac's macOS reaches is the one.
fn splash_asset<'a>(names: impl Iterator<Item = &'a str>, tag: &str, macos: u64) -> Option<&'a str> {
    let front = format!("splash-{tag}-arm64-macos");
    names
        .filter_map(|name| Some((name.strip_prefix(&front)?.strip_suffix(".tar.gz")?.parse::<u64>().ok()?, name)))
        .filter(|(needs, _)| *needs <= macos)
        .max_by_key(|(needs, _)| *needs)
        .map(|(_, name)| name)
}

/// What Splash offers: the four models, in the GGUF form Splash lists first for each, with the draft each needs.
/// Qwen4's second file is the table Splash reads from the disk as it goes; Splash serves Qwen3.6 27B as its Qwen3.8
/// 27B family, of 16 attending layers.
pub fn splash_models() -> Vec<Entry> {
    let splash = |model: &str, at: &str| Source::Splash { model: model.into(), revision: Some(at.into()) };
    vec![
        Entry {
            id: "qwen4-35b-a3b".into(),
            name: "Qwen4 35B A3B".into(),
            size: 23_664_328_800 + 11_520_258_240 + QWEN4_DRAFT,
            memory: 24 * GIB,
            context: 1_048_576,
            output: 16_384,
            weights: 23_664_328_800 + QWEN4_DRAFT,
            kv_token: QWEN4_KV,
            four_bit: true,
            streams: true,
            experts: 0,
            source: splash(&format!("{QWEN4}:UD-Q4_K_M"), QWEN4_AT),
        },
        Entry {
            id: "qwen3.6-27b".into(),
            name: "Qwen3.6 27B".into(),
            size: 16_817_244_384 + QWEN27B_DRAFT,
            memory: 36 * GIB,
            context: 262_144,
            output: 16_384,
            weights: 16_817_244_384 + QWEN27B_DRAFT,
            kv_token: QWEN27B_KV,
            four_bit: false,
            streams: false,
            experts: 0,
            source: splash(&format!("{QWEN36_27B}:Q4_K_M"), QWEN36_27B_AT),
        },
        Entry {
            id: "qwen4-35b-a3b-uncensored".into(),
            name: "Qwen4 35B A3B Uncensored".into(),
            size: 24_496_398_624 + 14_080_315_584 + QWEN4_DRAFT,
            memory: 24 * GIB,
            context: 1_048_576,
            output: 16_384,
            weights: 24_496_398_624 + QWEN4_DRAFT,
            kv_token: QWEN4_KV,
            four_bit: true,
            streams: true,
            experts: 0,
            source: splash(&format!("{UNCENSORED}:AD-Q4_K_M"), UNCENSORED_AT),
        },
        Entry {
            id: "muse-glimmer-1.5-30b".into(),
            name: "Muse Glimmer 1.5 30B".into(),
            size: GLIMMER_FILE + GLIMMER_DRAFT,
            memory: 0,
            context: 1_048_576,
            output: 16_384,
            weights: GLIMMER_FILE + GLIMMER_DRAFT,
            kv_token: GLIMMER_KV,
            four_bit: false,
            streams: false,
            experts: 0,
            source: splash(&format!("{GLIMMER}:INT4-Q4_K"), GLIMMER_AT),
        },
    ]
}

/// What llama.cpp offers: the same three models, as the same GGUF files. Its makers say no figure a computer needs
/// for them: what one has is counted (`fit`). Of a Qwen4 it holds the first file; the second is a table it reads from
/// the disk a row at a time (its `--lazy-mode`, on for a tensor over 4 GiB), as Splash does.
pub fn llama_models() -> Vec<Entry> {
    let qwen4 = vec![
        gguf(
            QWEN4,
            QWEN4_AT,
            "UD-Q4_K_M/Qwen4-35B-A3B-UD-Q4_K_M-00001-of-00002.gguf",
            23_664_328_800,
            "d37d19099ff3c2eebc58c0bea9e0919fb4a1a4697d61e6081660762489b5f433",
        ),
        gguf(
            QWEN4,
            QWEN4_AT,
            "UD-Q4_K_M/Qwen4-35B-A3B-UD-Q4_K_M-00002-of-00002.gguf",
            11_520_258_240,
            "419b93856e79a6f2338160d98d3b6b75042c57786af92c3010405b7b808dc4b4",
        ),
    ];
    let qwen27b =
        vec![gguf(QWEN36_27B, QWEN36_27B_AT, "Qwen3.6-27B-Q4_K_M.gguf", 16_817_244_384, "5ed60d0af4650a854b1755bd392f9aef4872643dc25a254bc68043fa638392a0")];
    let uncensored = vec![
        gguf(
            UNCENSORED,
            UNCENSORED_AT,
            "Qwen4-35B-A3B-Uncensored-AD-Q4_K_M-00001-of-00002.gguf",
            24_496_398_624,
            "0348b2cef11d8364a3c24da4ff85bcedda56e1d2bf32a8c6920f3045b107eb82",
        ),
        gguf(
            UNCENSORED,
            UNCENSORED_AT,
            "Qwen4-35B-A3B-Uncensored-AD-Q4_K_M-00002-of-00002.gguf",
            14_080_315_584,
            "4efe6316660dd33f098820555c7f94b5c4d8c895421185b228314be08c8fd651",
        ),
    ];
    let entry = |id: &str, name: &str, experts: u64, kv_token: u64, files: Vec<File>| Entry {
        id: id.into(),
        name: name.into(),
        size: files.iter().map(|file| file.size).sum(),
        memory: 0,
        context: 262_144,
        output: 16_384,
        weights: files[0].size,
        kv_token,
        four_bit: true,
        streams: false,
        experts,
        source: Source::Gguf { files },
    };
    vec![
        entry("qwen4-35b-a3b", "Qwen4 35B A3B", QWEN4_EXPERTS, QWEN4_KV, qwen4),
        entry("qwen3.6-27b", "Qwen3.6 27B", 0, QWEN27B_KV, qwen27b),
        entry("qwen4-35b-a3b-uncensored", "Qwen4 35B A3B Uncensored", UNCENSORED_EXPERTS, QWEN4_KV, uncensored),
    ]
}

/// The engine this computer is offered and its models, or None for a computer that has none.
pub fn offered() -> Option<Catalog> {
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    match (os, arch) {
        ("macos", "aarch64") => Some(Catalog { engine: LocalEngine::Splash, release: splash_release(), models: splash_models() }),
        ("windows", "x86_64") if strata_runs(&adapters()) => Some(Catalog { engine: LocalEngine::Strata, release: strata_release(), models: strata_models() }),
        ("windows", _) => Some(Catalog { engine: LocalEngine::Llamacpp, release: llama_release(os, arch)?, models: llama_models() }),
        _ => None,
    }
}

/// Whether this computer can run the engine of `catalog`, and its memory.
pub fn support(catalog: Option<&Catalog>) -> LocalSupport {
    let memory = memory();
    let engine = catalog.map(|catalog| catalog.engine);
    let reason = match engine {
        None if std::env::consts::OS == "macos" => Some("Local models need a Mac with Apple silicon.".to_owned()),
        None => Some("Local models run on a Mac with Apple silicon or on Windows.".to_owned()),
        Some(LocalEngine::Splash) => match macos_version() {
            Some(version) if !providers::later(&version, "26.3.99") => Some(format!("Local models need macOS 26.4 or newer; this Mac has macOS {version}.")),
            _ => None,
        },
        Some(LocalEngine::Llamacpp | LocalEngine::Strata) => None,
    };
    // Strata's figure is the graphics card a pack is made for, not a floor under a computer's memory.
    let smallest = catalog.filter(|catalog| catalog.engine != LocalEngine::Strata).and_then(|catalog| catalog.models.iter().map(|entry| entry.memory).min());
    let reason = reason.or_else(|| match smallest {
        Some(needed) if memory > 0 && memory < needed => {
            Some(format!("Local models need at least {} GB of memory; this computer has {} GB.", needed / GIB, memory.div_ceil(GIB)))
        }
        _ => None,
    });
    // Windows knows the card before llama.cpp is here to list it, so a model is not held too large for want of asking.
    let graphics = if matches!(engine, Some(LocalEngine::Llamacpp | LocalEngine::Strata)) { graphics() } else { 0 };
    LocalSupport { engine, supported: reason.is_none(), reason, memory, room: room(memory), graphics }
}

/// What of a computer's memory a model may take: what Metal lets a Mac's graphics use of it, two thirds of up to 36
/// GB and three quarters of more, the rest being the system's. Windows is held to the same share of main memory.
pub fn room(memory: u64) -> u64 {
    if memory <= 36 * GIB {
        memory / 3 * 2
    } else {
        memory / 4 * 3
    }
}

/// What of a graphics card's memory llama.cpp fills: all but the gigabyte it leaves free (its `--fit-target`).
fn card(graphics: u64) -> u64 {
    graphics.saturating_sub(GIB)
}

/// What a model may take on this computer in all: a Mac's share of its memory; on Windows the graphics card's and
/// main memory's together, as llama.cpp puts what the card has no room for in main memory.
pub fn has(engine: LocalEngine, support: &LocalSupport) -> u64 {
    match engine {
        LocalEngine::Splash => support.room,
        LocalEngine::Llamacpp | LocalEngine::Strata => support.room + card(support.graphics),
    }
}

/// What a model needs beside its weights and its KV cache: the engine's own buffers and the state of the layers that do
/// not attend; for Splash also its Python server and its draft's cache. Measured on a 48 GB Mac with each engine
/// running a turn: about 1.1 GB for llama.cpp, 1.2 to 2.4 GB for Splash, with a little more kept in hand.
fn margin(engine: LocalEngine) -> u64 {
    match engine {
        LocalEngine::Splash => 5 * GIB / 2,
        LocalEngine::Llamacpp => 5 * GIB / 4,
        LocalEngine::Strata => 2 * GIB,
    }
}
/// The context a model is given unless the person chose another (and plenty of memory is not available for 128K).
pub const DEFAULT_CONTEXT: u64 = 65_536;
/// The larger default context used when a model takes it and the computer has comfortable memory headroom for it.
pub const DEFAULT_LARGE_CONTEXT: u64 = 131_072;
/// Spare memory headroom required beyond 128K's fit before auto-defaulting from 64K to 128K.
const LARGE_CONTEXT_HEADROOM: u64 = 4 * GIB;
/// The bits of a KV cache entry unless the person chose others.
pub const DEFAULT_KV: u8 = 8;
/// What a token's KV is taken to take at 16 bits when a model's header does not say: a 7B model's, 32 layers of 8
/// KV heads of 128.
const UNKNOWN_KV: u64 = 32 * 8 * 256 * 2;
/// The context lengths offered, up to what a model takes.
const CONTEXTS: [u64; 7] = [16_384, 32_768, 65_536, 131_072, 262_144, 524_288, 1_048_576];

/// What a token's KV takes with `kv` bits, of what it takes at 16. llama.cpp's q8_0 and q4_0 keep 32 values in 34 and
/// 18 bytes; Splash's int8 keeps a scale beside its bytes too, and its nvfp4 takes 0.58 of that.
fn kv_share(engine: LocalEngine, kv: u8) -> f64 {
    match (engine, kv) {
        (_, 16) => 1.0,
        (LocalEngine::Llamacpp, 4) => 18.0 / 64.0,
        (LocalEngine::Splash, 4) => 0.58 * 34.0 / 64.0,
        _ => 34.0 / 64.0,
    }
}

/// The memory a model needs with `context` and `kv`: its weights, its KV cache, and `margin`; never less than what
/// its engine's makers say a computer needs for it, counted as the share of such a computer's memory a model gets.
pub fn needs(entry: &Entry, engine: LocalEngine, context: u64, kv: u8) -> u64 {
    let cache = (entry.kv_token as f64 * context as f64 * kv_share(engine, kv)) as u64;
    let estimate = entry.weights + cache + margin(engine);
    if engine == LocalEngine::Strata {
        return estimate;
    }
    estimate.max(room(entry.memory))
}

/// Why a GGUF brought into the models folder does not run where Strata serves the models.
const STRATA_OWN: &str = "Strata runs the models Umbratic offers for it, not a GGUF of your own.";

/// The smallest graphics card Strata starts a Qwen4 pack on.
const STRATA_SMALLEST_CARD: u64 = 6 * GIB;

/// Whether this computer runs a model that needs `needed` (`needs`). A Mac runs it in its memory, and Splash a model it
/// streams also when its weights do not fit, as long as its makers say this Mac has the memory and its cache fits. On
/// Windows llama.cpp fills the graphics card and puts the rest in main memory, so the two together are what a model
/// has. It runs well with all that every token goes through on the card: the whole of a model without experts, and
/// of one with them all but its experts, which wait in main memory at little cost. With less on the card it runs
/// slowly, if it loads.
pub fn fit(entry: &Entry, engine: LocalEngine, support: &LocalSupport, needed: u64) -> LocalFit {
    if support.memory == 0 {
        return LocalFit::Good;
    }
    match engine {
        LocalEngine::Splash if needed <= support.room => LocalFit::Good,
        LocalEngine::Splash if entry.streams && support.memory >= entry.memory && needed.saturating_sub(entry.weights) <= support.room => LocalFit::Slow,
        LocalEngine::Llamacpp if needed > has(engine, support) => LocalFit::None,
        LocalEngine::Llamacpp if needed.saturating_sub(entry.experts) <= card(support.graphics) => LocalFit::Good,
        LocalEngine::Llamacpp => LocalFit::Slow,
        // Strata keeps on the card what it has room for and reads the rest from main memory and the disk as it goes:
        // a pack runs well on the card it is made for, and starts, slower, on one of 6 GB.
        LocalEngine::Strata if support.graphics >= entry.memory => LocalFit::Good,
        LocalEngine::Strata if support.graphics >= STRATA_SMALLEST_CARD => LocalFit::Slow,
        _ => LocalFit::None,
    }
}

/// The context lengths offered for a model, up to what it takes (including 64K and 128K for Strata packs).
pub fn offered_contexts(entry: &Entry) -> Vec<u64> {
    contexts(entry.context)
}

/// The context lengths offered for a model that takes at most `most`.
pub fn contexts(most: u64) -> Vec<u64> {
    let offered: Vec<u64> = CONTEXTS.iter().copied().filter(|&context| context <= most).collect();
    if offered.is_empty() {
        vec![most]
    } else {
        offered
    }
}

/// The bits of KV cache an engine offers for a model, fewest first.
pub fn kvs(entry: &Entry) -> Vec<u8> {
    if matches!(entry.source, Source::Strata { .. }) {
        // Strata sizes its own cache, in 8 bits unless its setup chose otherwise.
        vec![8]
    } else if entry.four_bit {
        vec![4, 8, 16]
    } else {
        vec![8, 16]
    }
}

/// The context a model defaults to when no explicit choice has been made: 128K when the model takes it and the
/// computer has comfortable memory headroom (`LocalFit::Good` plus `LARGE_CONTEXT_HEADROOM`), otherwise 64K (capped
/// at the model's maximum).
pub fn default_context(entry: &Entry, engine: LocalEngine, support: &LocalSupport, kv: u8) -> u64 {
    if entry.context < DEFAULT_LARGE_CONTEXT || support.memory == 0 {
        return DEFAULT_CONTEXT.min(entry.context);
    }
    let needed = needs(entry, engine, DEFAULT_LARGE_CONTEXT, kv);
    let plenty = fit(entry, engine, support, needed) == LocalFit::Good
        && match engine {
            LocalEngine::Splash => needed.saturating_add(LARGE_CONTEXT_HEADROOM) <= support.room,
            LocalEngine::Llamacpp => needed.saturating_sub(entry.experts).saturating_add(LARGE_CONTEXT_HEADROOM) <= card(support.graphics),
            LocalEngine::Strata => support.graphics >= entry.memory.saturating_add(LARGE_CONTEXT_HEADROOM),
        };
    if plenty {
        DEFAULT_LARGE_CONTEXT
    } else {
        DEFAULT_CONTEXT.min(entry.context)
    }
}

/// How a model runs with what the person chose for it: its context, at most its own and one of those offered, and
/// its KV cache's bits, one its engine offers for it.
pub fn chosen(entry: &Entry, settings: Option<&LocalModelSettings>) -> (u64, u8) {
    chosen_with_default(entry, settings, DEFAULT_CONTEXT)
}

/// Like [`chosen`], picking `128K` by default instead of `64K` when `support` has `LocalFit::Good` headroom for it.
pub fn chosen_with(entry: &Entry, engine: LocalEngine, support: &LocalSupport, settings: Option<&LocalModelSettings>) -> (u64, u8) {
    let kv = settings.and_then(|settings| settings.kv).filter(|kv| kvs(entry).contains(kv)).unwrap_or(DEFAULT_KV);
    chosen_with_default(entry, settings, default_context(entry, engine, support, kv))
}

fn chosen_with_default(entry: &Entry, settings: Option<&LocalModelSettings>, default_ctx: u64) -> (u64, u8) {
    let offered = offered_contexts(entry);
    let wanted = settings.and_then(|settings| settings.context).unwrap_or(default_ctx);
    let context = if offered.contains(&wanted) { wanted } else { offered.iter().copied().filter(|&context| context <= wanted).max().unwrap_or(offered[0]) };
    let kv = settings.and_then(|settings| settings.kv).filter(|kv| kvs(entry).contains(kv)).unwrap_or(DEFAULT_KV);
    (context, kv)
}

/// The version of macOS, as its own SystemVersion.plist says it.
fn macos_version() -> Option<String> {
    let plist = std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist").ok()?;
    let after = plist.split("<key>ProductVersion</key>").nth(1)?;
    let value = after.split("<string>").nth(1)?.split("</string>").next()?;
    Some(value.trim().to_owned())
}

#[cfg(target_os = "macos")]
fn memory() -> u64 {
    let mut bytes: u64 = 0;
    let mut length = std::mem::size_of::<u64>();
    // SAFETY: hw.memsize is a 64-bit integer, written into `bytes` of that size.
    let said = unsafe { libc::sysctlbyname(c"hw.memsize".as_ptr(), (&mut bytes as *mut u64).cast(), &mut length, std::ptr::null_mut(), 0) };
    if said == 0 {
        bytes
    } else {
        0
    }
}

#[cfg(windows)]
fn memory() -> u64 {
    #[repr(C)]
    struct MemoryStatus {
        length: u32,
        load: u32,
        total_physical: u64,
        available_physical: u64,
        total_page_file: u64,
        available_page_file: u64,
        total_virtual: u64,
        available_virtual: u64,
        available_extended_virtual: u64,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalMemoryStatusEx(status: *mut MemoryStatus) -> i32;
    }
    let mut status = MemoryStatus {
        length: std::mem::size_of::<MemoryStatus>() as u32,
        load: 0,
        total_physical: 0,
        available_physical: 0,
        total_page_file: 0,
        available_page_file: 0,
        total_virtual: 0,
        available_virtual: 0,
        available_extended_virtual: 0,
    };
    // SAFETY: `status` is a MEMORYSTATUSEX with its length set, as the call asks.
    if unsafe { GlobalMemoryStatusEx(&mut status) } != 0 {
        status.total_physical
    } else {
        0
    }
}

#[cfg(target_os = "linux")]
fn memory() -> u64 {
    let info = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let total = info.lines().find_map(|line| line.strip_prefix("MemTotal:")).and_then(|kib| kib.trim().strip_suffix("kB")?.trim().parse::<u64>().ok());
    total.map_or(0, |kib| kib * 1024)
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
fn memory() -> u64 {
    0
}

/// The display adapters of Windows, as its registry lists them: each driver writes its card's memory under its own
/// number there.
#[cfg(windows)]
const ADAPTERS: &str = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";

/// A display adapter Windows has a driver for: its maker's and its own PCI ids, the name its driver gives it, and its
/// memory in bytes (0 when the driver does not say).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Adapter {
    pub vendor: u16,
    pub device: u16,
    pub name: String,
    pub memory: u64,
}

/// The display adapters of this computer, as their drivers wrote them in the registry: readable by any account, and
/// nothing is run to read them.
#[cfg(windows)]
fn adapters() -> Vec<Adapter> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(key: isize, subkey: *const u16, value: *const u16, flags: u32, kind: *mut u32, data: *mut u8, size: *mut u32) -> i32;
    }
    // HKEY_LOCAL_MACHINE; a value of 8 bytes (a QWORD, or binary of that length); a string.
    const MACHINE: isize = 0x8000_0002_u32 as i32 as isize;
    const EIGHT_BYTES: u32 = 0x0000_0040 | 0x0000_0008;
    const TEXT: u32 = 0x0000_0002;
    let wide = |text: &str| std::ffi::OsStr::new(text).encode_wide().chain(Some(0)).collect::<Vec<u16>>();
    let read = |subkey: &[u16], value: &str, flags: u32, data: &mut [u8]| -> Option<usize> {
        let value = wide(value);
        let mut size = data.len() as u32;
        // SAFETY: both names end in a zero, and `data` is the `size` bytes there is room for.
        let said = unsafe { RegGetValueW(MACHINE, subkey.as_ptr(), value.as_ptr(), flags, std::ptr::null_mut(), data.as_mut_ptr(), &mut size) };
        (said == 0).then_some(size as usize)
    };
    let text = |subkey: &[u16], value: &str| -> String {
        let mut data = [0u8; 1024];
        let Some(size) = read(subkey, value, TEXT, &mut data[..]) else { return String::new() };
        let units: Vec<u16> = data[..size].chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).take_while(|&unit| unit != 0).collect();
        String::from_utf16_lossy(&units)
    };
    (0..16)
        .filter_map(|number| {
            let subkey = wide(&format!("{ADAPTERS}\\{number:04}"));
            let subkey = subkey.as_slice();
            let (vendor, device) = pci_ids(&text(subkey, "MatchingDeviceId"))?;
            let mut bytes = [0u8; 8];
            let memory = match read(subkey, "HardwareInformation.qwMemorySize", EIGHT_BYTES, &mut bytes[..]) {
                Some(8) => u64::from_le_bytes(bytes),
                _ => 0,
            };
            Some(Adapter { vendor, device, name: text(subkey, "DriverDesc"), memory })
        })
        .collect()
}

#[cfg(not(windows))]
fn adapters() -> Vec<Adapter> {
    Vec::new()
}

/// The maker's and the device's PCI ids in a driver's `MatchingDeviceId`: "PCI\VEN_10DE&DEV_2684&…".
#[cfg_attr(not(windows), allow(dead_code))]
fn pci_ids(matching: &str) -> Option<(u16, u16)> {
    let upper = matching.to_ascii_uppercase();
    let hex = |after: &str| u16::from_str_radix(upper.split(after).nth(1)?.get(..4)?, 16).ok();
    Some((hex("VEN_")?, hex("DEV_")?))
}

/// The memory of this computer's largest graphics card, in bytes, as its driver wrote it in the registry; 0 when none
/// says. It tells the card before llama.cpp is here to list its devices, which is what says it from then on.
fn graphics() -> u64 {
    adapters().iter().map(|adapter| adapter.memory).max().unwrap_or(0)
}

const NVIDIA: u16 = 0x10DE;
const AMD: u16 = 0x1002;

/// The AMD chips Strata's Windows engines are built for, by the architecture each is: the RX 6800 to 6600 (gfx1030 to
/// gfx1032), the RX 7900 to 7600 (gfx1100 to gfx1102), Strix Point and Strix Halo (gfx1150, gfx1151), and the RX 9060
/// and 9070 with the Radeon AI PRO R9700 (gfx1200, gfx1201), as its release's engine packages list them.
const STRATA_AMD: [&str; 10] = ["gfx1030", "gfx1031", "gfx1032", "gfx1100", "gfx1101", "gfx1102", "gfx1150", "gfx1151", "gfx1200", "gfx1201"];

/// An AMD chip's architecture by its PCI device id, as Strata's own table has it (`WIN_AMD_DEVICE_ARCH`,
/// `WIN_AMD_UMA_IDS`): the cards, then Strix Halo and Strix Point; None for one the table leaves to its name.
fn amd_arch(device: u16) -> Option<&'static str> {
    Some(match device {
        0x744C | 0x7448 | 0x745E => "gfx1100",
        0x747E => "gfx1101",
        0x7480 => "gfx1102",
        0x7590 => "gfx1200",
        0x7550 | 0x7551 => "gfx1201",
        0x73BF | 0x73AF | 0x73A5 | 0x73A1 => "gfx1030",
        0x73DF => "gfx1031",
        0x73FF | 0x73EF | 0x73E3 => "gfx1032",
        0x1586 => "gfx1151",
        0x150E => "gfx1150",
        _ => return None,
    })
}

/// An AMD chip's architecture by its name, for one Strata's table does not list (`gfx_from_name`): "AMD Radeon RX
/// 7800 XT" is gfx1101. None when the name says nothing Strata knows.
fn amd_arch_named(name: &str) -> Option<&'static str> {
    let text = name.split_whitespace().collect::<Vec<_>>().join(" ").to_ascii_uppercase();
    let words: Vec<&str> = text.split(|letter: char| !letter.is_ascii_alphanumeric()).filter(|word| !word.is_empty()).collect();
    let has = |word: &str| words.contains(&word);
    let after = |first: &str| words.windows(2).find(|pair| pair[0] == first).and_then(|pair| pair[1].parse::<u32>().ok());
    if has("8060S") || has("8050S") || text.contains("RYZEN AI MAX") {
        return Some("gfx1151");
    }
    if has("R9700") || after("RX") == Some(9070) {
        return Some("gfx1201");
    }
    if matches!(after("RX"), Some(9060..=9069)) {
        return Some("gfx1200");
    }
    if has("880M") || has("890M") {
        return Some("gfx1150");
    }
    match after("RX") {
        Some(7900..=7999) => Some("gfx1100"),
        Some(7700..=7899) => Some("gfx1101"),
        Some(7500..=7699) => Some("gfx1102"),
        Some(6800..=6999) => Some("gfx1030"),
        Some(6700..=6799) => Some("gfx1031"),
        Some(6600..=6699) => Some("gfx1032"),
        _ => None,
    }
}

/// Whether Strata has an engine for one of these graphics cards: an NVIDIA card, or an AMD chip of an architecture its
/// Windows engines are built for. Intel's graphics, and an older Radeon, are left to llama.cpp.
pub fn strata_runs(adapters: &[Adapter]) -> bool {
    adapters.iter().any(|adapter| match adapter.vendor {
        NVIDIA => true,
        AMD => amd_arch(adapter.device).or_else(|| amd_arch_named(&adapter.name)).is_some_and(|arch| STRATA_AMD.contains(&arch)),
        _ => false,
    })
}

/// How a download stands.
#[derive(Clone, Copy, Debug, Default)]
struct Progress {
    done: u64,
    total: u64,
    step: Option<LocalStep>,
}

struct Download {
    progress: Progress,
    task: Option<tokio::task::AbortHandle>,
    /// When the interface was last told how it goes.
    told: Option<Instant>,
    /// A file being brought into the models folder: its name and size, listed until it is there.
    import: Option<(String, u64)>,
    /// Stops a copy, which runs on a thread of its own.
    stop: Arc<std::sync::atomic::AtomicBool>,
}

impl Download {
    fn new(progress: Progress) -> Download {
        Download { progress, task: None, told: None, import: None, stop: Arc::default() }
    }
}

/// The server running now, and the turns that use it.
struct Serving {
    id: String,
    port: u16,
    /// What it was started with: the context asked for and the KV cache's bits. Another choice starts it again.
    asked: (u64, u8),
    context: u64,
    output: u64,
    /// The efforts its chat template refuses, which llama.cpp answers with an error.
    rejected: Vec<String>,
    users: usize,
    last: Instant,
    process: Option<Process>,
}

/// What Splash said of a brought model when it prepared it, without loading it.
#[derive(Clone, Debug, PartialEq)]
enum Prepared {
    /// It runs; with the draft found in a model Umbratic downloaded, or the one in its own cache. `family` is the
    /// family Splash took it for: "Qwen4-35B-A3B"; `drafts` what the draft's files take, which Splash holds in memory
    /// beside the model.
    Runs { draft: Option<PathBuf>, family: Option<String>, drafts: u64 },
    /// It runs with its family's draft model, this repository, which is not on this computer: Download fetches it.
    Wants(String),
    /// Splash does not run it, and says why.
    Refused(String),
}

/// A GGUF the person brought into the models folder: one file, or every part of a split one.
#[derive(Clone, Debug)]
struct Brought {
    id: String,
    name: String,
    /// Its files, the first part first, and their bytes.
    files: Vec<PathBuf>,
    size: u64,
    /// What its header says, or why it is not a model that runs.
    header: Result<gguf::Header, String>,
    /// What Splash said of it, once asked; kept while its files stay as they were.
    prepared: Option<Prepared>,
    /// Its files' sizes and times, which tell when it changed.
    stamp: Vec<(u64, Option<std::time::SystemTime>)>,
}

#[derive(Default)]
struct State {
    downloads: HashMap<String, Download>,
    failed: HashMap<String, String>,
    serving: Option<Serving>,
    /// The models brought into the models folder, as last looked at (`scan`).
    brought: Vec<Brought>,
    /// The memory of the graphics card llama.cpp runs on, once it listed the devices (`--list-devices`).
    graphics: Option<u64>,
    /// How each model runs, as set in Settings.
    settings: std::collections::BTreeMap<String, LocalModelSettings>,
    /// Files that did not come into the models folder, by the id they were to have: their name and size.
    lost: HashMap<String, (String, u64)>,
    /// The release the person brought the engine up to (`engine.json`), used while it is later than the catalog's.
    chosen: Option<Release>,
    /// The newest release the engine's makers publish, once they were asked (`check_engine`).
    newest: Option<Release>,
    /// They are being asked now.
    checking: bool,
    /// Where they are asked, when not GitHub.
    published: Option<String>,
}

#[derive(Default)]
struct LiveSpeed {
    offset: u64,
    tokens: f64,
    seconds: f64,
    last: Option<f64>,
}

/// What a turn holds while it runs on a local model: the server it talks to, kept running until the turn ends.
pub struct Lease {
    local: Arc<Local>,
    pub id: String,
    pub name: String,
    pub port: u16,
    pub context: u64,
    pub output: u64,
    /// The reasoning efforts its server takes (`Local::efforts`), which OpenCode is told as the model's variants.
    pub efforts: Vec<String>,
    /// Those of them its chat template refuses: each is sent as the nearest it takes.
    pub rejected: Vec<String>,
    /// How far the server's log had got when the turn began: what follows is of this turn.
    mark: u64,
    live: Mutex<LiveSpeed>,
}

impl Lease {
    /// What OpenCode is told of the model's server, as its configuration's provider of this name: OpenCode 2 and
    /// OpenCode 1 each in their own shape. No key: the server takes none. Each effort is a variant that sends it
    /// as the request's `reasoning_effort`: OpenCode 2 lists variants, OpenCode 1 keeps them by name.
    pub fn provider(&self, v1: bool) -> Value {
        let url = format!("http://127.0.0.1:{}/v1", self.port);
        let mut model = json!({"name": self.name, "limit": {"context": self.context, "output": self.output}});
        if !self.efforts.is_empty() {
            // An effort the template refuses is sent as the nearest it takes, or not at all.
            let sent = |effort: &String| match taken(effort, &self.rejected) {
                Some(effort) => json!({"reasoningEffort": effort}),
                None => json!({}),
            };
            model["variants"] = if v1 {
                self.efforts.iter().map(|effort| (effort.clone(), sent(effort))).collect::<serde_json::Map<String, Value>>().into()
            } else {
                self.efforts.iter().map(|effort| json!({"id": effort, "settings": sent(effort)})).collect::<Vec<Value>>().into()
            };
            if v1 {
                model["reasoning"] = json!(true);
            }
        }
        let models = json!({ self.id.clone(): model });
        if v1 {
            json!({"name": "Umbratic", "npm": "@ai-sdk/openai-compatible", "options": {"baseURL": url}, "models": models})
        } else {
            json!({"name": "Umbratic", "package": "@opencode/ai/providers/openai-compatible", "settings": {"baseURL": url}, "models": models})
        }
    }

    /// The tokens a second the model wrote this turn's answers at, as its server said of each in its log.
    pub fn speed(&self) -> Option<f64> {
        use std::io::{Read, Seek, SeekFrom};
        let mut log = std::fs::File::open(self.local.root.join(SERVER_LOG)).ok()?;
        log.seek(SeekFrom::Start(self.mark)).ok()?;
        let mut said = Vec::new();
        log.read_to_end(&mut said).ok()?;
        speed_said(&String::from_utf8_lossy(&said))
    }

    /// Incrementally reads newly flushed complete lines from `server.log` since `mark`, updating and returning the
    /// cumulative tokens/sec rate rounded to 0.1 without re-reading earlier log lines.
    pub fn live_speed(&self) -> Option<f64> {
        use std::io::{Read, Seek, SeekFrom};
        let mut state = self.live.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut log = std::fs::File::open(self.local.root.join(SERVER_LOG)).ok()?;
        let len = log.metadata().ok()?.len();
        if len > state.offset {
            log.seek(SeekFrom::Start(state.offset)).ok()?;
            let mut buf = Vec::new();
            log.read_to_end(&mut buf).ok()?;
            if let Some(last_nl) = buf.iter().rposition(|&b| b == b'\n') {
                let text = String::from_utf8_lossy(&buf[..=last_nl]);
                let live = &mut *state;
                accumulate_speed(&text, &mut live.tokens, &mut live.seconds);
                live.offset += (last_nl + 1) as u64;
                if live.tokens > 0.0 && live.seconds > 0.0 {
                    live.last = Some((live.tokens / live.seconds * 10.0).round() / 10.0);
                }
            }
        }
        state.last
    }
}

/// The effort sent for `effort` to a server whose chat template refuses `rejected`: itself when it is taken, else the
/// nearest that is, a lesser one first. None, which turns thinking off, stands in for no other and no other for it.
fn taken<'a>(effort: &'a str, rejected: &[String]) -> Option<&'a str> {
    let refused = |effort: &str| rejected.iter().any(|rejected| rejected == effort);
    if !refused(effort) {
        return Some(effort);
    }
    let levels = &EFFORTS[1..];
    let at = levels.iter().position(|level| *level == effort)?;
    levels[..at].iter().rev().chain(&levels[at + 1..]).find(|level| !refused(level)).copied()
}

fn parse_speed_line(line: &str) -> Option<(f64, f64)> {
    let number = |text: &str| text.trim().replace(',', "").parse::<f64>().ok();
    if line.contains("Done · ") {
        let part = |unit: &str| line.split(" · ").find_map(|part| part.trim().strip_suffix(unit).and_then(number));
        let written = line.split(" · ").find_map(|part| part.trim().strip_prefix("output ").and_then(number));
        written.zip(part(" tok/s")).filter(|(_, rate)| *rate > 0.0).map(|(written, rate)| (written, written / rate))
    } else if let Some(rest) = line.trim_start().strip_prefix("eval time =") {
        let (took, rest) = rest.split_once(" ms /").unzip();
        let written = rest.and_then(|rest| rest.split_once(" tokens")).and_then(|(written, _)| number(written));
        took.and_then(number).zip(written).map(|(took, written)| (written, took / 1000.0))
    } else {
        None
    }
}

fn accumulate_speed(log: &str, tokens: &mut f64, seconds: &mut f64) {
    for line in log.lines() {
        if let Some((written, took)) = parse_speed_line(line) {
            *tokens += written;
            *seconds += took;
        }
    }
}

/// The tokens a second a server's log says it wrote at, over every answer in `log`: the tokens of all of them by the
/// time they all took. Splash ends each with "Done · … · output 103 · … · 91.7 tok/s · …"; llama.cpp with
/// "eval time = 1234.56 ms / 100 tokens (…)", under a line of the same shape for the prompt it read.
fn speed_said(log: &str) -> Option<f64> {
    let (mut tokens, mut seconds) = (0.0, 0.0);
    accumulate_speed(log, &mut tokens, &mut seconds);
    (tokens > 0.0 && seconds > 0.0).then(|| (tokens / seconds * 10.0).round() / 10.0)
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut state = self.local.held();
        if let Some(serving) = state.serving.as_mut().filter(|serving| serving.id == self.id && serving.port == self.port) {
            serving.users = serving.users.saturating_sub(1);
            serving.last = Instant::now();
        }
        drop(state);
        self.local.freed.notify_waiters();
        // The list says whether a turn uses the model.
        self.local.tell(false);
    }
}

type Told = Box<dyn Fn(bool) + Send + Sync>;

pub struct Local {
    root: PathBuf,
    catalog: Option<Catalog>,
    support: LocalSupport,
    idle: Duration,
    /// How long a download may get no further (`STALL`).
    stall: Duration,
    state: Mutex<State>,
    /// One turn at a time decides which server runs, and starts it.
    starting: tokio::sync::Mutex<()>,
    /// Told when a turn stops using the server.
    freed: Notify,
    /// The engine is fetched once, whichever download needs it first.
    fetching_engine: tokio::sync::Mutex<()>,
    /// Told when what `list` says changed: with true when a model became ready or was removed.
    told: OnceLock<Told>,
    /// What takes dictation on this computer; none where llama.cpp is not published.
    listens: Option<dictation::Listens>,
    /// The server that transcribes, while it runs. Held while it starts, so that one does.
    listening: tokio::sync::Mutex<Option<dictation::Listening>>,
}

/// The local models of this run of the engine, which OpenCode's turns and its listing reach.
static SHARED: RwLock<Option<Arc<Local>>> = RwLock::new(None);

/// The local models the engine set up, once it has.
pub fn shared() -> Option<Arc<Local>> {
    SHARED.read().unwrap_or_else(|poisoned| poisoned.into_inner()).clone()
}

/// Makes `local` the one OpenCode's turns and listing reach.
pub fn share(local: Arc<Local>) {
    *SHARED.write().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(local);
}

/// The model of a turn's `model` when it names a local one: "umbratic/qwen4-35b-a3b".
pub fn named(model: &str) -> Option<&str> {
    model.strip_prefix(PROVIDER)?.strip_prefix('/').filter(|id| !id.is_empty())
}

/// Whether OpenCode has `session` among those it keeps in Umbratic's data folder for local models (the `data` folder
/// of `sandbox::private_folders`). OpenCode takes a session it does not have as a new one, empty, so a chat whose
/// session is elsewhere (begun before these folders were) would go on without its brief. Its store is read as it is
/// today; one that cannot be read that way is taken to have it.
pub fn opencode_keeps(data: &Path, session: &str) -> bool {
    let store = data.join("opencode").join("data").join("opencode").join("opencode.db");
    if !store.is_file() {
        return false;
    }
    let Ok(db) = rusqlite::Connection::open_with_flags(&store, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX) else {
        return true;
    };
    let mut known = false;
    for table in ["session_v2", "session"] {
        match db.query_row(&format!("SELECT 1 FROM {table} WHERE id = ?1"), [session], |_| Ok(())) {
            Ok(()) => return true,
            Err(rusqlite::Error::QueryReturnedNoRows) => known = true,
            Err(_) => {}
        }
    }
    !known
}

/// Lists the local models that are ready among OpenCode's, in place of those listed before, once OpenCode is
/// installed: it runs them.
pub fn list_in(provider: &mut Provider) {
    if provider.id != ProviderId::OpenCode {
        return;
    }
    let ready = if provider.installed { shared().map(|local| local.ready_models()).unwrap_or_default() } else { Vec::new() };
    list_ready(provider, ready);
}

fn list_ready(provider: &mut Provider, ready: Vec<Model>) {
    provider.models.retain(|model| !model.local);
    provider.models.extend(ready);
}

impl Local {
    /// The local models kept under `root`, as `catalog` offers them. Leaves nothing behind of a run of the engine that
    /// ended without stopping: an unpacking cut short, a server still running.
    pub fn new(root: PathBuf, catalog: Option<Catalog>) -> Arc<Local> {
        Self::with_idle(root, catalog, IDLE)
    }

    pub fn with_idle(root: PathBuf, catalog: Option<Catalog>, idle: Duration) -> Arc<Local> {
        Self::with_limits(root, catalog, idle, STALL)
    }

    fn with_limits(root: PathBuf, catalog: Option<Catalog>, idle: Duration, stall: Duration) -> Arc<Local> {
        Self::made(root, catalog, idle, stall, dictation::offered())
    }

    fn made(root: PathBuf, catalog: Option<Catalog>, idle: Duration, stall: Duration, listens: Option<dictation::Listens>) -> Arc<Local> {
        let support = support(catalog.as_ref());
        let local = Arc::new(Local {
            root,
            catalog,
            support,
            idle,
            stall,
            state: Mutex::default(),
            starting: tokio::sync::Mutex::new(()),
            freed: Notify::new(),
            fetching_engine: tokio::sync::Mutex::new(()),
            told: OnceLock::new(),
            listens,
            listening: tokio::sync::Mutex::new(None),
        });
        local.keeps_chosen();
        // Before any server of this run starts, so that its record is not taken for one left behind.
        local.tidy();
        local.rescan();
        local.lists_devices();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(Self::keep_stopping_idle(Arc::downgrade(&local)));
            local.brings_engine_along();
        }
        local
    }

    /// What is told when the list changes. Set once.
    pub fn when_changed(&self, told: impl Fn(bool) + Send + Sync + 'static) {
        let _ = self.told.set(Box::new(told));
    }

    fn tell(&self, ready_changed: bool) {
        if let Some(told) = self.told.get() {
            told(ready_changed);
        }
    }

    fn held(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The model of this id: one Umbratic offers, or one brought into the models folder.
    fn entry(&self, id: &str) -> Option<Entry> {
        let engine = self.catalog.as_ref().map(|catalog| catalog.engine);
        self.catalog.as_ref()?.models.iter().find(|entry| entry.id == id).cloned().or_else(|| {
            let state = self.held();
            state.brought.iter().find(|brought| brought.id == id).map(|brought| brought.entry(engine))
        })
    }

    /// The release of the engine in use: the one the person brought it up to while that is later than the one
    /// Umbratic comes with, else that one.
    fn release(&self) -> Option<Release> {
        let tested = &self.catalog.as_ref()?.release;
        let chosen = self.held().chosen.clone();
        Some(chosen.filter(|chosen| later(version(chosen), version(tested))).unwrap_or_else(|| tested.clone()))
    }

    fn engine_dir(&self) -> Option<PathBuf> {
        Some(self.root.join("engines").join(self.release()?.name))
    }

    fn engine_ready(&self) -> bool {
        self.engine_dir().is_some_and(|dir| dir.join(READY).is_file())
    }

    /// The folder all models are in.
    pub fn models_dir(&self) -> PathBuf {
        self.root.join("models")
    }

    fn model_dir(&self, id: &str) -> PathBuf {
        self.models_dir().join(id)
    }

    /// Whether a model is here to run: one Umbratic offers once downloaded, one brought once Splash did not refuse it.
    fn model_ready(&self, id: &str) -> bool {
        if self.catalog.as_ref().is_some_and(|catalog| catalog.models.iter().any(|entry| entry.id == id)) {
            return self.model_dir(id).join(READY).is_file();
        }
        if self.catalog.as_ref().is_some_and(|catalog| catalog.engine == LocalEngine::Strata) {
            return false;
        }
        let state = self.held();
        // One still coming in, or being made ready, is not yet.
        !state.downloads.contains_key(id)
            && state
                .brought
                .iter()
                .find(|brought| brought.id == id)
                .is_some_and(|brought| brought.header.is_ok() && !matches!(brought.prepared, Some(Prepared::Refused(_) | Prepared::Wants(_))))
    }

    /// The HOME Splash runs the brought models with, inside the models folder: it keeps what Splash prepares of them,
    /// and their draft models.
    fn brought_home(&self) -> PathBuf {
        self.models_dir().join(".splash")
    }

    /// Takes how each model runs, as set in Settings. Says whether that changed.
    pub fn configure(&self, settings: &std::collections::BTreeMap<String, LocalModelSettings>) -> bool {
        let mut state = self.held();
        let changed = &state.settings != settings;
        state.settings = settings.clone();
        changed
    }

    fn settings_of(&self, id: &str) -> Option<LocalModelSettings> {
        self.held().settings.get(id).copied()
    }

    /// Whether the local model `id` is allowed to spawn subagents in direct messages (defaults to `true`).
    pub fn subagents_allowed(&self, id: &str) -> bool {
        self.settings_of(id).and_then(|s| s.subagents).unwrap_or(true)
    }

    /// Looks at the models folder again, for files the person put there or took away. Tells what changed.
    pub fn rescan(&self) {
        let taken: Vec<String> = self.catalog.as_ref().map(|catalog| catalog.models.iter().map(|entry| entry.id.clone()).collect()).unwrap_or_default();
        let before = self.held().brought.clone();
        let now = scan(&self.models_dir(), &taken, &before);
        let changed = now
            .iter()
            .map(|brought| (&brought.id, &brought.files, &brought.stamp))
            .ne(before.iter().map(|brought| (&brought.id, &brought.files, &brought.stamp)));
        self.held().brought = now;
        if changed {
            self.tell(true);
        }
    }

    /// The reasoning efforts a model takes, least first. One Splash installed has those Splash recorded as it did, by
    /// what the model's own chat template makes of them, with "none" first where the model thinks unasked and none
    /// turns that off: empty until it is installed, and where its template tells no efforts apart. One the person
    /// brought, and any that llama.cpp runs, has them all (`EFFORTS`).
    pub fn efforts(&self, entry: &Entry) -> Vec<String> {
        match &entry.source {
            Source::Splash { model, .. } => splash_efforts(&self.model_dir(&entry.id).join("home"), model),
            Source::Brought { .. } | Source::Gguf { .. } => EFFORTS.iter().map(|effort| (*effort).to_owned()).collect(),
            Source::Strata { .. } => STRATA_EFFORTS.iter().map(|effort| (*effort).to_owned()).collect(),
        }
    }

    /// The models that are ready, as OpenCode lists them.
    pub fn ready_models(&self) -> Vec<Model> {
        let Some(catalog) = &self.catalog else { return Vec::new() };
        if !self.engine_ready() {
            return Vec::new();
        }
        let support = self.support_now();
        let brought: Vec<Entry> = self.held().brought.iter().map(|brought| brought.entry(Some(catalog.engine))).collect();
        catalog
            .models
            .iter()
            .chain(&brought)
            .filter(|entry| self.model_ready(&entry.id))
            .map(|entry| Model {
                id: format!("{PROVIDER}/{}", entry.id),
                label: entry.name.clone(),
                efforts: self.efforts(entry),
                context_window: Some(chosen_with(entry, catalog.engine, &support, self.settings_of(&entry.id).as_ref()).0),
                fast: false,
                default: false,
                local: true,
            })
            .collect()
    }

    /// Whether this computer can run local models, with what it has for them now.
    fn support_now(&self) -> LocalSupport {
        let mut support = self.support.clone();
        // What llama.cpp lists is what it runs on; until it is here, or when it lists none, what Windows says.
        support.graphics = self.held().graphics.filter(|&listed| listed > 0).unwrap_or(support.graphics);
        support
    }

    /// The local models and where each stands: those Umbratic offers, then those brought into the models folder.
    pub fn list(&self) -> LocalModels {
        let engine_ready = self.engine_ready();
        let support = self.support_now();
        let folder = self.models_dir().to_string_lossy().into_owned();
        let dictation = self.dictation();
        let Some(catalog) = &self.catalog else {
            return LocalModels { support, folder, engine_ready: false, engine_size: 0, engine: None, models: Vec::new(), dictation };
        };
        let engine = catalog.engine;
        let state = self.held();
        let row = |entry: &Entry, state_now: LocalState, progress: Progress, error: Option<String>, imported: bool| {
            let (context, kv) = chosen_with(entry, engine, &support, state.settings.get(&entry.id));
            let needed = needs(entry, engine, context, kv);
            let served = state.serving.as_ref().filter(|serving| serving.id == entry.id);
            LocalModel {
                id: entry.id.clone(),
                name: entry.name.clone(),
                model: format!("{PROVIDER}/{}", entry.id),
                size: entry.size,
                imported,
                detail: match &entry.source {
                    Source::Brought { detail, .. } => detail.clone(),
                    _ => None,
                },
                needs: needed,
                fit: fit(entry, engine, &support, needed),
                context,
                max_context: entry.context,
                contexts: offered_contexts(entry),
                kv,
                kvs: kvs(entry),
                output: entry.output.min(context / 4),
                state: state_now,
                done: progress.done,
                total: progress.total,
                step: progress.step,
                error: if state_now == LocalState::Failed { error } else { None },
                loaded: served.is_some(),
                in_use: served.is_some_and(|serving| serving.users > 0),
                subagents: state.settings.get(&entry.id).and_then(|s| s.subagents).unwrap_or(true),
            }
        };
        let mut models: Vec<LocalModel> = catalog
            .models
            .iter()
            .map(|entry| {
                let ready = engine_ready && self.model_dir(&entry.id).join(READY).is_file();
                let downloading = state.downloads.get(&entry.id).map(|download| download.progress);
                let error = state.failed.get(&entry.id).cloned();
                let (now, progress) = match (ready, downloading, &error) {
                    (_, Some(progress), _) => (LocalState::Downloading, progress),
                    (true, None, _) => (LocalState::Ready, Progress { done: entry.size, total: entry.size, step: None }),
                    (false, None, error) => {
                        let done = on_disk(&self.model_dir(&entry.id)).min(entry.size);
                        (if error.is_some() { LocalState::Failed } else { LocalState::Absent }, Progress { done, total: entry.size, step: None })
                    }
                };
                row(entry, now, progress, error, false)
            })
            .collect();
        for brought in &state.brought {
            let entry = brought.entry(Some(engine));
            let whole = Progress { done: entry.size, total: entry.size, step: None };
            let refused = match (&brought.header, &brought.prepared) {
                _ if engine == LocalEngine::Strata => Some(STRATA_OWN.to_owned()),
                (Err(why), _) | (_, Some(Prepared::Refused(why))) => Some(why.clone()),
                _ => state.failed.get(&entry.id).cloned(),
            };
            let (now, progress, error) = match (state.downloads.get(&entry.id), refused) {
                (Some(download), _) => (LocalState::Downloading, download.progress, None),
                (None, Some(why)) => (LocalState::Failed, whole, Some(why)),
                // Wanting the engine or its draft, Download fetches it.
                (None, None) if !engine_ready || matches!(brought.prepared, Some(Prepared::Wants(_))) => {
                    (LocalState::Absent, Progress { done: 0, ..whole }, None)
                }
                (None, None) => (LocalState::Ready, whole, None),
            };
            models.push(row(&entry, now, progress, error, true));
        }
        for (id, (name, size)) in &state.lost {
            let entry =
                Brought { id: id.clone(), name: name.clone(), files: Vec::new(), size: *size, header: Err(String::new()), prepared: None, stamp: Vec::new() }
                    .entry(Some(engine));
            models.push(row(&entry, LocalState::Failed, Progress { done: 0, total: *size, step: None }, state.failed.get(id).cloned(), true));
        }
        // A file still on its way into the folder.
        for (id, download) in &state.downloads {
            if let (Some((name, size)), false) = (&download.import, models.iter().any(|model| &model.id == id)) {
                let entry = Brought {
                    id: id.clone(),
                    name: name.clone(),
                    files: Vec::new(),
                    size: *size,
                    header: Err(String::new()),
                    prepared: None,
                    stamp: Vec::new(),
                }
                .entry(Some(engine));
                models.push(row(&entry, LocalState::Downloading, download.progress, None, true));
            }
        }
        let chosen = state.chosen.clone().filter(|chosen| later(version(chosen), version(&catalog.release)));
        let release = chosen.as_ref().unwrap_or(&catalog.release);
        let updating = state.downloads.get(ENGINE).map(|download| download.progress);
        let engine_state = LocalEngineState {
            version: version(release).to_owned(),
            tested: version(&catalog.release).to_owned(),
            latest: state.newest.as_ref().map(|newest| version(newest).to_owned()),
            newer: state.newest.as_ref().is_some_and(|newest| later(version(newest), version(release))),
            checking: state.checking,
            updating: updating.is_some(),
            done: updating.map_or(0, |progress| progress.done),
            total: updating.map_or(0, |progress| progress.total),
            error: state.failed.get(ENGINE).cloned(),
        };
        LocalModels { support, folder, engine_ready, engine_size: release.size, engine: Some(engine_state), models, dictation }
    }

    /// Starts downloading a model, and the engine first if it is not here yet; for a brought one, the engine and the
    /// draft Splash runs it with when they are not here. How it goes is told as it goes.
    pub fn download(self: &Arc<Self>, id: &str) -> Result<(), String> {
        let entry = self.entry(id).ok_or("Umbratic does not offer that model.")?;
        if let Some(reason) = &self.support.reason {
            return Err(reason.clone());
        }
        let engine = self.catalog.as_ref().map(|catalog| catalog.engine).ok_or("This computer has no engine for local models.")?;
        let brought = matches!(entry.source, Source::Brought { .. });
        if brought && engine == LocalEngine::Strata {
            return Err(STRATA_OWN.to_owned());
        }
        let support = self.support_now();
        let (context, kv) = chosen_with(&entry, engine, &support, self.settings_of(id).as_ref());
        let needed = needs(&entry, engine, context, kv);
        if !brought && engine == LocalEngine::Strata && fit(&entry, engine, &support, needed) == LocalFit::None {
            return Err(format!("{} needs a graphics card with at least {} GB of memory.", entry.name, STRATA_SMALLEST_CARD / GIB));
        }
        if !brought && fit(&entry, engine, &support, needed) == LocalFit::None {
            return Err(format!(
                "{} needs {} GB of memory; this computer has {} GB for models.",
                entry.name,
                needed.div_ceil(GIB),
                has(engine, &support) / GIB
            ));
        }
        if self.engine_ready() && self.model_ready(id) {
            return Ok(());
        }
        {
            let mut state = self.held();
            if state.downloads.contains_key(id) {
                return Ok(());
            }
            if state.downloads.contains_key(ENGINE) {
                return Err(format!("The engine is being updated. Download {} once it is done.", entry.name));
            }
            state.failed.remove(id);
            let total = if brought { 0 } else { entry.size };
            state.downloads.insert(id.to_owned(), Download::new(Progress { done: 0, total, step: Some(LocalStep::Model) }));
        }
        let local = self.clone();
        let task = tokio::spawn(async move {
            let done = if brought { local.fetch_for_brought(&entry).await } else { local.fetch(&entry).await };
            local.lists_devices();
            local.finished(&entry.id, done);
        });
        if let Some(download) = self.held().downloads.get_mut(id) {
            download.task = Some(task.abort_handle());
        }
        self.tell(false);
        Ok(())
    }

    /// Takes up the release the person brought the engine up to (`engine.json`), until Umbratic comes with one as new:
    /// then it is forgotten, with its folder.
    fn keeps_chosen(&self) {
        let (Some(catalog), Some(kept)) = (&self.catalog, kept_release(&self.root)) else { return };
        let engine = |release: &Release| release.name.split('-').next().map(str::to_owned);
        if engine(&kept) == engine(&catalog.release) && later(version(&kept), version(&catalog.release)) {
            self.held().chosen = Some(kept);
            return;
        }
        let _ = std::fs::remove_file(self.root.join(CHOSEN));
        if kept.name != catalog.release.name {
            let engines = self.root.join("engines");
            crate::store::remove_own_folder(&engines, &engines.join(&kept.name));
        }
    }

    /// Fetches the engine Umbratic now comes with when a model here ran on an earlier one, so that the model stays
    /// ready, told as an update of the engine is; the earlier one's folder goes once it is here. Not for Strata, whose
    /// setup brings its engine along with its Control (`bring_engine`).
    fn brings_engine_along(self: &Arc<Self>) {
        let (Some(catalog), Some(release)) = (&self.catalog, self.release()) else { return };
        let engine = catalog.engine;
        let downloaded = catalog.models.iter().any(|entry| self.model_dir(&entry.id).join(READY).is_file()) || !self.held().brought.is_empty();
        if engine == LocalEngine::Strata || !downloaded || self.engine_ready() {
            return;
        }
        self.held().downloads.insert(ENGINE.to_owned(), Download::new(Progress { done: 0, total: release.size, step: Some(LocalStep::Engine) }));
        let local = self.clone();
        let task = tokio::spawn(async move {
            let done = {
                let _one = local.fetching_engine.lock().await;
                if local.engine_ready() {
                    Ok(())
                } else {
                    local.fetch_engine(ENGINE, &release, release.size).await
                }
            };
            if done.is_ok() {
                let engines = local.root.join("engines");
                let kind = release.name.split('-').next().unwrap_or_default().to_owned() + "-";
                for entry in std::fs::read_dir(&engines).into_iter().flatten().flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.starts_with(&kind) && name != release.name {
                        crate::store::remove_own_folder(&engines, &entry.path());
                    }
                }
            }
            local.finished(ENGINE, done);
        });
        if let Some(download) = self.held().downloads.get_mut(ENGINE) {
            download.task = Some(task.abort_handle());
        }
    }

    /// Asks the engine's makers for their newest release, on a task of its own. What they say, or why they could not
    /// be asked, is told.
    pub fn check_engine(self: &Arc<Self>) {
        let Some(catalog) = &self.catalog else { return };
        let engine = catalog.engine;
        let from = {
            let mut state = self.held();
            if state.checking {
                return;
            }
            state.checking = true;
            state.failed.remove(ENGINE);
            state.published.clone().unwrap_or_else(|| GITHUB.to_owned())
        };
        self.tell(false);
        let local = self.clone();
        tokio::spawn(async move {
            let newest = local.newest_release(engine, &from).await;
            {
                let mut state = local.held();
                state.checking = false;
                match newest {
                    Ok(release) => state.newest = Some(release),
                    Err(why) => {
                        crate::log_warn!("local", "the engine's newest release was not found: {why}");
                        state.failed.insert(ENGINE.to_owned(), why);
                    }
                }
            }
            local.tell(false);
        });
    }

    /// The newest release an engine's makers publish, with the archive for this computer. Splash's newest release has
    /// it. llama.cpp's archives are in its builds, "b13361", and a numbered release names the build it is in a file.
    /// Strata's newest release has its Control, of a version of its own: "strata-control-0.1.84-windows-x86_64.zip".
    async fn newest_release(&self, engine: LocalEngine, from: &str) -> Result<Release, String> {
        match engine {
            LocalEngine::Splash => {
                let said = self.asked(&format!("{from}/repos/incoai/splash/releases/latest")).await?;
                let tag = tag_of(&said)?;
                let macos = macos_version().and_then(|version| version.split('.').next()?.parse::<u64>().ok()).unwrap_or(0);
                let names = said["assets"].as_array().into_iter().flatten().filter_map(|asset| asset["name"].as_str());
                let asset = splash_asset(names, tag, macos).ok_or("The newest Splash has no download for this Mac's macOS.")?;
                published(&said, format!("splash-{tag}"), from, |name| name == asset)
            }
            LocalEngine::Llamacpp => {
                let mut said = self.asked(&format!("{from}/repos/ggml-org/llama.cpp/releases/latest")).await?;
                if !is_build(tag_of(&said)?) {
                    let named = said["assets"].as_array().into_iter().flatten().find(|asset| asset["name"] == "nightly-tag.txt");
                    let url = named.and_then(|asset| asset["browser_download_url"].as_str()).filter(|url| downloads_from(url, from));
                    let build = self.fetched(url.ok_or("The newest llama.cpp does not name its build.")?).await?;
                    let build = build.trim();
                    if !is_build(build) {
                        return Err("The newest llama.cpp does not name its build.".to_owned());
                    }
                    said = self.asked(&format!("{from}/repos/ggml-org/llama.cpp/releases/tags/{build}")).await?;
                }
                let tag = tag_of(&said)?;
                let asset = llama_asset(tag, std::env::consts::OS, std::env::consts::ARCH).ok_or("llama.cpp has no build for this computer.")?;
                published(&said, format!("llama-{tag}"), from, |name| name == asset)
            }
            LocalEngine::Strata => {
                let said = self.asked(&format!("{from}/repos/Niko1221/Strata/releases/latest")).await?;
                let names = said["assets"].as_array().into_iter().flatten().filter_map(|asset| asset["name"].as_str());
                let (asset, version) = strata_asset(names).ok_or("The newest Strata has no Control for Windows.")?;
                let (asset, version) = (asset.to_owned(), version.to_owned());
                published(&said, format!("strata-{version}"), from, |name| name == asset)
            }
        }
    }

    /// What an address answers, as JSON.
    async fn asked(&self, url: &str) -> Result<Value, String> {
        serde_json::from_str(&self.fetched(url).await?).map_err(|_| "The newest release could not be read.".to_owned())
    }

    /// What an address answers, with `curl`: a small text.
    async fn fetched(&self, url: &str) -> Result<String, String> {
        let failed = |why: String| format!("The newest release could not be looked up: {why}");
        let arguments: Vec<OsString> = [
            "-q",
            "--fail",
            "--location",
            "--silent",
            "--show-error",
            "--proto",
            "=https,file",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "20",
            "--max-time",
            "60",
            "--max-filesize",
            "4000000",
            "--header",
            "Accept: application/vnd.github+json",
            url,
        ]
        .iter()
        .map(OsString::from)
        .collect();
        let mut curl = providers::start_process(&curl_program(), &arguments, &self.environment(None, true), None, Stdio::piped(), Stdio::piped())
            .map_err(|error| failed(format!("{error}.")))?;
        let complaints = read_tail(curl.child.stderr.take());
        let mut said = Vec::new();
        if let Some(mut output) = curl.child.stdout.take() {
            let _ = output.read_to_end(&mut said).await;
        }
        let status = curl.child.wait().await.map_err(|error| failed(format!("{error}.")))?;
        curl.ended();
        if !status.success() {
            let why = complaints.await.unwrap_or_default();
            return Err(failed(if why.is_empty() { format!("curl ended with {status}.") } else { why }));
        }
        Ok(String::from_utf8_lossy(&said).into_owned())
    }

    /// Brings the engine up to the newest release its makers publish (`check_engine`): fetched, checked against the
    /// SHA-256 they say of it, and unpacked beside the one in use, which stays in use until the new one is there.
    /// Told as it goes like a download. Refused while a model downloads, which may be using the engine, or answers.
    pub fn update_engine(self: &Arc<Self>) -> Result<(), String> {
        let engine = self.catalog.as_ref().map(|catalog| catalog.engine).ok_or("This computer has no engine for local models.")?;
        let now = self.release().ok_or("This computer has no engine for local models.")?;
        let newest = {
            let mut state = self.held();
            let Some(newest) = state.newest.clone().filter(|newest| later(version(newest), version(&now))) else { return Ok(()) };
            if state.downloads.contains_key(ENGINE) {
                return Ok(());
            }
            if !state.downloads.is_empty() {
                return Err("A model is downloading. Update the engine once it is done.".to_owned());
            }
            if state.serving.as_ref().is_some_and(|serving| serving.users > 0) {
                return Err("A local model is answering in a chat. Update the engine once it is done.".to_owned());
            }
            state.failed.remove(ENGINE);
            state.downloads.insert(ENGINE.to_owned(), Download::new(Progress { done: 0, total: newest.size, step: Some(LocalStep::Engine) }));
            newest
        };
        let local = self.clone();
        let task = tokio::spawn(async move {
            let done = local.bring_engine(engine, &newest).await;
            local.finished(ENGINE, done);
        });
        if let Some(download) = self.held().downloads.get_mut(ENGINE) {
            download.task = Some(task.abort_handle());
        }
        self.tell(false);
        Ok(())
    }

    async fn bring_engine(&self, engine: LocalEngine, release: &Release) -> Result<(), String> {
        let engines = self.root.join("engines");
        let dir = engines.join(&release.name);
        {
            let _one = self.fetching_engine.lock().await;
            if !dir.join(READY).is_file() {
                self.fetch_engine(ENGINE, release, release.size).await?;
            }
        }
        if !runs(engine, &dir) {
            crate::store::remove_own_folder(&engines, &dir);
            return Err(format!("{} is not made as Umbratic expects, so it is not used.", release.name));
        }
        self.use_engine(Some(release)).await?;
        // Strata's engine for the graphics card goes with its Control: once a model is here to run on it, the new Control
        // brings it up to what it runs with.
        let installed = self.catalog.as_ref().is_some_and(|catalog| catalog.models.iter().any(|entry| self.model_dir(&entry.id).join(READY).is_file()));
        if engine == LocalEngine::Strata && installed {
            let update = strata_update_arguments();
            self.strata(ENGINE, &dir, &update, &self.root.join("strata"), |_| Progress { done: 0, total: 0, step: Some(LocalStep::Engine) })
                .await
                .map_err(|why| format!("Strata could not bring its engine up to date: {why}"))?;
        }
        Ok(())
    }

    /// Goes back to the release Umbratic comes with.
    pub async fn reset_engine(&self) -> Result<(), String> {
        if !self.held().downloads.is_empty() {
            return Err("A download is running. Go back once it is done.".to_owned());
        }
        self.use_engine(None).await?;
        self.held().failed.remove(ENGINE);
        self.tell(true);
        Ok(())
    }

    /// Changes the release in use to one that is here, or back to the one Umbratic comes with: the server is stopped,
    /// as the next is started by the other release, and the release left is removed unless Umbratic comes with it.
    /// Refused while a turn uses the server.
    async fn use_engine(&self, release: Option<&Release>) -> Result<(), String> {
        let _deciding = self.starting.lock().await;
        let (process, before) = {
            let mut state = self.held();
            if state.serving.as_ref().is_some_and(|serving| serving.users > 0) {
                return Err("A local model is answering in a chat. Try again once it is done.".to_owned());
            }
            (state.serving.take().and_then(|mut serving| serving.process.take()), state.chosen.clone())
        };
        if let Some(process) = process {
            crate::log_info!("local", "stopping the model server to change the engine");
            self.stopped(process).await;
        }
        let kept = self.root.join(CHOSEN);
        match release {
            Some(release) => {
                let said = json!({"name": release.name, "url": release.url, "size": release.size, "sha256": release.sha256});
                std::fs::write(&kept, said.to_string()).map_err(|error| format!("The engine could not be kept: {error}."))?;
            }
            None => {
                let _ = std::fs::remove_file(&kept);
            }
        }
        self.held().chosen = release.cloned();
        let tested = self.catalog.as_ref().map(|catalog| catalog.release.name.as_str());
        if let Some(before) = before.filter(|before| Some(before.name.as_str()) != tested && Some(&before.name) != release.map(|release| &release.name)) {
            let engines = self.root.join("engines");
            crate::store::remove_own_folder(&engines, &engines.join(&before.name));
        }
        Ok(())
    }

    /// Stops a download, or a file being brought in. What a download fetched stays, and the next goes on from it; a
    /// file's copy is thrown away.
    pub fn cancel(&self, id: &str) {
        let download = self.held().downloads.remove(id);
        if let Some(download) = download {
            download.stop.store(true, std::sync::atomic::Ordering::Relaxed);
            if let Some(task) = download.task {
                // The programs it ran stop as it is dropped.
                task.abort();
            }
        }
        self.tell(false);
    }

    /// Removes a model from this computer, stopping its download or its server: one Umbratic offers with its folder,
    /// one brought with its files. Refused while a turn uses it.
    pub async fn remove(&self, id: &str) -> Result<(), String> {
        if self.held().lost.remove(id).is_some() {
            self.held().failed.remove(id);
            self.tell(false);
            return Ok(());
        }
        let entry = self.entry(id).ok_or("Umbratic does not offer that model.")?;
        let name = entry.name.clone();
        self.cancel(id);
        let _deciding = self.starting.lock().await;
        let process = {
            let mut state = self.held();
            match &state.serving {
                Some(serving) if serving.id == id && serving.users > 0 => return Err(format!("{name} is answering in a chat. Remove it once it is done.")),
                Some(serving) if serving.id == id => state.serving.take().and_then(|mut serving| serving.process.take()),
                _ => None,
            }
        };
        if let Some(process) = process {
            self.stopped(process).await;
        }
        let models = self.models_dir();
        match &entry.source {
            Source::Brought { files, .. } => {
                for file in files {
                    // Only a file of the models folder itself.
                    if file.parent() == Some(models.as_path()) {
                        std::fs::remove_file(file).map_err(|error| format!("{} could not be deleted: {error}.", file.display()))?;
                    }
                }
                self.rescan();
            }
            _ => crate::store::remove_own_folder(&models, &self.model_dir(id)),
        }
        self.held().failed.remove(id);
        self.tell(true);
        Ok(())
    }

    /// Stops the server of a model that is loaded, which gives its memory back. One that is answering is left: its
    /// turn would fail. A model that is not loaded is as asked already.
    pub async fn unload(&self, id: &str) -> Result<(), String> {
        let name = self.entry(id).map_or_else(|| id.to_owned(), |entry| entry.name);
        let _deciding = self.starting.lock().await;
        let process = {
            let mut state = self.held();
            match &state.serving {
                Some(serving) if serving.id == id && serving.users > 0 => {
                    return Err(format!("{name} is answering in a chat. Unload it once it is done, or stop the agent first."));
                }
                Some(serving) if serving.id == id => state.serving.take().and_then(|mut serving| serving.process.take()),
                _ => None,
            }
        };
        if let Some(process) = process {
            crate::log_info!("local", "unloading the model as asked");
            self.stopped(process).await;
            self.tell(false);
        }
        Ok(())
    }

    /// Stops the running inference engine (Splash / llama.cpp) and any loaded dictation server, freeing their memory.
    /// Refuses while a chat turn is actively using the loaded model.
    pub async fn unload_engine(&self) -> Result<(), String> {
        let _deciding = self.starting.lock().await;
        let (in_use_id, process) = {
            let mut state = self.held();
            match &state.serving {
                Some(serving) if serving.users > 0 => (Some(serving.id.clone()), None),
                Some(_) => (None, state.serving.take().and_then(|mut serving| serving.process.take())),
                None => (None, None),
            }
        };
        if let Some(id) = in_use_id {
            let name = self.entry(&id).map_or(id, |entry| entry.name);
            return Err(format!("{name} is answering in a chat. Unload it once it is done, or stop the agent first."));
        }
        let mut unloaded = false;
        if let Some(process) = process {
            crate::log_info!("local", "unloading the inference engine as asked");
            self.stopped(process).await;
            unloaded = true;
        }
        if self.unload_dictation().await {
            unloaded = true;
        }
        if unloaded {
            self.tell(false);
        }
        Ok(())
    }

    /// Brings the GGUF file at `from` into the models folder, with the other parts of a split model beside it: a
    /// clone where both are on one APFS volume, which takes no time and no room, else a copy, told as it goes like a
    /// download and stopped with `cancel`. On a Mac Splash then says whether it runs it. Says the id it has; refuses a
    /// file that is no model at once.
    pub fn import(self: &Arc<Self>, from: &Path) -> Result<String, String> {
        if let Some(reason) = &self.support.reason {
            return Err(reason.clone());
        }
        let engine = self.catalog.as_ref().map(|catalog| catalog.engine).ok_or("This computer has no engine for local models.")?;
        if engine == LocalEngine::Strata {
            return Err(STRATA_OWN.to_owned());
        }
        let name = from.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        if !name.to_ascii_lowercase().ends_with(".gguf") {
            return Err("Choose a model's GGUF file: its name ends in .gguf.".to_owned());
        }
        let header = gguf::read(from)?;
        if header.kind.as_deref() == Some("mmproj") || header.architecture == "clip" {
            return Err("It is a vision projector, a part of a model, not a model.".to_owned());
        }
        let folder = from.parent().unwrap_or(Path::new(""));
        let (key, files) = match split_part(&name) {
            Some((prefix, _, count)) => {
                let extension = &name[name.len() - ".gguf".len()..];
                (prefix.to_owned(), (1..=count).map(|index| folder.join(format!("{prefix}-{index:05}-of-{count:05}{extension}"))).collect::<Vec<_>>())
            }
            None => (name[..name.len() - ".gguf".len()].to_owned(), vec![from.to_owned()]),
        };
        if let Some(index) = files.iter().position(|file| !file.is_file()) {
            return Err(format!("Part {} of {} is not beside it.", index + 1, files.len()));
        }
        let models = self.models_dir();
        std::fs::create_dir_all(&models).map_err(|error| format!("The models folder could not be made: {error}."))?;
        let same_folder = std::fs::canonicalize(folder).ok().zip(std::fs::canonicalize(&models).ok()).is_some_and(|(a, b)| a == b);
        if same_folder {
            return Err("It is in the models folder already.".to_owned());
        }
        if files.iter().any(|file| file.file_name().is_some_and(|name| models.join(name).exists())) {
            return Err("A model of that name is in the models folder already.".to_owned());
        }
        let size: u64 = files.iter().map(|file| size_of(file)).sum();
        let id = {
            let mut state = self.held();
            let mut taken: Vec<String> = self.catalog.as_ref().map(|catalog| catalog.models.iter().map(|entry| entry.id.clone()).collect()).unwrap_or_default();
            taken.extend(state.brought.iter().map(|brought| brought.id.clone()));
            taken.extend(state.downloads.keys().cloned());
            let id = unique(id_from(&key), &taken);
            let mut download = Download::new(Progress { done: 0, total: size, step: Some(LocalStep::Importing) });
            download.import = Some((header.name.clone().filter(|name| !name.trim().is_empty()).unwrap_or(key), size));
            state.failed.remove(&id);
            state.downloads.insert(id.clone(), download);
            id
        };
        let stop = self.held().downloads.get(&id).map(|download| download.stop.clone()).unwrap_or_default();
        let local = self.clone();
        let task_id = id.clone();
        let task = tokio::spawn(async move {
            let mut done = local.bring(&task_id, &files, &models, stop, size).await;
            if done.is_ok() {
                local.rescan();
                if engine == LocalEngine::Splash && local.engine_ready() {
                    local.progress(&task_id, Progress { done: size, total: size, step: Some(LocalStep::Checking) });
                    done = local.prepare_brought(&task_id).await.map(|_| ());
                }
            }
            local.finished(&task_id, done);
        });
        if let Some(download) = self.held().downloads.get_mut(&id) {
            download.task = Some(task.abort_handle());
        }
        self.tell(false);
        Ok(id)
    }

    /// Clones or copies `files` into `models`, each first as a hidden part that becomes the file once all are whole.
    /// What it made is gone again when it fails or is cancelled.
    async fn bring(&self, id: &str, files: &[PathBuf], models: &Path, stop: Arc<std::sync::atomic::AtomicBool>, total: u64) -> Result<(), String> {
        let mut made = Leftovers(Vec::new());
        let mut before = 0;
        let mut moves = Vec::new();
        for file in files {
            let name = file.file_name().ok_or("A part has no name.")?.to_string_lossy().into_owned();
            let part = models.join(format!(".{name}.part"));
            let _ = std::fs::remove_file(&part);
            made.0.push(part.clone());
            moves.push((part.clone(), models.join(&name)));
            if !clone_file(file, &part) {
                let done = Arc::new(std::sync::atomic::AtomicU64::new(0));
                let copying = tokio::task::spawn_blocking({
                    let (file, part, done, stop) = (file.clone(), part.clone(), done.clone(), stop.clone());
                    move || copy_counted(&file, &part, &done, &stop)
                });
                tokio::pin!(copying);
                loop {
                    tokio::select! {
                        copied = &mut copying => {
                            copied.map_err(|error| format!("The copy stopped: {error}."))??;
                            break;
                        }
                        _ = tokio::time::sleep(Duration::from_millis(500)) => {
                            let done = done.load(std::sync::atomic::Ordering::Relaxed);
                            self.progress(id, Progress { done: before + done, total, step: Some(LocalStep::Importing) });
                        }
                    }
                }
            }
            before += size_of(file);
            self.progress(id, Progress { done: before, total, step: Some(LocalStep::Importing) });
        }
        for (part, target) in &moves {
            if target.exists() {
                return Err("A model of that name is in the models folder already.".to_owned());
            }
            std::fs::rename(part, target).map_err(|error| format!("It could not be kept: {error}."))?;
        }
        made.0.clear();
        Ok(())
    }

    /// What a brought model wants before it runs: the engine, and on a Mac the draft model Splash runs it with.
    async fn fetch_for_brought(&self, entry: &Entry) -> Result<(), String> {
        let catalog = self.catalog.as_ref().ok_or("This computer has no engine for local models.")?;
        {
            let _one = self.fetching_engine.lock().await;
            if !self.engine_ready() {
                let release = self.release().ok_or("This computer has no engine for local models.")?;
                self.fetch_engine(&entry.id, &release, release.size).await?;
            }
        }
        if catalog.engine != LocalEngine::Splash {
            return Ok(());
        }
        self.progress(&entry.id, Progress { done: 0, total: 0, step: Some(LocalStep::Checking) });
        if let Prepared::Wants(repo) = self.prepare_brought(&entry.id).await? {
            self.fetch_draft(&entry.id, &repo).await?;
            self.progress(&entry.id, Progress { done: 0, total: 0, step: Some(LocalStep::Checking) });
            self.forget_prepared(&entry.id);
            if let Prepared::Wants(repo) = self.prepare_brought(&entry.id).await? {
                return Err(format!("Splash did not find its draft model, {repo}, after downloading it."));
            }
        }
        Ok(())
    }

    fn forget_prepared(&self, id: &str) {
        if let Some(brought) = self.held().brought.iter_mut().find(|brought| brought.id == id) {
            brought.prepared = None;
        }
    }

    /// Has Splash prepare a brought model as it does before it serves one, which reads its files' headers and finds
    /// its family's draft, without loading it, and keeps what it said. A draft Splash's own cache lacks is looked for
    /// in the models Umbratic downloaded. Errs on Splash's refusal, with its words.
    async fn prepare_brought(&self, id: &str) -> Result<Prepared, String> {
        let (files, known) = {
            let state = self.held();
            let brought = state.brought.iter().find(|brought| brought.id == id).ok_or("That model is not in the models folder.")?;
            (brought.files.clone(), brought.prepared.clone())
        };
        if let Some(Prepared::Runs { .. }) = known {
            return Ok(known.unwrap_or(Prepared::Runs { draft: None, family: None, drafts: 0 }));
        }
        let mut said = self.splash_prepare(&files, None).await?;
        if let Prepared::Wants(repo) = &said {
            if let Some(draft) = self.draft_beside(repo) {
                said = self.splash_prepare(&files, Some(&draft)).await?;
            }
        }
        if let Some(brought) = self.held().brought.iter_mut().find(|brought| brought.id == id) {
            brought.prepared = Some(said.clone());
        }
        match &said {
            Prepared::Refused(why) => Err(why.clone()),
            _ => Ok(said),
        }
    }

    /// Splash's own helper that prepares a local model (`install.local`), offline, with the brought models' HOME.
    async fn splash_prepare(&self, files: &[PathBuf], draft: Option<&Path>) -> Result<Prepared, String> {
        let engine = self.engine_dir().ok_or("This computer has no engine for local models.")?;
        let home = self.brought_home();
        std::fs::create_dir_all(&home).map_err(|error| format!("Splash's folder could not be made: {error}."))?;
        let first = files.first().ok_or("The model has no files.")?;
        let mut arguments: Vec<OsString> = ["-P", "-m", "install.local", "--models"].iter().map(OsString::from).collect();
        arguments.push(splash_models_dir(&home).into());
        arguments.push("--language-only".into());
        if let Some(draft) = draft {
            arguments.extend(["--draft-model".into(), draft.as_os_str().to_owned()]);
        }
        arguments.extend(["--".into(), first.as_os_str().to_owned()]);
        let mut environment = self.environment(Some(&home), false);
        environment.push(("PYTHONPATH".into(), engine.clone().into()));
        let mut helper = providers::start_process(&engine.join("python/bin/python3"), &arguments, &environment, Some(&engine), Stdio::piped(), Stdio::null())
            .map_err(|error| format!("Splash could not be started: {error}."))?;
        let mut out = String::new();
        if let Some(mut stdout) = helper.child.stdout.take() {
            let _ = (&mut stdout).take(1 << 20).read_to_string(&mut out).await;
        }
        let status = helper.child.wait().await.map_err(|error| format!("Splash stopped: {error}."))?;
        helper.ended();
        let out = out.trim();
        if status.success() {
            let prepared = PathBuf::from(out.lines().last().unwrap_or_default());
            let record =
                std::fs::read_to_string(prepared.join("model.json")).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok()).unwrap_or_default();
            let family = record["family"].as_str().map(str::to_owned);
            let drafts = record["files"]
                .as_object()
                .map(|files| files.iter().filter(|(name, _)| name.starts_with("draft/")).filter_map(|(_, file)| file["bytes"].as_u64()).sum())
                .unwrap_or(0);
            return Ok(Prepared::Runs { draft: draft.map(Path::to_owned), family, drafts });
        }
        let message = out.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok()).find_map(|said| said["message"].as_str().map(str::to_owned));
        Ok(match message {
            Some(message) => match wanted_draft(&message) {
                Some(repo) => Prepared::Wants(repo),
                None => Prepared::Refused(format!("Splash cannot run it: {message}.")),
            },
            None => Prepared::Refused(format!("Splash cannot run it ({status}).")),
        })
    }

    /// A draft model `repo` that a model Umbratic downloaded holds in its own HOME's cache: its snapshot's folder.
    fn draft_beside(&self, repo: &str) -> Option<PathBuf> {
        let folder = format!("models--{}", repo.replace('/', "--"));
        let catalog = self.catalog.as_ref()?;
        catalog.models.iter().find_map(|entry| {
            let cached = self.model_dir(&entry.id).join("home/.cache/huggingface/hub").join(&folder);
            let commit = std::fs::read_to_string(cached.join("refs/main")).ok()?;
            let snapshot = cached.join("snapshots").join(commit.trim());
            snapshot.join("config.json").is_file().then_some(snapshot)
        })
    }

    /// Has Splash fetch a draft model into the brought models' HOME (`install.models component`), online: the one
    /// download a brought model may need. It goes on from what it fetched.
    async fn fetch_draft(&self, id: &str, repo: &str) -> Result<(), String> {
        let engine = self.engine_dir().ok_or("This computer has no engine for local models.")?;
        let home = self.brought_home();
        let arguments: Vec<OsString> = vec![
            "-P".into(),
            "-m".into(),
            "install.models".into(),
            "--models".into(),
            splash_models_dir(&home).into(),
            "component".into(),
            "--kind".into(),
            "draft".into(),
            "--repo".into(),
            repo.into(),
        ];
        let mut environment = self.environment(Some(&home), true);
        environment.push(("PYTHONPATH".into(), engine.clone().into()));
        let mut fetcher = providers::start_process(&engine.join("python/bin/python3"), &arguments, &environment, Some(&engine), Stdio::null(), Stdio::piped())
            .map_err(|error| format!("Splash could not be started: {error}."))?;
        let complaints = read_tail(fetcher.child.stderr.take());
        let hub = home.join(".cache/huggingface/hub");
        let had = on_disk(&hub);
        let status = loop {
            tokio::select! {
                status = fetcher.child.wait() => break status,
                _ = tokio::time::sleep(Duration::from_millis(500)) => {
                    self.progress(id, Progress { done: on_disk(&hub).saturating_sub(had), total: 0, step: Some(LocalStep::Model) });
                }
            }
        };
        fetcher.ended();
        match status {
            Ok(status) if status.success() => Ok(()),
            Ok(_) => Err(format!("Splash could not download {repo}: {}", complaints.await.unwrap_or_default())),
            Err(error) => Err(format!("Splash could not download {repo}: {error}.")),
        }
    }

    /// Asks llama.cpp for the graphics cards it runs on and their memory, once its engine is here, on a thread of its
    /// own; what it finds is told.
    fn lists_devices(self: &Arc<Self>) {
        let Some(catalog) = &self.catalog else { return };
        if catalog.engine != LocalEngine::Llamacpp || !self.engine_ready() || self.held().graphics.is_some() {
            return;
        }
        let Some(server) = self.engine_dir().and_then(|dir| llama_server(&dir)) else { return };
        let environment = self.environment(None, false);
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        let local = self.clone();
        runtime.spawn(async move {
            let graphics = list_devices(&server, &environment).await;
            local.held().graphics = Some(graphics);
            local.tell(false);
        });
    }

    fn finished(&self, id: &str, done: Result<(), String>) {
        let ours = {
            let mut state = self.held();
            let download = state.downloads.remove(id);
            let ours = download.is_some();
            if let (true, Err(why)) = (ours, &done) {
                state.failed.insert(id.to_owned(), why.clone());
                // A file that did not come into the folder is listed with why, until it is taken away.
                if let Some(Some(import)) = download.map(|download| download.import) {
                    if !state.brought.iter().any(|brought| brought.id == id) {
                        state.lost.insert(id.to_owned(), import);
                    }
                }
            }
            ours
        };
        // A download that was cancelled is over already.
        if ours {
            if let Err(why) = &done {
                crate::log_warn!("local", "download of {id} failed: {why}");
            }
            self.tell(done.is_ok());
        }
    }

    /// Says how a download goes: to the interface at most twice a second, and always for a new step.
    fn progress(&self, id: &str, progress: Progress) {
        let tell = {
            let mut state = self.held();
            let Some(download) = state.downloads.get_mut(id) else { return };
            let new_step = download.progress.step != progress.step;
            download.progress = progress;
            let due = new_step || download.told.is_none_or(|told| told.elapsed() >= Duration::from_millis(500));
            if due {
                download.told = Some(Instant::now());
            }
            due
        };
        if tell {
            self.tell(false);
        }
    }

    async fn fetch(&self, entry: &Entry) -> Result<(), String> {
        let release = &self.release().ok_or("This computer has no engine for local models.")?;
        let engine_total = if self.engine_ready() { 0 } else { release.size };
        let total = engine_total + entry.size;
        let model_dir = self.model_dir(&entry.id);
        std::fs::create_dir_all(&model_dir).map_err(|error| format!("{} could not be made: {error}.", model_dir.display()))?;
        {
            let _one = self.fetching_engine.lock().await;
            if !self.engine_ready() {
                self.fetch_engine(&entry.id, release, entry.size + release.size).await?;
            }
        }
        let engine = self.engine_dir().ok_or("This computer has no engine for local models.")?;
        let at = |done: u64, step: LocalStep| Progress { done: engine_total + done, total, step: Some(step) };
        match &entry.source {
            Source::Gguf { files } => self.fetch_files(&entry.id, &model_dir, files, &at).await?,
            Source::Splash { model, revision } => {
                self.splash_install(&entry.id, &engine, model, revision.as_deref(), &model_dir, |done, step| at(done.min(entry.size), step)).await?;
            }
            Source::Strata { family, model } => self.strata_install(&entry.id, family, model, &model_dir, |done, step| at(done.min(entry.size), step)).await?,
            Source::Brought { .. } => return Err("A model brought into the models folder is not downloaded.".to_owned()),
        }
        std::fs::write(model_dir.join(READY), b"").map_err(|error| format!("{} could not be kept: {error}.", entry.name))?;
        Ok(())
    }

    /// Fetches a model's files into `dir`, each checked against its SHA-256 before it takes its name. One that is
    /// here whole is left as it is.
    async fn fetch_files(&self, id: &str, dir: &Path, files: &[File], at: impl Fn(u64, LocalStep) -> Progress) -> Result<(), String> {
        let mut before = 0;
        for file in files {
            let path = dir.join(&file.name);
            if !path.is_file() || size_of(&path) != file.size {
                let part = dir.join(format!("{}.part", file.name));
                self.curl(id, &file.url, &part, file.size, |done| at(before + done, LocalStep::Model)).await?;
                self.progress(id, at(before + file.size, LocalStep::Checking));
                check(&part, &file.sha256).await.inspect_err(|_| {
                    let _ = std::fs::remove_file(&part);
                })?;
                std::fs::rename(&part, &path).map_err(|error| format!("{} could not be kept: {error}.", file.name))?;
            }
            before += file.size;
        }
        Ok(())
    }

    /// Fetches the engine's archive, checks it, and unpacks it into `engines/`.
    async fn fetch_engine(&self, id: &str, release: &Release, total: u64) -> Result<(), String> {
        let downloads = self.root.join("downloads");
        let engines = self.root.join("engines");
        std::fs::create_dir_all(&downloads)
            .and_then(|()| std::fs::create_dir_all(&engines))
            .map_err(|error| format!("The engine's folder could not be made: {error}."))?;
        let file = release.url.rsplit('/').next().unwrap_or("engine");
        let part = downloads.join(format!("{file}.part"));
        let at = |done: u64, step: LocalStep| Progress { done, total, step: Some(step) };
        self.curl(id, &release.url, &part, release.size, |done| at(done, LocalStep::Engine)).await?;
        self.progress(id, at(release.size, LocalStep::Checking));
        check(&part, &release.sha256).await.inspect_err(|_| {
            let _ = std::fs::remove_file(&part);
        })?;
        let archive = downloads.join(file);
        std::fs::rename(&part, &archive).map_err(|error| format!("The engine could not be kept: {error}."))?;
        let unpacking = engines.join(format!("{}.tmp", release.name));
        crate::store::remove_own_folder(&engines, &unpacking);
        std::fs::create_dir_all(&unpacking).map_err(|error| format!("The engine could not be unpacked: {error}."))?;
        let arguments: Vec<OsString> = vec!["-xf".into(), archive.clone().into(), "-C".into(), unpacking.clone().into()];
        let mut tar = providers::start_process(&tar_program(), &arguments, &self.environment(None, false), None, Stdio::null(), Stdio::piped())
            .map_err(|error| format!("The engine could not be unpacked: {error}."))?;
        let complaints = read_tail(tar.child.stderr.take());
        let status = tar.child.wait().await.map_err(|error| format!("The engine could not be unpacked: {error}."))?;
        tar.ended();
        if !status.success() {
            return Err(format!("The engine could not be unpacked: {}", complaints.await.unwrap_or_default()));
        }
        // An archive that holds one folder is that folder.
        let listed: Vec<PathBuf> = std::fs::read_dir(&unpacking).map(|entries| entries.flatten().map(|entry| entry.path()).collect()).unwrap_or_default();
        let unpacked = match listed.as_slice() {
            [only] if only.is_dir() => only.clone(),
            _ => unpacking.clone(),
        };
        let dir = engines.join(&release.name);
        crate::store::remove_own_folder(&engines, &dir);
        std::fs::rename(&unpacked, &dir).map_err(|error| format!("The engine could not be kept: {error}."))?;
        crate::store::remove_own_folder(&engines, &unpacking);
        let _ = std::fs::remove_file(&archive);
        std::fs::write(dir.join(READY), b"").map_err(|error| format!("The engine could not be kept: {error}."))?;
        Ok(())
    }

    /// Downloads `url` into `part` with `curl`, going on from what `part` holds, and tells how far it got. Started again
    /// when it gets no further (`restarting`).
    async fn curl(&self, id: &str, url: &str, part: &Path, size: u64, at: impl Fn(u64) -> Progress) -> Result<(), String> {
        let at = &at;
        restarting(move || self.curl_once(id, url, part, size, at)).await
    }

    async fn curl_once(&self, id: &str, url: &str, part: &Path, size: u64, at: &impl Fn(u64) -> Progress) -> Try {
        let had = size_of(part);
        if had == size {
            return Try::Done(Ok(()));
        }
        if had > size {
            let _ = std::fs::remove_file(part);
        }
        let arguments: Vec<OsString> = [
            // Not the person's .curlrc: it comes first, or it is read.
            "-q",
            "--fail",
            "--location",
            "--silent",
            "--show-error",
            "--proto",
            "=https,file",
            "--proto-redir",
            "=https",
            "--retry",
            "5",
            "--retry-delay",
            "3",
            "--connect-timeout",
            "30",
            "--continue-at",
            "-",
            "--output",
        ]
        .iter()
        .map(OsString::from)
        .chain([part.as_os_str().to_owned(), OsString::from(url)])
        .collect();
        let mut curl = match providers::start_process(&curl_program(), &arguments, &self.environment(None, true), None, Stdio::null(), Stdio::piped()) {
            Ok(curl) => curl,
            Err(error) => return Try::Done(Err(format!("The download could not be started: {error}."))),
        };
        let complaints = read_tail(curl.child.stderr.take());
        let mut watch = Watch::new(size_of(part));
        let status = loop {
            tokio::select! {
                status = curl.child.wait() => break Some(status),
                _ = tokio::time::sleep(Duration::from_millis(500)) => {
                    let done = size_of(part).min(size);
                    self.progress(id, at(done));
                    if watch.stalled(done, self.stall) {
                        break None;
                    }
                }
            }
        };
        let Some(status) = status else {
            curl.stop(STOP_GRACE).await;
            return Try::Stalled { got_further: watch.got_further };
        };
        let status = match status {
            Ok(status) => status,
            Err(error) => return Try::Done(Err(format!("The download stopped: {error}."))),
        };
        curl.ended();
        if !status.success() {
            let said = complaints.await.unwrap_or_default();
            return Try::Done(Err(format!("The download stopped: {}", if said.is_empty() { format!("curl ended with {status}.") } else { said })));
        }
        Try::Done(match size_of(part) {
            got if got == size => Ok(()),
            got => {
                let _ = std::fs::remove_file(part);
                Err(format!("The download was {got} bytes where {size} were expected. Try again."))
            }
        })
    }

    /// Has Splash download a model and its draft into the model's own HOME and install them, as its own first start
    /// does: it is started online, and stopped as it starts to load the model, by which point it has installed it.
    /// Started again when it gets no further (`restarting`): it goes on from what it fetched.
    async fn splash_install(
        &self,
        id: &str,
        engine: &Path,
        model: &str,
        revision: Option<&str>,
        model_dir: &Path,
        at: impl Fn(u64, LocalStep) -> Progress,
    ) -> Result<(), String> {
        let at = &at;
        restarting(move || async move {
            match self.splash_once(id, engine, model, revision, model_dir, at).await {
                Ok(done) => done,
                Err(why) => Try::Done(Err(why)),
            }
        })
        .await
        .map_err(|why| format!("Splash could not install the model: {why}"))
    }

    async fn splash_once(
        &self,
        id: &str,
        engine: &Path,
        model: &str,
        revision: Option<&str>,
        model_dir: &Path,
        at: &impl Fn(u64, LocalStep) -> Progress,
    ) -> Result<Try, String> {
        let home = model_dir.join("home");
        std::fs::create_dir_all(&home).map_err(|error| format!("The model's folder could not be made: {error}."))?;
        let port = free_port()?;
        let record = splash_record(&home, port);
        let _ = std::fs::remove_file(&record);
        let mut arguments = splash_arguments(model, revision, port);
        arguments.retain(|argument| argument != "--offline");
        let environment = self.environment(Some(&home), true);
        let mut splash = providers::start_process(&engine.join("python/bin/python3"), &arguments, &environment, Some(engine), Stdio::piped(), Stdio::piped())
            .map_err(|error| format!("Splash could not be started: {error}."))?;
        // So that a run of the engine that ends without stopping it leaves it to the next to stop (`tidy`).
        let installer = model_dir.join(INSTALLER);
        if let Some(pid) = splash.id() {
            let _ = std::fs::write(&installer, json!({"pid": pid}).to_string());
        }
        let (lines_tx, mut lines) = tokio::sync::mpsc::unbounded_channel::<String>();
        for stream in [
            splash.child.stdout.take().map(|out| Box::new(out) as Box<dyn tokio::io::AsyncRead + Send + Unpin>),
            splash.child.stderr.take().map(|out| Box::new(out) as _),
        ]
        .into_iter()
        .flatten()
        {
            let lines_tx = lines_tx.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(stream).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    if lines_tx.send(line).is_err() {
                        break;
                    }
                }
            });
        }
        drop(lines_tx);
        let hub = home.join(".cache/huggingface/hub");
        let had = on_disk(&hub);
        // Whatever Splash writes, the model's files or its own, is getting further.
        let mut watch = Watch::new(on_disk(&home));
        let mut fetched: HashMap<String, u64> = HashMap::new();
        let mut said: Vec<String> = Vec::new();
        let mut lines_open = true;
        let outcome = loop {
            tokio::select! {
                line = lines.recv(), if lines_open => match line {
                    Some(line) => {
                        if let Some((repo, done)) = splash_downloading(&line) {
                            fetched.insert(repo, done);
                        }
                        said.push(line);
                        if said.len() > 40 {
                            said.remove(0);
                        }
                    }
                    None => lines_open = false,
                },
                status = splash.child.wait() => {
                    // What it printed last says why.
                    while let Ok(line) = lines.try_recv() {
                        said.push(line);
                    }
                    let phase = splash_phase(&record);
                    break Try::Done(match phase {
                        Some((phase, _)) if phase == "loading" || phase == "warming" || phase == "ready" => Ok(()),
                        Some((_, Some(why))) => Err(why),
                        _ => Err(format!("Splash stopped ({}): {}", status.map(|status| status.to_string()).unwrap_or_default(), tail(&said))),
                    });
                }
                _ = tokio::time::sleep(Duration::from_millis(500)) => {
                    match splash_phase(&record) {
                        Some((phase, _)) if phase == "loading" || phase == "warming" || phase == "ready" => break Try::Done(Ok(())),
                        Some((phase, why)) if phase == "failed" => break Try::Done(Err(why.unwrap_or_else(|| tail(&said)))),
                        _ => {}
                    }
                    let measured = on_disk(&hub).saturating_sub(had);
                    let told: u64 = fetched.values().sum();
                    self.progress(id, at(told.max(measured), LocalStep::Model));
                    if watch.stalled(told.max(on_disk(&home)), self.stall) {
                        break Try::Stalled { got_further: watch.got_further };
                    }
                }
            }
        };
        if matches!(outcome, Try::Done(Ok(()))) {
            self.progress(id, at(u64::MAX, LocalStep::Checking));
        }
        splash.stop(STOP_GRACE).await;
        let _ = std::fs::remove_file(&installer);
        let _ = std::fs::remove_file(&record);
        Ok(outcome)
    }

    /// Has Strata install a model into its folder: the engine for this computer's graphics card first, when Strata has
    /// none usable here yet (`update --want-engine`, which fetches it from Strata's signed feed), then the model with
    /// Strata's setup, which fetches its files, checks each, and writes the configuration it is served with into the
    /// same folder. Both go on from what they fetched when started again.
    async fn strata_install(&self, id: &str, family: &str, model: &str, model_dir: &Path, at: impl Fn(u64, LocalStep) -> Progress) -> Result<(), String> {
        let control = self.engine_dir().ok_or("This computer has no engine for local models.")?;
        if !self.strata_engine_usable(&control, model_dir).await {
            let update = strata_update_arguments();
            self.strata(id, &control, &update, model_dir, |_| at(0, LocalStep::Engine))
                .await
                .map_err(|why| format!("Strata could not install its engine: {why}"))?;
        }
        let mut setup: Vec<OsString> =
            ["setup.py", "--yes", "--no-start", "--output", "jsonl", "--family", family, "--model", model, "--data-dir"].iter().map(OsString::from).collect();
        setup.push(model_dir.as_os_str().to_owned());
        setup.extend(["--context".into(), STRATA_CONTEXT.to_string().into()]);
        self.strata(id, &control, &setup, model_dir, |done| at(done, LocalStep::Model))
            .await
            .map_err(|why| format!("Strata could not install the model: {why}"))?;
        strata_config(model_dir).map(|_| ()).ok_or_else(|| "Strata's setup wrote no configuration for the model.".to_owned())
    }

    /// Whether Strata has an engine it can run on this computer (`components engine`), which reads only its files.
    async fn strata_engine_usable(&self, control: &Path, install: &Path) -> bool {
        let arguments: Vec<OsString> = ["strata.py", "components", "engine", "--output", "json"].iter().map(OsString::from).collect();
        let Ok(mut asking) = providers::start_process(
            &strata_python(control),
            &arguments,
            &self.strata_environment(install, false),
            Some(control),
            Stdio::piped(),
            Stdio::null(),
        ) else {
            return false;
        };
        let mut out = String::new();
        if let Some(mut stdout) = asking.child.stdout.take() {
            let _ = tokio::time::timeout(Duration::from_secs(60), (&mut stdout).take(1 << 20).read_to_string(&mut out)).await;
        }
        let status = tokio::time::timeout(Duration::from_secs(5), asking.child.wait()).await;
        asking.ended();
        let usable = serde_json::from_str::<Value>(out.trim()).is_ok_and(|said| said["ok"] == true);
        matches!(status, Ok(Ok(status)) if status.success()) && usable
    }

    /// Runs one of Strata Control's programs that say how they go in JSON lines (`--output jsonl`), in `control`, its
    /// folder, with Strata's own state kept in Umbratic's and `install` the folder it writes a model's configuration
    /// to. How many bytes it has fetched is told as it goes. Started again when it gets no further (`restarting`): Strata
    /// goes on from what it fetched.
    async fn strata(&self, id: &str, control: &Path, arguments: &[OsString], install: &Path, at: impl Fn(u64) -> Progress) -> Result<(), String> {
        let at = &at;
        restarting(move || async move { self.strata_once(id, control, arguments, install, at).await }).await
    }

    async fn strata_once(&self, id: &str, control: &Path, arguments: &[OsString], install: &Path, at: &impl Fn(u64) -> Progress) -> Try {
        let environment = self.strata_environment(install, true);
        let mut strata = match providers::start_process(&strata_python(control), arguments, &environment, Some(control), Stdio::piped(), Stdio::piped()) {
            Ok(strata) => strata,
            Err(error) => return Try::Done(Err(format!("Strata could not be started: {error}."))),
        };
        let complaints = read_tail(strata.child.stderr.take());
        let (lines_tx, mut lines) = tokio::sync::mpsc::unbounded_channel::<String>();
        if let Some(out) = strata.child.stdout.take() {
            tokio::spawn(async move {
                let mut reader = BufReader::new(out).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    if lines_tx.send(line).is_err() {
                        break;
                    }
                }
            });
        }
        let mut told = StrataTold::default();
        // Every line it writes is getting further, as is every byte it fetches.
        let mut watch = Watch::new(0);
        let mut lines_open = true;
        let status = loop {
            tokio::select! {
                line = lines.recv(), if lines_open => match line {
                    Some(line) => told.read(&line),
                    None => lines_open = false,
                },
                status = strata.child.wait() => break Some(status),
                _ = tokio::time::sleep(Duration::from_millis(500)) => {
                    self.progress(id, at(told.done()));
                    if watch.stalled(told.done() + told.lines, self.stall) {
                        break None;
                    }
                }
            }
        };
        let Some(status) = status else {
            strata.stop(STOP_GRACE).await;
            return Try::Stalled { got_further: watch.got_further };
        };
        while let Ok(line) = lines.try_recv() {
            told.read(&line);
        }
        strata.ended();
        match status {
            Ok(status) if status.success() && told.failure.is_none() => Try::Done(Ok(())),
            Ok(status) => {
                let said = complaints.await.unwrap_or_default();
                Try::Done(Err(told.failure.unwrap_or_else(|| if said.is_empty() { format!("it ended with {status}.") } else { said })))
            }
            Err(error) => Try::Done(Err(format!("it stopped: {error}."))),
        }
    }

    /// Strata's own state, kept in Umbratic's folder: the folder it installs its engine to, its settings, its profiles
    /// and its runtime records, and the folders Windows gives a program for its data. `install` is the folder it writes
    /// a model's configuration and log to. Starting and serving never download (`STRATA_NO_ACQUIRE`); only an install or
    /// an update does.
    fn strata_environment(&self, install: &Path, download: bool) -> Vec<(String, OsString)> {
        let own = self.root.join("strata");
        let mut environment = self.environment(Some(&own.join("home")), download);
        let folders = [
            ("STRATA_COMPONENTS_DIR", "components"),
            ("STRATA_PROFILE_DIR", "profiles"),
            ("STRATA_RUNTIME_DIR", "runtime"),
            ("LOCALAPPDATA", "local"),
            ("APPDATA", "roaming"),
        ];
        for (key, folder) in folders {
            let _ = std::fs::create_dir_all(own.join(folder));
            environment.push((key.into(), own.join(folder).into()));
        }
        environment.push(("STRATA_SETTINGS_FILE".into(), own.join("settings.json").into()));
        environment.push(("STRATA_INSTALL_DIR".into(), install.into()));
        environment.extend(
            [("STRATA_CONTROL_INSTALL", "1"), ("STRATA_EXIT_WITH_PARENT", "1"), ("PYTHONIOENCODING", "utf-8")]
                .map(|(key, value)| (key.to_owned(), OsString::from(value))),
        );
        if !download {
            environment.push(("STRATA_NO_ACQUIRE".into(), "1".into()));
        }
        environment
    }

    /// The environment of an engine's program: none of the person's, but where the system keeps its temporary files
    /// and, for a download, the proxy it goes through. `home` is the HOME it runs with: Splash keeps all it writes
    /// there.
    fn environment(&self, home: Option<&Path>, download: bool) -> Vec<(String, OsString)> {
        let mut kept: Vec<&str> = if cfg!(windows) {
            vec!["SystemRoot", "windir", "SystemDrive", "ComSpec", "PATHEXT", "NUMBER_OF_PROCESSORS", "PROCESSOR_ARCHITECTURE", "LANG"]
        } else {
            vec!["LANG", "LC_ALL", "LC_CTYPE"]
        };
        if download {
            kept.extend(["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy", "NO_PROXY", "no_proxy"]);
        }
        let mut environment: Vec<(String, OsString)> = kept.into_iter().filter_map(|key| Some((key.to_owned(), std::env::var_os(key)?))).collect();
        let path = if cfg!(windows) {
            let root = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\Windows"));
            std::env::join_paths([root.join("System32"), root.clone()]).unwrap_or_default()
        } else {
            OsString::from("/usr/bin:/bin:/usr/sbin:/sbin")
        };
        environment.push(("PATH".into(), path));
        let temporary = self.root.join("tmp");
        let _ = std::fs::create_dir_all(&temporary);
        for key in if cfg!(windows) { ["TEMP", "TMP"].as_slice() } else { ["TMPDIR"].as_slice() } {
            environment.push(((*key).into(), temporary.clone().into()));
        }
        if let Some(home) = home {
            for key in ["HOME", "CFFIXED_USER_HOME", "USERPROFILE"] {
                environment.push((key.into(), home.into()));
            }
            environment.extend(
                [("PYTHONDONTWRITEBYTECODE", "1"), ("PYTHONNOUSERSITE", "1"), ("HF_HUB_DISABLE_TELEMETRY", "1"), ("DO_NOT_TRACK", "1")]
                    .map(|(key, value)| (key.to_owned(), OsString::from(value))),
            );
            if !download {
                environment.push(("HF_HUB_OFFLINE".into(), "1".into()));
            }
        }
        environment
    }

    /// The server of `id`, started if it is not running, for one turn, with the settings chosen for the model now.
    /// While the server loads, or waits for the turns of another model or of other settings to end, `note` says so.
    pub async fn lease(self: &Arc<Self>, id: &str, mut note: impl FnMut(&str)) -> Result<Lease, String> {
        let entry = self.entry(id).ok_or_else(|| format!("{PROVIDER}/{id} is not a model Umbratic offers on this computer."))?;
        let brought = matches!(entry.source, Source::Brought { .. });
        let arriving = self.held().downloads.contains_key(id);
        if brought && !arriving && self.engine_ready() && self.catalog.as_ref().is_some_and(|catalog| catalog.engine == LocalEngine::Splash) {
            let known = self.held().brought.iter().find(|brought| brought.id == id).and_then(|brought| brought.prepared.clone());
            if known.is_none() {
                note("Loading the model");
                self.prepare_brought(id).await?;
            }
        }
        if !self.engine_ready() || !self.model_ready(id) {
            let state = self.held();
            let why = state.brought.iter().find(|known| known.id == id).and_then(|known| match (&known.header, &known.prepared) {
                (Err(why), _) | (_, Some(Prepared::Refused(why))) => Some(why.clone()),
                _ => None,
            });
            return Err(why.unwrap_or_else(|| format!("{} is not downloaded. Download it in Settings first.", entry.name)));
        }
        let engine = self.catalog.as_ref().map(|catalog| catalog.engine).unwrap_or(LocalEngine::Llamacpp);
        let support = self.support_now();
        let _deciding = self.starting.lock().await;
        let mut said_waiting = false;
        loop {
            let asked = chosen_with(&entry, engine, &support, self.settings_of(id).as_ref());
            let freed = self.freed.notified();
            tokio::pin!(freed);
            freed.as_mut().enable();
            let efforts = self.efforts(&entry);
            let (waiting, replaced) = {
                let mut state = self.held();
                let alive =
                    state.serving.as_mut().and_then(|serving| serving.process.as_mut()).is_some_and(|process| matches!(process.child.try_wait(), Ok(None)));
                match state.serving.as_mut() {
                    Some(serving) if serving.id == id && serving.asked == asked && alive => {
                        serving.users += 1;
                        let lease = self.leased(&entry, serving, efforts);
                        drop(state);
                        self.tell(false);
                        return Ok(lease);
                    }
                    // Another model, or this one with other settings, waits for its turns to end.
                    Some(serving) if serving.users > 0 && (serving.id != id || serving.asked != asked) => (true, None),
                    Some(_) => (false, state.serving.take().and_then(|mut serving| serving.process.take())),
                    None => (false, None),
                }
            };
            if waiting {
                if !said_waiting {
                    note("Waiting for the model");
                    said_waiting = true;
                }
                freed.await;
                continue;
            }
            if let Some(process) = replaced {
                self.stopped(process).await;
                self.tell(false);
            }
            note("Loading the model");
            let serving = self.start(&entry, asked).await?;
            let lease = {
                let mut state = self.held();
                let serving = state.serving.insert(serving);
                self.leased(&entry, serving, efforts)
            };
            // The list says the model is loaded.
            self.tell(false);
            return Ok(lease);
        }
    }

    fn leased(self: &Arc<Self>, entry: &Entry, serving: &Serving, efforts: Vec<String>) -> Lease {
        let mark = std::fs::metadata(self.root.join(SERVER_LOG)).map_or(0, |log| log.len());
        Lease {
            local: self.clone(),
            id: entry.id.clone(),
            name: entry.name.clone(),
            port: serving.port,
            context: serving.context,
            output: serving.output,
            efforts,
            rejected: serving.rejected.clone(),
            mark,
            live: Mutex::new(LiveSpeed { offset: mark, ..LiveSpeed::default() }),
        }
    }

    /// What starts the server of a model with `asked`, its context and its KV cache's bits, on `port`: the program,
    /// its arguments, its folder, its environment, and the address that answers once it has loaded.
    fn server_command(&self, entry: &Entry, asked: (u64, u8), port: u16) -> Result<ServerCommand, String> {
        let engine = self.engine_dir().ok_or("This computer has no engine for local models.")?;
        let (context, kv) = asked;
        let splash = self.catalog.as_ref().is_some_and(|catalog| catalog.engine == LocalEngine::Splash);
        Ok(match &entry.source {
            Source::Strata { .. } => {
                let model_dir = self.model_dir(&entry.id);
                let config = strata_config(&model_dir).ok_or("Strata's configuration of the model is not in its folder. Download it again.")?;
                let config = strata_run_config(&config, context);
                let arguments = strata_arguments(&config, port);
                (strata_python(&engine), arguments, Some(engine.clone()), self.strata_environment(&model_dir, false), "/health")
            }
            Source::Splash { model, revision } => {
                let home = self.model_dir(&entry.id).join("home");
                let mut arguments = splash_arguments(model, revision.as_deref(), port);
                arguments.extend(["--served-model-name".into(), entry.id.clone().into()]);
                arguments.extend(splash_settings(context, kv));
                (engine.join("python/bin/python3"), arguments, Some(engine.clone()), self.environment(Some(&home), false), "/ready")
            }
            Source::Brought { files, .. } if splash => {
                let first = files.first().ok_or("The model has no files.")?;
                let draft = self.held().brought.iter().find(|brought| brought.id == entry.id).and_then(|brought| match &brought.prepared {
                    Some(Prepared::Runs { draft, .. }) => draft.clone(),
                    _ => None,
                });
                let arguments = splash_brought_arguments(first, &entry.id, draft.as_deref(), port, context, kv);
                (engine.join("python/bin/python3"), arguments, Some(engine.clone()), self.environment(Some(&self.brought_home()), false), "/ready")
            }
            Source::Gguf { .. } | Source::Brought { .. } => {
                let first = match &entry.source {
                    Source::Gguf { files } => self.model_dir(&entry.id).join(&files.first().ok_or("The model has no files.")?.name),
                    Source::Brought { files, .. } => files.first().ok_or("The model has no files.")?.clone(),
                    Source::Splash { .. } | Source::Strata { .. } => unreachable!(),
                };
                let arguments = llama_arguments(&first, &entry.id, port, context, kv);
                let home = if matches!(entry.source, Source::Gguf { .. }) { self.model_dir(&entry.id) } else { self.root.join("tmp") };
                (llama_server(&engine).ok_or("llama-server is not in the engine's folder.")?, arguments, None, self.environment(Some(&home), false), "/health")
            }
        })
    }

    /// Starts the server of a model and waits until it answers. A server that does not start is stopped.
    async fn start(&self, entry: &Entry, asked: (u64, u8)) -> Result<Serving, String> {
        let port = free_port()?;
        let log_path = self.root.join(SERVER_LOG);
        let log = std::fs::File::create(&log_path).map_err(|error| format!("{} could not be started: {error}.", entry.name))?;
        let errors = log.try_clone().map_err(|error| format!("{} could not be started: {error}.", entry.name))?;
        let (program, arguments, folder, environment, ready) = self.server_command(entry, asked, port)?;
        let mut process = providers::start_process(&program, &arguments, &environment, folder.as_deref(), Stdio::from(log), Stdio::from(errors))
            .map_err(|error| format!("{} could not be started: {error}.", entry.name))?;
        if let Some(pid) = process.id() {
            let _ = std::fs::write(self.root.join(SERVER), json!({"pid": pid}).to_string());
        }
        let started = Instant::now();
        loop {
            if let Ok(Some(status)) = process.child.try_wait() {
                self.stopped(process).await;
                let said = std::fs::read_to_string(&log_path).unwrap_or_default();
                return Err(format!("{} could not start ({status}): {}", entry.name, tail(&said.lines().map(str::to_owned).collect::<Vec<_>>())));
            }
            if let Some((200, body)) = get(port, ready).await {
                if loaded(&body) {
                    break;
                }
            }
            if started.elapsed() > LOAD_LIMIT {
                self.stopped(process).await;
                return Err(format!("{} took more than {} minutes to load.", entry.name, LOAD_LIMIT.as_secs() / 60));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        // The context the server says it serves, which may be less than was asked: Splash's, as this Mac's memory holds.
        let strata = matches!(entry.source, Source::Strata { .. });
        let (served, rejected) = served(
            port,
            if strata {
                Server::Strata
            } else if ready == "/ready" {
                Server::Splash
            } else {
                Server::Llama
            },
        )
        .await;
        let context = served.map_or(asked.0, |served| served.min(asked.0));
        Ok(Serving {
            id: entry.id.clone(),
            port,
            asked,
            context,
            output: entry.output.min(context / 4),
            rejected,
            users: 1,
            last: Instant::now(),
            process: Some(process),
        })
    }

    async fn stopped(&self, process: Process) {
        process.stop(STOP_GRACE).await;
        let _ = std::fs::remove_file(self.root.join(SERVER));
    }

    /// Stops the server once it has had no turn for `idle`.
    async fn keep_stopping_idle(local: Weak<Local>) {
        let every = local.upgrade().map_or(IDLE, |local| local.idle).min(Duration::from_secs(30)).max(Duration::from_millis(50));
        loop {
            tokio::time::sleep(every).await;
            let Some(local) = local.upgrade() else { return };
            let idle = {
                let mut state = local.held();
                let due = state.serving.as_ref().is_some_and(|serving| serving.users == 0 && serving.last.elapsed() >= local.idle);
                if due {
                    state.serving.take().and_then(|mut serving| serving.process.take())
                } else {
                    None
                }
            };
            if let Some(process) = idle {
                crate::log_info!("local", "stopping the idle model server");
                local.stopped(process).await;
                local.tell(false);
            }
            local.stop_idle_dictation().await;
        }
    }

    /// Which model is being served now, on which port, and how many turns use it.
    pub fn serving(&self) -> Option<(String, u16, usize)> {
        self.held().serving.as_ref().map(|serving| (serving.id.clone(), serving.port, serving.users))
    }

    /// Clears what a run of the engine that did not end cleanly left: an unpacking cut short, and a server of its own
    /// still running.
    fn tidy(&self) {
        let engines = self.root.join("engines");
        if let Ok(entries) = std::fs::read_dir(&engines) {
            for entry in entries.flatten() {
                if entry.file_name().to_string_lossy().ends_with(".tmp") {
                    crate::store::remove_own_folder(&engines, &entry.path());
                }
            }
        }
        self.stop_left(&self.root.join(SERVER), "a model server");
        self.stop_left(&self.dictation_dir().join(SERVER), "dictation's server");
        if let Ok(models) = std::fs::read_dir(self.root.join("models")) {
            for model in models.flatten() {
                let name = model.file_name().to_string_lossy().into_owned();
                // A file whose bringing in was cut short.
                if name.starts_with('.') && name.ends_with(".part") && model.path().is_file() {
                    let _ = std::fs::remove_file(model.path());
                    continue;
                }
                self.stop_left(&model.path().join(INSTALLER), "a model's installer");
            }
        }
    }

    /// Stops the process a record names, when it runs one of this folder's engines, and removes the record.
    fn stop_left(&self, record: &Path, what: &str) {
        let left = std::fs::read_to_string(record).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok()).and_then(|said| said["pid"].as_u64());
        if let Some(pid) = left.and_then(|pid| u32::try_from(pid).ok()) {
            let ours = self.root.join("engines").to_string_lossy().into_owned();
            if providers::command_line(pid).is_some_and(|line| line.contains(&ours)) {
                crate::log_info!("local", "stopping {what} an earlier run left");
                providers::stop_left(pid);
            }
        }
        let _ = std::fs::remove_file(record);
    }
}

/// A server's program, its arguments, its folder, its environment, and the address that answers once it has loaded.
type ServerCommand = (PathBuf, Vec<OsString>, Option<PathBuf>, Vec<(String, OsString)>, &'static str);

const READY: &str = ".ready";
const SERVER: &str = "server.json";
/// What the server running now printed, from its start.
const SERVER_LOG: &str = "server.log";
/// In a model's folder while Splash installs it: the installer's process.
const INSTALLER: &str = "installer.json";

/// What one try of a download came to: done, or stopped for getting no further.
enum Try {
    Done(Result<(), String>),
    Stalled { got_further: bool },
}

/// Whether a download gets further.
struct Watch {
    most: u64,
    since: Instant,
    got_further: bool,
}

impl Watch {
    fn new(done: u64) -> Watch {
        Watch { most: done, since: Instant::now(), got_further: false }
    }

    /// Told how far it is, whether it has got no further for `limit`.
    fn stalled(&mut self, done: u64, limit: Duration) -> bool {
        if done > self.most {
            self.most = done;
            self.since = Instant::now();
            self.got_further = true;
        }
        self.since.elapsed() >= limit
    }
}

/// Runs a download until it is done, starting it again each time it stalls; it fails once it has stalled
/// `STALL_RESTARTS` times in a row without getting any further.
async fn restarting<F, Fut>(mut attempt: F) -> Result<(), String>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Try>,
{
    let mut in_a_row = 0;
    loop {
        match attempt().await {
            Try::Done(done) => return done,
            Try::Stalled { got_further } => {
                in_a_row = if got_further { 0 } else { in_a_row + 1 };
                crate::log_warn!("local", "a download got no further; starting it again ({in_a_row} in a row without progress)");
                if in_a_row >= STALL_RESTARTS {
                    return Err(
                        "The download stopped getting further. Check the internet connection, then download it again: it goes on from where it stopped."
                            .to_owned(),
                    );
                }
            }
        }
    }
}

/// What `splash serve` is given for a model: always on loopback, without vision, offline.
fn splash_arguments(model: &str, revision: Option<&str>, port: u16) -> Vec<OsString> {
    let mut arguments: Vec<OsString> = ["-s", "-u", "install/launcher.py", "serve", "--model", model].iter().map(OsString::from).collect();
    if let Some(revision) = revision {
        arguments.extend(["--revision".into(), revision.into()]);
    }
    arguments.extend(["--language-only", "--host", "127.0.0.1", "--port"].iter().map(OsString::from));
    arguments.push(port.to_string().into());
    arguments.push("--offline".into());
    arguments
}

/// What Splash is told of the context and the KV cache: `--max-context` in tokens, `--kv-format` int8, bf16 or nvfp4.
fn splash_settings(context: u64, kv: u8) -> Vec<OsString> {
    let format = match kv {
        16 => "bf16",
        4 => "nvfp4",
        _ => "int8",
    };
    ["--max-context".into(), context.to_string().into(), "--kv-format".into(), format.into()].into()
}

/// What `splash serve` is given for a GGUF the person brought: the file, an id of Umbratic's own in the form Splash
/// takes (`umbratic/<id>`), the draft found for it, and the same loopback, offline start as the models it offers.
fn splash_brought_arguments(file: &Path, id: &str, draft: Option<&Path>, port: u16, context: u64, kv: u8) -> Vec<OsString> {
    let mut arguments: Vec<OsString> = ["-s", "-u", "install/launcher.py", "serve", "--model-dir"].iter().map(OsString::from).collect();
    arguments.push(file.as_os_str().to_owned());
    arguments.extend(["--model".into(), format!("{PROVIDER}/{id}").into()]);
    if let Some(draft) = draft {
        arguments.extend(["--draft-model".into(), draft.as_os_str().to_owned()]);
    }
    arguments.extend(["--language-only", "--host", "127.0.0.1", "--port"].iter().map(OsString::from));
    arguments.push(port.to_string().into());
    arguments.push("--offline".into());
    arguments.extend(["--served-model-name".into(), id.into()]);
    arguments.extend(splash_settings(context, kv));
    arguments
}

/// What llama-server is given: the model's first file, its id, loopback, offline, the context, and the KV cache's
/// type for K and V, f16, q8_0 or q4_0. A quantized V cache needs flash attention, which is named on then rather than
/// left for llama.cpp to decide. Where each layer goes is left to it: named no layers, it fills the graphics card and
/// keeps in main memory what the card has no room for, a model's experts first (its `--fit`), which is what `fit`
/// counts on.
fn llama_arguments(file: &Path, id: &str, port: u16, context: u64, kv: u8) -> Vec<OsString> {
    let cache = match kv {
        16 => "f16",
        4 => "q4_0",
        _ => "q8_0",
    };
    let mut arguments: Vec<OsString> = vec![
        "-m".into(),
        file.as_os_str().to_owned(),
        "--alias".into(),
        id.into(),
        "--jinja".into(),
        "--host".into(),
        "127.0.0.1".into(),
        "--port".into(),
        port.to_string().into(),
        "-c".into(),
        context.to_string().into(),
        "--cache-type-k".into(),
        cache.into(),
        "--cache-type-v".into(),
        cache.into(),
    ];
    if kv != 16 {
        arguments.extend(["--flash-attn".into(), "on".into()]);
    }
    arguments.push("--offline".into());
    arguments
}

/// Which engine's server a model runs in.
#[derive(Clone, Copy)]
enum Server {
    Splash,
    Llama,
    Strata,
}

/// Whether a server's answer at its ready address says it has loaded: Strata's `/health` answers at once, and says
/// `"loaded": true` once its model is in memory; the others answer only then, with "ready" or "ok".
fn loaded(body: &str) -> bool {
    match serde_json::from_str::<Value>(body).ok().and_then(|said| said.get("loaded").and_then(Value::as_bool)) {
        Some(loaded) => loaded,
        None => body.contains("ready") || body.contains("ok"),
    }
}

/// What Strata's server is given: the configuration its setup wrote, loopback, the port, offline. The context and the
/// rest of how the model runs are in that configuration.
fn strata_arguments(config: &Path, port: u16) -> Vec<OsString> {
    let mut arguments: Vec<OsString> = ["serve/server.py", "--engine", "strata", "--config"].iter().map(OsString::from).collect();
    arguments.push(config.as_os_str().to_owned());
    arguments.extend(["--host", "127.0.0.1", "--port"].iter().map(OsString::from));
    arguments.push(port.to_string().into());
    arguments.push("--offline".into());
    arguments
}

/// What Strata's Control is told to bring the engine for this computer's graphics card up to what it runs with,
/// itself left as it is: Umbratic brings Control up to date.
fn strata_update_arguments() -> Vec<OsString> {
    ["strata.py", "update", "--output", "jsonl", "--no-control", "--want-engine", "--yes"].iter().map(OsString::from).collect()
}

/// Strata Control's Python: inside its folder, where Strata's builds keep it on Windows and elsewhere.
fn strata_python(control: &Path) -> PathBuf {
    if cfg!(windows) {
        control.join("python").join("python.exe")
    } else {
        control.join("python/bin/python3")
    }
}

/// The configuration Strata's setup wrote for a model into its folder: "strata-qwen4-35b-a3b-balanced.json".
fn strata_config(model_dir: &Path) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(model_dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .file_name()
                    .map(|name| name.to_string_lossy())
                    .is_some_and(|name| name.starts_with("strata-") && name.ends_with(".json") && name != "strata-run.json")
        })
        .collect();
    found.sort();
    found.into_iter().next()
}

/// Applies the chosen `context` to Strata's run configuration when it differs from what setup wrote, saving a thin
/// `strata-run.json` beside the original config so setup's file stays intact.
fn strata_run_config(config: &Path, context: u64) -> PathBuf {
    let Ok(raw) = std::fs::read_to_string(config) else { return config.to_path_buf() };
    let Ok(mut json) = serde_json::from_str::<Value>(&raw) else { return config.to_path_buf() };
    let wanted = context.to_string();
    let mut changed = false;
    if let Some(args) = json.get_mut("args").and_then(Value::as_array_mut) {
        for idx in 0..args.len().saturating_sub(1) {
            if matches!(args[idx].as_str(), Some("--context" | "--max-context" | "-c")) && args[idx + 1].as_str() != Some(wanted.as_str()) {
                args[idx + 1] = Value::String(wanted.clone());
                changed = true;
            }
        }
    }
    for key in ["context", "max_context"] {
        if let Some(slot) = json.get_mut(key) {
            if slot.as_u64().is_some_and(|current| current != context) {
                *slot = Value::from(context);
                changed = true;
            }
        }
    }
    if !changed {
        return config.to_path_buf();
    }
    let Some(dir) = config.parent() else { return config.to_path_buf() };
    let run_path = dir.join("strata-run.json");
    if serde_json::to_string_pretty(&json).ok().and_then(|text| std::fs::write(&run_path, text).ok()).is_some() {
        run_path
    } else {
        config.to_path_buf()
    }
}

/// What Strata's programs have said, from their JSON lines: the bytes of each file they fetch, and why they failed.
/// Its setup tells a file as `progress` with `done_bytes` of `total_bytes`, its update with `done` of `total`, each
/// with a `label`; a failure is an `error` with its `message` and `hint`, or an update's last line with `ok` false.
#[derive(Default)]
struct StrataTold {
    fetched: HashMap<String, u64>,
    failure: Option<String>,
    lines: u64,
}

impl StrataTold {
    fn read(&mut self, line: &str) {
        self.lines += 1;
        let Ok(said) = serde_json::from_str::<Value>(line.trim()) else { return };
        match said["event"].as_str() {
            Some("progress") => {
                let label = said["label"].as_str().or(said["component"].as_str()).unwrap_or_default();
                let done = said["done_bytes"].as_u64().or(said["done"].as_u64());
                // Checking a file it fetched is no more of it.
                if let (false, Some(done)) = (label.starts_with("Verifying "), done) {
                    self.fetched.insert(label.to_owned(), done);
                }
            }
            Some("error") => {
                let message = said["message"].as_str().unwrap_or("it failed.").trim().to_owned();
                self.failure = Some(match said["hint"].as_str().filter(|hint| !hint.trim().is_empty()) {
                    Some(hint) => format!("{message} {}", hint.trim()),
                    None => message,
                });
            }
            None if said["ok"] == false => {
                let why =
                    said["error"].as_str().or(said["error"]["message"].as_str()).map(str::to_owned).or_else(|| {
                        said["results"].as_array()?.iter().find_map(|result| result["error"].as_str().or(result["note"].as_str()).map(str::to_owned))
                    });
                self.failure.get_or_insert(why.unwrap_or_else(|| "it did not finish.".to_owned()));
            }
            _ => {}
        }
    }

    fn done(&self) -> u64 {
        self.fetched.values().sum()
    }
}

/// What a server says of itself once it has loaded: the context it serves, and the efforts it refuses. Splash's
/// `/status` says what context this Mac's memory holds, and Splash refuses no effort; llama.cpp's `/props` says the
/// context it made, and which efforts the model's chat template raises on (`chat_template_caps`); Strata's `/health`
/// the context its configuration makes room for.
async fn served(port: u16, server: Server) -> (Option<u64>, Vec<String>) {
    let (path, pointer) = match server {
        Server::Splash => ("/status", "/capabilities/max_context_tokens"),
        Server::Llama => ("/props", "/default_generation_settings/n_ctx"),
        Server::Strata => ("/health", "/max_context"),
    };
    let Some(said) = get(port, path).await.and_then(|(_, body)| serde_json::from_str::<Value>(&body).ok()) else { return (None, Vec::new()) };
    let context = said.pointer(pointer).and_then(Value::as_u64).filter(|&tokens| tokens > 0);
    let rejected = said.pointer("/chat_template_caps/reasoning_effort_rejected").and_then(Value::as_array);
    (context, rejected.map(|rejected| rejected.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default())
}

/// Where Splash records how its start on `port` goes, under the HOME it runs with.
fn splash_record(home: &Path, port: u16) -> PathBuf {
    home.join("Library/Application Support/Splash/runtime").join(format!("serve-{port}.json"))
}

/// The phase of a Splash start its record says, and why it failed when it did.
fn splash_phase(record: &Path) -> Option<(String, Option<String>)> {
    let said: Value = serde_json::from_str(&std::fs::read_to_string(record).ok()?).ok()?;
    let phase = said["phase"].as_str()?.to_owned();
    let why = said["failure"]["message"].as_str().map(str::to_owned);
    Some((phase, why))
}

/// "Downloading unsloth/Qwen3.6-35B-A3B-GGUF: 4.26 of 12.29 GB (34%)": the repository and the bytes it has.
fn splash_downloading(line: &str) -> Option<(String, u64)> {
    let rest = line.trim().strip_prefix("Downloading ")?;
    let (repo, rest) = rest.split_once(": ")?;
    let done: f64 = rest.split_whitespace().next()?.parse().ok()?;
    Some((repo.to_owned(), (done * GB as f64) as u64))
}

/// Files to take away unless what made them got to its end.
struct Leftovers(Vec<PathBuf>);

impl Drop for Leftovers {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Clones a file where the file system can (APFS): at once, and taking no room until one of them changes.
#[cfg(target_os = "macos")]
fn clone_file(from: &Path, to: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let (Ok(from), Ok(to)) = (std::ffi::CString::new(from.as_os_str().as_bytes()), std::ffi::CString::new(to.as_os_str().as_bytes())) else { return false };
    // SAFETY: both are paths ended by a NUL; clonefile writes nothing of this process's.
    unsafe { libc::clonefile(from.as_ptr(), to.as_ptr(), 0) == 0 }
}

#[cfg(not(target_os = "macos"))]
fn clone_file(_from: &Path, _to: &Path) -> bool {
    false
}

/// Copies a file, counting the bytes copied into `done`; stops, and takes its copy away, once `stop` is set.
fn copy_counted(from: &Path, to: &Path, done: &std::sync::atomic::AtomicU64, stop: &std::sync::atomic::AtomicBool) -> Result<(), String> {
    use std::io::{Read, Write};
    let failed = |error: std::io::Error| format!("It could not be copied: {error}.");
    let mut source = std::fs::File::open(from).map_err(failed)?;
    let mut copy = std::fs::OpenOptions::new().write(true).create_new(true).open(to).map_err(failed)?;
    let mut buffer = vec![0u8; 8 << 20];
    loop {
        if stop.load(std::sync::atomic::Ordering::Relaxed) {
            drop(copy);
            let _ = std::fs::remove_file(to);
            return Err("Cancelled.".to_owned());
        }
        let read = source.read(&mut buffer).map_err(failed)?;
        if read == 0 {
            break;
        }
        copy.write_all(&buffer[..read]).map_err(failed)?;
        done.fetch_add(read as u64, std::sync::atomic::Ordering::Relaxed);
    }
    copy.sync_all().map_err(failed)
}

/// Where Splash keeps what it prepares, under the HOME it runs with.
fn splash_models_dir(home: &Path) -> PathBuf {
    home.join("Library/Application Support/Splash/models")
}

/// The reasoning efforts Splash recorded for `model` as it installed it under `home`: `reasoning` in the record of
/// its assembly (`models/.resolved/<digest>/model.json`), which is what its server says at /v1/models: whether the
/// model thinks when a request names no effort, and the efforts its chat template tells apart. "none" comes first
/// where it thinks unasked: an effort of none is what turns that off. Empty when no record of the model says.
fn splash_efforts(home: &Path, model: &str) -> Vec<String> {
    let Ok(assemblies) = std::fs::read_dir(splash_models_dir(home).join(".resolved")) else { return Vec::new() };
    for assembly in assemblies.flatten() {
        let record = std::fs::read_to_string(assembly.path().join("model.json")).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok());
        let Some(record) = record.filter(|record| record["model"].as_str() == Some(model)) else { continue };
        let reasoning = &record["reasoning"];
        let told: Vec<String> = reasoning["efforts"]
            .as_array()
            .map(|efforts| efforts.iter().filter_map(Value::as_str).filter(|effort| *effort != "none" && plain_effort(effort)).map(str::to_owned).collect())
            .unwrap_or_default();
        if told.is_empty() {
            return Vec::new();
        }
        let off = reasoning["thinks"].as_bool() == Some(true);
        return off.then(|| "none".to_owned()).into_iter().chain(told).collect();
    }
    Vec::new()
}

/// An effort that is one word of letters and digits, as a turn's command line takes it.
fn plain_effort(effort: &str) -> bool {
    !effort.is_empty() && effort.chars().all(|letter| letter.is_ascii_alphanumeric())
}

/// The draft model Splash's refusal says it wants: "… run 'hf download incoai/Qwen3.6-35B-A3B-DFlash2' …".
fn wanted_draft(message: &str) -> Option<String> {
    let after = message.split("hf download ").nth(1)?;
    let repo: String =
        after.trim_start_matches(['\'', '"']).chars().take_while(|letter| letter.is_ascii_alphanumeric() || matches!(letter, '/' | '-' | '_' | '.')).collect();
    (repo.split('/').count() == 2 && !repo.starts_with('/') && !repo.ends_with('/') && !repo.contains("..")).then_some(repo)
}

/// The memory of the largest graphics card `llama-server --list-devices` lists, in bytes; 0 without one. Its lines
/// are llama.cpp's `"  %s: %s (%zu MiB, %zu MiB free)"`, of each device's name, description, and memory in all and
/// free (`common/arg.cpp`). The processor and Apple's BLAS are no graphics card.
pub fn graphics_memory(listing: &str) -> u64 {
    listing
        .lines()
        .filter_map(|line| {
            let (name, rest) = line.trim().split_once(": ")?;
            let open = rest.rfind(" (")?;
            let numbers = rest[open + 2..].strip_suffix(" MiB free)")?;
            let (total, _free) = numbers.split_once(" MiB, ")?;
            let total: u64 = total.trim().parse().ok()?;
            let name = name.trim();
            let not_graphics = name.is_empty() || name.eq_ignore_ascii_case("cpu") || name.eq_ignore_ascii_case("blas");
            (!not_graphics && total > 0).then_some(total << 20)
        })
        .max()
        .unwrap_or(0)
}

/// Runs `llama-server --list-devices`, which loads its backends, lists them and ends; 0 if it says nothing in time.
async fn list_devices(server: &Path, environment: &[(String, OsString)]) -> u64 {
    let Ok(mut listing) = providers::start_process(server, &[OsString::from("--list-devices")], environment, server.parent(), Stdio::piped(), Stdio::null())
    else {
        return 0;
    };
    let mut out = String::new();
    if let Some(mut stdout) = listing.child.stdout.take() {
        let _ = tokio::time::timeout(Duration::from_secs(30), (&mut stdout).take(1 << 16).read_to_string(&mut out)).await;
    }
    listing.stop(Duration::from_secs(2)).await;
    graphics_memory(&out)
}

/// A split GGUF's part, "Model-00002-of-00003.gguf": its name before the part, its number and how many there are.
fn split_part(name: &str) -> Option<(&str, u32, u32)> {
    let stem = name.strip_suffix(".gguf").or_else(|| name.strip_suffix(".GGUF"))?;
    let (rest, count) = stem.rsplit_once("-of-")?;
    let (prefix, index) = rest.rsplit_once('-')?;
    let digits = |text: &str| text.len() == 5 && text.bytes().all(|byte| byte.is_ascii_digit());
    if !digits(index) || !digits(count) || prefix.is_empty() {
        return None;
    }
    let (index, count) = (index.parse().ok()?, count.parse().ok()?);
    (1..=count).contains(&index).then_some((prefix, index, count))
}

/// A model file of the models folder: a GGUF, but not a vision projector, and nothing hidden, which is Umbratic's.
fn model_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".gguf") && !lower.starts_with('.') && !lower.starts_with("mmproj")
}

/// An id for a model from its file's name, safe in a path, a URL and Splash's `--model`: lower-case letters, digits,
/// dots and dashes, none at either end, no two dashes or dots in a row, at most 64.
pub fn id_from(name: &str) -> String {
    let mut id = String::new();
    for letter in name.chars().flat_map(char::to_lowercase) {
        let kept = if letter.is_ascii_alphanumeric() {
            letter
        } else if letter == '.' {
            '.'
        } else {
            '-'
        };
        let last = id.chars().last();
        if matches!(kept, '-' | '.') && (last.is_none() || matches!(last, Some('-' | '.'))) {
            continue;
        }
        id.push(kept);
        if id.len() >= 64 {
            break;
        }
    }
    let id = id.trim_end_matches(['-', '.']).to_owned();
    if id.is_empty() {
        "model".to_owned()
    } else {
        id
    }
}

/// `id`, or with "-2", "-3"… after it where `taken` has it.
fn unique(id: String, taken: &[String]) -> String {
    if !taken.contains(&id) {
        return id;
    }
    (2..).map(|n| format!("{id}-{n}")).find(|candidate| !taken.contains(candidate)).unwrap_or(id)
}

fn stamp(path: &Path) -> (u64, Option<std::time::SystemTime>) {
    std::fs::metadata(path).map(|metadata| (metadata.len(), metadata.modified().ok())).unwrap_or((0, None))
}

/// The models brought into `models`: its GGUF files, those of a split model taken together, in the order of their
/// names. Their ids are their names' (`id_from`), with a number after one `taken` has, or another brought one has. A
/// header is read only of a file that changed since `before` read it; what Splash said of one that did not change
/// is kept.
fn scan(models: &Path, taken: &[String], before: &[Brought]) -> Vec<Brought> {
    let Ok(entries) = std::fs::read_dir(models) else { return Vec::new() };
    let mut groups: std::collections::BTreeMap<String, (u32, Vec<(u32, PathBuf)>)> = Default::default();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !model_file(&name) || !entry.path().is_file() {
            continue;
        }
        match split_part(&name) {
            Some((prefix, index, count)) => {
                let group = groups.entry(prefix.to_owned()).or_insert((count, Vec::new()));
                group.0 = group.0.max(count);
                group.1.push((index, entry.path()));
            }
            None => {
                let stem = name[..name.len() - ".gguf".len()].to_owned();
                groups.entry(stem).or_insert((1, Vec::new())).1.push((1, entry.path()));
            }
        }
    }
    let mut taken = taken.to_vec();
    let mut brought = Vec::new();
    let mut groups: Vec<_> = groups.into_iter().collect();
    groups.sort_by_key(|(key, _)| key.to_lowercase());
    for (key, (count, mut parts)) in groups {
        parts.sort();
        let files: Vec<PathBuf> = parts.iter().map(|(_, path)| path.clone()).collect();
        let stamps: Vec<_> = files.iter().map(|path| stamp(path)).collect();
        let size = stamps.iter().map(|(size, _)| size).sum();
        let missing = (1..=count).find(|index| !parts.iter().any(|(part, _)| part == index));
        let same = before.iter().find(|known| known.files == files && known.stamp == stamps);
        let header = match (missing, same) {
            (Some(index), _) => Err(format!("Part {index} of {count} is not in the models folder.")),
            (None, Some(known)) => known.header.clone(),
            (None, None) => gguf::read(&files[0]).and_then(|header| match header.split_count {
                split if split as usize != files.len() => Err(format!("It is in {split} parts, and {} are in the models folder.", files.len())),
                _ => Ok(header),
            }),
        };
        // A vision projector is a part of a model, not one.
        if header.as_ref().is_ok_and(|header| header.kind.as_deref() == Some("mmproj") || header.architecture == "clip") {
            continue;
        }
        let id = unique(id_from(&key), &taken);
        taken.push(id.clone());
        let name = header.as_ref().ok().and_then(|header| header.name.clone()).filter(|name| !name.trim().is_empty()).unwrap_or(key);
        brought.push(Brought { id, name, files, size, header, prepared: same.and_then(|known| known.prepared.clone()), stamp: stamps });
    }
    brought
}

impl Brought {
    /// As an entry the engine runs: its weights are its files, its context what its header says.
    fn entry(&self, engine: Option<LocalEngine>) -> Entry {
        let header = self.header.as_ref().ok();
        // Qwen4 35B A3B is the one family Splash keeps a 4-bit cache of, as Splash's own report of its families says.
        let qwen4 = matches!(&self.prepared, Some(Prepared::Runs { family: Some(family), .. }) if family == "Qwen4-35B-A3B");
        let drafts = match &self.prepared {
            Some(Prepared::Runs { drafts, .. }) => *drafts,
            _ => 0,
        };
        Entry {
            id: self.id.clone(),
            name: self.name.clone(),
            size: self.size,
            memory: 0,
            context: header.and_then(|header| header.context).filter(|&context| context > 0).unwrap_or(DEFAULT_CONTEXT),
            output: 16_384,
            weights: self.size + drafts,
            kv_token: header.and_then(gguf::Header::kv_bytes_per_token).unwrap_or(UNKNOWN_KV),
            four_bit: engine != Some(LocalEngine::Splash) || qwen4,
            streams: false,
            experts: 0,
            source: Source::Brought {
                files: self.files.clone(),
                detail: header.and_then(|header| header.quantization.clone().or_else(|| header.size_label.clone())),
            },
        }
    }
}

/// The engine's llama-server: beside its libraries, at the top of its folder or one folder down.
fn llama_server(engine: &Path) -> Option<PathBuf> {
    let name = if cfg!(windows) { "llama-server.exe" } else { "llama-server" };
    let top = engine.join(name);
    if top.is_file() {
        return Some(top);
    }
    std::fs::read_dir(engine).ok()?.flatten().map(|entry| entry.path().join(name)).find(|path| path.is_file())
}

fn system_program(unix: &str, windows: &str) -> PathBuf {
    if cfg!(windows) {
        std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\Windows")).join("System32").join(windows)
    } else {
        PathBuf::from(unix)
    }
}

/// The system's own curl and tar, never one found on the PATH: Windows 10 and later ship both, and their tar unpacks
/// zip archives too.
fn curl_program() -> PathBuf {
    system_program("/usr/bin/curl", "curl.exe")
}

fn tar_program() -> PathBuf {
    system_program("/usr/bin/tar", "tar.exe")
}

/// A port on 127.0.0.1 that is free now.
fn free_port() -> Result<u16, String> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|error| format!("No port is free on this computer: {error}."))?;
    listener.local_addr().map(|address| address.port()).map_err(|error| error.to_string())
}

/// Asks a server on this computer for `path`: its status and what it answered.
async fn get(port: u16, path: &str) -> Option<(u16, String)> {
    let ask = async {
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.ok()?;
        stream.write_all(format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n").as_bytes()).await.ok()?;
        let mut answer = Vec::new();
        stream.take(1 << 20).read_to_end(&mut answer).await.ok()?;
        let text = String::from_utf8_lossy(&answer).into_owned();
        let status = text.split_whitespace().nth(1)?.parse().ok()?;
        let body = text.split_once("\r\n\r\n").map(|(_, body)| body.to_owned()).unwrap_or_default();
        Some((status, body))
    };
    tokio::time::timeout(Duration::from_secs(5), ask).await.ok()?
}

/// Checks a file against its SHA-256.
async fn check(path: &Path, sha256: &str) -> Result<(), String> {
    let path = path.to_owned();
    let expected = sha256.to_ascii_lowercase();
    let got = tokio::task::spawn_blocking(move || -> std::io::Result<String> {
        use std::io::Read;
        let mut file = std::fs::File::open(&path)?;
        let mut hasher = Sha256::new();
        let mut buffer = vec![0u8; 4 << 20];
        loop {
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
        }
        Ok(hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect())
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| format!("The download could not be checked: {error}."))?;
    if got == expected {
        Ok(())
    } else {
        Err("The download was damaged: its checksum is not the published one. Try again.".to_owned())
    }
}

fn size_of(path: &Path) -> u64 {
    std::fs::metadata(path).map(|metadata| metadata.len()).unwrap_or(0)
}

/// The bytes of the files in a folder and the folders in it. Links are not followed.
fn on_disk(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    entries
        .flatten()
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => on_disk(&entry.path()),
            Ok(kind) if kind.is_file() => entry.metadata().map(|metadata| metadata.len()).unwrap_or(0),
            _ => 0,
        })
        .sum()
}

/// The last lines a program printed, for an error.
fn tail(lines: &[String]) -> String {
    let lines: Vec<&str> = lines.iter().map(|line| line.trim()).filter(|line| !line.is_empty()).collect();
    let tail = lines[lines.len().saturating_sub(4)..].join("\n");
    let clipped: String = tail.chars().rev().take(600).collect::<Vec<_>>().into_iter().rev().collect();
    providers::strip_ansi(&clipped)
}

fn read_tail(stream: Option<tokio::process::ChildStderr>) -> tokio::task::JoinHandle<String> {
    tokio::spawn(async move {
        let Some(mut stream) = stream else { return String::new() };
        let mut said = Vec::new();
        let _ = stream.read_to_end(&mut said).await;
        tail(&String::from_utf8_lossy(&said).lines().map(str::to_owned).collect::<Vec<_>>())
    })
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    // Local models with stand-ins: a source of `file://` addresses for the downloads, and small Python servers for the
    // engines. Nothing here reaches the network or runs a real engine. The tests that start a server bind ports on
    // 127.0.0.1, which the command sandbox refuses.

    use super::*;
    use std::os::unix::fs::PermissionsExt;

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
        assert_eq!(
            arguments.join(" "),
            "-s -u install/launcher.py serve --model a/b:Q4 --revision c0ffee --language-only --host 127.0.0.1 --port 1234 --offline"
        );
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
        let asset = |name: &str, at: &Path, size: u64, sum: &str| json!({"name": name, "browser_download_url": url(at), "size": size, "digest": format!("sha256:{sum}")});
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
        assert!(
            args.windows(2).any(|pair| pair == ["--host", "127.0.0.1"]) && args.contains(&"--offline") && args.windows(2).any(|pair| pair == ["--alias", "a"])
        );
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
        assert!(state(&local, "b").loaded && state(&local, "b").in_use && !state(&local, "a").loaded);
        assert!(local.unload("b").await.unwrap_err().contains("is answering"));
        assert!(local.unload_engine().await.unwrap_err().contains("is answering"));
        assert!(alive(b_pid));

        // Idle, it stops.
        drop(lease);
        assert!(state(&local, "b").loaded && !state(&local, "b").in_use);
        until("the idle stop", || local.serving().is_none()).await;
        until("the server to end", || !alive(b_pid)).await;
        assert!(!root.join(SERVER).exists() && !state(&local, "b").loaded);

        // Unloaded as asked, it stops at once; one that is not loaded is left as it is.
        drop(local.lease("a", |_: &str| {}).await.unwrap());
        let a_again = started(&log)[2]["pid"].as_u64().unwrap() as u32;
        local.unload("b").await.unwrap();
        assert!(state(&local, "a").loaded && alive(a_again));
        local.unload("a").await.unwrap();
        assert!(local.serving().is_none() && !state(&local, "a").loaded && !alive(a_again) && !root.join(SERVER).exists());

        // Unloading the inference engine stops whichever model is loaded without naming its id.
        drop(local.lease("a", |_: &str| {}).await.unwrap());
        let a_third = started(&log)[3]["pid"].as_u64().unwrap() as u32;
        assert!(state(&local, "a").loaded && alive(a_third));
        local.unload_engine().await.unwrap();
        assert!(local.serving().is_none() && !state(&local, "a").loaded && !alive(a_third) && !root.join(SERVER).exists());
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
                async move { next }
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
            local.curl("m", &url(&source), &part, size, |done| Progress { done, total: size, step: Some(LocalStep::Model) }),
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
            signed_in: false,
            free_only: false,
            was_connected: false,
            models: Vec::new(),
            install: String::new(),
            sign_in: String::new(),
            can_sign_in: false,
            can_sign_out: false,
            account: None,
            plan_link: None,
            busy: None,
            link: None,
            needs_code: false,
            sign_in_code: None,
            error: None,
            limits: Vec::new(),
            tells_limits: false,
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
        assert_eq!(at(65_536, 8), qwen4.weights + cache(65_536, 34.0 / 64.0) + margin(LocalEngine::Splash));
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
            qwen4.weights + (QWEN4_KV as f64 * 65_536.0 * 34.0 / 64.0) as u64 + margin(LocalEngine::Llamacpp)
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
        let mut settings = crate::model::Settings::default();
        settings.local_models.insert("qwen4-35b-a3b".into(), LocalModelSettings { context: Some(131_072), kv: Some(16), subagents: Some(false) });
        settings.local_models.insert("mine".into(), LocalModelSettings { context: None, kv: Some(4), subagents: None });
        let text = serde_json::to_string(&settings).unwrap();
        assert!(
            text.contains(r#""localModels":{"mine":{"context":null,"kv":4,"subagents":null},"qwen4-35b-a3b":{"context":131072,"kv":16,"subagents":false}}"#),
            "{text}"
        );
        let back: crate::model::Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(back, settings);
        assert!(back.check().is_ok());
        // Settings kept before there were any.
        let old: crate::model::Settings = serde_json::from_str(r#"{"theme":"dark"}"#).unwrap();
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
            words(&splash_brought_arguments(Path::new("/m/Q.gguf"), "q", Some(Path::new("/d")), 7, 32_768, 8)),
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
}
