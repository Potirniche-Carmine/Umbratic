//! The sandbox an OpenCode turn runs in on a Mac. OpenCode has no sandbox of its own: its permission rules
//! (`providers::opencode_config`) cover its file tools but not its shell. So each of its turns that is not on Full access
//! starts through `sandbox-exec` with a profile made for the turn: it writes nowhere but the folders it works in, a
//! temporary folder of its own and OpenCode's own folders; it cannot read where secrets and other apps' data are kept;
//! and on a local model it reaches nothing but the model's server and Umbratic's tools, unless the person lets agents on
//! local models use the internet. What it starts runs in the same sandbox. The sandbox checks the real path of what is
//! opened, so a link made inside a writable folder does not lead out of it.
//!
//! On a local model OpenCode keeps its sessions, settings and caches in Umbratic's data folder rather than the
//! person's own, sandboxed or not: such a model needs no sign-in, so it has no business with the keys and sessions
//! there. Every turn on a local model uses the same folders, so a chat finds its session again whatever its access.
//!
//! Windows and Linux have no such sandbox: OpenCode runs there as its permission rules allow.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::model::{Access, ProviderId};

/// The program that starts another in a sandbox.
pub const PROGRAM: &str = "/usr/bin/sandbox-exec";

/// Whether this computer has the sandbox.
pub const HERE: bool = cfg!(target_os = "macos");

/// What a turn's sandbox is made from besides the turn: where Umbratic keeps its data, and whether agents on local
/// models may use the internet.
#[derive(Clone, Copy, Debug)]
pub struct Bounds<'a> {
    pub data: &'a Path,
    pub internet: bool,
}

/// Whether a turn runs in the sandbox: an OpenCode turn on a Mac, on Read or Auto.
pub fn applies(provider: ProviderId, access: Access) -> bool {
    HERE && provider == ProviderId::OpenCode && access != Access::Full
}

/// Whether an agent's turn has no internet: it runs in the sandbox, on a local model, and the person has not let
/// agents on local models use the internet.
pub fn offline(provider: ProviderId, model: &str, access: Access, internet: bool) -> bool {
    applies(provider, access) && crate::local::named(model).is_some() && !internet
}

/// Whether OpenCode keeps a turn's sessions in Umbratic's data folder rather than the person's own: every turn on a
/// local model, on a Mac.
pub fn private(provider: ProviderId, model: &str) -> bool {
    HERE && provider == ProviderId::OpenCode && crate::local::named(model).is_some()
}

/// The variables OpenCode finds its folders by, and the folder of OpenCode's own under each.
const XDG: [(&str, &str); 4] =
    [("XDG_DATA_HOME", ".local/share"), ("XDG_STATE_HOME", ".local/state"), ("XDG_CACHE_HOME", ".cache"), ("XDG_CONFIG_HOME", ".config")];

/// Where the folders OpenCode keeps for local models are: under Umbratic's data folder, one for each of `XDG`.
fn private_root(data: &Path) -> PathBuf {
    data.join("opencode")
}

/// What an OpenCode turn on a local model is told in its environment, so that it keeps everything under `data`. The
/// folders are made here. Git reads its own settings from beside OpenCode's, so those are reached through a link.
pub fn private_folders(data: &Path, home: &Path) -> Result<Vec<(&'static str, PathBuf)>, String> {
    let root = private_root(data);
    let mut told = Vec::new();
    for (variable, _) in XDG {
        let folder = root.join(variable.trim_start_matches("XDG_").trim_end_matches("_HOME").to_ascii_lowercase());
        std::fs::create_dir_all(folder.join("opencode")).map_err(|error| format!("OpenCode's folder {} could not be made: {error}.", folder.display()))?;
        told.push((variable, folder));
    }
    let git = person_xdg("XDG_CONFIG_HOME", home).join("git");
    let link = root.join("config").join("git");
    if git.is_dir() && std::fs::symlink_metadata(&link).is_err() {
        #[cfg(unix)]
        let _ = std::os::unix::fs::symlink(&git, &link);
    }
    Ok(told)
}

/// One of the person's XDG folders: as the variable names it, else its usual place in `home`.
fn person_xdg(variable: &str, home: &Path) -> PathBuf {
    let usual = XDG.iter().find(|(name, _)| *name == variable).map_or(".", |(_, usual)| usual);
    std::env::var_os(variable).filter(|set| !set.is_empty()).map(PathBuf::from).unwrap_or_else(|| home.join(usual))
}

/// The person's own OpenCode folders: its sessions and keys, its state, its caches and its settings.
fn person_opencode(home: &Path) -> Vec<PathBuf> {
    XDG.iter().map(|(variable, _)| person_xdg(variable, home).join("opencode")).collect()
}

/// Where other programs keep secrets, sign-ins and the person's mail and browsing, in the home folder. A sandboxed turn
/// reads none of it.
const SECRETS: &[&str] = &[
    ".ssh",
    ".aws",
    ".gnupg",
    ".netrc",
    ".docker",
    ".kube",
    ".azure",
    ".config/gh",
    ".config/gcloud",
    ".config/op",
    ".config/git/credentials",
    ".git-credentials",
    ".npmrc",
    ".pypirc",
    ".cargo/credentials.toml",
    ".password-store",
    ".vault-token",
    ".terraform.d",
    ".config/rclone",
    ".config/sops",
    ".local/share/keyrings",
    // What the person typed in their shells and interpreters, secrets pasted into it among them.
    ".zsh_history",
    ".zsh_sessions",
    ".bash_history",
    ".bash_sessions",
    ".local/share/fish/fish_history",
    ".python_history",
    ".node_repl_history",
    // The other CLIs Umbratic runs: their sign-ins, settings and sessions.
    ".claude",
    ".claude.json",
    ".codex",
    ".gemini",
    ".grok",
    "Library/Application Support/Antigravity",
    "Library/Application Support/Claude",
    // Editors' own stores, where their extensions keep sign-ins.
    "Library/Application Support/Code/User/globalStorage",
    "Library/Application Support/Cursor/User/globalStorage",
    // Other apps' own data, Safari's and password managers' among them.
    "Library/Containers",
    "Library/Group Containers",
    "Library/Keychains",
    "Library/Cookies",
    "Library/Mail",
    "Library/Messages",
    "Library/Safari",
    "Library/Application Support/Google/Chrome",
    "Library/Application Support/Chromium",
    "Library/Application Support/BraveSoftware",
    "Library/Application Support/Microsoft Edge",
    "Library/Application Support/Firefox",
    "Library/Application Support/Arc",
    "Library/Application Support/Vivaldi",
];

/// Whether a variable of the engine's environment holds a secret, or the way to one: what a turn on a local model is
/// not handed. Such a model signs in nowhere, so it needs none of them.
pub fn secret_variable(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    ["TOKEN", "SECRET", "PASSWORD", "PASSWD", "CREDENTIAL", "API_KEY", "APIKEY", "ACCESS_KEY", "PRIVATE_KEY", "AUTH_SOCK", "GPG_AGENT"]
        .iter()
        .any(|part| name.contains(part))
}

/// The variables of the engine's environment that `secret_variable` names.
pub fn secret_variables() -> Vec<OsString> {
    std::env::vars_os().map(|(name, _)| name).filter(|name| secret_variable(&name.to_string_lossy())).collect()
}

/// Where a sandboxed turn may reach over the network.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Network {
    /// Whether it reaches beyond this computer.
    pub internet: bool,
    /// The ports on this computer it reaches, or None for any.
    pub loopback: Option<Vec<u16>>,
    /// The program that reaches any port on this computer all the same: OpenCode, which talks to a server of its own
    /// on a port it picks as it starts. What it starts, a shell and its commands among them, does not.
    pub opencode: Option<PathBuf>,
}

/// What a sandbox lets a turn do, as paths: the profile is made from it.
#[derive(Clone, Debug)]
pub struct Plan {
    /// What the turn may write, and read even inside `hidden`.
    pub writable: Vec<PathBuf>,
    /// Never written, though inside `writable`: a repository's hooks and settings, which git runs outside the sandbox.
    pub guarded: Vec<PathBuf>,
    /// Not read, but for `writable` and `readable`: Umbratic's data folder.
    pub hidden: Vec<PathBuf>,
    /// Read though inside `hidden`.
    pub readable: Vec<PathBuf>,
    /// Neither read nor written, whatever else says.
    pub secret: Vec<PathBuf>,
    pub network: Network,
}

/// A sandbox profile, and the paths it names: they go to `sandbox-exec` as parameters, never into the profile's
/// text, so no path can change what the profile says.
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub text: String,
    pub parameters: Vec<(String, PathBuf)>,
}

/// The devices any program writes to.
const DEVICES: &str = r#"(literal "/dev/null") (literal "/dev/zero") (literal "/dev/tty") (literal "/dev/random") (literal "/dev/urandom") (literal "/dev/dtracehelper") (subpath "/dev/fd")"#;

/// The services of the system a sandboxed turn does not reach: what starts apps outside the sandbox, the keychain, and
/// the pasteboard.
const SERVICES: &str = r#"(global-name "com.apple.coreservices.launchservicesd") (global-name-prefix "com.apple.lsd.") (global-name "com.apple.SecurityServer") (global-name "com.apple.securityd.xpc") (global-name-prefix "com.apple.pasteboard.")"#;

/// The profile for `plan`. Later rules win over earlier ones, so each exception comes after what it is an exception to,
/// and the secrets last of all.
pub fn profile(plan: &Plan) -> Profile {
    let mut parameters: Vec<(String, PathBuf)> = Vec::new();
    // `(subpath (param "W0")) …` for each path, each named once; empty for none, and then the rule is left out, as
    // a rule with no path would be about everything.
    let mut named = |prefix: &str, paths: &[PathBuf]| -> String {
        paths
            .iter()
            .enumerate()
            .map(|(index, path)| {
                let name = format!("{prefix}{index}");
                parameters.push((name.clone(), path.clone()));
                format!(r#"(subpath (param "{name}"))"#)
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    let writable = named("W", &plan.writable);
    let guarded = named("G", &plan.guarded);
    let hidden = named("H", &plan.hidden);
    let readable = named("R", &plan.readable);
    let secret = named("S", &plan.secret);
    let mut lines = vec!["(version 1)".to_owned(), "(allow default)".to_owned(), "(deny file-write*)".to_owned(), format!("(allow file-write* {DEVICES})")];
    let rule = |lines: &mut Vec<String>, rule: &str, filters: &str| {
        if !filters.is_empty() {
            lines.push(format!("({rule} {filters})"));
        }
    };
    rule(&mut lines, "allow file-write*", &writable);
    rule(&mut lines, "deny file-write*", &guarded);
    rule(&mut lines, "deny file-read*", &hidden);
    if !hidden.is_empty() {
        // That a hidden folder is there, and nothing of what is in it: git looks at each folder above the one it
        // works in, OpenCode's snapshots in the data folder among them, and gives up on one it cannot.
        let folders = hidden.replace("(subpath ", "(literal ");
        lines.push(format!("(allow file-read-metadata {folders})"));
        rule(
            &mut lines,
            "allow file-read*",
            &[writable.as_str(), readable.as_str()].iter().filter(|part| !part.is_empty()).copied().collect::<Vec<_>>().join(" "),
        );
    }
    rule(&mut lines, "deny file-read* file-write*", &secret);
    // Sockets on this computer: only the system's name lookup, and those the turn made itself where it writes.
    lines.push("(deny network-outbound (remote unix-socket))".to_owned());
    // Names are looked up through mDNSResponder, and a lookup leaves the computer: a turn without the internet makes
    // none. `localhost` is found all the same.
    if plan.network.internet {
        lines.push(r#"(allow network-outbound (literal "/private/var/run/mDNSResponder"))"#.to_owned());
    }
    rule(&mut lines, "allow network-outbound", &writable);
    if !plan.network.internet {
        lines.push(r#"(deny network-outbound (remote ip "*:*"))"#.to_owned());
    }
    if let Some(ports) = &plan.network.loopback {
        lines.push(r#"(deny network-outbound (remote ip "localhost:*"))"#.to_owned());
        // Before the ports: after them, this rule takes their allowance away from every other program (macOS 27).
        if let Some(opencode) = &plan.network.opencode {
            parameters.push(("OPENCODE".to_owned(), opencode.clone()));
            lines.push(r#"(allow network-outbound (require-all (remote ip "localhost:*") (process-path (param "OPENCODE"))))"#.to_owned());
        }
        let ports: Vec<String> = ports.iter().map(|port| format!(r#"(remote ip "localhost:{port}")"#)).collect();
        rule(&mut lines, "allow network-outbound", &ports.join(" "));
    }
    lines.push("(deny appleevent-send)".to_owned());
    lines.push("(deny job-creation)".to_owned());
    lines.push(format!("(deny mach-lookup {SERVICES})"));
    Profile { text: lines.join("\n") + "\n", parameters }
}

/// The path the sandbox sees: what links resolve to, `/tmp` as `/private/tmp`. For a path that is not there yet, its
/// nearest folder that is, resolved, with the rest after it.
fn real(path: &Path) -> PathBuf {
    if let Ok(real) = std::fs::canonicalize(path) {
        return real;
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) if parent != path => real(parent).join(name),
        _ => path.to_owned(),
    }
}

/// What one turn is to do, for its sandbox.
pub struct Turn<'a> {
    /// The OpenCode program the turn starts.
    pub program: &'a Path,
    pub access: Access,
    pub folder: &'a Path,
    pub extra_folders: &'a [String],
    /// The port of the local model's server, for a turn on a local model.
    pub model_port: Option<u16>,
    /// The port of Umbratic's tools, for a turn that has them.
    pub bridge_port: Option<u16>,
}

/// What a sandbox allows a turn: worked out from the turn, where Umbratic keeps its data and the person's home folder.
pub fn plan(bounds: Bounds, turn: &Turn, home: &Path, tmp: &Path) -> Plan {
    let local = turn.model_port.is_some();
    let mut writable = vec![tmp.to_owned()];
    let mut guarded = Vec::new();
    if turn.access != Access::Read {
        writable.push(turn.folder.to_owned());
        writable.extend(turn.extra_folders.iter().map(PathBuf::from));
        // A worktree keeps its history in its repository, and a folder inside a repository has it above itself: git
        // writes there as it commits. What git would run of it stays as it is.
        let repositories = std::iter::once(turn.folder).chain(turn.extra_folders.iter().map(Path::new)).filter_map(repository);
        for repository in repositories {
            guarded.extend([repository.join("hooks"), repository.join("config")]);
            if !writable.iter().any(|folder| repository.starts_with(folder)) {
                writable.push(repository);
            }
        }
    }
    let mut secret: Vec<PathBuf> = SECRETS.iter().map(|place| home.join(place)).collect();
    // Remote control's keys and the account's token (`remote.rs`): never read or written, even by a turn whose folder
    // holds the data folder.
    secret.push(bounds.data.join("remote"));
    if local {
        writable.push(private_root(bounds.data));
        secret.extend(person_opencode(home));
    } else {
        // The person's own OpenCode, which a hosted model signs in with; its settings stay as they are, and what lets
        // a program drive the person's own OpenCode server is not read.
        let opencode = person_opencode(home);
        writable.extend(opencode.iter().take(3).cloned());
        secret.extend(opencode.iter().map(|folder| folder.join("service.json")));
    }
    let readable = if turn.access == Access::Read {
        std::iter::once(turn.folder).chain(turn.extra_folders.iter().map(Path::new)).map(Path::to_owned).collect()
    } else {
        Vec::new()
    };
    let ports: Vec<u16> = turn.model_port.into_iter().chain(turn.bridge_port).collect();
    // OpenCode is let reach its own server by its path, so only a program, not a script that starts one, can be: an
    // OpenCode started by a script reaches any port here, and so does all it starts.
    let opencode = Some(real(turn.program)).filter(|program| native(program));
    let network = match (local, opencode) {
        (true, Some(opencode)) => Network { internet: bounds.internet, loopback: Some(ports), opencode: Some(opencode) },
        (true, None) => Network { internet: bounds.internet, loopback: None, opencode: None },
        (false, _) => Network { internet: true, loopback: None, opencode: None },
    };
    let real_all = |paths: Vec<PathBuf>| -> Vec<PathBuf> {
        let mut seen = Vec::new();
        for path in paths.iter().map(|path| real(path)) {
            if !seen.contains(&path) {
                seen.push(path);
            }
        }
        seen
    };
    Plan {
        writable: real_all(writable),
        guarded: real_all(guarded),
        hidden: real_all(vec![bounds.data.to_owned()]),
        readable: real_all(readable),
        secret: real_all(secret),
        network,
    }
}

/// Whether a file is a program of this Mac's own, rather than a script.
fn native(path: &Path) -> bool {
    let mut magic = [0u8; 4];
    std::fs::File::open(path).and_then(|mut file| std::io::Read::read_exact(&mut file, &mut magic)).is_ok()
        && matches!(u32::from_be_bytes(magic), 0xcffa_edfe | 0xcefa_edfe | 0xcafe_babe | 0xfeed_facf | 0xfeed_face)
}

/// The folder a repository keeps its history in, for a folder of it: its `.git`, the one above it, or for a worktree
/// the repository's own.
pub(crate) fn repository(folder: &Path) -> Option<PathBuf> {
    let (at, marker) = folder.ancestors().map(|at| (at, at.join(".git"))).find(|(_, marker)| marker.exists())?;
    if marker.is_dir() {
        return Some(marker);
    }
    // A worktree's `.git` is a file naming its own folder in the repository's, which names the repository's.
    let named = std::fs::read_to_string(&marker).ok()?;
    let own = at.join(named.lines().find_map(|line| line.strip_prefix("gitdir:"))?.trim());
    let shared = std::fs::read_to_string(own.join("commondir")).map(|shared| own.join(shared.trim())).unwrap_or(own);
    let mut history = PathBuf::new();
    use std::path::Component;
    for part in shared.components() {
        match part {
            Component::ParentDir => {
                history.pop();
            }
            Component::CurDir => {}
            Component::RootDir | Component::Prefix(_) | Component::Normal(_) => history.push(part),
        }
    }
    Some(history)
}

/// One turn's sandbox: its profile, and the temporary folder it has to itself, which goes when it does.
pub struct Sandbox {
    profile: Profile,
    /// Umbratic's folder of temporary folders, and the turn's own in it.
    tmps: PathBuf,
    tmp: PathBuf,
}

impl Sandbox {
    /// Makes the turn's temporary folder, and its profile.
    pub fn new(bounds: Bounds, turn: &Turn, home: &Path) -> Result<Sandbox, String> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let tmps = bounds.data.join("tmp");
        let tmp = tmps.join(format!("{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&tmp).map_err(|error| format!("The sandbox's temporary folder {} could not be made: {error}.", tmp.display()))?;
        // OpenCode makes its folders when they are not there yet, which it may not do in the sandbox.
        if turn.model_port.is_none() {
            for folder in person_opencode(home) {
                let _ = std::fs::create_dir_all(folder);
            }
        }
        let profile = profile(&plan(bounds, turn, home, &tmp));
        Ok(Sandbox { profile, tmps, tmp })
    }

    /// What goes before the program and its arguments: the profile, then each path it names.
    pub fn arguments(&self, program: &Path) -> Vec<OsString> {
        let mut arguments: Vec<OsString> = vec!["-p".into(), self.profile.text.clone().into()];
        for (name, path) in &self.profile.parameters {
            let mut parameter = OsString::from(format!("{name}="));
            parameter.push(path);
            arguments.extend(["-D".into(), parameter]);
        }
        arguments.push(program.into());
        arguments
    }

    /// The turn's temporary folder, which it is told as `TMPDIR`.
    pub fn tmp(&self) -> &Path {
        &self.tmp
    }

    pub fn profile(&self) -> &Profile {
        &self.profile
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        crate::store::remove_own_folder(&self.tmps, &self.tmp);
    }
}

// The sandbox is a Mac's, and so are its tests: they name a Mac's programs and folders no other system allows.
#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    fn bounds(data: &Path, internet: bool) -> Bounds<'_> {
        Bounds { data, internet }
    }

    fn turn<'a>(access: Access, folder: &'a Path, extra: &'a [String], model_port: Option<u16>) -> Turn<'a> {
        // A program of this Mac's own, as OpenCode's is.
        Turn { program: Path::new("/bin/ls"), access, folder, extra_folders: extra, model_port, bridge_port: Some(4100) }
    }

    /// The paths a profile names under a rule, by the prefix of their parameters.
    fn named(profile: &Profile, prefix: &str) -> Vec<PathBuf> {
        profile
            .parameters
            .iter()
            .filter(|(name, _)| name.starts_with(prefix) && name[prefix.len()..].bytes().all(|b| b.is_ascii_digit()))
            .map(|(_, path)| path.clone())
            .collect()
    }

    #[test]
    fn auto_writes_its_folders_read_only_its_tmp() {
        let dir = tempfile::tempdir().unwrap();
        let root = real(dir.path());
        let (data, home, project, docs) = (root.join("data"), root.join("home"), root.join("my project"), root.join("docs"));
        for folder in [&data, &home, &project, &docs] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let extra = [docs.display().to_string()];
        let tmp = data.join("tmp").join("t1");

        let auto = profile(&plan(bounds(&data, false), &turn(Access::Auto, &project, &extra, None), &home, &tmp));
        assert_eq!(named(&auto, "W")[..3], [tmp.clone(), project.clone(), docs.clone()]);
        // A hosted model's turn writes the person's OpenCode data, state and caches, not its settings.
        assert!(named(&auto, "W").contains(&home.join(".local/share/opencode")));
        assert!(!named(&auto, "W").contains(&home.join(".config/opencode")));
        assert!(named(&auto, "S").contains(&home.join(".config/opencode/service.json")));
        assert!(named(&auto, "S").contains(&home.join(".ssh")) && named(&auto, "S").contains(&home.join(".codex")));
        assert_eq!(named(&auto, "H"), std::slice::from_ref(&data));
        assert!(named(&auto, "R").is_empty());

        let read = profile(&plan(bounds(&data, false), &turn(Access::Read, &project, &extra, None), &home, &tmp));
        assert!(!named(&read, "W").contains(&project) && !named(&read, "W").contains(&docs));
        assert_eq!(named(&read, "W")[0], tmp);
        // A folder inside Umbratic's data folder (a worktree, a channel's scratch folder) is read all the same.
        assert_eq!(named(&read, "R"), [project.clone(), docs.clone()]);
        assert!(read.text.contains(r#"(allow file-read* (subpath (param "W0"))"#));
    }

    #[test]
    fn a_local_model_keeps_to_its_own_opencode_and_its_ports() {
        let dir = tempfile::tempdir().unwrap();
        let root = real(dir.path());
        let (data, home, project) = (root.join("data"), root.join("home"), root.join("p"));
        std::fs::create_dir_all(&project).unwrap();
        let tmp = data.join("tmp/t");

        let offline = profile(&plan(bounds(&data, false), &turn(Access::Auto, &project, &[], Some(51234)), &home, &tmp));
        assert!(named(&offline, "W").contains(&data.join("opencode")));
        for person in [".local/share/opencode", ".local/state/opencode", ".cache/opencode", ".config/opencode"] {
            assert!(named(&offline, "S").contains(&home.join(person)), "{person}");
            assert!(!named(&offline, "W").contains(&home.join(person)), "{person}");
        }
        assert!(offline.text.contains(r#"(deny network-outbound (remote ip "*:*"))"#));
        assert!(offline.text.contains(r#"(deny network-outbound (remote ip "localhost:*"))"#));
        assert!(offline.text.contains(r#"(allow network-outbound (remote ip "localhost:51234") (remote ip "localhost:4100"))"#));
        // OpenCode itself reaches the server it starts, on whatever port that picks; nothing it starts does.
        assert!(offline.text.contains(r#"(allow network-outbound (require-all (remote ip "localhost:*") (process-path (param "OPENCODE"))))"#));
        assert_eq!(named(&offline, "OPENCODE"), [real(Path::new("/bin/ls"))]);
        // and comes before the ports, or it takes them away from all else.
        assert!(offline.text.find("process-path").unwrap() < offline.text.find("localhost:51234").unwrap());
        // An OpenCode started by a script cannot be told from what it starts: nothing on this computer is kept from it.
        let script = root.join("opencode");
        std::fs::write(&script, "#!/bin/sh\n").unwrap();
        let shimmed = profile(&plan(bounds(&data, false), &Turn { program: &script, ..turn(Access::Auto, &project, &[], Some(51234)) }, &home, &tmp));
        assert!(!shimmed.text.contains("localhost") && shimmed.text.contains(r#"(remote ip "*:*")"#));

        // With the internet allowed, it still reaches no other port on this computer.
        let online = profile(&plan(bounds(&data, true), &turn(Access::Auto, &project, &[], Some(51234)), &home, &tmp));
        assert!(!online.text.contains(r#"(remote ip "*:*")"#));
        assert!(online.text.contains(r#"(deny network-outbound (remote ip "localhost:*"))"#));

        // A hosted model is reached over the internet, and may be one the person serves on this computer.
        let hosted = profile(&plan(bounds(&data, false), &turn(Access::Auto, &project, &[], None), &home, &tmp));
        assert!(!hosted.text.contains("remote ip"));
    }

    /// Remote control's folder is out of reach of every turn, on every access, even one that works in the folder
    /// that holds the data folder, and so writes and reads it otherwise.
    #[test]
    fn remote_controls_keys_are_out_of_reach() {
        let dir = tempfile::tempdir().unwrap();
        let root = real(dir.path());
        let (home, data) = (root.join("home"), root.join("home/Library/Application Support/Umbratic"));
        std::fs::create_dir_all(data.join("remote")).unwrap();
        let tmp = data.join("tmp/t");
        for access in [Access::Read, Access::Auto] {
            for (folder, port) in [(home.clone(), None), (home.clone(), Some(51234)), (root.join("p"), None)] {
                let profile = profile(&plan(bounds(&data, true), &turn(access, &folder, &[], port), &home, &tmp));
                assert!(named(&profile, "S").contains(&data.join("remote")), "{access:?} {folder:?}");
                // Its rule comes last, so nothing allowed before it reaches the folder.
                let last =
                    profile.text.lines().enumerate().filter(|(_, line)| line.starts_with("(deny file-read* file-write*")).map(|(at, _)| at).max().unwrap();
                let allows = profile.text.lines().enumerate().filter(|(_, line)| line.starts_with("(allow file-")).map(|(at, _)| at).max().unwrap();
                assert!(last > allows, "{}", profile.text);
            }
        }
    }

    /// The same, as the Mac's sandbox does it: a turn in a folder that holds the data folder reads and writes there,
    /// but nothing in remote control's folder.
    #[test]
    fn a_sandboxed_turn_cannot_reach_remote_controls_keys() {
        let dir = tempfile::tempdir().unwrap();
        let root = real(dir.path());
        let (home, data) = (root.join("home"), root.join("home/data"));
        std::fs::create_dir_all(data.join("remote")).unwrap();
        std::fs::write(data.join("remote/identity.json"), "KEYS-CANARY").unwrap();
        std::fs::write(home.join("plain.txt"), "PLAIN").unwrap();
        let sandbox = Sandbox::new(bounds(&data, false), &turn(Access::Auto, &home, &[], None), &home).unwrap();
        let script = "cat \"$H/plain.txt\"; echo; cat \"$D/remote/identity.json\" 2>/dev/null; echo; ls \"$D/remote\" 2>/dev/null; echo x > \"$D/remote/planted\" 2>/dev/null; echo x > \"$H/written\"";
        let output = std::process::Command::new(PROGRAM)
            .args(sandbox.arguments(Path::new("/bin/sh")))
            .args(["-c", script])
            .env("H", &home)
            .env("D", &data)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&output.stdout);
        if !said.contains("PLAIN") {
            // A Mac where this test itself runs in a sandbox cannot start another one.
            eprintln!("sandbox-exec did not run here: {}", String::from_utf8_lossy(&output.stderr));
            return;
        }
        assert!(home.join("written").exists(), "{said}");
        assert!(!said.contains("KEYS-CANARY") && !said.contains("identity.json"), "{said}");
        assert!(!data.join("remote/planted").exists());
    }

    #[test]
    fn a_worktree_writes_its_history_but_not_what_git_runs() {
        let dir = tempfile::tempdir().unwrap();
        let root = real(dir.path());
        let (repo, worktree, data, home) = (root.join("repo"), root.join("data/worktrees/c1/team"), root.join("data"), root.join("home"));
        let own = repo.join(".git/worktrees/team");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(own.join("commondir"), "../..\n").unwrap();
        std::fs::write(worktree.join(".git"), format!("gitdir: {}\n", own.display())).unwrap();
        let tmp = data.join("tmp/t");

        let auto = profile(&plan(bounds(&data, false), &turn(Access::Auto, &worktree, &[], None), &home, &tmp));
        assert!(named(&auto, "W").contains(&repo.join(".git")));
        assert_eq!(named(&auto, "G"), [repo.join(".git/hooks"), repo.join(".git/config")]);
        // Exceptions come after what they are exceptions to.
        let at = |rule: &str| auto.text.find(rule).unwrap();
        assert!(at("(allow file-write* (subpath") < at("(deny file-write* (subpath (param \"G0\")"));

        // A repository of its own is written in its folder already; what git runs of it is still kept.
        let plain = root.join("plain");
        std::fs::create_dir_all(plain.join(".git")).unwrap();
        let own = profile(&plan(bounds(&data, false), &turn(Access::Auto, &plain, &[], None), &home, &tmp));
        assert!(!named(&own, "W").contains(&plain.join(".git")));
        assert_eq!(named(&own, "G"), [plain.join(".git/hooks"), plain.join(".git/config")]);
        // A Read turn writes no repository.
        let read = profile(&plan(bounds(&data, false), &turn(Access::Read, &plain, &[], None), &home, &tmp));
        assert!(named(&read, "G").is_empty());
    }

    #[test]
    fn paths_stay_out_of_the_profile() {
        let dir = tempfile::tempdir().unwrap();
        let root = real(dir.path());
        let odd = root.join("a \"quoted\") (allow default) (b");
        std::fs::create_dir_all(&odd).unwrap();
        let data = root.join("da\"ta");
        let profile = profile(&plan(bounds(&data, false), &turn(Access::Auto, &odd, &[], Some(1)), &root, &data.join("tmp/x")));
        assert!(!profile.text.contains("quoted") && !profile.text.contains("da\"ta"));
        assert_eq!(profile.text.matches("(allow default)").count(), 1);
        assert!(named(&profile, "W").contains(&odd));
        // Every rule names what it is about: none is left with no path.
        for line in profile.text.lines() {
            assert!(!matches!(line.trim(), "(allow file-write*)" | "(allow file-read*)" | "(allow network-outbound)"), "{line}");
        }
    }

    #[test]
    fn rules_follow_access_model_and_setting() {
        use ProviderId::*;
        let local = format!("{}/qwen", crate::local::PROVIDER);
        assert_eq!(applies(OpenCode, Access::Auto), HERE);
        assert_eq!(applies(OpenCode, Access::Read), HERE);
        assert!(!applies(OpenCode, Access::Full) && !applies(Claude, Access::Auto) && !applies(Codex, Access::Read));
        assert_eq!(offline(OpenCode, &local, Access::Auto, false), HERE);
        assert!(!offline(OpenCode, &local, Access::Auto, true));
        assert!(!offline(OpenCode, &local, Access::Full, false));
        assert!(!offline(OpenCode, "opencode/big-pickle", Access::Auto, false));
        assert_eq!(private(OpenCode, &local), HERE);
        assert!(!private(OpenCode, "opencode/big-pickle"));
    }

    /// A turn without the internet looks up no names, as that leaves the computer; one with it does.
    #[test]
    fn names_are_looked_up_only_with_the_internet() {
        let dir = tempfile::tempdir().unwrap();
        let (data, home, project) = (dir.path().join("data"), dir.path().join("home"), dir.path().join("p"));
        let (tmp, local) = (data.join("tmp/t"), Some(51234));
        let offline = profile(&plan(bounds(&data, false), &turn(Access::Auto, &project, &[], local), &home, &tmp));
        let online = profile(&plan(bounds(&data, true), &turn(Access::Auto, &project, &[], local), &home, &tmp));
        let hosted = profile(&plan(bounds(&data, false), &turn(Access::Auto, &project, &[], None), &home, &tmp));
        assert!(!offline.text.contains("mDNSResponder"));
        // Only that Umbratic's data folder is there, for git: not what it holds.
        assert!(offline.text.contains(r#"(allow file-read-metadata (literal (param "H0")))"#));
        assert!(online.text.contains("mDNSResponder") && hosted.text.contains("mDNSResponder"));
    }

    #[test]
    fn secrets_in_the_environment_are_named() {
        for name in ["GITHUB_TOKEN", "OPENAI_API_KEY", "SSH_AUTH_SOCK", "AWS_SECRET_ACCESS_KEY", "AWS_SESSION_TOKEN", "npm_config_password", "GPG_AGENT_INFO"] {
            assert!(secret_variable(name), "{name}");
        }
        for name in ["PATH", "HOME", "LANG", "TMPDIR", "XDG_CONFIG_HOME", "OPENCODE_DISABLE_AUTOUPDATE"] {
            assert!(!secret_variable(name), "{name}");
        }
    }

    #[test]
    fn a_sandbox_has_a_tmp_of_its_own_while_it_lasts() {
        let dir = tempfile::tempdir().unwrap();
        let (data, home, project) = (dir.path().join("data"), dir.path().join("home"), dir.path().join("p"));
        std::fs::create_dir_all(&project).unwrap();
        let sandbox = Sandbox::new(bounds(&data, false), &turn(Access::Auto, &project, &[], None), &home).unwrap();
        let tmp = sandbox.tmp().to_owned();
        assert!(tmp.is_dir() && tmp.starts_with(data.join("tmp")));
        let arguments = sandbox.arguments(Path::new("/bin/opencode"));
        assert_eq!(arguments[0], "-p");
        assert_eq!(arguments.last().unwrap(), "/bin/opencode");
        assert!(arguments.iter().any(|argument| argument.to_string_lossy() == format!("W1={}", real(&project).display())));
        drop(sandbox);
        assert!(!tmp.exists());
    }

    #[test]
    fn private_folders_are_made_in_the_data_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (data, home) = (dir.path().join("data"), dir.path().join("home"));
        let told = private_folders(&data, &home).unwrap();
        assert_eq!(told.iter().map(|(variable, _)| *variable).collect::<Vec<_>>(), ["XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME", "XDG_CONFIG_HOME"]);
        for (_, folder) in &told {
            assert!(folder.starts_with(data.join("opencode")) && folder.join("opencode").is_dir());
        }
    }
}
