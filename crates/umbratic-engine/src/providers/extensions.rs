//! What a CLI has beyond its own tools: plugins, connectors (its MCP servers) and skills.
//!
//! All of it is the CLI's own. A plugin or a connector is listed and changed by the CLI's own `plugin` and `mcp`
//! commands, for the person on this computer and not for one folder. Where a CLI has no command that lists a thing,
//! the file its maker documents is read: Antigravity's connectors, and every CLI's skill folders. Which plugins
//! there are is never written here: a CLI's marketplaces say, and what they say is what is shown. Who made a plugin
//! and what it is for, where the CLI's list leaves that out, is read from the plugin's own manifest and from its
//! marketplace's list of plugins, in the folders the CLI keeps them in. Umbratic writes none of it down, and never
//! reads out what a connector signs in with: its headers and its environment.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::de::{self, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader as AsyncBufReader};

use super::{clip, clip_end, facts, home, strip_ansi, Paths, Running};
use crate::model::{Connector, ExtensionAction, ExtensionKind, Extensions, Plugin, ProviderId, Skill};

/// An install downloads the plugin.
const CHANGE: Duration = Duration::from_secs(180);
/// Bringing the marketplaces up to date is not waited for longer: what the CLI already has of them is shown.
const REFRESH: Duration = Duration::from_secs(20);
/// Listing plugins (including remote/curated catalogues) should never stall indefinitely on a hung CLI.
const PLUGINS_TIMEOUT: Duration = Duration::from_secs(25);
/// Fallback local-only plugin listing timeout when `--available` fails or times out.
const PLUGINS_LOCAL_TIMEOUT: Duration = Duration::from_secs(10);
/// Listing MCP connectors can probe remote servers; cap the wait so one slow server never blocks a CLI's page.
const CONNECTORS_TIMEOUT: Duration = Duration::from_secs(12);
const MOST: usize = 600;
const WORDS: usize = 300;
/// How many of the plugins a CLI's marketplaces offer its page starts with. A marketplace can offer thousands.
const FIRST: usize = 25;
const CATALOGUE: usize = 20_000;
/// What a plugin is for is kept whole, to a length no description reaches.
const ABOUT: usize = 2_000;
/// Maximum characters retained from a skill or command markdown body.
const SKILL_CONTENT: usize = 24_000;
/// How many plugins' own manifests one listing opens on disk (installed plugins plus the first offered page).
const MANIFESTS: usize = 200;

struct Ways {
    /// The arguments that list the plugins as JSON: with the ones a marketplace offers first, then without.
    plugins: &'static [&'static [&'static str]],
    install: &'static str,
    remove: &'static str,
    /// The CLI has a command that switches a plugin on and off, and one that does it for a connector.
    switches_plugins: bool,
    switches_connectors: bool,
    /// The arguments that bring the CLI's copy of its marketplaces up to date, which it otherwise does only while
    /// it is open in a terminal.
    refresh: Option<&'static [&'static str]>,
    /// Where its maker's own marketplace is, for a CLI that knows it only once it has been opened in a terminal.
    marketplace: Option<&'static str>,
    /// Where a plugin's manifest is in the plugin's folder, and where a marketplace's list of its plugins is in the
    /// marketplace's.
    manifests: &'static [&'static str],
    catalogues: &'static [&'static str],
    /// The skill folders in the person's home.
    skills: &'static [&'static str],
    /// The command or workflow folders in the person's home.
    commands: &'static [&'static str],
}

fn ways(id: ProviderId) -> Ways {
    match id {
        ProviderId::Claude => Ways {
            plugins: &[&["plugin", "list", "--json", "--available"], &["plugin", "list", "--json"]],
            install: "install",
            remove: "uninstall",
            switches_plugins: true,
            switches_connectors: false,
            refresh: Some(&["plugin", "marketplace", "update"]),
            marketplace: Some("anthropics/claude-plugins-official"),
            manifests: &[".claude-plugin/plugin.json"],
            catalogues: &[".claude-plugin/marketplace.json"],
            skills: &[".claude/skills"],
            commands: &[".claude/commands"],
        },
        // Codex has its maker's marketplace built in, and brings that one up to date as it starts a turn.
        ProviderId::Codex => Ways {
            plugins: &[&["plugin", "list", "--available", "--json"], &["plugin", "list", "--json"]],
            install: "add",
            remove: "remove",
            switches_plugins: false,
            switches_connectors: false,
            refresh: Some(&["plugin", "marketplace", "upgrade"]),
            marketplace: None,
            manifests: &[".codex-plugin/plugin.json"],
            catalogues: &[".agents/plugins/marketplace.json", ".claude-plugin/marketplace.json"],
            skills: &[".agents/skills", ".codex/skills"],
            commands: &[],
        },
        // Antigravity shows what its marketplaces offer only on its own screen: it has no command that lists them.
        ProviderId::Antigravity => Ways {
            plugins: &[&["plugin", "list", "--json"]],
            install: "install",
            remove: "uninstall",
            switches_plugins: true,
            switches_connectors: true,
            refresh: None,
            marketplace: None,
            manifests: &["plugin.json", ".antigravity-plugin/plugin.json"],
            catalogues: &[],
            skills: &[".gemini/config/skills", ".gemini/antigravity-cli/skills", ".gemini/skills"],
            commands: &[".gemini/workflows", ".gemini/config/workflows", ".gemini/antigravity-cli/workflows"],
        },
        // Grok Build's documentation names these commands and not their arguments: they are taken to be Claude
        // Code's, whose plugins and marketplaces it reads.
        ProviderId::Grok => Ways {
            plugins: &[&["plugin", "list", "--json", "--available"], &["plugin", "list", "--json"]],
            install: "install",
            remove: "uninstall",
            switches_plugins: true,
            switches_connectors: false,
            refresh: Some(&["plugin", "marketplace", "update"]),
            marketplace: Some("xai-org/plugin-marketplace"),
            manifests: &[".grok-plugin/plugin.json", ".claude-plugin/plugin.json"],
            catalogues: &[".grok-plugin/marketplace.json", ".claude-plugin/marketplace.json"],
            skills: &[".grok/skills", ".agents/skills"],
            commands: &[".grok/commands"],
        },
        // OpenCode's plugins and connectors are in its own configuration files, with no command that lists them as
        // JSON: its page lists none, and changes none.
        ProviderId::OpenCode => Ways {
            plugins: &[],
            install: "",
            remove: "",
            switches_plugins: false,
            switches_connectors: false,
            refresh: None,
            marketplace: None,
            manifests: &[],
            catalogues: &[],
            skills: &[],
            commands: &[],
        },
    }
}

struct Said {
    ok: bool,
    out: String,
    err: String,
}

impl Said {
    /// What the CLI gave as its reason: what it complained of, or else what it printed.
    fn reason(&self) -> String {
        clip_end(if self.err.trim().is_empty() { &self.out } else { &self.err })
    }
}

/// Converts CLI bytes to a `String` without copying when already valid UTF-8 with no ANSI escapes.
fn into_clean_string(bytes: Vec<u8>) -> String {
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
    };
    if text.as_bytes().contains(&0x1b) {
        strip_ansi(&text)
    } else {
        text
    }
}

/// Runs one of the CLI's own commands to its end, in the person's home so that no folder's settings come into it.
/// Runs in its own process group on Unix so a timeout cleans up any child git/network helpers instead of leaving locks behind.
async fn say(paths: &Paths, program: &Path, arguments: &[&str], limit: Option<Duration>) -> Result<Said, String> {
    let mut command = paths.command(program);
    command.args(arguments).current_dir(home()).env("NO_COLOR", "1").kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    let child = command.spawn().map_err(|error| format!("it could not be started: {error}."))?;
    let running = Running::of(&child);
    let output = match limit {
        Some(limit) => match tokio::time::timeout(limit, child.wait_with_output()).await {
            Err(_) => return Err("it did not answer in time.".to_owned()),
            Ok(result) => result,
        },
        None => child.wait_with_output().await,
    };
    running.ended();
    match output {
        Err(error) => Err(format!("it could not be started: {error}.")),
        Ok(output) => Ok(Said {
            ok: output.status.success(),
            out: into_clean_string(output.stdout),
            err: into_clean_string(output.stderr),
        }),
    }
}

/// What a CLI listed: what its page starts with, and every plugin, for a search to look through.
pub struct Listed {
    pub shown: Extensions,
    pub plugins: Vec<Plugin>,
}

/// Lists plugins and local skills/commands without waiting on potentially slow remote MCP connector probes.
pub async fn list_plugins_and_skills(id: ProviderId, paths: &Paths, refresh: bool) -> Result<Listed, String> {
    let facts = facts(id);
    let ways = ways(id);
    let program = paths.find(facts.cli).ok_or_else(|| format!("{} is not installed.", facts.name))?;
    if ways.plugins.is_empty() {
        let shown = Extensions {
            provider: id,
            plugins: Vec::new(),
            offered: 0,
            plugins_error: None,
            connectors: Vec::new(),
            connectors_error: None,
            skills: Vec::new(),
            switches_plugins: false,
            switches_connectors: false,
        };
        return Ok(Listed { shown, plugins: Vec::new() });
    }
    if let Some(arguments) = ways.refresh.filter(|_| refresh) {
        // Offline, or a marketplace that is gone: what the CLI has is listed all the same.
        let _ = say(paths, &program, arguments, Some(REFRESH)).await;
    }
    let mut listed = plugins(id, paths, &program).await;
    if refresh && listed.2.is_none() && listed.0.iter().all(|plugin| plugin.installed) && add_marketplace(id, paths, &program).await {
        listed = plugins(id, paths, &program).await;
    }
    let (mut plugins, plugin_folders, plugins_error) = listed;
    plugins.shrink_to_fit();
    for plugin in &mut plugins {
        plugin.id.shrink_to_fit();
        plugin.name.shrink_to_fit();
        if let Some(text) = &mut plugin.from {
            text.shrink_to_fit();
        }
        if let Some(text) = &mut plugin.version {
            text.shrink_to_fit();
        }
        if let Some(text) = &mut plugin.description {
            text.shrink_to_fit();
        }
        if let Some(text) = &mut plugin.author {
            text.shrink_to_fit();
        }
        if let Some(text) = &mut plugin.link {
            text.shrink_to_fit();
        }
    }
    let home = home();
    let skill_folders: Vec<PathBuf> = ways.skills.iter().map(|folder| home.join(folder)).collect();
    let command_folders: Vec<PathBuf> = ways.commands.iter().map(|folder| home.join(folder)).collect();
    // Run directory traversal off Tokio's async worker threads, skipping markdown body copies (individual skill bodies
    // are loaded lazily via `read_skill` only when a person inspects one).
    let skills = tokio::task::spawn_blocking(move || discover_skills_inner(&skill_folders, &command_folders, &plugin_folders, false))
        .await
        .unwrap_or_default();
    // The installed ones lead the list.
    let offered = plugins.iter().filter(|plugin| !plugin.installed).count();
    let shown = plugins[..plugins.len() - offered + offered.min(FIRST)].to_vec();
    #[cfg(target_env = "gnu")]
    unsafe {
        // Return freed bulk JSON parsing pages from glibc thread arenas back to the OS.
        libc::malloc_trim(0);
    }
    Ok(Listed {
        shown: Extensions {
            provider: id,
            plugins: shown,
            offered,
            plugins_error,
            connectors: Vec::new(),
            connectors_error: None,
            skills,
            switches_plugins: ways.switches_plugins,
            switches_connectors: ways.switches_connectors,
        },
        plugins,
    })
}

/// Lists MCP connectors for one CLI. Can be run in parallel with `list_plugins_and_skills` so slow remote MCP health
/// checks (such as `claude mcp list`) never delay showing plugins and skills.
pub async fn list_connectors(id: ProviderId, paths: &Paths) -> Result<(Vec<Connector>, Option<String>), String> {
    let facts = facts(id);
    let program = paths.find(facts.cli).ok_or_else(|| format!("{} is not installed.", facts.name))?;
    if id == ProviderId::OpenCode {
        return Ok((Vec::new(), None));
    }
    Ok(connectors(id, paths, &program).await)
}

/// Everything the CLI lists, asked for at once. With `refresh`, the CLI first brings its copy of its marketplaces up
/// to date, and one whose marketplaces then offer nothing because it knows none yet is given its maker's own: both
/// are what the CLI does for itself when it is open in a terminal, which a CLI that only works in a team never is.
pub async fn list(id: ProviderId, paths: &Paths, refresh: bool) -> Result<Listed, String> {
    let (listed, conn) = tokio::join!(list_plugins_and_skills(id, paths, refresh), list_connectors(id, paths));
    let mut listed = listed?;
    if let Ok((connectors, connectors_error)) = conn {
        listed.shown.connectors = connectors;
        listed.shown.connectors_error = connectors_error;
    }
    Ok(listed)
}

/// Reads the markdown body of one skill or command file on demand, validating that it sits inside a known CLI
/// skill/command/plugin directory or matches a path discovered in the cached extensions list.
pub fn read_skill(path: &str, allowed_paths: &[String]) -> Result<String, String> {
    let target = Path::new(path.trim());
    if !target.is_absolute() {
        return Err("Skill path must be absolute.".to_owned());
    }
    let canonical = std::fs::canonicalize(target).map_err(|_| "That skill file could not be found.".to_owned())?;
    let meta = std::fs::metadata(&canonical).map_err(|_| "That skill file could not be read.".to_owned())?;
    if !meta.is_file() || meta.len() > (1 << 20) {
        return Err("That file cannot be opened as a skill.".to_owned());
    }
    if !canonical.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("md")) {
        return Err("Only Markdown skill files can be opened.".to_owned());
    }
    let home_dir = home();
    let known_roots = [".claude", ".codex", ".agents", ".gemini", ".grok"];
    let under_known_root = known_roots
        .iter()
        .filter_map(|root| std::fs::canonicalize(home_dir.join(root)).ok())
        .any(|root| canonical.starts_with(&root));
    let listed_match = allowed_paths
        .iter()
        .filter_map(|known| std::fs::canonicalize(known).ok())
        .any(|known| known == canonical);
    if !under_known_root && !listed_match {
        return Err("That file is outside the CLI skill folders.".to_owned());
    }
    let text = std::fs::read_to_string(&canonical).map_err(|error| format!("Could not read skill file: {error}."))?;
    let (_, body) = split_frontmatter(&text);
    Ok(clip_body(body, SKILL_CONTENT).unwrap_or_default())
}

/// Case-insensitive substring check that allocates zero strings for ASCII needles (the common case in plugin search).
fn contains_ci(haystack: &str, needle_lower: &str, ascii_needle: bool) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if ascii_needle {
        let nb = needle_lower.as_bytes();
        let hb = haystack.as_bytes();
        if nb.len() > hb.len() {
            return false;
        }
        let first = nb[0];
        let limit = hb.len() - nb.len();
        let mut i = 0;
        while i <= limit {
            if hb[i].to_ascii_lowercase() == first && hb[i + 1..i + nb.len()].eq_ignore_ascii_case(&nb[1..]) {
                return true;
            }
            i += 1;
        }
        false
    } else {
        haystack.to_lowercase().contains(needle_lower)
    }
}

fn starts_with_ci(haystack: &str, needle_lower: &str, ascii_needle: bool) -> bool {
    if ascii_needle {
        let nb = needle_lower.as_bytes();
        let hb = haystack.as_bytes();
        hb.len() >= nb.len() && hb[..nb.len()].eq_ignore_ascii_case(nb)
    } else {
        haystack.to_lowercase().starts_with(needle_lower)
    }
}

/// The first `most` of the plugins that match what was typed, in the CLI's own order, which puts the ones most used
/// first: those whose name starts with it, then those with it in their name, then those with it in what they are
/// for, who made them or where they come from. Every word typed has to be there, and with nothing typed they all
/// match.
pub fn search(plugins: &[Plugin], query: &str, most: usize) -> Vec<Plugin> {
    let query = query.trim().to_lowercase();
    let ascii = query.is_ascii();
    let words: Vec<&str> = query.split_whitespace().collect();
    let mut found: Vec<(u8, &Plugin)> = plugins
        .iter()
        .filter_map(|plugin| {
            if words.is_empty() {
                return Some((0, plugin));
            }
            let in_other = |word: &str| {
                [plugin.from.as_deref(), plugin.description.as_deref(), plugin.author.as_deref(), plugin.link.as_deref()]
                    .into_iter()
                    .flatten()
                    .any(|text| contains_ci(text, word, ascii))
            };
            let mut all_in_name = true;
            for word in &words {
                if contains_ci(&plugin.name, word, ascii) {
                    continue;
                }
                all_in_name = false;
                if !in_other(word) {
                    return None;
                }
            }
            let rank = if starts_with_ci(&plugin.name, &query, ascii) {
                0
            } else if all_in_name {
                1
            } else {
                2
            };
            Some((rank, plugin))
        })
        .collect();
    found.sort_by_key(|(rank, plugin)| (!plugin.installed, *rank));
    found.into_iter().take(most.min(MOST)).map(|(_, plugin)| plugin.clone()).collect()
}

/// Adds the maker's marketplace to a CLI that knows none. True when it was added.
async fn add_marketplace(id: ProviderId, paths: &Paths, program: &Path) -> bool {
    let Some(source) = ways(id).marketplace else { return false };
    let known = say(paths, program, &["plugin", "marketplace", "list", "--json"], Some(PLUGINS_TIMEOUT))
        .await
        .ok()
        .filter(|said| said.ok)
        .and_then(|said| json_in(&said.out));
    if !known.is_some_and(|known| known.as_array().is_some_and(Vec::is_empty)) {
        return false;
    }
    say(paths, program, &["plugin", "marketplace", "add", source], Some(CHANGE)).await.is_ok_and(|said| said.ok)
}

/// Lists Codex plugins and marketplaces through `codex app-server`'s `plugin/list` JSON-RPC method, which reads the
/// bundled, runtime, and curated remote catalogues in under a second without stalling like standalone `codex plugin list`.
async fn codex_app_server_plugins(paths: &Paths, program: &Path) -> Option<(Vec<Found>, Vec<Market>)> {
    let mut command = paths.command(program);
    command
        .args(["app-server"])
        .current_dir(std::env::temp_dir())
        .env("NO_COLOR", "1")
        .stdin(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn().ok()?;
    let running = Running::of(&child);
    let (mut stdin, stdout) = (child.stdin.take()?, child.stdout.take()?);
    let client = json!({"name": "umbratic", "version": env!("CARGO_PKG_VERSION")});
    let payload = format!(
        "{}\n{}\n{}\n",
        json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"clientInfo": client}}),
        json!({"jsonrpc": "2.0", "method": "initialized"}),
        json!({"jsonrpc": "2.0", "id": 1, "method": "plugin/list", "params": {}}),
    );
    let reply_line = tokio::time::timeout(PLUGINS_TIMEOUT, async {
        stdin.write_all(payload.as_bytes()).await.ok()?;
        stdin.flush().await.ok()?;
        let mut lines = AsyncBufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if !line.contains("\"id\":1") && !line.contains("\"id\": 1") {
                continue;
            }
            if line.contains("\"result\"") {
                return Some(line);
            }
            if line.contains("\"error\"") {
                return None;
            }
        }
        None
    })
    .await
    .ok()
    .flatten();
    drop(stdin);
    let _ = child.start_kill();
    drop(running);
    let line = reply_line?;
    tokio::task::spawn_blocking(move || codex_app_server_plugins_in_text(&line)).await.ok().flatten()
}

async fn plugins(id: ProviderId, paths: &Paths, program: &Path) -> (Vec<Plugin>, Vec<PluginFolder>, Option<String>) {
    if id == ProviderId::Codex {
        if let Some((found, app_markets)) = codex_app_server_plugins(paths, program).await {
            let (plugins, folders) = tokio::task::spawn_blocking(move || told_with_folders(id, found, &app_markets))
                .await
                .unwrap_or_default();
            return (plugins, folders, None);
        }
    }
    let listing = async {
        let mut why = String::new();
        for (index, arguments) in ways(id).plugins.iter().enumerate() {
            let limit = if index == 0 { PLUGINS_TIMEOUT } else { PLUGINS_LOCAL_TIMEOUT };
            match say(paths, program, arguments, Some(limit)).await {
                Ok(said) if said.ok => {
                    let out = said.out;
                    let parsed = tokio::task::spawn_blocking(move || plugins_in_text(&out)).await.ok().flatten();
                    if let Some(found) = parsed {
                        return Ok(found);
                    }
                    why = "it listed them in a form Umbratic does not read.".to_owned();
                }
                Ok(said) => why = said.reason(),
                Err(error) => {
                    why = error;
                    // Only bail early when the binary itself failed to start; on timeout, still try a local-only fallback.
                    if why.starts_with("it could not be started:") {
                        break;
                    }
                }
            }
        }
        Err(why)
    };
    match tokio::join!(listing, markets(id, paths, program)) {
        (Ok(found), markets) => {
            // Manifest and marketplace catalogue JSONs can be large: parse them off the async runtime threads.
            let (plugins, folders) = tokio::task::spawn_blocking(move || told_with_folders(id, found, &markets))
                .await
                .unwrap_or_default();
            (plugins, folders, None)
        }
        (Err(why), _) => (Vec::new(), Vec::new(), Some(why)),
    }
}

/// A marketplace a CLI knows: the folder the CLI keeps its copy in, and where it comes from.
struct Market {
    name: String,
    root: Option<PathBuf>,
    link: Option<String>,
}

/// The marketplaces a CLI knows. None for a CLI that has no command to list them, or when it does not answer:
/// the plugins are then shown with what their list says alone.
async fn markets(id: ProviderId, paths: &Paths, program: &Path) -> Vec<Market> {
    if ways(id).catalogues.is_empty() {
        return Vec::new();
    }
    let said = say(paths, program, &["plugin", "marketplace", "list", "--json"], Some(PLUGINS_TIMEOUT)).await;
    said.ok().filter(|said| said.ok).and_then(|said| json_in(&said.out)).map(|listed| markets_in(&listed)).unwrap_or_default()
}

/// Claude Code prints an array with each marketplace's `installLocation`, Codex `{"marketplaces": [...]}` with
/// each one's `root`.
fn markets_in(listed: &Value) -> Vec<Market> {
    let entries = listed.as_array().or_else(|| listed["marketplaces"].as_array());
    let market = |entry: &Value| {
        Some(Market {
            name: text_at(entry, &["name"])?.to_owned(),
            root: text_at(entry, &["installLocation", "root"]).map(PathBuf::from).filter(|root| root.is_absolute()),
            link: repository(entry).or_else(|| repository(&entry["marketplaceSource"])),
        })
    };
    entries.into_iter().flatten().filter_map(market).take(MOST).collect()
}

/// An address a browser opens and nothing else: `https`, without a name and a key before its host, and without what
/// comes after a `?`. It is shown to the person and opened when they click it, whoever wrote it.
fn link(text: &str) -> Option<String> {
    let rest = text.trim().strip_prefix("https://")?;
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.rsplit('@').next().unwrap_or(host);
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let fine = host.contains('.')
        && host.chars().all(|letter| letter.is_ascii_alphanumeric() || matches!(letter, '.' | '-'))
        && path.chars().all(|letter| letter.is_ascii_alphanumeric() || matches!(letter, '.' | '-' | '_' | '~' | '/' | '%' | '+' | '@'))
        && rest.len() <= 300;
    fine.then(|| if path.is_empty() { format!("https://{host}") } else { format!("https://{host}/{path}") })
}

/// Where a list says a plugin, or a marketplace, comes from: a repository's address, or `owner/name` on GitHub.
fn repository(source: &Value) -> Option<String> {
    ["url", "repo", "value"].iter().filter_map(|key| source[*key].as_str()).find_map(|text| {
        link(text).or_else(|| {
            let (owner, name) = text.trim().split_once('/')?;
            (word(owner) && word(name)).then(|| format!("https://github.com/{owner}/{name}"))
        })
    })
}

/// What a plugin's manifest, or its entry in its marketplace's list, says of it beyond its name.
#[derive(Default)]
struct Told {
    description: Option<String>,
    author: Option<String>,
    link: Option<String>,
}

/// An author is a name, or `{"name": ...}`; Codex keeps what a person is shown under `interface`. The address is the
/// repository the code comes from when the entry says, and else the page its maker gives. An author's address for
/// mail is never read.
fn told(manifest: &Value) -> Told {
    let shown = &manifest["interface"];
    let author = &manifest["author"];
    let pages = [text_at(manifest, &["homepage", "repository"]), text_at(&manifest["repository"], &["url"]), text_at(shown, &["websiteURL"])];
    Told {
        description: text_at(manifest, &["description"]).or_else(|| text_at(shown, &["shortDescription", "longDescription"])).map(about),
        author: author
            .as_str()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .or_else(|| text_at(author, &["name"]))
            .or_else(|| text_at(shown, &["developerName"]))
            .map(|name| clip(name, 80)),
        link: repository(&manifest["source"]).or_else(|| pages.into_iter().flatten().find_map(link)),
    }
}

/// What a plugin is for, as it was written: its row shows the start of it, and all of it when asked.
fn about(text: &str) -> String {
    if text.chars().count() <= ABOUT {
        text.to_owned()
    } else {
        format!("{}…", text.chars().take(ABOUT).collect::<String>().trim_end())
    }
}

/// A JSON file of the CLI's, when it is there and no larger than such a file gets.
fn json_at(path: &Path, most: u64) -> Option<Value> {
    if std::fs::metadata(path).ok()?.len() > most {
        return None;
    }
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// The folder a list names: as it stands, or in the marketplace's own folder when the list names it from there.
fn folder_of(named: &str, market: Option<&Market>) -> Option<PathBuf> {
    let path = Path::new(named);
    if path.is_absolute() {
        return Some(path.to_owned());
    }
    if path.components().any(|part| matches!(part, std::path::Component::ParentDir)) {
        return None;
    }
    Some(market?.root.as_ref()?.join(path))
}

/// Where a CLI keeps a plugin it has installed, as its maker documents it, for a list that does not say.
fn kept(id: ProviderId, plugin: &Plugin) -> Option<PathBuf> {
    let part = |text: Option<&str>| text.filter(|text| word(text)).map(str::to_owned);
    let name = part(plugin.id.split('@').next())?;
    match id {
        ProviderId::Antigravity => Some(home().join(".gemini/config/plugins").join(name)),
        ProviderId::Codex => Some(home().join(".codex/plugins/cache").join(part(plugin.from.as_deref())?).join(name).join(part(plugin.version.as_deref())?)),
        ProviderId::Claude | ProviderId::Grok | ProviderId::OpenCode => None,
    }
}

/// Resolved folder and metadata for an installed and enabled plugin, used to discover bundled skills and commands.
struct PluginFolder {
    folder: PathBuf,
    name: String,
    author: Option<String>,
    link: Option<String>,
}

/// Adds what the CLI's own files say of each plugin and its list does not: who made it, what it is for, where it
/// comes from. A marketplace's list of its plugins is read in the folder the CLI keeps the marketplace in, and a
/// plugin's own manifest in the folder the CLI's list, or its maker's documentation, says the plugin is in.
fn told_with_folders(id: ProviderId, found: Vec<Found>, markets: &[Market]) -> (Vec<Plugin>, Vec<PluginFolder>) {
    let ways = ways(id);
    let mut listed: HashMap<String, Told> = HashMap::new();
    for market in markets {
        let Some(entries) = market.root.as_ref().and_then(|root| ways.catalogues.iter().find_map(|name| catalogue_at(&root.join(name), 16 << 20))) else {
            continue;
        };
        for entry in entries.into_iter().take(CATALOGUE) {
            let Some(name) = non_empty(entry.name.as_deref()).map(str::to_owned) else { continue };
            let is_local_source = entry.is_local_source;
            let mut says = entry.into_told();
            // A plugin kept in the marketplace's own folder comes from where the marketplace does.
            if says.link.is_none() && is_local_source {
                says.link.clone_from(&market.link);
            }
            listed.insert(format!("{name}@{}", market.name), says);
        }
    }
    let mut opened = 0;
    let mut offered_seen = 0;
    let mut enabled_folders = Vec::new();
    let plugins = found
        .into_iter()
        .map(|Found { mut plugin, folder, inside }| {
            let market = markets.iter().find(|market| plugin.from.as_deref() == Some(market.name.as_str()));
            let mut says = listed.remove(&plugin.id).unwrap_or_default();
            if !plugin.installed {
                offered_seen += 1;
            }
            // Only read per-plugin manifests on disk for installed plugins and the first visible offered page;
            // marketplace catalogue entries above already cover offered plugins without thousands of file opens.
            let should_open_manifest = plugin.installed || offered_seen <= FIRST;
            let folder = folder.and_then(|named| folder_of(&named, market)).or_else(|| plugin.installed.then(|| kept(id, &plugin)).flatten());
            if should_open_manifest {
                if let Some(ref folder) = folder {
                    if opened < MANIFESTS && (plugin.description.is_none() || says.author.is_none()) {
                        opened += 1;
                        if let Some(own) = ways.manifests.iter().find_map(|name| json_at(&folder.join(name), 1 << 20)).map(|manifest| told(&manifest)) {
                            says = Told { description: says.description.or(own.description), author: own.author.or(says.author), link: says.link.or(own.link) };
                        }
                    }
                }
            }
            plugin.description = plugin.description.or(says.description);
            plugin.author = says.author.or(plugin.author);
            plugin.link = plugin.link.or(says.link).or_else(|| market.filter(|_| inside).and_then(|market| market.link.clone()));
            if plugin.installed && plugin.enabled {
                if let Some(folder) = folder {
                    enabled_folders.push(PluginFolder { folder, name: plugin.name.clone(), author: plugin.author.clone(), link: plugin.link.clone() });
                }
            }
            plugin
        })
        .collect();
    (plugins, enabled_folders)
}

#[cfg(test)]
fn told_of(id: ProviderId, found: Vec<Found>, markets: &[Market]) -> Vec<Plugin> {
    told_with_folders(id, found, markets).0
}

/// Returns the JSON payload slice inside command output, skipping any leading non-JSON lines without copying.
fn json_slice(text: &str) -> Option<&str> {
    let text = text.trim();
    if text.starts_with('{') || text.starts_with('[') {
        return Some(text);
    }
    let mut offset = 0usize;
    for line in text.split_inclusive('\n') {
        if matches!(line.trim_start().as_bytes().first(), Some(b'{' | b'[')) {
            return Some(&text[offset..]);
        }
        offset += line.len();
    }
    None
}

/// The JSON in what a command printed, which may have a line of its own before it.
fn json_in(text: &str) -> Option<Value> {
    serde_json::from_str(json_slice(text)?).ok()
}

fn non_empty(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|text| !text.is_empty())
}

fn text_at<'a>(entry: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| entry[*key].as_str()).map(str::trim).filter(|text| !text.is_empty())
}

fn repository_str(text: &str) -> Option<String> {
    link(text).or_else(|| {
        let (owner, name) = text.trim().split_once('/')?;
        (word(owner) && word(name)).then(|| format!("https://github.com/{owner}/{name}"))
    })
}

/// Lenient string deserializer that ignores unexpected JSON types without allocating intermediate `Value` trees.
fn lenient_string<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    struct V;
    impl<'de> Visitor<'de> for V {
        type Value = Option<String>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("any JSON value")
        }
        fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
            Ok(Some(v.to_owned()))
        }
        fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
            Ok(Some(v))
        }
        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> { Ok(None) }
        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> { Ok(None) }
        fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> { Ok(None) }
        fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> { Ok(None) }
        fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> { Ok(None) }
        fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> { Ok(None) }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok(None)
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(None)
        }
    }
    deserializer.deserialize_any(V)
}

fn lenient_bool<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<bool>, D::Error> {
    struct V;
    impl<'de> Visitor<'de> for V {
        type Value = Option<bool>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("any JSON value")
        }
        fn visit_bool<E: de::Error>(self, v: bool) -> Result<Self::Value, E> { Ok(Some(v)) }
        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> { Ok(None) }
        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> { Ok(None) }
        fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> { Ok(None) }
        fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> { Ok(None) }
        fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> { Ok(None) }
        fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> { Ok(None) }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok(None)
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(None)
        }
    }
    deserializer.deserialize_any(V)
}

#[derive(Default)]
struct RawAuthor(Option<String>);

impl<'de> Deserialize<'de> for RawAuthor {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = RawAuthor;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("author string or object")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(RawAuthor(non_empty(Some(v)).map(str::to_owned)))
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                let trimmed_len = v.trim().len();
                if trimmed_len == 0 {
                    Ok(RawAuthor(None))
                } else if trimmed_len == v.len() {
                    Ok(RawAuthor(Some(v)))
                } else {
                    Ok(RawAuthor(Some(v.trim().to_owned())))
                }
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut name = None;
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    if key == "name" {
                        name = map.next_value::<LenientStr>()?.0;
                    } else {
                        let _: IgnoredAny = map.next_value()?;
                    }
                }
                Ok(RawAuthor(name.and_then(|s| non_empty(Some(&s)).map(str::to_owned))))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> { Ok(RawAuthor(None)) }
            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> { Ok(RawAuthor(None)) }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> { Ok(RawAuthor(None)) }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> { Ok(RawAuthor(None)) }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> { Ok(RawAuthor(None)) }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> { Ok(RawAuthor(None)) }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(RawAuthor(None))
            }
        }
        deserializer.deserialize_any(V)
    }
}

struct LenientStr(Option<String>);

impl<'de> Deserialize<'de> for LenientStr {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(LenientStr(lenient_string(deserializer)?))
    }
}

#[derive(Default)]
struct RawInterface {
    short_description: Option<String>,
    long_description: Option<String>,
    developer_name: Option<String>,
    website_url: Option<String>,
}

impl<'de> Deserialize<'de> for RawInterface {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = RawInterface;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("interface object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut out = RawInterface::default();
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    match key.as_ref() {
                        "shortDescription" => out.short_description = map.next_value::<LenientStr>()?.0,
                        "longDescription" => out.long_description = map.next_value::<LenientStr>()?.0,
                        "developerName" => out.developer_name = map.next_value::<LenientStr>()?.0,
                        "websiteURL" => out.website_url = map.next_value::<LenientStr>()?.0,
                        _ => { let _: IgnoredAny = map.next_value()?; }
                    }
                }
                Ok(out)
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> { Ok(RawInterface::default()) }
            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> { Ok(RawInterface::default()) }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> { Ok(RawInterface::default()) }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> { Ok(RawInterface::default()) }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> { Ok(RawInterface::default()) }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> { Ok(RawInterface::default()) }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> { Ok(RawInterface::default()) }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(RawInterface::default())
            }
        }
        deserializer.deserialize_any(V)
    }
}

#[derive(Default)]
struct RawSource {
    as_string: Option<String>,
    source: Option<String>,
    path: Option<String>,
    url: Option<String>,
    repo: Option<String>,
    value: Option<String>,
}

impl RawSource {
    fn within(&self) -> Option<&str> {
        self.as_string
            .as_deref()
            .filter(|path| path.starts_with("./") || path.starts_with('/'))
            .or_else(|| self.path.as_deref().filter(|_| self.source.as_deref() == Some("local")))
    }

    fn repository_link(&self) -> Option<String> {
        [self.url.as_deref(), self.repo.as_deref(), self.value.as_deref()].into_iter().flatten().find_map(repository_str)
    }

    fn is_local(&self) -> bool {
        self.as_string.is_some() || self.source.as_deref() == Some("local")
    }
}

impl<'de> Deserialize<'de> for RawSource {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = RawSource;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("source string or object")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(RawSource { as_string: Some(v.to_owned()), ..Default::default() })
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(RawSource { as_string: Some(v), ..Default::default() })
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut out = RawSource::default();
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    match key.as_ref() {
                        "source" | "type" => out.source = map.next_value::<LenientStr>()?.0,
                        "path" => out.path = map.next_value::<LenientStr>()?.0,
                        "url" => out.url = map.next_value::<LenientStr>()?.0,
                        "repo" => out.repo = map.next_value::<LenientStr>()?.0,
                        "value" => out.value = map.next_value::<LenientStr>()?.0,
                        _ => { let _: IgnoredAny = map.next_value()?; }
                    }
                }
                Ok(out)
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> { Ok(RawSource::default()) }
            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> { Ok(RawSource::default()) }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> { Ok(RawSource::default()) }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> { Ok(RawSource::default()) }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> { Ok(RawSource::default()) }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> { Ok(RawSource::default()) }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(RawSource::default())
            }
        }
        deserializer.deserialize_any(V)
    }
}

#[derive(Default)]
struct RawRepositoryField {
    as_string: Option<String>,
    url: Option<String>,
}

impl<'de> Deserialize<'de> for RawRepositoryField {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = RawRepositoryField;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("repository string or object")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(RawRepositoryField { as_string: Some(v.to_owned()), url: None })
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(RawRepositoryField { as_string: Some(v), url: None })
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut url = None;
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    if key == "url" {
                        url = map.next_value::<LenientStr>()?.0;
                    } else {
                        let _: IgnoredAny = map.next_value()?;
                    }
                }
                Ok(RawRepositoryField { as_string: None, url })
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> { Ok(RawRepositoryField::default()) }
            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> { Ok(RawRepositoryField::default()) }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> { Ok(RawRepositoryField::default()) }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> { Ok(RawRepositoryField::default()) }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> { Ok(RawRepositoryField::default()) }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> { Ok(RawRepositoryField::default()) }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(RawRepositoryField::default())
            }
        }
        deserializer.deserialize_any(V)
    }
}

struct CatalogueEntry {
    name: Option<String>,
    description: Option<String>,
    author: Option<String>,
    link: Option<String>,
    is_local_source: bool,
}

impl CatalogueEntry {
    fn into_told(self) -> Told {
        Told { description: self.description, author: self.author, link: self.link }
    }
}

fn catalogue_at(path: &Path, most: u64) -> Option<Vec<CatalogueEntry>> {
    if std::fs::metadata(path).ok()?.len() > most {
        return None;
    }
    let file = File::open(path).ok()?;
    let reader = BufReader::new(file);
    #[derive(Default)]
    struct RawCatEntry {
        name: Option<String>,
        description: Option<String>,
        author: RawAuthor,
        interface: RawInterface,
        homepage: Option<String>,
        repository: RawRepositoryField,
        source: RawSource,
    }
    impl<'de> Deserialize<'de> for RawCatEntry {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct V;
            impl<'de> Visitor<'de> for V {
                type Value = RawCatEntry;
                fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("catalogue plugin entry") }
                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                    let mut out = RawCatEntry::default();
                    while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                        match key.as_ref() {
                            "name" => out.name = map.next_value::<LenientStr>()?.0,
                            "description" => out.description = map.next_value::<LenientStr>()?.0,
                            "author" => out.author = map.next_value()?,
                            "interface" => out.interface = map.next_value()?,
                            "homepage" => out.homepage = map.next_value::<LenientStr>()?.0,
                            "repository" => out.repository = map.next_value()?,
                            "source" => out.source = map.next_value()?,
                            _ => { let _: IgnoredAny = map.next_value()?; }
                        }
                    }
                    Ok(out)
                }
                fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> { Ok(RawCatEntry::default()) }
                fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> { Ok(RawCatEntry::default()) }
                fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> { Ok(RawCatEntry::default()) }
                fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> { Ok(RawCatEntry::default()) }
                fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> { Ok(RawCatEntry::default()) }
                fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> { Ok(RawCatEntry::default()) }
                fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> { Ok(RawCatEntry::default()) }
                fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                    while seq.next_element::<IgnoredAny>()?.is_some() {}
                    Ok(RawCatEntry::default())
                }
            }
            deserializer.deserialize_any(V)
        }
    }
    struct RawCat(Vec<CatalogueEntry>);
    impl<'de> Deserialize<'de> for RawCat {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct V;
            impl<'de> Visitor<'de> for V {
                type Value = RawCat;
                fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("marketplace catalogue") }
                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                    let mut plugins = Vec::new();
                    while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                        if key == "plugins" {
                            let entries: Vec<RawCatEntry> = map.next_value().unwrap_or_default();
                            plugins.reserve(entries.len().min(CATALOGUE));
                            for raw in entries.into_iter().take(CATALOGUE) {
                                let pages = [
                                    non_empty(raw.homepage.as_deref()).or_else(|| non_empty(raw.repository.as_string.as_deref())),
                                    non_empty(raw.repository.url.as_deref()),
                                    non_empty(raw.interface.website_url.as_deref()),
                                ];
                                let description = non_empty(raw.description.as_deref())
                                    .or_else(|| non_empty(raw.interface.short_description.as_deref()))
                                    .or_else(|| non_empty(raw.interface.long_description.as_deref()))
                                    .map(about);
                                let author = raw
                                    .author
                                    .0
                                    .as_deref()
                                    .or_else(|| non_empty(raw.interface.developer_name.as_deref()))
                                    .map(|name| clip(name, 80));
                                let link = raw.source.repository_link().or_else(|| pages.into_iter().flatten().find_map(link));
                                let is_local_source = raw.source.is_local();
                                plugins.push(CatalogueEntry { name: raw.name, description, author, link, is_local_source });
                            }
                        } else {
                            let _: IgnoredAny = map.next_value()?;
                        }
                    }
                    Ok(RawCat(plugins))
                }
            }
            deserializer.deserialize_any(V)
        }
    }
    serde_json::from_reader::<_, RawCat>(reader).ok().map(|cat| cat.0)
}

#[derive(Default)]
struct RawPluginEntry {
    plugin_id: Option<String>,
    id: Option<String>,
    name: Option<String>,
    status: Option<String>,
    installed: Option<bool>,
    install_policy: Option<String>,
    enabled: Option<bool>,
    marketplace_name: Option<String>,
    marketplace: Option<String>,
    version: Option<String>,
    local_version: Option<String>,
    description: Option<String>,
    install_path: Option<String>,
    installation_path: Option<String>,
    author: RawAuthor,
    interface: RawInterface,
    source: RawSource,
}

impl<'de> Deserialize<'de> for RawPluginEntry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = RawPluginEntry;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("plugin entry object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut out = RawPluginEntry::default();
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    match key.as_ref() {
                        "pluginId" => out.plugin_id = map.next_value::<LenientStr>()?.0,
                        "id" => out.id = map.next_value::<LenientStr>()?.0,
                        "name" => out.name = map.next_value::<LenientStr>()?.0,
                        "status" => out.status = map.next_value::<LenientStr>()?.0,
                        "installed" => out.installed = lenient_bool_val(&mut map)?,
                        "installPolicy" => out.install_policy = map.next_value::<LenientStr>()?.0,
                        "enabled" => out.enabled = lenient_bool_val(&mut map)?,
                        "marketplaceName" => out.marketplace_name = map.next_value::<LenientStr>()?.0,
                        "marketplace" => out.marketplace = map.next_value::<LenientStr>()?.0,
                        "version" => out.version = map.next_value::<LenientStr>()?.0,
                        "localVersion" => out.local_version = map.next_value::<LenientStr>()?.0,
                        "description" => out.description = map.next_value::<LenientStr>()?.0,
                        "installPath" => out.install_path = map.next_value::<LenientStr>()?.0,
                        "installationPath" => out.installation_path = map.next_value::<LenientStr>()?.0,
                        "author" => out.author = map.next_value()?,
                        "interface" => out.interface = map.next_value()?,
                        "source" => out.source = map.next_value()?,
                        _ => { let _: IgnoredAny = map.next_value()?; }
                    }
                }
                Ok(out)
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> { Ok(RawPluginEntry::default()) }
            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> { Ok(RawPluginEntry::default()) }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> { Ok(RawPluginEntry::default()) }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> { Ok(RawPluginEntry::default()) }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> { Ok(RawPluginEntry::default()) }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> { Ok(RawPluginEntry::default()) }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> { Ok(RawPluginEntry::default()) }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(RawPluginEntry::default())
            }
        }
        deserializer.deserialize_any(V)
    }
}

struct LenientBool(Option<bool>);

impl<'de> Deserialize<'de> for LenientBool {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(LenientBool(lenient_bool(deserializer)?))
    }
}

fn lenient_bool_val<'de, A: MapAccess<'de>>(map: &mut A) -> Result<Option<bool>, A::Error> {
    Ok(map.next_value::<LenientBool>()?.0)
}

struct LenientEntryVec(Vec<RawPluginEntry>);

impl<'de> Deserialize<'de> for LenientEntryVec {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = LenientEntryVec;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("plugin list array") }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut entries = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(CATALOGUE));
                while let Some(entry) = seq.next_element::<RawPluginEntry>()? {
                    if entries.len() < CATALOGUE {
                        entries.push(entry);
                    }
                }
                Ok(LenientEntryVec(entries))
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> { Ok(LenientEntryVec(Vec::new())) }
            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> { Ok(LenientEntryVec(Vec::new())) }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> { Ok(LenientEntryVec(Vec::new())) }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> { Ok(LenientEntryVec(Vec::new())) }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> { Ok(LenientEntryVec(Vec::new())) }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> { Ok(LenientEntryVec(Vec::new())) }
            fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> { Ok(LenientEntryVec(Vec::new())) }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(LenientEntryVec(Vec::new()))
            }
        }
        deserializer.deserialize_any(V)
    }
}

struct RawPluginList {
    installed: Vec<RawPluginEntry>,
    available: Vec<RawPluginEntry>,
}

impl<'de> Deserialize<'de> for RawPluginList {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = RawPluginList;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("plugin list array or object")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut installed = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(CATALOGUE));
                while let Some(entry) = seq.next_element::<RawPluginEntry>()? {
                    if installed.len() < CATALOGUE {
                        installed.push(entry);
                    }
                }
                Ok(RawPluginList { installed, available: Vec::new() })
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut installed = Vec::new();
                let mut available = Vec::new();
                while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                    match key.as_ref() {
                        "installed" => installed = map.next_value::<LenientEntryVec>()?.0,
                        "available" => available = map.next_value::<LenientEntryVec>()?.0,
                        _ => { let _: IgnoredAny = map.next_value()?; }
                    }
                }
                Ok(RawPluginList { installed, available })
            }
        }
        deserializer.deserialize_any(V)
    }
}

/// A plugin as a CLI's list has it.
struct Found {
    plugin: Plugin,
    /// The folder the list says it is in: where it was installed, or where its marketplace has it.
    folder: Option<String>,
    /// Its code is in its marketplace's own folder, so it comes from where the marketplace does.
    inside: bool,
}

/// Derives a marketplace's root directory from a `marketplace.json` path reported by `codex app-server`.
fn marketplace_root_from_path(raw: &str) -> Option<PathBuf> {
    let path = Path::new(raw.trim());
    if !path.is_absolute() {
        return None;
    }
    if path.file_name().and_then(|name| name.to_str()) == Some("marketplace.json") {
        // Handles `<root>/.agents/plugins/marketplace.json` and `<root>/.claude-plugin/marketplace.json`.
        let parent = path.parent()?;
        if parent.file_name().and_then(|name| name.to_str()) == Some("plugins")
            && parent.parent().and_then(|p| p.file_name()).and_then(|name| name.to_str()) == Some(".agents")
        {
            return parent.parent()?.parent().map(Path::to_path_buf);
        }
        if parent.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with('.')) {
            return parent.parent().map(Path::to_path_buf);
        }
        return Some(parent.to_path_buf());
    }
    Some(path.to_path_buf())
}

/// Stream-parses a `codex app-server` `plugin/list` JSON-RPC reply line without allocating a `serde_json::Value` tree.
fn codex_app_server_plugins_in_text(line: &str) -> Option<(Vec<Found>, Vec<Market>)> {
    #[derive(Default)]
    struct RawAppMarket {
        name: Option<String>,
        path: Option<String>,
        plugins: Vec<RawPluginEntry>,
    }
    impl<'de> Deserialize<'de> for RawAppMarket {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct V;
            impl<'de> Visitor<'de> for V {
                type Value = RawAppMarket;
                fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("app-server marketplace") }
                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                    let mut out = RawAppMarket::default();
                    while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                        match key.as_ref() {
                            "name" => out.name = map.next_value::<LenientStr>()?.0,
                            "path" => out.path = map.next_value::<LenientStr>()?.0,
                            "plugins" => out.plugins = map.next_value::<LenientEntryVec>()?.0,
                            _ => { let _: IgnoredAny = map.next_value()?; }
                        }
                    }
                    Ok(out)
                }
            }
            deserializer.deserialize_any(V)
        }
    }
    #[derive(Default)]
    struct RawAppResult {
        has_marketplaces: bool,
        marketplaces: Vec<RawAppMarket>,
    }
    impl<'de> Deserialize<'de> for RawAppResult {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct V;
            impl<'de> Visitor<'de> for V {
                type Value = RawAppResult;
                fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("app-server plugin/list result") }
                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                    let mut out = RawAppResult::default();
                    while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                        if key == "marketplaces" {
                            out.has_marketplaces = true;
                            out.marketplaces = map.next_value().unwrap_or_default();
                        } else {
                            let _: IgnoredAny = map.next_value()?;
                        }
                    }
                    Ok(out)
                }
            }
            deserializer.deserialize_any(V)
        }
    }
    #[derive(Default)]
    struct RawAppReply {
        result: Option<RawAppResult>,
    }
    impl<'de> Deserialize<'de> for RawAppReply {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct V;
            impl<'de> Visitor<'de> for V {
                type Value = RawAppReply;
                fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("app-server json-rpc reply") }
                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                    let mut out = RawAppReply::default();
                    while let Some(key) = map.next_key::<Cow<'de, str>>()? {
                        if key == "result" {
                            out.result = map.next_value().ok();
                        } else {
                            let _: IgnoredAny = map.next_value()?;
                        }
                    }
                    Ok(out)
                }
            }
            deserializer.deserialize_any(V)
        }
    }
    let reply = serde_json::from_str::<RawAppReply>(line.trim()).ok()?;
    let result = reply.result.filter(|res| res.has_marketplaces)?;
    let mut installed = Vec::new();
    let mut available = Vec::new();
    let mut markets = Vec::new();
    for market in result.marketplaces {
        let market_name = non_empty(market.name.as_deref()).map(str::to_owned);
        if let Some(ref name) = market_name {
            markets.push(Market {
                name: name.clone(),
                root: market.path.as_deref().and_then(marketplace_root_from_path),
                link: None,
            });
        }
        for mut entry in market.plugins {
            if entry.marketplace_name.is_none() && entry.marketplace.is_none() {
                entry.marketplace_name.clone_from(&market_name);
            }
            if entry.installed == Some(true) {
                installed.push(entry);
            } else if available.len() < CATALOGUE {
                available.push(entry);
            }
        }
    }
    Some((plugins_from_raw(RawPluginList { installed, available }), markets))
}

/// Parses a CLI's plugin list directly into `Found` entries without materializing an intermediate `serde_json::Value` tree.
fn plugins_in_text(text: &str) -> Option<Vec<Found>> {
    if let Some(slice) = json_slice(text) {
        if let Ok(raw) = serde_json::from_str::<RawPluginList>(slice) {
            return Some(plugins_from_raw(raw));
        }
    }
    // "No plugins installed." is a list too.
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.get(..3).is_some_and(|head| head.eq_ignore_ascii_case("no ")) {
        return Some(Vec::new());
    }
    None
}

fn plugins_from_raw(raw: RawPluginList) -> Vec<Found> {
    let total = raw.installed.len().saturating_add(raw.available.len()).min(CATALOGUE);
    let mut plugins: Vec<Found> = Vec::with_capacity(total);
    let mut at: HashMap<String, usize> = HashMap::with_capacity(total);
    for (entry, there) in raw.installed.into_iter().map(|e| (e, true)).chain(raw.available.into_iter().map(|e| (e, false))) {
        let Some(id) = non_empty(entry.plugin_id.as_deref())
            .or_else(|| non_empty(entry.id.as_deref()))
            .or_else(|| non_empty(entry.name.as_deref()))
        else {
            continue;
        };
        // What is not a plugin's name is never put on a command line, so it is not offered. Claude Code also lists
        // what one run was started with and its skill folders, which are not installed or removed.
        if !plugin_id(id) || id.ends_with("@inline") || id.ends_with("@skills-dir") {
            continue;
        }
        let status_str = non_empty(entry.status.as_deref()).map(str::to_ascii_lowercase);
        // Grok Build prints a flat array whose items carry `"status": "available" | "installed" | "enabled" | "disabled"`.
        let installed = entry.installed.unwrap_or_else(|| match status_str.as_deref() {
            Some("available" | "not_installed" | "notinstalled" | "uninstalled") => false,
            Some("installed" | "enabled" | "disabled") => true,
            _ => there,
        });
        // Codex also lists what a marketplace names and does not let anyone install.
        if !installed
            && non_empty(entry.install_policy.as_deref()).is_some_and(|policy| policy.to_lowercase().replace(['_', '-', ' '], "") == "notavailable")
        {
            continue;
        }
        let (short, market) = id.split_once('@').map_or((id, None), |(short, market)| (short, Some(market)));
        let within = entry.source.within();
        let enabled = installed && entry.enabled.unwrap_or_else(|| status_str.as_deref() != Some("disabled"));
        let author = entry
            .author
            .0
            .as_deref()
            .or_else(|| non_empty(entry.interface.developer_name.as_deref()))
            .map(|name| clip(name, 80));
        let plugin = Plugin {
            id: id.to_owned(),
            name: non_empty(entry.name.as_deref()).unwrap_or(short).to_owned(),
            from: non_empty(entry.marketplace_name.as_deref())
                .or_else(|| non_empty(entry.marketplace.as_deref()))
                .or(market)
                .map(str::to_owned),
            version: non_empty(entry.version.as_deref())
                .or_else(|| non_empty(entry.local_version.as_deref()))
                .filter(|version| *version != "unknown")
                .map(str::to_owned),
            description: non_empty(entry.description.as_deref())
                .or_else(|| non_empty(entry.interface.short_description.as_deref()))
                .or_else(|| non_empty(entry.interface.long_description.as_deref()))
                .map(about),
            author,
            link: entry.source.repository_link().or_else(|| non_empty(entry.interface.website_url.as_deref()).and_then(link)),
            installed,
            enabled,
            // What came with the CLI or was synced from an account is not the person's to uninstall.
            removable: installed && !matches!(market, Some("builtin" | "synced")),
        };
        let folder = non_empty(entry.install_path.as_deref())
            .or_else(|| non_empty(entry.installation_path.as_deref()))
            .or(within)
            .map(str::to_owned);
        // Listed as installed and again as offered: one plugin, and the offer says what it is for.
        if let Some(known) = at.get(&plugin.id).map(|index| &mut plugins[*index]) {
            known.plugin.description = known.plugin.description.take().or(plugin.description);
            known.plugin.author = known.plugin.author.take().or(plugin.author);
            known.plugin.link = known.plugin.link.take().or(plugin.link);
            known.plugin.installed |= plugin.installed;
            known.plugin.enabled |= plugin.enabled;
            known.plugin.removable |= plugin.removable;
            known.folder = known.folder.take().or(folder);
            known.inside |= within.is_some();
        } else if plugins.len() < CATALOGUE {
            at.insert(plugin.id.clone(), plugins.len());
            plugins.push(Found { plugin, folder, inside: within.is_some() });
        }
    }
    plugins.sort_by_key(|found| !found.plugin.installed);
    plugins
}

#[cfg(test)]
fn plugins_in(listed: &Value) -> Vec<Found> {
    plugins_in_text(&listed.to_string()).unwrap_or_default()
}

async fn connectors(id: ProviderId, paths: &Paths, program: &Path) -> (Vec<Connector>, Option<String>) {
    // Antigravity's list is for a person to read and its form is not written down; its file is.
    if id == ProviderId::Antigravity {
        return tokio::task::spawn_blocking(|| match std::fs::read_to_string(home().join(".gemini/config/mcp_config.json")) {
            Err(_) => (Vec::new(), None),
            Ok(text) if text.trim().is_empty() => (Vec::new(), None),
            Ok(text) => match serde_json::from_str::<Value>(&text) {
                Ok(listed) => (connectors_in(&listed), None),
                Err(_) => (Vec::new(), Some("its mcp_config.json could not be read.".to_owned())),
            },
        })
        .await
        .unwrap_or_else(|_| (Vec::new(), None));
    }
    let json = id != ProviderId::Claude;
    let arguments: &[&str] = if json { &["mcp", "list", "--json"] } else { &["mcp", "list"] };
    match say(paths, program, arguments, Some(CONNECTORS_TIMEOUT)).await {
        Ok(said) if said.ok && !json => (connectors_said(&said.out), None),
        Ok(said) if said.ok => match json_in(&said.out) {
            Some(listed) => (connectors_in(&listed), None),
            None if said.out.trim().is_empty() || said.out.trim_start().to_lowercase().starts_with("no ") => (Vec::new(), None),
            None => (Vec::new(), Some("it listed them in a form Umbratic does not read.".to_owned())),
        },
        Ok(said) => (Vec::new(), Some(said.reason())),
        Err(error) => (Vec::new(), Some(error)),
    }
}

/// The address or the command a connector is reached by, without what may be a key: an address ends before its `?`.
fn target(text: &str) -> String {
    let text = text.trim();
    let text = if is_address(text) { text.split('?').next().unwrap_or(text) } else { text };
    clip(text, WORDS)
}

fn is_address(text: &str) -> bool {
    text.starts_with("http://") || text.starts_with("https://")
}

fn connector(name: &str, reached: &str, status: Option<String>, enabled: bool) -> Connector {
    Connector { name: name.to_owned(), target: target(reached), status, enabled, removable: connector_name(name) }
}

/// Claude Code's `mcp list`, a line for each server: `sentry: https://mcp.sentry.dev/mcp (HTTP) - ! Needs authentication`.
fn connectors_said(text: &str) -> Vec<Connector> {
    let mut connectors: Vec<Connector> = Vec::new();
    for line in text.lines() {
        let Some((name, rest)) = line.trim().split_once(": ") else { continue };
        let Some((reached, status)) = rest.rsplit_once(" - ") else { continue };
        let status = status.trim_start_matches(|letter: char| !letter.is_alphanumeric()).trim();
        let reached = reached.trim();
        // "(HTTP)" after an address says how it is reached, which the address already does.
        let reached = ["(HTTP)", "(SSE)", "(stdio)"].iter().find_map(|kind| reached.strip_suffix(kind)).unwrap_or(reached);
        if name.is_empty() || status.is_empty() || connectors.iter().any(|known| known.name == name) || connectors.len() >= MOST {
            continue;
        }
        connectors.push(connector(name, reached, Some(clip(status, WORDS)), !status.to_lowercase().starts_with("disabled")));
    }
    connectors
}

/// The servers in a CLI's JSON: an array of entries with a `name`, or names over their settings, as the CLIs' own
/// files hold them under `mcpServers` or `mcp_servers`. Only the address or the command is taken from an entry.
fn connectors_in(listed: &Value) -> Vec<Connector> {
    if let Some(inner) = ["mcpServers", "mcp_servers", "servers"].iter().find_map(|key| listed.get(*key)) {
        return connectors_in(inner);
    }
    let entries: Vec<(&str, &Value)> = match listed {
        Value::Array(entries) => entries.iter().filter_map(|entry| Some((entry["name"].as_str()?, entry))).collect(),
        Value::Object(entries) => entries.iter().filter(|(_, entry)| entry.is_object()).map(|(name, entry)| (name.as_str(), entry)).collect(),
        _ => Vec::new(),
    };
    let mut connectors: Vec<Connector> = Vec::new();
    for (name, entry) in entries.into_iter().take(MOST) {
        let name = name.trim();
        if name.is_empty() || connectors.iter().any(|known| known.name == name) {
            continue;
        }
        // Codex puts how a server is reached under `transport`.
        let how = entry.get("transport").filter(|how| how.is_object()).unwrap_or(entry);
        let reached = text_at(how, &["url", "serverUrl", "server_url"]).map(str::to_owned).or_else(|| {
            let mut line = vec![text_at(how, &["command"])?];
            line.extend(how["args"].as_array().into_iter().flatten().filter_map(Value::as_str));
            Some(line.join(" "))
        });
        let enabled = entry["enabled"].as_bool().unwrap_or(true) && entry["disabled"].as_bool() != Some(true);
        let status = match text_at(entry, &["status"]) {
            Some(status) => Some(clip(status, WORDS)),
            None if text_at(entry, &["auth_status", "authStatus"]).is_some_and(|auth| auth == "not_logged_in" || auth == "notLoggedIn") => {
                Some("Needs authentication".to_owned())
            }
            None => None,
        };
        connectors.push(connector(name, &reached.unwrap_or_default(), status, enabled));
    }
    connectors
}

/// Normalizes repository or homepage links (`https://`, `git+https://`, `git://`, `ssh://`, `git@host:owner/repo`,
/// `github.com/owner/repo`, and optionally `owner/repo`) via `link()`.
fn normalized_link(text: &str, allow_owner_repo: bool) -> Option<String> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if let Some(found) = link(text) {
        return Some(found);
    }
    if let Some(rest) = text.strip_prefix("git+") {
        if let Some(found) = link(rest) {
            return Some(found);
        }
    }
    if let Some(rest) = text.strip_prefix("git://") {
        if let Some(found) = link(&format!("https://{rest}")) {
            return Some(found);
        }
    }
    if let Some(rest) = text.strip_prefix("ssh://") {
        let rest = rest.rsplit('@').next().unwrap_or(rest);
        if let Some(found) = link(&format!("https://{rest}")) {
            return Some(found);
        }
    }
    if !text.contains("://") {
        if let Some((user, host_and_path)) = text.split_once('@') {
            if !user.is_empty() && !user.contains(['/', '\\', ' ']) {
                if let Some((host, path)) = host_and_path.split_once(':') {
                    if !host.is_empty() && !path.is_empty() {
                        return link(&format!("https://{host}/{path}"));
                    }
                }
            }
        }
    }
    if text.starts_with("github.com/") {
        return link(&format!("https://{text}"));
    }
    if allow_owner_repo {
        if let Some((owner, name)) = text.split_once('/') {
            if word(owner) && word(name) {
                return Some(format!("https://github.com/{owner}/{name}"));
            }
        }
    }
    None
}

fn is_origin_section(header: &str) -> bool {
    let Some(inner) = header.trim().strip_prefix('[').and_then(|s| s.strip_suffix(']')) else { return false };
    let Some((section, subsection)) = inner.trim().split_once(char::is_whitespace) else { return false };
    section.eq_ignore_ascii_case("remote") && subsection.trim() == "\"origin\""
}

fn origin_url_in(text: &str) -> Option<String> {
    let mut in_origin = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_origin = is_origin_section(line);
            continue;
        }
        if in_origin {
            if let Some((key, value)) = line.split_once('=') {
                if key.trim().eq_ignore_ascii_case("url") {
                    let url = value.trim().trim_matches('"');
                    if !url.is_empty() {
                        return Some(url.to_owned());
                    }
                }
            }
        }
    }
    None
}

/// Checks `start` and up to 2 parent directories for a `.git/config` `[remote "origin"]` URL.
fn git_remote_link(start: &Path) -> Option<String> {
    let mut dir = Some(start);
    for _ in 0..3 {
        let current = dir?;
        let config = current.join(".git/config");
        if let Ok(meta) = std::fs::metadata(&config) {
            if meta.is_file() && meta.len() <= (1 << 20) {
                if let Ok(text) = std::fs::read_to_string(&config) {
                    if let Some(url) = origin_url_in(&text) {
                        if let Some(found) = normalized_link(&url, false) {
                            return Some(found);
                        }
                    }
                }
            }
        }
        dir = current.parent();
    }
    None
}

fn git_remote_link_cached(start: &Path, cache: &mut HashMap<PathBuf, Option<String>>) -> Option<String> {
    if let Some(found) = cache.get(start) {
        return found.clone();
    }
    let found = git_remote_link(start);
    cache.insert(start.to_path_buf(), found.clone());
    found
}

/// Splits optional `---` YAML frontmatter from the remaining markdown body.
fn split_frontmatter(text: &str) -> (Option<&str>, &str) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut offset = 0usize;
    let mut lines = text.split_inclusive('\n');
    let Some(first) = lines.next() else {
        return (None, text);
    };
    if first.trim() != "---" {
        return (None, text);
    }
    offset += first.len();
    let head_start = offset;
    for line in lines {
        if line.trim() == "---" {
            let head = &text[head_start..offset];
            let body = &text[offset + line.len()..];
            return (Some(head), body);
        }
        offset += line.len();
    }
    (None, text)
}

fn clip_body(text: &str, limit: usize) -> Option<String> {
    let normalized = text.replace("\r\n", "\n");
    let trimmed = normalized.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.chars().count() <= limit {
        Some(trimmed.to_owned())
    } else {
        Some(format!("{}…", trimmed.chars().take(limit).collect::<String>().trim_end()))
    }
}

/// Discovers skills and commands from user folders and installed, enabled plugin folders, deduplicated by `(kind, name)`.
#[cfg(test)]
fn discover_skills(skill_folders: &[PathBuf], command_folders: &[PathBuf], plugin_folders: &[PluginFolder]) -> Vec<Skill> {
    discover_skills_inner(skill_folders, command_folders, plugin_folders, true)
}

fn discover_skills_inner(skill_folders: &[PathBuf], command_folders: &[PathBuf], plugin_folders: &[PluginFolder], include_content: bool) -> Vec<Skill> {
    let mut skills = Vec::new();
    let mut seen: HashSet<(Option<String>, String)> = HashSet::new();
    let mut git_cache: HashMap<PathBuf, Option<String>> = HashMap::new();

    for folder in skill_folders {
        gather_skills(folder, 1, None, include_content, &mut git_cache, &mut skills, &mut seen);
    }
    for folder in command_folders {
        gather_commands(folder, 1, "", None, include_content, &mut git_cache, &mut skills, &mut seen);
    }
    for plugin in plugin_folders {
        gather_skills(&plugin.folder.join("skills"), 1, Some(plugin), include_content, &mut git_cache, &mut skills, &mut seen);
        gather_commands(&plugin.folder.join("commands"), 1, "", Some(plugin), include_content, &mut git_cache, &mut skills, &mut seen);
    }

    skills.sort_by(|a, b| (a.name.to_lowercase(), a.kind.as_deref()).cmp(&(b.name.to_lowercase(), b.kind.as_deref())));
    skills
}

fn gather_skills(
    folder: &Path,
    deeper: usize,
    plugin: Option<&PluginFolder>,
    include_content: bool,
    git_cache: &mut HashMap<PathBuf, Option<String>>,
    skills: &mut Vec<Skill>,
    seen: &mut HashSet<(Option<String>, String)>,
) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if skills.len() >= MOST {
            break;
        }
        let dir_name = entry.file_name().to_string_lossy().into_owned();
        if dir_name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let skill_file = path.join("SKILL.md");
        if let Ok(meta) = std::fs::metadata(&skill_file) {
            if meta.is_file() && meta.len() <= (1 << 20) {
                if let Ok(text) = std::fs::read_to_string(&skill_file) {
                    let mut skill = skill_in_inner(&text, &dir_name, Some(&skill_file), include_content, Some(git_cache));
                    if let Some(plugin) = plugin {
                        skill.from = Some(plugin.name.clone());
                        skill.author = skill.author.or_else(|| plugin.author.clone());
                        skill.link = skill.link.or_else(|| plugin.link.clone());
                    }
                    let key = (skill.kind.clone(), skill.name.to_lowercase());
                    if seen.insert(key) {
                        skills.push(skill);
                    }
                    continue;
                }
            }
        }
        // A folder of skills in the folder: the ones a CLI brings, or the ones synced from an account.
        if deeper > 0 {
            gather_skills(&path, deeper - 1, plugin, include_content, git_cache, skills, seen);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn gather_commands(
    folder: &Path,
    deeper: usize,
    prefix: &str,
    plugin: Option<&PluginFolder>,
    include_content: bool,
    git_cache: &mut HashMap<PathBuf, Option<String>>,
    skills: &mut Vec<Skill>,
    seen: &mut HashSet<(Option<String>, String)>,
) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if skills.len() >= MOST {
            break;
        }
        let file_name = entry.file_name().to_string_lossy().into_owned();
        if file_name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            if deeper > 0 {
                let next_prefix = if prefix.is_empty() { file_name } else { format!("{prefix}:{file_name}") };
                gather_commands(&path, deeper - 1, &next_prefix, plugin, include_content, git_cache, skills, seen);
            }
            continue;
        }
        if !path.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("md")) {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&path) else { continue };
        if !meta.is_file() || meta.len() > (1 << 20) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let stem = path.file_stem().and_then(|stem| stem.to_str()).unwrap_or(&file_name);
        let fallback = if prefix.is_empty() { stem.to_owned() } else { format!("{prefix}:{stem}") };
        let mut skill = skill_in_inner(&text, &fallback, Some(&path), include_content, Some(git_cache));
        skill.kind = Some("command".to_owned());
        if let Some(plugin) = plugin {
            skill.from = Some(plugin.name.clone());
            skill.author = skill.author.or_else(|| plugin.author.clone());
            skill.link = skill.link.or_else(|| plugin.link.clone());
        }
        let key = (skill.kind.clone(), skill.name.to_lowercase());
        if seen.insert(key) {
            skills.push(skill);
        }
    }
}

#[cfg(test)]
fn skills_in(folders: &[PathBuf]) -> Vec<Skill> {
    discover_skills(folders, &[], &[])
}

/// A skill from the head of its `SKILL.md` (frontmatter and markdown body) with git remote fallback.
#[cfg(test)]
fn skill_in(text: &str, folder: &str, path: Option<&Path>) -> Skill {
    skill_in_inner(text, folder, path, true, None)
}

fn skill_in_inner(
    text: &str,
    folder: &str,
    path: Option<&Path>,
    include_content: bool,
    git_cache: Option<&mut HashMap<PathBuf, Option<String>>>,
) -> Skill {
    let (head, body) = split_frontmatter(text);
    let mut name = None;
    let mut description = None;
    let mut author_fields: [Option<String>; 4] = Default::default();
    let mut link_fields: [Option<String>; 5] = Default::default();

    if let Some(head) = head {
        let lines: Vec<&str> = head.lines().collect();
        let mut at = 0;
        while at < lines.len() {
            let line = lines[at];
            at += 1;
            let Some((key, raw_value)) = line.split_once(':').filter(|_| !line.starts_with([' ', '\t'])) else { continue };
            let key = key.trim();
            let raw_trimmed = raw_value.trim();
            let mut nested = Vec::new();
            let mut value = raw_trimmed.to_owned();
            // A value written on the lines under its key.
            if matches!(raw_trimmed, "" | ">" | "|" | ">-" | "|-" | ">+" | "|+") {
                value.clear();
                while at < lines.len() && (lines[at].starts_with([' ', '\t']) || lines[at].trim().is_empty()) {
                    let sub = lines[at].trim();
                    if !sub.is_empty() {
                        nested.push(sub);
                        value.push_str(sub);
                        value.push(' ');
                    }
                    at += 1;
                }
            }
            fn strip_quotes(s: &str) -> &str {
                let s = s.trim();
                ['"', '\''].iter().find_map(|quote| s.strip_prefix(*quote)?.strip_suffix(*quote)).unwrap_or(s).trim()
            }
            let value = strip_quotes(&value);
            let subvalue = |subkeys: &[&str]| -> Option<String> {
                if !raw_trimmed.is_empty() {
                    return None;
                }
                nested.iter().find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    if subkeys.iter().any(|wanted| k.trim() == *wanted) {
                        let v = strip_quotes(v);
                        (!v.is_empty()).then(|| v.to_owned())
                    } else {
                        None
                    }
                })
            };
            match key {
                "name" if !value.is_empty() => name = Some(clip(value, 80)),
                "description" if !value.is_empty() => description = Some(about(value)),
                "author" => {
                    let v = subvalue(&["name"]).unwrap_or_else(|| value.to_owned());
                    if !v.is_empty() {
                        author_fields[0] = Some(clip(&v, 80));
                    }
                }
                "developer" => {
                    let v = subvalue(&["name"]).unwrap_or_else(|| value.to_owned());
                    if !v.is_empty() {
                        author_fields[1] = Some(clip(&v, 80));
                    }
                }
                "creator" => {
                    let v = subvalue(&["name"]).unwrap_or_else(|| value.to_owned());
                    if !v.is_empty() {
                        author_fields[2] = Some(clip(&v, 80));
                    }
                }
                "owner" => {
                    let v = subvalue(&["name"]).unwrap_or_else(|| value.to_owned());
                    if !v.is_empty() {
                        author_fields[3] = Some(clip(&v, 80));
                    }
                }
                "homepage" => link_fields[0] = normalized_link(value, false),
                "repository" => {
                    let v = subvalue(&["url", "repo"]).unwrap_or_else(|| value.to_owned());
                    link_fields[1] = normalized_link(&v, true);
                }
                "source" => {
                    let v = subvalue(&["url", "repo"]).unwrap_or_else(|| value.to_owned());
                    link_fields[2] = normalized_link(&v, true);
                }
                "url" => link_fields[3] = normalized_link(value, false),
                "github" => link_fields[4] = normalized_link(value, true),
                _ => {}
            }
        }
    }

    let author = author_fields.into_iter().flatten().next();
    let link = link_fields.into_iter().flatten().next().or_else(|| {
        let dir = path?.parent()?;
        match git_cache {
            Some(cache) => git_remote_link_cached(dir, cache),
            None => git_remote_link(dir),
        }
    });
    Skill {
        name: name.unwrap_or_else(|| clip(folder, 80)),
        description,
        author,
        link,
        path: path.map(|p| p.display().to_string()),
        content: if include_content { clip_body(body, SKILL_CONTENT) } else { None },
        from: None,
        kind: Some("skill".to_owned()),
    }
}

fn word(text: &str) -> bool {
    text.len() <= 100
        && text.chars().next().is_some_and(|letter| letter.is_ascii_alphanumeric())
        && text.chars().all(|letter| letter.is_ascii_alphanumeric() || matches!(letter, '.' | '_' | '-'))
}

/// A plugin as a CLI's command takes it: `formatter` or `formatter@acme`. A name is checked before it goes on a
/// command line, whoever it comes from: a marketplace is somebody's list.
fn plugin_id(text: &str) -> bool {
    let (name, market) = text.split_once('@').map_or((text, None), |(name, market)| (name, Some(market)));
    word(name) && market.is_none_or(word)
}

fn connector_name(text: &str) -> bool {
    word(text)
}

/// A command as it is typed, in its words: quotes keep a word with spaces in it together.
fn words(line: &str) -> Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut open = false;
    let mut quote = None;
    for letter in line.chars() {
        match quote {
            Some(end) if letter == end => quote = None,
            Some(_) => word.push(letter),
            None if letter == '"' || letter == '\'' => {
                quote = Some(letter);
                open = true;
            }
            None if letter.is_whitespace() => {
                if open {
                    words.push(std::mem::take(&mut word));
                    open = false;
                }
            }
            None => {
                word.push(letter);
                open = true;
            }
        }
    }
    if quote.is_some() {
        return Err("The command has a quote that is never closed.".to_owned());
    }
    if open {
        words.push(word);
    }
    Ok(words)
}

/// The CLI's own command for one change.
fn arguments(id: ProviderId, kind: ExtensionKind, action: ExtensionAction, name: &str, target: Option<&str>) -> Result<Vec<String>, String> {
    use ExtensionAction::{Disable, Enable, Install, Remove};
    let ways = ways(id);
    let cannot = || format!("{} has no command for that.", facts(id).name);
    let line = |words: &[&str]| words.iter().map(|word| (*word).to_owned()).collect::<Vec<String>>();
    let name = name.trim();
    if id == ProviderId::OpenCode {
        return Err(cannot());
    }
    match kind {
        ExtensionKind::Plugin => {
            if !plugin_id(name) {
                return Err("A plugin is named in letters, digits, dots and dashes, with its marketplace after an @.".to_owned());
            }
            let verb = match action {
                Install => ways.install,
                Remove => ways.remove,
                Enable if ways.switches_plugins => "enable",
                Disable if ways.switches_plugins => "disable",
                _ => return Err(cannot()),
            };
            let mut arguments = line(&["plugin", verb, name]);
            match (id, action) {
                // Claude Code then says how it went in one line of JSON.
                (ProviderId::Claude, _) => arguments.push("--json".to_owned()),
                // Grok Build asks whether the plugin is trusted, and nobody is there to answer: pressing Install was the answer.
                (ProviderId::Grok, Install) => arguments.push("--trust".to_owned()),
                _ => {}
            }
            Ok(arguments)
        }
        ExtensionKind::Connector => {
            if !connector_name(name) {
                return Err("Name the connector in letters, digits, dots and dashes.".to_owned());
            }
            match action {
                Remove => Ok(line(&["mcp", "remove", name])),
                Enable if ways.switches_connectors => Ok(line(&["mcp", "enable", name])),
                Disable if ways.switches_connectors => Ok(line(&["mcp", "disable", name])),
                Install => {
                    let target = target.map(str::trim).filter(|target| !target.is_empty()).ok_or("Give the connector its address or its command.")?;
                    if is_address(target) {
                        if target.chars().any(char::is_whitespace) {
                            return Err("An address has no spaces in it.".to_owned());
                        }
                        return Ok(match id {
                            ProviderId::Claude => line(&["mcp", "add", "--scope", "user", "--transport", "http", name, target]),
                            ProviderId::Codex => line(&["mcp", "add", name, "--url", target]),
                            ProviderId::Antigravity => line(&["mcp", "add", "-t", "http", name, target]),
                            ProviderId::Grok => line(&["mcp", "add", "--transport", "http", name, target]),
                            ProviderId::OpenCode => return Err(cannot()),
                        });
                    }
                    let command = words(target)?;
                    if command.first().is_none_or(|program| program.starts_with('-')) {
                        return Err("A command starts with the program to run.".to_owned());
                    }
                    let mut arguments = match id {
                        ProviderId::Claude => line(&["mcp", "add", "--scope", "user", name, "--"]),
                        ProviderId::Antigravity => line(&["mcp", "add", "-t", "stdio", name, "--"]),
                        ProviderId::Codex | ProviderId::Grok => line(&["mcp", "add", name, "--"]),
                        ProviderId::OpenCode => return Err(cannot()),
                    };
                    arguments.extend(command);
                    Ok(arguments)
                }
                _ => Err(cannot()),
            }
        }
    }
}

/// How a change went. Claude Code ends what it prints with a line of JSON that says so, and counts a plugin that
/// is already as asked as a failure, which it is not.
fn outcome(said: &Said) -> Result<(), String> {
    let report = said.out.lines().rev().find_map(|line| serde_json::from_str::<Value>(line.trim()).ok()).filter(|report| report["outcome"].is_string());
    match report {
        Some(report) if report["outcome"] == "ok" || report["alreadyInGoalState"] == true => Ok(()),
        Some(report) => Err(text_at(&report, &["message"]).map(|message| clip(message, 600)).unwrap_or_else(|| said.reason())),
        None if said.ok => Ok(()),
        None => Err(said.reason()),
    }
}

/// Makes one change with the CLI's own command: a plugin installed, removed or switched, a connector added, removed
/// or switched. `name` is the plugin or the connector.
pub async fn change(id: ProviderId, paths: &Paths, kind: ExtensionKind, action: ExtensionAction, name: &str, target: Option<&str>) -> Result<(), String> {
    let facts = facts(id);
    let program = paths.find(facts.cli).ok_or_else(|| format!("{} is not installed.", facts.name))?;
    let arguments = arguments(id, kind, action, name, target)?;
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let said = say(paths, &program, &arguments, Some(CHANGE)).await.map_err(|why| format!("{} could not do that: {why}", facts.name))?;
    outcome(&said).map_err(|why| format!("{} could not do that: {why}", facts.name))
}

/// Command-line arguments that register Umbratic's managed Playwright MCP connector, started by `browser`, on CLIs
/// without per-turn MCP flags.
fn browser_add_arguments(id: ProviderId, (command, args): &super::McpCommand) -> Vec<String> {
    let mut out: Vec<String> = match id {
        ProviderId::Antigravity => vec!["mcp".into(), "add".into(), "-t".into(), "stdio".into(), super::BROWSER_MCP_NAME.into(), "--".into()],
        ProviderId::Grok => vec!["mcp".into(), "add".into(), super::BROWSER_MCP_NAME.into(), "--".into()],
        ProviderId::Claude | ProviderId::Codex | ProviderId::OpenCode => return Vec::new(),
    };
    out.push(command.clone());
    out.extend(args.iter().cloned());
    out
}

/// The command a registered browser connector shows in the CLI's list when it is the one `add` registers.
fn browser_target(add: &[String]) -> String {
    let at = add.iter().position(|arg| arg == "--").map_or(add.len(), |at| at + 1);
    target(&add[at..].join(" "))
}

/// Synchronizes Umbratic's managed Playwright MCP connector (`umbratic_browser`) for CLIs that lack per-turn MCP flags
/// (Antigravity and Grok Build). Claude Code and Codex receive Playwright per-turn on their command lines and are
/// untouched here. `browser` starts the server; None takes it off. Returns `Ok(true)` when the CLI's connector list
/// changed.
pub async fn sync_browser(id: ProviderId, paths: &Paths, browser: Option<&super::McpCommand>) -> Result<bool, String> {
    if !matches!(id, ProviderId::Antigravity | ProviderId::Grok) {
        return Ok(false);
    }
    let facts = facts(id);
    let Some(program) = paths.find(facts.cli) else { return Ok(false) };
    let (list, _) = connectors(id, paths, &program).await;
    let existing = list.iter().find(|connector| connector.name == super::BROWSER_MCP_NAME);
    if let Some(browser) = browser {
        let add = browser_add_arguments(id, browser);
        if let Some(connector) = existing {
            // One registered with another command, another browser or server version, is registered again.
            if connector.target != browser_target(&add) {
                let said = say(paths, &program, &["mcp", "remove", super::BROWSER_MCP_NAME], Some(CONNECTORS_TIMEOUT))
                    .await
                    .map_err(|why| format!("{} could not update browser access: {why}", facts.name))?;
                outcome(&said).map_err(|why| format!("{} could not update browser access: {why}", facts.name))?;
            } else if connector.enabled {
                return Ok(false);
            } else if say(paths, &program, &["mcp", "enable", super::BROWSER_MCP_NAME], Some(CONNECTORS_TIMEOUT))
                .await
                .is_ok_and(|said| outcome(&said).is_ok())
            {
                return Ok(true);
            }
        }
        let args: Vec<&str> = add.iter().map(String::as_str).collect();
        let said = say(paths, &program, &args, Some(CONNECTORS_TIMEOUT))
            .await
            .map_err(|why| format!("{} could not enable browser access: {why}", facts.name))?;
        outcome(&said).map_err(|why| format!("{} could not enable browser access: {why}", facts.name))?;
        Ok(true)
    } else {
        let Some(connector) = existing else { return Ok(false) };
        if !connector.enabled {
            return Ok(false);
        }
        if say(paths, &program, &["mcp", "disable", super::BROWSER_MCP_NAME], Some(CONNECTORS_TIMEOUT))
            .await
            .is_ok_and(|said| outcome(&said).is_ok())
        {
            return Ok(true);
        }
        let said = say(paths, &program, &["mcp", "remove", super::BROWSER_MCP_NAME], Some(CONNECTORS_TIMEOUT))
            .await
            .map_err(|why| format!("{} could not disable browser access: {why}", facts.name))?;
        outcome(&said).map_err(|why| format!("{} could not disable browser access: {why}", facts.name))?;
        Ok(true)
    }
}

/// Command-line arguments registering Umbratic's built-in `--mcp-bridge` connector for Antigravity and Grok Build.
fn umbratic_add_arguments(id: ProviderId, binary: &str) -> Vec<String> {
    match id {
        ProviderId::Antigravity => vec![
            "mcp".into(),
            "add".into(),
            "-t".into(),
            "stdio".into(),
            super::UMBRATIC_MCP_NAME.into(),
            "--".into(),
            binary.into(),
            "--mcp-bridge".into(),
        ],
        ProviderId::Grok => vec![
            "mcp".into(),
            "add".into(),
            super::UMBRATIC_MCP_NAME.into(),
            "--".into(),
            binary.into(),
            "--mcp-bridge".into(),
        ],
        ProviderId::Claude | ProviderId::Codex | ProviderId::OpenCode => Vec::new(),
    }
}

/// Ensures Umbratic's built-in Direct-mode subagent MCP connector (`umbratic`) is registered on CLIs that lack
/// per-turn MCP flags (Antigravity and Grok Build). Claude Code and Codex receive `--mcp-bridge` per turn.
pub async fn sync_umbratic_mcp(id: ProviderId, paths: &Paths) -> Result<bool, String> {
    if !matches!(id, ProviderId::Antigravity | ProviderId::Grok) {
        return Ok(false);
    }
    let binary = super::bridge_binary()?;
    let facts = facts(id);
    let Some(program) = paths.find(facts.cli) else { return Ok(false) };
    let (list, _) = connectors(id, paths, &program).await;
    if let Some(connector) = list.iter().find(|connector| connector.name == super::UMBRATIC_MCP_NAME) {
        let same_target = connector.target.is_empty()
            || (connector.target.contains(&binary) && connector.target.contains("--mcp-bridge"));
        if same_target {
            if connector.enabled {
                return Ok(false);
            }
            if say(paths, &program, &["mcp", "enable", super::UMBRATIC_MCP_NAME], Some(CONNECTORS_TIMEOUT))
                .await
                .is_ok_and(|said| outcome(&said).is_ok())
            {
                return Ok(true);
            }
        }
        let _ = say(paths, &program, &["mcp", "remove", super::UMBRATIC_MCP_NAME], Some(CONNECTORS_TIMEOUT)).await;
    }
    let add = umbratic_add_arguments(id, &binary);
    let args: Vec<&str> = add.iter().map(String::as_str).collect();
    let said = say(paths, &program, &args, Some(CONNECTORS_TIMEOUT))
        .await
        .map_err(|why| format!("{} could not enable Umbratic subagents: {why}", facts.name))?;
    outcome(&said).map_err(|why| format!("{} could not enable Umbratic subagents: {why}", facts.name))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use crate::model::Browser;

    /// The plugins in a list, as the list alone has them.
    fn read(listed: &Value) -> Vec<Plugin> {
        plugins_in(listed).into_iter().map(|found| found.plugin).collect()
    }

    #[test]
    fn the_installed_plugins_come_first_and_an_offer_says_what_one_is_for() {
        let listed = json!({
            "installed": [
                {"id": "formatter@acme", "version": "1.2.0", "scope": "user", "enabled": false, "installPath": "/x"},
                {"id": "scratch@inline", "version": "unknown", "scope": "session", "enabled": true},
            ],
            "available": [
                {"pluginId": "formatter@acme", "name": "formatter", "marketplaceName": "acme", "description": "Formats on save.", "version": "1.2.0"},
                {"pluginId": "reviewer@acme", "name": "reviewer", "marketplaceName": "acme", "description": "Reviews a change."},
                {"pluginId": "--yes", "name": "trick", "marketplaceName": "acme"},
            ],
        });
        let plugins = read(&listed);
        assert_eq!(plugins.iter().map(|plugin| plugin.id.as_str()).collect::<Vec<_>>(), ["formatter@acme", "reviewer@acme"]);
        assert!(plugins[0].installed && !plugins[0].enabled && plugins[0].removable && !plugins[1].removable);
        assert_eq!(plugins[0].from.as_deref(), Some("acme"));
        assert_eq!(plugins[0].description.as_deref(), Some("Formats on save."));
        assert!(!plugins[1].installed && !plugins[1].enabled);
        assert_eq!(plugins[1].version, None);
    }

    #[test]
    fn what_came_with_the_cli_or_an_account_is_not_the_persons_to_remove() {
        // As Claude Code 2.1 lists them.
        let listed = json!({"installed": [
            {"id": "cc-plugin-privacy@builtin", "version": "1.0.0", "scope": "user", "enabled": true, "installPath": "/x"},
            {"id": "sales@synced", "version": "0.4.1", "scope": "synced", "enabled": true, "installPath": "/y"},
            {"id": "superpowers@anthropic-plugin-directory", "version": "7.0.2", "scope": "user", "enabled": true, "installPath": "/z"},
        ], "available": []});
        assert_eq!(read(&listed).iter().map(|plugin| plugin.removable).collect::<Vec<_>>(), [false, false, true]);
    }

    #[test]
    fn a_search_looks_through_everything_the_marketplaces_offer() {
        let plugin = |name: &str, about: &str, installed: bool| Plugin {
            id: format!("{name}@directory"),
            name: name.to_owned(),
            from: Some("directory".to_owned()),
            version: None,
            description: Some(about.to_owned()),
            author: (name == "superpowers").then(|| "Jesse Vincent".to_owned()),
            link: Some(format!("https://github.com/someone/{name}")),
            installed,
            enabled: installed,
            removable: installed,
        };
        let mut plugins = vec![
            plugin("superpowers", "Core skills: TDD, debugging, design review", false),
            plugin("frontend-design", "Design skill for interfaces", false),
            plugin("design", "Design critique and handoff", false),
            plugin("redesign-notes", "Keeps notes", true),
        ];
        plugins.extend((0..100).map(|number| plugin(&format!("filler-{number}"), "Nothing to see", false)));
        let names = |query: &str| search(&plugins, query, FIRST).iter().map(|plugin| plugin.name.clone()).collect::<Vec<_>>();
        // The installed one, then the name that starts with it, the names with it, and those that only speak of it.
        assert_eq!(names(" Design "), ["redesign-notes", "design", "frontend-design", "superpowers"]);
        // Every word has to be there; among equals the CLI's own order stands.
        assert_eq!(names("design skill"), ["superpowers", "frontend-design"]);
        assert_eq!(names("directory filler-9").len(), 11);
        assert_eq!(names("filler").len(), FIRST);
        assert!(names("nowhere").is_empty());
        // Who made it and where it comes from are looked through as well.
        assert_eq!((names("jesse"), names("someone/design")), (vec!["superpowers".to_owned()], vec!["design".to_owned()]));
        // Nothing typed is all of them, the installed one first, as far as was asked for.
        assert_eq!(names("")[..2], ["redesign-notes", "superpowers"]);
        assert_eq!((names("").len(), search(&plugins, "", 90).len(), search(&plugins, "", 5000).len()), (FIRST, 90, 104));
    }

    #[test]
    fn a_link_is_an_address_a_browser_opens_and_nothing_else() {
        assert_eq!(link("https://github.com/obra/superpowers.git").as_deref(), Some("https://github.com/obra/superpowers"));
        // A key in an address is never shown, before the host or after a `?`.
        assert_eq!(link(" https://someone:secret@git.example.com/team/plugin/?token=secret#top ").as_deref(), Some("https://git.example.com/team/plugin"));
        assert_eq!(link("https://example.com").as_deref(), Some("https://example.com"));
        for not in [
            "http://example.com/x",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "git@github.com:obra/superpowers.git",
            "https://exa mple.com",
            "https://localhost/x",
            "https://example.com/a b",
            "https://example.com/<script>",
        ] {
            assert_eq!(link(not), None, "{not}");
        }
        assert_eq!(repository(&json!({"source": "github", "repo": "acme/formatter"})).as_deref(), Some("https://github.com/acme/formatter"));
        assert_eq!(repository(&json!({"source": "github", "repo": "--upload-pack=x/y"})), None);
        assert_eq!(repository(&json!("./plugins/formatter")), None);
    }

    #[test]
    fn the_list_says_where_a_plugin_comes_from_and_all_of_what_it_is_for() {
        // As Claude Code 2.1 lists what its marketplaces offer.
        let long = format!("Core skills library.\n\n{}", "Debugging, review and planning. ".repeat(20).trim_end());
        let listed = json!({"installed": [], "available": [
            {"pluginId": "superpowers@directory", "name": "superpowers", "marketplaceName": "directory", "version": "7.0.2", "description": long,
                "source": {"source": "url", "url": "https://github.com/obra/superpowers.git", "sha": "22f0b46"}},
            {"pluginId": "frontend-design@directory", "name": "frontend-design", "marketplaceName": "directory",
                "source": {"source": "git-subdir", "url": "https://github.com/anthropics/claude-plugins-official", "path": "plugins/frontend-design", "sha": "6690391"}},
            {"pluginId": "formatter@acme", "name": "formatter", "marketplaceName": "acme", "source": "./plugins/formatter"},
        ]});
        let found = plugins_in(&listed);
        assert_eq!(found[0].plugin.link.as_deref(), Some("https://github.com/obra/superpowers"));
        assert_eq!(found[1].plugin.link.as_deref(), Some("https://github.com/anthropics/claude-plugins-official"));
        // What it is for is kept whole, its second paragraph too.
        assert_eq!(found[0].plugin.description.as_deref(), Some(long.as_str()));
        // One kept in its marketplace's own folder is read there, and comes from where the marketplace does.
        assert_eq!((found[2].plugin.link.as_deref(), found[2].folder.as_deref(), found[2].inside), (None, Some("./plugins/formatter"), true));
        assert!(!found[0].inside && found[0].folder.is_none());
    }

    #[test]
    fn the_clis_own_files_say_who_made_a_plugin() {
        let folder = std::env::temp_dir().join(format!("umbratic-plugins-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let write = |path: &str, json: Value| {
            let path = folder.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, json.to_string()).unwrap();
        };
        let at = |path: &str| folder.join(path).to_string_lossy().into_owned();

        // Claude Code: the marketplace's list of its plugins, and an installed plugin's own manifest.
        write(
            "acme/.claude-plugin/marketplace.json",
            json!({"name": "acme", "owner": {"name": "Acme"}, "plugins": [
                {"name": "formatter", "source": "./plugins/formatter", "author": {"name": "Acme Tools", "email": "tools@acme.example"}},
                {"name": "reviewer", "source": {"source": "github", "repo": "someone/reviewer"}, "author": "Someone", "homepage": "https://reviewer.example"},
                {"name": "quiet", "source": "./plugins/quiet"},
            ]}),
        );
        write(
            "acme/plugins/quiet/.claude-plugin/plugin.json",
            json!({"name": "quiet", "author": {"name": "A Quiet One"}, "homepage": "https://quiet.example/"}),
        );
        write("installed/notes/.claude-plugin/plugin.json", json!({"name": "notes", "description": "Keeps notes.", "author": {"name": "Anthropic"}}));
        let markets = markets_in(
            &json!([{"name": "acme", "source": "github", "repo": "acme/plugins", "installLocation": at("acme")}, {"name": "hosted", "source": "claudeai"}]),
        );
        let listed = json!({
            "installed": [
                {"id": "notes@synced", "version": "1.0.0", "scope": "synced", "enabled": true, "installPath": at("installed/notes")},
                {"id": "reviewer@acme", "version": "2.0.0", "scope": "user", "enabled": true, "installPath": at("installed/gone")},
            ],
            "available": [
                {"pluginId": "formatter@acme", "name": "formatter", "marketplaceName": "acme", "description": "Formats on save.", "source": "./plugins/formatter"},
                {"pluginId": "quiet@acme", "name": "quiet", "marketplaceName": "acme", "description": "Says little.", "source": "./plugins/quiet"},
                {"pluginId": "stray@acme", "name": "stray", "marketplaceName": "acme", "source": "./../../outside"},
            ],
        });
        let plugins = told_of(ProviderId::Claude, plugins_in(&listed), &markets);
        let said = |name: &str| {
            let plugin = plugins.iter().find(|plugin| plugin.name == name).unwrap();
            (plugin.author.clone().unwrap_or_default(), plugin.link.clone().unwrap_or_default(), plugin.description.clone().unwrap_or_default())
        };
        assert_eq!(said("notes"), ("Anthropic".to_owned(), String::new(), "Keeps notes.".to_owned()));
        assert_eq!(said("reviewer"), ("Someone".to_owned(), "https://github.com/someone/reviewer".to_owned(), String::new()));
        assert_eq!(said("formatter"), ("Acme Tools".to_owned(), "https://github.com/acme/plugins".to_owned(), "Formats on save.".to_owned()));
        assert_eq!(said("quiet"), ("A Quiet One".to_owned(), "https://github.com/acme/plugins".to_owned(), "Says little.".to_owned()));
        assert_eq!(said("stray"), (String::new(), "https://github.com/acme/plugins".to_owned(), String::new()));

        // Codex: its list has no word of what a plugin is for, and the plugin's manifest in its marketplace has.
        write(
            "curated/plugins/linear/.codex-plugin/plugin.json",
            json!({"name": "linear", "version": "0.3.0", "description": "Linear in Codex.", "repository": "https://github.com/openai/plugins",
                "interface": {"displayName": "Linear", "shortDescription": "Issues and projects.", "developerName": "OpenAI", "category": "Productivity", "websiteURL": "https://linear.app"}}),
        );
        let markets = markets_in(&json!({"marketplaces": [{"name": "openai-curated", "root": at("curated")}]}));
        let listed = json!({"installed": [], "available": [
            {"pluginId": "linear@openai-curated", "name": "linear", "marketplaceName": "openai-curated", "version": "0.3.0", "installed": false, "enabled": false,
                "source": {"source": "local", "path": "./plugins/linear"}, "installPolicy": "AVAILABLE", "authPolicy": "ON_INSTALL"},
            {"pluginId": "gmail@openai-curated-remote", "name": "gmail", "marketplaceName": "openai-curated-remote", "installed": false, "enabled": false,
                "source": {"source": "remote", "id": "plugin_1"}, "installPolicy": "AVAILABLE", "authPolicy": "ON_INSTALL"},
        ]});
        let plugins = told_of(ProviderId::Codex, plugins_in(&listed), &markets);
        assert_eq!(
            (plugins[0].description.as_deref(), plugins[0].author.as_deref(), plugins[0].link.as_deref()),
            (Some("Linear in Codex."), Some("OpenAI"), Some("https://github.com/openai/plugins"))
        );
        assert_eq!((&plugins[1].description, &plugins[1].author, &plugins[1].link), (&None, &None, &None));
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_list_of_the_installed_plugins_alone_is_read_too() {
        // Codex says in each entry whether it is installed; Antigravity prints the installed ones as an array.
        let codex = json!({"installed": [], "available": [
            {"pluginId": "linear@openai", "name": "linear", "marketplaceName": "openai", "installed": true, "enabled": true, "version": "0.3.0"},
            {"pluginId": "figma@openai", "name": "figma", "marketplaceName": "openai", "installed": false, "enabled": false, "installPolicy": "AVAILABLE"},
            {"pluginId": "held@openai", "name": "held", "marketplaceName": "openai", "installed": false, "enabled": false, "installPolicy": "NOT_AVAILABLE"},
        ]});
        let plugins = read(&codex);
        assert!(plugins[0].installed && plugins[0].enabled && !plugins[1].installed);
        // What nobody may install is not offered.
        assert_eq!(plugins.len(), 2);
        let antigravity = json!([{"name": "firebase", "enabled": true, "version": "2.0.0", "source": "antigravity-plugins-official", "skills": ["deploy"]}]);
        let plugins = read(&antigravity);
        assert_eq!((plugins[0].id.as_str(), plugins[0].installed, plugins[0].from.as_deref()), ("firebase", true, None));
        assert_eq!(json_in("Loading…\n[{\"name\": \"firebase\"}]").map(|listed| plugins_in(&listed).len()), Some(1));
    }

    #[test]
    fn claude_codes_list_of_servers_is_read_line_by_line() {
        let said = "Checking MCP server health...\n\n\
            context7: npx -y @upstash/context7-mcp - ✓ Connected\n\
            sentry: https://mcp.sentry.dev/mcp?token=secret (HTTP) - ! Needs authentication\n\
            plugin:formatter:lint: node server.js - ✗ Failed to connect\n\
            old: https://old.example/mcp (SSE) - ⊘ Disabled for this project (re-enable via /mcp)\n";
        let connectors = connectors_said(said);
        assert_eq!(connectors.len(), 4);
        assert_eq!((connectors[0].name.as_str(), connectors[0].target.as_str()), ("context7", "npx -y @upstash/context7-mcp"));
        assert_eq!(connectors[0].status.as_deref(), Some("Connected"));
        assert_eq!(connectors[1].target, "https://mcp.sentry.dev/mcp");
        assert_eq!(connectors[1].status.as_deref(), Some("Needs authentication"));
        // A plugin's server goes with its plugin.
        assert!(connectors[0].removable && !connectors[2].removable);
        assert!(connectors[2].enabled && !connectors[3].enabled);
        assert!(connectors_said("No MCP servers configured. Use `claude mcp add` to add a server.\n").is_empty());
    }

    #[test]
    fn a_servers_settings_give_its_address_or_its_command_and_nothing_it_signs_in_with() {
        let codex = json!([
            {"name": "context7", "enabled": true, "transport": {"type": "stdio", "command": "npx", "args": ["-y", "@upstash/context7-mcp"], "env": {"KEY": "secret"}}},
            {"name": "linear", "enabled": false, "transport": {"type": "streamable_http", "url": "https://mcp.linear.app/mcp", "http_headers": {"Authorization": "secret"}}, "auth_status": "not_logged_in"},
        ]);
        let connectors = connectors_in(&codex);
        assert_eq!(connectors[0].target, "npx -y @upstash/context7-mcp");
        assert_eq!((connectors[1].target.as_str(), connectors[1].enabled), ("https://mcp.linear.app/mcp", false));
        assert_eq!(connectors[1].status.as_deref(), Some("Needs authentication"));
        assert!(!serde_json::to_string(&connectors).unwrap().contains("secret"));

        let antigravity = json!({"mcpServers": {
            "github": {"serverUrl": "https://api.github.example/mcp", "headers": {"Authorization": "secret"}},
            "files": {"command": "node", "args": ["files.js"], "env": {"TOKEN": "secret"}, "disabled": true},
        }});
        let connectors = connectors_in(&antigravity);
        assert_eq!(connectors.iter().map(|connector| (connector.name.as_str(), connector.enabled)).collect::<Vec<_>>(), [("files", false), ("github", true)]);
        assert!(!serde_json::to_string(&connectors).unwrap().contains("secret"));
    }

    #[test]
    fn a_skill_is_named_and_described_by_the_head_of_its_file() {
        let skill = skill_in("---\nname: release-notes\ndescription: \"Writes the notes for a release.\"\nallowed-tools: Read\n---\n# Notes\n", "folder", None);
        assert_eq!(
            (skill.name.as_str(), skill.description.as_deref(), skill.content.as_deref(), skill.kind.as_deref()),
            ("release-notes", Some("Writes the notes for a release."), Some("# Notes"), Some("skill"))
        );
        let folded = skill_in("---\ndescription: >\n  Use when the person asks\n  for a diagram.\nmetadata:\n  name: inner\n---\n", "diagrams", None);
        assert_eq!(
            (folded.name.as_str(), folded.description.as_deref(), folded.content.as_deref()),
            ("diagrams", Some("Use when the person asks for a diagram."), None)
        );
        assert_eq!(
            skill_in("# No head\n", "plain", None),
            Skill {
                name: "plain".to_owned(),
                description: None,
                author: None,
                link: None,
                path: None,
                content: Some("# No head".to_owned()),
                from: None,
                kind: Some("skill".to_owned()),
            }
        );

        let home = tempfile::tempdir().unwrap();
        for (folder, text) in
            [("skills/b-skill", "---\nname: zeta\n---\n"), ("skills/synced/a-skill", "---\nname: alpha\n---\n"), ("more/a", "---\nname: alpha\n---\n")]
        {
            std::fs::create_dir_all(home.path().join(folder)).unwrap();
            std::fs::write(home.path().join(folder).join("SKILL.md"), text).unwrap();
        }
        let skills = skills_in(&[home.path().join("skills"), home.path().join("more"), home.path().join("missing")]);
        assert_eq!(skills.iter().map(|skill| skill.name.as_str()).collect::<Vec<_>>(), ["alpha", "zeta"]);
    }

    #[test]
    fn skill_in_parses_frontmatter_content_and_git_remote_fallback() {
        let long_desc = "a".repeat(500);
        let long_body = format!("## Body\n\n{}", "é".repeat(SKILL_CONTENT + 50));
        let doc = format!(
            "---\nname: deep-review\ndescription: \"{long_desc}\"\nowner: Fallback Owner\ndeveloper: Jane Doe\ngithub: obra/superpowers\n---\n\n{long_body}\n"
        );
        let skill_path = Path::new("/tmp/skills/deep-review/SKILL.md");
        let parsed = skill_in(&doc, "fallback", Some(skill_path));
        assert_eq!(parsed.name, "deep-review");
        assert_eq!(parsed.description.as_deref(), Some(long_desc.as_str()));
        // `developer` takes precedence over `owner`.
        assert_eq!(parsed.author.as_deref(), Some("Jane Doe"));
        assert_eq!(parsed.link.as_deref(), Some("https://github.com/obra/superpowers"));
        assert_eq!(parsed.path.as_deref(), Some("/tmp/skills/deep-review/SKILL.md"));
        assert_eq!(parsed.kind.as_deref(), Some("skill"));
        let content = parsed.content.as_deref().unwrap();
        assert!(content.starts_with("## Body\n\n"));
        assert!(content.ends_with('…'));
        assert_eq!(content.chars().count(), SKILL_CONTENT + 1);

        // Unsafe links are dropped; valid git@github.com remote up to 2 parents away is picked up and normalized.
        let repo = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(repo.path().join(".git")).unwrap();
        std::fs::write(
            repo.path().join(".git/config"),
            "[core]\n\tbare = false\n[remote \"origin\"]\n\turl = git@github.com:Potirniche-Carmine/Umbratic.git\n",
        )
        .unwrap();
        let nested_skill = repo.path().join("skills/my-skill/SKILL.md");
        std::fs::create_dir_all(nested_skill.parent().unwrap()).unwrap();
        let raw = "---\nname: git-skill\nhomepage: javascript:alert(1)\n---\nUse git remote.";
        std::fs::write(&nested_skill, raw).unwrap();
        let with_git = skill_in(raw, "my-skill", Some(&nested_skill));
        assert_eq!(with_git.link.as_deref(), Some("https://github.com/Potirniche-Carmine/Umbratic"));
        assert_eq!(with_git.content.as_deref(), Some("Use git remote."));

        // HTTPS remote with credentials strips the credentials cleanly.
        let https_repo = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(https_repo.path().join(".git")).unwrap();
        std::fs::write(https_repo.path().join(".git/config"), "[remote \"origin\"]\n\turl = https://user:secret@github.com/acme/tools.git\n").unwrap();
        let direct_skill = https_repo.path().join("my-skill/SKILL.md");
        std::fs::create_dir_all(direct_skill.parent().unwrap()).unwrap();
        let with_https_git = skill_in("---\nname: https-git\n---\n", "my-skill", Some(&direct_skill));
        assert_eq!(with_https_git.link.as_deref(), Some("https://github.com/acme/tools"));
    }

    #[test]
    fn discover_skills_scans_commands_and_enabled_plugins_and_deduplicates_by_kind_and_name() {
        let root = tempfile::tempdir().unwrap();
        let user_skills = root.path().join("user-skills");
        let user_commands = root.path().join("user-commands");
        std::fs::create_dir_all(user_skills.join("review")).unwrap();
        std::fs::write(user_skills.join("review/SKILL.md"), "---\nname: review\ndescription: User skill wins.\n---\nSkill body").unwrap();
        std::fs::create_dir_all(user_commands.join("git")).unwrap();
        std::fs::write(user_commands.join("review.md"), "---\ndescription: User command same name.\n---\nCommand body").unwrap();
        std::fs::write(user_commands.join("git/commit.md"), "Commit changes neatly.").unwrap();

        let enabled_dir = root.path().join("plugins/enabled");
        std::fs::create_dir_all(enabled_dir.join("skills/review")).unwrap();
        std::fs::write(enabled_dir.join("skills/review/SKILL.md"), "---\nname: Review\ndescription: Plugin duplicate.\n---\nPlugin body").unwrap();
        std::fs::create_dir_all(enabled_dir.join("skills/design")).unwrap();
        std::fs::write(enabled_dir.join("skills/design/SKILL.md"), "---\nname: design\ndescription: Design guide.\n---\nDesign body").unwrap();
        std::fs::create_dir_all(enabled_dir.join("commands")).unwrap();
        std::fs::write(enabled_dir.join("commands/deploy.md"), "---\nauthor: Override Author\n---\nDeploy now.").unwrap();

        let disabled_dir = root.path().join("plugins/disabled");
        std::fs::create_dir_all(disabled_dir.join("skills/hidden")).unwrap();
        std::fs::write(disabled_dir.join("skills/hidden/SKILL.md"), "---\nname: hidden\n---\nShould not appear").unwrap();

        let listed = json!({
            "installed": [
                {"id": "toolkit@acme", "name": "toolkit", "enabled": true, "installPath": enabled_dir.to_string_lossy()},
                {"id": "muted@acme", "name": "muted", "enabled": false, "installPath": disabled_dir.to_string_lossy()},
            ],
            "available": [],
        });
        let markets = markets_in(&json!([{"name": "acme", "source": "github", "repo": "acme/plugins"}]));
        std::fs::create_dir_all(enabled_dir.join(".claude-plugin")).unwrap();
        std::fs::write(
            enabled_dir.join(".claude-plugin/plugin.json"),
            json!({"name": "toolkit", "author": "Acme Studio", "homepage": "https://acme.example/toolkit"}).to_string(),
        )
        .unwrap();
        let (_plugins, plugin_folders) = told_with_folders(ProviderId::Claude, plugins_in(&listed), &markets);
        assert_eq!(plugin_folders.len(), 1);

        let discovered = discover_skills(&[user_skills], &[user_commands], &plugin_folders);
        let summary: Vec<_> = discovered.iter().map(|s| (s.name.as_str(), s.kind.as_deref(), s.from.as_deref(), s.author.as_deref())).collect();
        assert_eq!(
            summary,
            [
                ("deploy", Some("command"), Some("toolkit"), Some("Override Author")),
                ("design", Some("skill"), Some("toolkit"), Some("Acme Studio")),
                ("git:commit", Some("command"), None, None),
                ("review", Some("command"), None, None),
                ("review", Some("skill"), None, None),
            ]
        );
        // Inherited link from plugin when skill frontmatter lacks its own.
        let design = discovered.iter().find(|s| s.name == "design").unwrap();
        assert_eq!(design.link.as_deref(), Some("https://acme.example/toolkit"));
        // User skill won over plugin skill of the same `(kind, name.to_lowercase())`.
        let user_review_skill = discovered.iter().find(|s| s.name == "review" && s.kind.as_deref() == Some("skill")).unwrap();
        assert_eq!(user_review_skill.description.as_deref(), Some("User skill wins."));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn say_supports_no_timeout_and_enforces_some_timeout() {
        let paths = Paths::resolve(false).await;
        let sh = Path::new("/bin/sh");
        let slow = say(&paths, sh, &["-c", "sleep 0.2; echo ok"], None).await.unwrap();
        assert!(slow.ok);
        assert_eq!(slow.out.trim(), "ok");

        let timed_out = say(&paths, sh, &["-c", "sleep 1"], Some(Duration::from_millis(50))).await;
        assert_eq!(timed_out.err().as_deref(), Some("it did not answer in time."));
    }

    #[test]
    fn a_change_is_the_clis_own_command() {
        use ExtensionAction::{Disable, Enable, Install, Remove};
        use ExtensionKind::{Connector, Plugin};
        let line = |id, kind, action, name, target| arguments(id, kind, action, name, target).map(|arguments| arguments.join(" "));
        assert_eq!(line(ProviderId::Claude, Plugin, Install, "formatter@acme", None).unwrap(), "plugin install formatter@acme --json");
        assert_eq!(line(ProviderId::Claude, Plugin, Disable, "formatter@acme", None).unwrap(), "plugin disable formatter@acme --json");
        assert_eq!(line(ProviderId::Codex, Plugin, Install, "linear@openai", None).unwrap(), "plugin add linear@openai");
        assert_eq!(line(ProviderId::Codex, Plugin, Remove, "linear@openai", None).unwrap(), "plugin remove linear@openai");
        assert!(line(ProviderId::Codex, Plugin, Enable, "linear@openai", None).is_err());
        assert_eq!(line(ProviderId::Antigravity, Plugin, Remove, "firebase", None).unwrap(), "plugin uninstall firebase");
        assert_eq!(line(ProviderId::Grok, Plugin, Enable, "formatter", None).unwrap(), "plugin enable formatter");
        assert_eq!(line(ProviderId::Grok, Plugin, Install, "vercel@xai-official", None).unwrap(), "plugin install vercel@xai-official --trust");

        let address = Some("https://mcp.linear.app/mcp");
        assert_eq!(
            line(ProviderId::Claude, Connector, Install, "linear", address).unwrap(),
            "mcp add --scope user --transport http linear https://mcp.linear.app/mcp"
        );
        assert_eq!(line(ProviderId::Codex, Connector, Install, "linear", address).unwrap(), "mcp add linear --url https://mcp.linear.app/mcp");
        assert_eq!(line(ProviderId::Antigravity, Connector, Install, "linear", address).unwrap(), "mcp add -t http linear https://mcp.linear.app/mcp");
        assert_eq!(line(ProviderId::Grok, Connector, Install, "linear", address).unwrap(), "mcp add --transport http linear https://mcp.linear.app/mcp");
        let command = Some("npx -y @upstash/context7-mcp");
        assert_eq!(line(ProviderId::Claude, Connector, Install, "context7", command).unwrap(), "mcp add --scope user context7 -- npx -y @upstash/context7-mcp");
        assert_eq!(line(ProviderId::Codex, Connector, Install, "context7", command).unwrap(), "mcp add context7 -- npx -y @upstash/context7-mcp");
        assert_eq!(
            line(ProviderId::Antigravity, Connector, Install, "context7", command).unwrap(),
            "mcp add -t stdio context7 -- npx -y @upstash/context7-mcp"
        );
        assert_eq!(line(ProviderId::Antigravity, Connector, Disable, "context7", None).unwrap(), "mcp disable context7");
        assert!(line(ProviderId::Claude, Connector, Disable, "context7", None).is_err());
        assert_eq!(line(ProviderId::Grok, Connector, Remove, "context7", None).unwrap(), "mcp remove context7");
    }

    #[test]
    fn nothing_that_reads_as_an_option_goes_on_a_command_line() {
        use ExtensionAction::Install;
        for name in ["--yes", "-s", "", "a b", "a;b", "plugin:x:y", "a@b@c", "@acme", "a@"] {
            assert!(arguments(ProviderId::Claude, ExtensionKind::Plugin, Install, name, None).is_err(), "{name}");
            assert!(arguments(ProviderId::Claude, ExtensionKind::Connector, Install, name, Some("https://x.example")).is_err(), "{name}");
        }
        assert!(arguments(ProviderId::Claude, ExtensionKind::Connector, Install, "x", Some("--scope project evil")).is_err());
        assert!(arguments(ProviderId::Claude, ExtensionKind::Connector, Install, "x", Some("https://x.example --scope project")).is_err());
        assert!(arguments(ProviderId::Claude, ExtensionKind::Connector, Install, "x", Some("  ")).is_err());
        assert_eq!(words("node \"my server.js\" --root '/a b'").unwrap(), ["node", "my server.js", "--root", "/a b"]);
        assert_eq!(words("run ''").unwrap(), ["run", ""]);
        assert!(words("node \"server.js").is_err());
    }

    #[test]
    fn claude_code_says_in_json_how_a_change_went() {
        let said = |ok, out: &str, err: &str| Said { ok, out: out.to_owned(), err: err.to_owned() };
        assert!(outcome(&said(
            true,
            "Installing…\n{\"command\":\"install\",\"outcome\":\"ok\",\"message\":\"Successfully installed plugin: formatter@acme\"}\n",
            ""
        ))
        .is_ok());
        let already = "{\"command\":\"enable\",\"outcome\":\"failed\",\"message\":\"Plugin \\\"formatter\\\" is already enabled\",\"alreadyInGoalState\":true}";
        assert!(outcome(&said(false, already, "")).is_ok());
        let failed = "{\"command\":\"install\",\"outcome\":\"failed\",\"message\":\"Plugin \\\"nope\\\" not found in any marketplace\"}";
        assert_eq!(outcome(&said(false, failed, "")).unwrap_err(), "Plugin \"nope\" not found in any marketplace");
        assert_eq!(outcome(&said(false, "", "error: no such server\n")).unwrap_err(), "error: no such server");
        assert!(outcome(&said(true, "Added.\n", "")).is_ok());
    }

    #[test]
    fn read_skill_reads_allowed_markdown_and_rejects_escapes() {
        let dir = tempfile::tempdir().unwrap();
        let skill = dir.path().join("SKILL.md");
        std::fs::write(&skill, "---\nname: demo\n---\n# Demo\n\nBody text.\n").unwrap();
        let skill_str = skill.display().to_string();

        // Rejected when neither under a CLI home folder nor in the allowed skill list.
        assert!(read_skill(&skill_str, &[]).is_err());
        // Allowed when listed in the cached extensions paths.
        assert_eq!(read_skill(&skill_str, std::slice::from_ref(&skill_str)).unwrap(), "# Demo\n\nBody text.");
        // Non-markdown files are always rejected even if listed.
        let secret = dir.path().join("secret.txt");
        std::fs::write(&secret, "nope").unwrap();
        let secret_str = secret.display().to_string();
        assert!(read_skill(&secret_str, std::slice::from_ref(&secret_str)).is_err());
    }

    #[test]
    fn grok_flat_plugin_array_respects_status_field() {
        let grok = json!([
            {"status": "available", "name": "vercel", "marketplace": "xAI Official", "description": "Vercel integration"},
            {"status": "installed", "name": "git-tools", "marketplace": "xAI Official", "version": "1.0.0"},
            {"status": "disabled", "name": "lint", "marketplace": "xAI Official", "version": "0.2.0"},
        ]);
        let plugins = read(&grok);
        assert_eq!(plugins.iter().map(|p| (p.name.as_str(), p.installed, p.enabled)).collect::<Vec<_>>(), [
            ("git-tools", true, true),
            ("lint", true, false),
            ("vercel", false, false),
        ]);
    }

    #[test]
    fn browser_add_arguments_for_antigravity_and_grok() {
        let browser = super::super::browser_command(Browser::Chromium, std::path::Path::new("/cache/chrome-headless-shell"), false);
        let wanted: Vec<String> = std::iter::once(browser.0.clone()).chain(browser.1.clone()).collect();
        let agy = browser_add_arguments(ProviderId::Antigravity, &browser);
        assert_eq!(&agy[..6], ["mcp", "add", "-t", "stdio", super::super::BROWSER_MCP_NAME, "--"]);
        assert_eq!(agy[6..], wanted);

        let grok = browser_add_arguments(ProviderId::Grok, &browser);
        assert_eq!(&grok[..4], ["mcp", "add", super::super::BROWSER_MCP_NAME, "--"]);
        assert_eq!(grok[4..], wanted);

        // What the CLIs list for a registration is its command and arguments joined; another browser's differs from it.
        let listed = |command: &str, args: Value| connectors_in(&json!({"mcpServers": {super::super::BROWSER_MCP_NAME: {"command": command, "args": args}}}))[0].target.clone();
        assert_eq!(listed(&wanted[0], json!(wanted[1..])), browser_target(&grok));
        assert_eq!(listed(&wanted[0], json!(wanted[1..])), browser_target(&agy));
        let (chrome, chrome_args) = super::super::browser_command(Browser::Chrome, std::path::Path::new(""), false);
        assert_ne!(listed(&chrome, json!(chrome_args)), browser_target(&grok));
        // One registered with the server Umbratic ran before it was pinned to a version differs too.
        assert_ne!(listed("npx", json!(["-y", "@playwright/mcp@latest", "--headless", "--isolated"])), browser_target(&grok));

        assert!(browser_add_arguments(ProviderId::Claude, &browser).is_empty());
        assert!(browser_add_arguments(ProviderId::Codex, &browser).is_empty());
    }

    #[test]
    fn codex_app_server_plugin_list_parses_marketplaces_and_plugins() {
        // A path counts as absolute on Windows only with a drive before it.
        let root = if cfg!(windows) { "C:/codex-bundled" } else { "/tmp/codex-bundled" };
        let reply = json!({
            "id": 1,
            "result": {
                "marketplaces": [
                    {
                        "name": "openai-bundled",
                        "path": format!("{root}/.agents/plugins/marketplace.json"),
                        "plugins": [
                            {
                                "id": "documents@openai-bundled",
                                "name": "documents",
                                "version": null,
                                "localVersion": "26.1123",
                                "installed": true,
                                "enabled": true,
                                "installPolicy": "AVAILABLE",
                                "source": {"type": "local", "path": format!("{root}/plugins/documents")},
                                "interface": {
                                    "shortDescription": "Create and edit documents",
                                    "developerName": "OpenAI",
                                    "websiteURL": "https://openai.com/codex"
                                }
                            }
                        ]
                    },
                    {
                        "name": "openai-curated-remote",
                        "path": null,
                        "plugins": [
                            {
                                "id": "figma@openai-curated-remote",
                                "name": "figma",
                                "version": "1.2.0",
                                "installed": false,
                                "enabled": false,
                                "installPolicy": "AVAILABLE",
                                "source": {"type": "remote"},
                                "interface": {"shortDescription": "Inspect Figma files"}
                            },
                            {
                                "id": "blocked@openai-curated-remote",
                                "name": "blocked",
                                "installed": false,
                                "installPolicy": "NOT_AVAILABLE"
                            }
                        ]
                    }
                ]
            }
        });
        let (found, markets) = codex_app_server_plugins_in_text(&reply.to_string()).unwrap();
        assert_eq!(markets.len(), 2);
        assert_eq!(markets[0].root.as_deref(), Some(Path::new(root)));
        assert_eq!(markets[1].root, None);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].plugin.id, "documents@openai-bundled");
        assert!(found[0].plugin.installed && found[0].plugin.enabled);
        assert_eq!(found[0].plugin.version.as_deref(), Some("26.1123"));
        assert_eq!(found[0].plugin.description.as_deref(), Some("Create and edit documents"));
        assert_eq!(found[0].plugin.author.as_deref(), Some("OpenAI"));
        assert_eq!(found[0].plugin.link.as_deref(), Some("https://openai.com/codex"));
        assert_eq!(found[0].folder, Some(format!("{root}/plugins/documents")));
        assert_eq!(found[1].plugin.id, "figma@openai-curated-remote");
        assert!(!found[1].plugin.installed);
        assert_eq!(found[1].plugin.from.as_deref(), Some("openai-curated-remote"));
    }

    #[test]
    fn umbratic_mcp_add_arguments_cover_antigravity_and_grok() {
        assert_eq!(
            umbratic_add_arguments(ProviderId::Antigravity, "/opt/umbratic-engine"),
            vec!["mcp", "add", "-t", "stdio", "umbratic", "--", "/opt/umbratic-engine", "--mcp-bridge"]
        );
        assert_eq!(
            umbratic_add_arguments(ProviderId::Grok, "/opt/umbratic-engine"),
            vec!["mcp", "add", "umbratic", "--", "/opt/umbratic-engine", "--mcp-bridge"]
        );
        assert!(umbratic_add_arguments(ProviderId::Claude, "/opt/umbratic-engine").is_empty());
        assert!(umbratic_add_arguments(ProviderId::Codex, "/opt/umbratic-engine").is_empty());
    }
}
