//! Engine specifications, model catalogues, memory fit calculations, and hardware detection.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::model::{LocalEngine, LocalFit, LocalModelSettings, LocalSupport};
use crate::providers;

use super::scan::llama_server;
use super::server::strata_python;
use super::{CHOSEN, GIB};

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
pub(super) const UNKNOWN_KV: u64 = 32 * 8 * 256 * 2;
/// The context lengths offered, up to what a model takes.
const CONTEXTS: [u64; 7] = [16_384, 32_768, 65_536, 131_072, 262_144, 524_288, 1_048_576];
/// Why a GGUF brought into the models folder does not run where Strata serves the models.
pub(super) const STRATA_OWN: &str = "Strata runs the models Umbratic offers for it, not a GGUF of your own.";
/// The smallest graphics card Strata starts a Qwen4 pack on.
pub(super) const STRATA_SMALLEST_CARD: u64 = 6 * GIB;
/// The context Strata's setup is asked to make room for. It is set as a model is installed.
pub(super) const STRATA_CONTEXT: u64 = 131_072;
/// The family Strata installs Qwen4 35B A3B as.
const STRATA_QWEN4: &str = "qwen4-35b-a3b";
/// What each of Strata's packs downloads beside its own file: the table it reads from main memory as it goes (its PLE,
/// in 4 bits), its picture reader and its draft layer.
const STRATA_BESIDE: u64 = 11_520_226_288 + 893_190_144 + 375_226_368;

const QWEN4: &str = "unsloth/Qwen4-35B-A3B-GGUF";
const QWEN4_AT: &str = "3260a77d6f04ad2a5b227b1915b6a1d148140fad";
const QWEN36_27B: &str = "unsloth/Qwen3.6-27B-GGUF";
const QWEN36_27B_AT: &str = "82d411acf4a06cfb8d9b073a5211bf410bfc29bf";
const UNCENSORED: &str = "AtomicChat/Qwen4-35B-A3B-Uncensored-GGUF";
const UNCENSORED_AT: &str = "4facfd43a2c7e86ceca5197a7a20f86cee0939b5";
/// Meta's Muse Glimmer 1.5 30B, its INT4 checkpoint as Q4_K, and the draft Splash fetches beside it, Meta's own
/// `meta-models/Muse-Glimmer-1.5-30B-assistant`. Of its 52 layers, the 13 that attend over every key keep a token's
/// KV, 2 heads of 128; the other 39 keep only their last 2,048 keys, whatever the context.
const GLIMMER: &str = "meta-models/Muse-Glimmer-1.5-30B-GGUF";
const GLIMMER_AT: &str = "916bf4e6737f6e99751310a7d4c569f21da516aa";

/// The draft models Splash fetches beside them: `incoai/Qwen4-35B-A3B-DFlash2` for both Qwen4 models, and
/// `incoai/Qwen3.8-27B-DFlash2` for Qwen3.6 27B, which Splash serves as its Qwen3.8 27B family.
const QWEN4_DRAFT: u64 = 790_326_328;
const QWEN27B_DRAFT: u64 = 3_848_817_896;
const GLIMMER_FILE: u64 = 15_686_273_440;
const GLIMMER_DRAFT: u64 = 5_544_328_424;
/// The KV a token takes at 16 bits: Qwen4 35B A3B, of Qwen3.6 35B A3B's sizes, attends in 10 of its 40 layers with 2
/// KV heads of 256; Qwen3.6 27B in 16 of 64 with 4.
pub(super) const QWEN4_KV: u64 = 10 * 2 * 512 * 2;
const QWEN27B_KV: u64 = 16 * 4 * 512 * 2;
const GLIMMER_KV: u64 = 13 * 2 * 256 * 2;
/// The experts in each Qwen4's first file, as its header lists them: the tensors `blk.N.ffn_*_exps`, 123 of them.
/// The rest of that file, under 3.2 GB, is what every token goes through.
const QWEN4_EXPERTS: u64 = 20_703_084_544;
const UNCENSORED_EXPERTS: u64 = 21_344_813_056;

/// A release of an engine: one archive, pinned by its address, size and SHA-256.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Release {
    /// The folder it is unpacked to under `engines/`: "splash-1.9.0", "llama-b13361", "strata-0.1.84" (Strata's
    /// Control, which installs and serves its engine).
    pub name: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

/// Static properties of each supported local inference engine, kept in one table.
pub(super) struct EngineSpec {
    pub(super) prefix: &'static str,
    pub(super) repo: &'static str,
    /// What a model needs beside its weights and its KV cache: the engine's own buffers and the state of the layers
    /// that do not attend; for Splash also its Python server and its draft's cache. Measured on a 48 GB Mac with each
    /// engine running a turn: about 1.1 GB for llama.cpp, 1.2 to 2.4 GB for Splash, with a little more kept in hand.
    pub(super) margin: u64,
    pub(super) ready_path: &'static str,
    pub(super) status_path: &'static str,
    pub(super) context_pointer: &'static str,
    /// What a token's KV takes at 4 bits, of what it takes at 16. llama.cpp's q8_0 and q4_0 keep 32 values in 34 and
    /// 18 bytes; Splash's int8 keeps a scale beside its bytes too, and its nvfp4 takes 0.58 of that.
    pub(super) kv_four_bit: f64,
    pub(super) supports_brought: bool,
    pub(super) memory_is_card: bool,
}

pub(super) fn engine_spec(engine: LocalEngine) -> &'static EngineSpec {
    const SPECS: [EngineSpec; 3] = [
        EngineSpec {
            prefix: "splash-",
            repo: "incoai/splash",
            margin: 5 * GIB / 2,
            ready_path: "/ready",
            status_path: "/status",
            context_pointer: "/capabilities/max_context_tokens",
            kv_four_bit: 0.58 * 34.0 / 64.0,
            supports_brought: true,
            memory_is_card: false,
        },
        EngineSpec {
            prefix: "llama-",
            repo: "ggml-org/llama.cpp",
            margin: 5 * GIB / 4,
            ready_path: "/health",
            status_path: "/props",
            context_pointer: "/default_generation_settings/n_ctx",
            kv_four_bit: 18.0 / 64.0,
            supports_brought: true,
            memory_is_card: false,
        },
        EngineSpec {
            prefix: "strata-",
            repo: "Niko1221/Strata",
            margin: 2 * GIB,
            ready_path: "/health",
            status_path: "/health",
            context_pointer: "/max_context",
            kv_four_bit: 34.0 / 64.0,
            supports_brought: false,
            memory_is_card: true,
        },
    ];
    match engine {
        LocalEngine::Splash => &SPECS[0],
        LocalEngine::Llamacpp => &SPECS[1],
        LocalEngine::Strata => &SPECS[2],
    }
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

pub(super) fn gguf(repo: &str, revision: &str, path: &str, size: u64, sha256: &str) -> File {
    File {
        url: format!("https://huggingface.co/{repo}/resolve/{revision}/{path}"),
        name: path.rsplit('/').next().unwrap_or(path).to_owned(),
        size,
        sha256: sha256.to_owned(),
    }
}

/// Splash 1.9.0, for macOS 26 on Apple silicon: the first to run Muse Glimmer.
pub fn splash_release() -> Release {
    Release {
        name: "splash-1.9.0".into(),
        url: "https://github.com/incoai/splash/releases/download/1.9.0/splash-1.9.0-arm64-macos26.tar.gz".into(),
        size: 125_667_850,
        sha256: "96a41123b4618e9023dbea8360a407200884be4b99f16c18652344a395a8bfe3".into(),
    }
}

const LLAMA_TARGETS: &[(&str, &str, &str, u64, &str)] = &[
    ("windows", "x86_64", "win-vulkan-x64.zip", 30_597_316, "987b5fc2058fdbefac6cd17eeafb3cc64304ecb3a9a829ea9f1f3b88ed7467e4"),
    ("windows", "aarch64", "win-cpu-arm64.zip", 15_280_674, "b554f8a766b709bc2887a29148a84ed99f1c683adbf06aed0edf50153168586f"),
    ("macos", "aarch64", "macos-arm64.tar.gz", 17_622_670, "37b5ee4943c0beba867aa256c050c895eaf85ba7c238afbe09a3bf4e75568dc9"),
    ("linux", "x86_64", "ubuntu-x64.tar.gz", 24_399_106, "873e899923e62c25cf0619b2ce06af144f1442c0ebc6d80501e91a9e1f6066bb"),
    ("linux", "aarch64", "ubuntu-arm64.tar.gz", 19_857_970, "4968070211299844f27eace7a427f02d1dbd67fa1e1eac0d94360c41f1efb01d"),
];

/// llama.cpp b13361 for a system and a chip: Vulkan on Windows x64, the CPU build on Windows on Arm. CUDA is not
/// used. The macOS build is for dictation, and so the llama.cpp path can be tried on a Mac; a Mac is offered Splash.
/// The Linux builds, for the CPU, are for dictation only.
pub fn llama_release(os: &str, arch: &str) -> Option<Release> {
    let &(_, _, suffix, size, sha256) = LLAMA_TARGETS.iter().find(|&&(o, a, ..)| o == os && a == arch)?;
    Some(Release {
        name: "llama-b13361".into(),
        url: format!("https://github.com/ggml-org/llama.cpp/releases/download/b13361/llama-b13361-bin-{suffix}"),
        size,
        sha256: sha256.into(),
    })
}

/// The archive of a llama.cpp build for a system and a chip, as its releases name it.
pub(super) fn llama_asset(build: &str, os: &str, arch: &str) -> Option<String> {
    let &(_, _, suffix, ..) = LLAMA_TARGETS.iter().find(|&&(o, a, ..)| o == os && a == arch)?;
    Some(format!("llama-{build}-bin-{suffix}"))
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
pub(super) fn strata_asset<'a>(mut names: impl Iterator<Item = &'a str>) -> Option<(&'a str, &'a str)> {
    names.find_map(|name| {
        let ver = name.strip_prefix("strata-control-")?.strip_suffix("-windows-x86_64.zip")?;
        let plain = !ver.is_empty() && ver.chars().all(|c| c.is_ascii_digit() || c == '.') && !ver.contains("..");
        plain.then_some((name, ver))
    })
}

struct SplashRow {
    id: &'static str,
    name: &'static str,
    size: u64,
    memory: u64,
    context: u64,
    weights: u64,
    kv_token: u64,
    four_bit: bool,
    streams: bool,
    repo: &'static str,
    tag: &'static str,
    rev: &'static str,
}

const SPLASH_TABLE: &[SplashRow] = &[
    SplashRow {
        id: "qwen4-35b-a3b",
        name: "Qwen4 35B A3B",
        size: 23_664_328_800 + 11_520_258_240 + QWEN4_DRAFT,
        memory: 24 * GIB,
        context: 1_048_576,
        weights: 23_664_328_800 + QWEN4_DRAFT,
        kv_token: QWEN4_KV,
        four_bit: true,
        streams: true,
        repo: QWEN4,
        tag: "UD-Q4_K_M",
        rev: QWEN4_AT,
    },
    SplashRow {
        id: "qwen3.6-27b",
        name: "Qwen3.6 27B",
        size: 16_817_244_384 + QWEN27B_DRAFT,
        memory: 36 * GIB,
        context: 262_144,
        weights: 16_817_244_384 + QWEN27B_DRAFT,
        kv_token: QWEN27B_KV,
        four_bit: false,
        streams: false,
        repo: QWEN36_27B,
        tag: "Q4_K_M",
        rev: QWEN36_27B_AT,
    },
    SplashRow {
        id: "qwen4-35b-a3b-uncensored",
        name: "Qwen4 35B A3B Uncensored",
        size: 24_496_398_624 + 14_080_315_584 + QWEN4_DRAFT,
        memory: 24 * GIB,
        context: 1_048_576,
        weights: 24_496_398_624 + QWEN4_DRAFT,
        kv_token: QWEN4_KV,
        four_bit: true,
        streams: true,
        repo: UNCENSORED,
        tag: "AD-Q4_K_M",
        rev: UNCENSORED_AT,
    },
    SplashRow {
        id: "muse-glimmer-1.5-30b",
        name: "Muse Glimmer 1.5 30B",
        size: GLIMMER_FILE + GLIMMER_DRAFT,
        memory: 0,
        context: 1_048_576,
        weights: GLIMMER_FILE + GLIMMER_DRAFT,
        kv_token: GLIMMER_KV,
        four_bit: false,
        streams: false,
        repo: GLIMMER,
        tag: "INT4-Q4_K",
        rev: GLIMMER_AT,
    },
];

/// What Splash offers: the four models, in the GGUF form Splash lists first for each, with the draft each needs.
/// Qwen4's second file is the table Splash reads from the disk as it goes; Splash serves Qwen3.6 27B as its Qwen3.8
/// 27B family, of 16 attending layers.
pub fn splash_models() -> Vec<Entry> {
    SPLASH_TABLE
        .iter()
        .map(|r| Entry {
            id: r.id.into(),
            name: r.name.into(),
            size: r.size,
            memory: r.memory,
            context: r.context,
            output: 16_384,
            weights: r.weights,
            kv_token: r.kv_token,
            four_bit: r.four_bit,
            streams: r.streams,
            experts: 0,
            source: Source::Splash { model: format!("{}:{}", r.repo, r.tag), revision: Some(r.rev.into()) },
        })
        .collect()
}

type GgufSpec = (&'static str, &'static str, &'static str, u64, &'static str);

const LLAMA_TABLE: &[(&str, &str, u64, u64, &[GgufSpec])] = &[
    (
        "qwen4-35b-a3b",
        "Qwen4 35B A3B",
        QWEN4_EXPERTS,
        QWEN4_KV,
        &[
            (
                QWEN4,
                QWEN4_AT,
                "UD-Q4_K_M/Qwen4-35B-A3B-UD-Q4_K_M-00001-of-00002.gguf",
                23_664_328_800,
                "d37d19099ff3c2eebc58c0bea9e0919fb4a1a4697d61e6081660762489b5f433",
            ),
            (
                QWEN4,
                QWEN4_AT,
                "UD-Q4_K_M/Qwen4-35B-A3B-UD-Q4_K_M-00002-of-00002.gguf",
                11_520_258_240,
                "419b93856e79a6f2338160d98d3b6b75042c57786af92c3010405b7b808dc4b4",
            ),
        ],
    ),
    (
        "qwen3.6-27b",
        "Qwen3.6 27B",
        0,
        QWEN27B_KV,
        &[(QWEN36_27B, QWEN36_27B_AT, "Qwen3.6-27B-Q4_K_M.gguf", 16_817_244_384, "5ed60d0af4650a854b1755bd392f9aef4872643dc25a254bc68043fa638392a0")],
    ),
    (
        "qwen4-35b-a3b-uncensored",
        "Qwen4 35B A3B Uncensored",
        UNCENSORED_EXPERTS,
        QWEN4_KV,
        &[
            (
                UNCENSORED,
                UNCENSORED_AT,
                "Qwen4-35B-A3B-Uncensored-AD-Q4_K_M-00001-of-00002.gguf",
                24_496_398_624,
                "0348b2cef11d8364a3c24da4ff85bcedda56e1d2bf32a8c6920f3045b107eb82",
            ),
            (
                UNCENSORED,
                UNCENSORED_AT,
                "Qwen4-35B-A3B-Uncensored-AD-Q4_K_M-00002-of-00002.gguf",
                14_080_315_584,
                "4efe6316660dd33f098820555c7f94b5c4d8c895421185b228314be08c8fd651",
            ),
        ],
    ),
];

/// What llama.cpp offers: the same three models, as the same GGUF files. Its makers say no figure a computer needs
/// for them: what one has is counted (`fit`). Of a Qwen4 it holds the first file; the second is a table it reads from
/// the disk a row at a time (its `--lazy-mode`, on for a tensor over 4 GiB), as Splash does.
pub fn llama_models() -> Vec<Entry> {
    LLAMA_TABLE
        .iter()
        .map(|&(id, name, experts, kv_token, specs)| {
            let files: Vec<File> = specs.iter().map(|&(r, rev, p, sz, sha)| gguf(r, rev, p, sz, sha)).collect();
            Entry {
                id: id.into(),
                name: name.into(),
                size: files.iter().map(|f| f.size).sum(),
                memory: 0,
                context: 262_144,
                output: 16_384,
                weights: files[0].size,
                kv_token,
                four_bit: true,
                streams: false,
                experts,
                source: Source::Gguf { files },
            }
        })
        .collect()
}

const STRATA_TABLE: &[(&str, u64, u64)] = &[("Compact", 15_262_613_504, 12), ("Balanced", 24_869_666_816, 22), ("Ultra", 28_078_309_376, 30)];

/// What Strata offers: Qwen4 35B A3B in its three packs, each made for a graphics card of a size, as Strata's own
/// catalog has them (`qwen4_family.py`). Each starts on a card of 6 GB and runs faster with more memory.
pub fn strata_models() -> Vec<Entry> {
    STRATA_TABLE
        .iter()
        .map(|&(model, file, card)| Entry {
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
        })
        .collect()
}

/// A release's version, as the folder it is unpacked to says it: "1.9.0" of "splash-1.9.0", "b13361" of "llama-b13361".
pub(super) fn version(release: &Release) -> &str {
    release.name.split_once('-').map_or(release.name.as_str(), |(_, v)| v)
}

/// Whether one version of an engine is later than another: Splash's by its numbers, llama.cpp's by its build.
pub(super) fn later(ver: &str, than: &str) -> bool {
    providers::later(ver.trim_start_matches('b'), than.trim_start_matches('b'))
}

/// The release kept in `engine.json`, when it is one of an engine: its folder's name is taken for nothing else.
pub(super) fn kept_release(root: &Path) -> Option<Release> {
    let release: Release = serde_json::from_str(&std::fs::read_to_string(root.join(CHOSEN)).ok()?).ok()?;
    let plain = release.name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'));
    let engine = [LocalEngine::Splash, LocalEngine::Llamacpp, LocalEngine::Strata].iter().any(|&e| release.name.starts_with(engine_spec(e).prefix));
    (engine && plain && !release.name.contains("..")).then_some(release)
}

/// The archive a published release has for this computer, as GitHub lists the release: the asset `wanted` picks,
/// with its address, its size and the SHA-256 GitHub says of it. Unpacked, it is the folder `name`.
pub(super) fn published(said: &Value, name: String, from: &str, wanted: impl Fn(&str) -> bool) -> Result<Release, String> {
    let assets = said["assets"].as_array().ok_or("The newest release could not be read.")?;
    let asset = assets.iter().find(|a| a["name"].as_str().is_some_and(&wanted)).ok_or("The newest release has no download for this computer.")?;
    let url = asset["browser_download_url"].as_str().filter(|u| downloads_from(u, from));
    let sha256 = asset["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).filter(|s| s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit()));
    match (url, asset["size"].as_u64(), sha256) {
        (Some(url), Some(size), Some(sha256)) => Ok(Release { name, url: url.to_owned(), size, sha256: sha256.to_ascii_lowercase() }),
        _ => Err("The newest release does not say what its download should be, so it cannot be checked.".to_owned()),
    }
}

/// Whether a download a release names is where its makers keep theirs: on GitHub, as the release was asked there.
pub(super) fn downloads_from(url: &str, from: &str) -> bool {
    url.starts_with("https://github.com/") || (from.starts_with("file://") && url.starts_with("file://"))
}

/// A release's tag, when it is plain enough to name a folder.
pub(super) fn tag_of(said: &Value) -> Result<&str, String> {
    said["tag_name"]
        .as_str()
        .filter(|t| !t.is_empty() && t.len() <= 32 && !t.contains("..") && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '.'))
        .ok_or_else(|| "The newest release could not be read.".to_owned())
}

/// Whether a llama.cpp release is one of its builds, "b13361", which have the archives; its numbered releases only
/// name the build they are.
pub(super) fn is_build(tag: &str) -> bool {
    tag.strip_prefix('b').is_some_and(|n| !n.is_empty() && n.chars().all(|d| d.is_ascii_digit()))
}

/// Whether an unpacked engine has the program Umbratic starts.
pub(super) fn runs(engine: LocalEngine, dir: &Path) -> bool {
    match engine {
        LocalEngine::Splash => dir.join("python/bin/python3").is_file() && dir.join("install/launcher.py").is_file(),
        LocalEngine::Llamacpp => llama_server(dir).is_some(),
        LocalEngine::Strata => strata_python(dir).is_file() && dir.join("setup.py").is_file() && dir.join("serve/server.py").is_file(),
    }
}

/// Splash's archive for a Mac of this macOS, among a release's: "splash-1.9.0-arm64-macos26.tar.gz" is for macOS 26
/// and later, and the latest one this Mac's macOS reaches is the one.
pub(super) fn splash_asset<'a>(names: impl Iterator<Item = &'a str>, tag: &str, macos: u64) -> Option<&'a str> {
    let front = format!("splash-{tag}-arm64-macos");
    names
        .filter_map(|n| Some((n.strip_prefix(&front)?.strip_suffix(".tar.gz")?.parse::<u64>().ok()?, n)))
        .filter(|(needs, _)| *needs <= macos)
        .max_by_key(|(needs, _)| *needs)
        .map(|(_, n)| n)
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
    let mem = memory();
    let engine = catalog.map(|c| c.engine);
    let reason = match engine {
        None if std::env::consts::OS == "macos" => Some("Local models need a Mac with Apple silicon.".to_owned()),
        None => Some("Local models run on a Mac with Apple silicon or on Windows.".to_owned()),
        Some(LocalEngine::Splash) => {
            macos_version().filter(|v| !providers::later(v, "26.3.99")).map(|v| format!("Local models need macOS 26.4 or newer; this Mac has macOS {v}."))
        }
        Some(LocalEngine::Llamacpp | LocalEngine::Strata) => None,
    };
    // Strata's figure is the graphics card a pack is made for, not a floor under a computer's memory.
    let smallest = catalog.filter(|c| !engine_spec(c.engine).memory_is_card).and_then(|c| c.models.iter().map(|e| e.memory).min());
    let reason = reason.or_else(|| {
        smallest
            .filter(|&needed| mem > 0 && mem < needed)
            .map(|needed| format!("Local models need at least {} GB of memory; this computer has {} GB.", needed / GIB, mem.div_ceil(GIB)))
    });
    // Windows knows the card before llama.cpp is here to list it, so a model is not held too large for want of asking.
    let graphics = if matches!(engine, Some(LocalEngine::Llamacpp | LocalEngine::Strata)) { graphics() } else { 0 };
    LocalSupport { engine, supported: reason.is_none(), reason, memory: mem, room: room(mem), graphics }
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

/// The memory a model needs with `context` and `kv`: its weights, its KV cache, and `margin`; never less than what
/// its engine's makers say a computer needs for it, counted as the share of such a computer's memory a model gets.
pub fn needs(entry: &Entry, engine: LocalEngine, context: u64, kv: u8) -> u64 {
    let spec = engine_spec(engine);
    let share = match kv {
        16 => 1.0,
        4 => spec.kv_four_bit,
        _ => 34.0 / 64.0,
    };
    let estimate = entry.weights + (entry.kv_token as f64 * context as f64 * share) as u64 + spec.margin;
    if spec.memory_is_card {
        estimate
    } else {
        estimate.max(room(entry.memory))
    }
}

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
        LocalEngine::Splash | LocalEngine::Strata => LocalFit::None,
    }
}

/// The context lengths offered for a model, up to what it takes (including 64K and 128K for Strata packs).
pub fn offered_contexts(entry: &Entry) -> Vec<u64> {
    contexts(entry.context)
}

/// The context lengths offered for a model that takes at most `most`.
pub fn contexts(most: u64) -> Vec<u64> {
    let offered: Vec<u64> = CONTEXTS.iter().copied().filter(|&c| c <= most).collect();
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
    let kv = settings.and_then(|s| s.kv).filter(|kv| kvs(entry).contains(kv)).unwrap_or(DEFAULT_KV);
    chosen_with_default(entry, settings, default_context(entry, engine, support, kv))
}

fn chosen_with_default(entry: &Entry, settings: Option<&LocalModelSettings>, default_ctx: u64) -> (u64, u8) {
    let offered = offered_contexts(entry);
    let wanted = settings.and_then(|s| s.context).unwrap_or(default_ctx);
    let context = if offered.contains(&wanted) { wanted } else { offered.iter().copied().filter(|&c| c <= wanted).max().unwrap_or(offered[0]) };
    let kv = settings.and_then(|s| s.kv).filter(|kv| kvs(entry).contains(kv)).unwrap_or(DEFAULT_KV);
    (context, kv)
}

/// The version of macOS, as its own SystemVersion.plist says it.
pub(super) fn macos_version() -> Option<String> {
    let plist = std::fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist").ok()?;
    let value = plist.split("<key>ProductVersion</key>").nth(1)?.split("<string>").nth(1)?.split("</string>").next()?;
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
    info.lines().find_map(|l| l.strip_prefix("MemTotal:")?.trim().strip_suffix("kB")?.trim().parse::<u64>().ok()).map_or(0, |kib| kib * 1024)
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
        let units: Vec<u16> = data[..size].chunks_exact(2).map(|p| u16::from_le_bytes([p[0], p[1]])).take_while(|&u| u != 0).collect();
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
#[cfg(any(windows, test))]
pub(super) fn pci_ids(matching: &str) -> Option<(u16, u16)> {
    let upper = matching.to_ascii_uppercase();
    let hex = |after: &str| u16::from_str_radix(upper.split(after).nth(1)?.get(..4)?, 16).ok();
    Some((hex("VEN_")?, hex("DEV_")?))
}

/// The memory of this computer's largest graphics card, in bytes, as its driver wrote it in the registry; 0 when none
/// says. It tells the card before llama.cpp is here to list its devices, which is what says it from then on.
fn graphics() -> u64 {
    adapters().iter().map(|a| a.memory).max().unwrap_or(0)
}

pub(super) const NVIDIA: u16 = 0x10DE;
pub(super) const AMD: u16 = 0x1002;
/// The AMD chips Strata's Windows engines are built for, by the architecture each is: the RX 6800 to 6600 (gfx1030 to
/// gfx1032), the RX 7900 to 7600 (gfx1100 to gfx1102), Strix Point and Strix Halo (gfx1150, gfx1151), and the RX 9060
/// and 9070 with the Radeon AI PRO R9700 (gfx1200, gfx1201), as its release's engine packages list them.
const STRATA_AMD: [&str; 10] = ["gfx1030", "gfx1031", "gfx1032", "gfx1100", "gfx1101", "gfx1102", "gfx1150", "gfx1151", "gfx1200", "gfx1201"];

/// An AMD chip's architecture by its PCI device id, as Strata's own table has it (`WIN_AMD_DEVICE_ARCH`,
/// `WIN_AMD_UMA_IDS`): the cards, then Strix Halo and Strix Point; None for one the table leaves to its name.
const AMD_DEVICES: &[(u16, &str)] = &[
    (0x744C, "gfx1100"),
    (0x7448, "gfx1100"),
    (0x745E, "gfx1100"),
    (0x747E, "gfx1101"),
    (0x7480, "gfx1102"),
    (0x7590, "gfx1200"),
    (0x7550, "gfx1201"),
    (0x7551, "gfx1201"),
    (0x73BF, "gfx1030"),
    (0x73AF, "gfx1030"),
    (0x73A5, "gfx1030"),
    (0x73A1, "gfx1030"),
    (0x73DF, "gfx1031"),
    (0x73FF, "gfx1032"),
    (0x73EF, "gfx1032"),
    (0x73E3, "gfx1032"),
    (0x1586, "gfx1151"),
    (0x150E, "gfx1150"),
];

/// An AMD chip's architecture by its name, for one Strata's table does not list (`gfx_from_name`): "AMD Radeon RX
/// 7800 XT" is gfx1101. None when the name says nothing Strata knows.
fn amd_arch_named(name: &str) -> Option<&'static str> {
    let text = name.split_whitespace().collect::<Vec<_>>().join(" ").to_ascii_uppercase();
    let words: Vec<&str> = text.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let has = |w: &str| words.contains(&w);
    let rx = words.windows(2).find(|p| p[0] == "RX").and_then(|p| p[1].parse::<u32>().ok());
    if has("8060S") || has("8050S") || text.contains("RYZEN AI MAX") {
        return Some("gfx1151");
    }
    if has("R9700") || rx == Some(9070) {
        return Some("gfx1201");
    }
    if has("880M") || has("890M") {
        return Some("gfx1150");
    }
    const RX_RANGES: &[(u32, u32, &str)] = &[
        (9060, 9069, "gfx1200"),
        (7900, 7999, "gfx1100"),
        (7700, 7899, "gfx1101"),
        (7500, 7699, "gfx1102"),
        (6800, 6999, "gfx1030"),
        (6700, 6799, "gfx1031"),
        (6600, 6699, "gfx1032"),
    ];
    let n = rx?;
    RX_RANGES.iter().find(|&&(lo, hi, _)| (lo..=hi).contains(&n)).map(|&(_, _, arch)| arch)
}

/// Whether Strata has an engine for one of these graphics cards: an NVIDIA card, or an AMD chip of an architecture its
/// Windows engines are built for. Intel's graphics, and an older Radeon, are left to llama.cpp.
pub fn strata_runs(adapters: &[Adapter]) -> bool {
    adapters.iter().any(|a| match a.vendor {
        NVIDIA => true,
        AMD => AMD_DEVICES
            .iter()
            .find(|&&(id, _)| id == a.device)
            .map(|&(_, arch)| arch)
            .or_else(|| amd_arch_named(&a.name))
            .is_some_and(|arch| STRATA_AMD.contains(&arch)),
        _ => false,
    })
}
