//! Plugins, MCP connectors, and skills/commands for each CLI, driven by `cli(id).extensions`.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader as AsyncBufReader};

use super::run::RunError;
use super::{cli, clip, clip_end, home, strip_ansi, Paths, Running};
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

fn clean_ansi(text: String) -> String {
    if text.as_bytes().contains(&0x1b) {
        strip_ansi(&text)
    } else {
        text
    }
}

/// Runs one of the CLI's own commands to its end, in the person's home so that no folder's settings come into it.
/// Runs in its own process group on Unix so a timeout cleans up any child git/network helpers instead of leaving locks behind.
async fn say(paths: &Paths, program: &Path, arguments: &[&str], limit: Option<Duration>) -> Result<Said, String> {
    let dir = home();
    match paths.run_cmd(program, arguments, Some(&dir), &[("NO_COLOR", "1")], limit, true).await {
        Ok(out) => Ok(Said { ok: out.success, out: clean_ansi(out.stdout), err: clean_ansi(out.stderr) }),
        Err(RunError::Timeout) => Err("it did not answer in time.".to_owned()),
        Err(RunError::Io(e)) => Err(format!("it could not be started: {e}.")),
    }
}

/// What a CLI listed: what its page starts with, and every plugin, for a search to look through.
pub struct Listed {
    pub shown: Extensions,
    pub plugins: Vec<Plugin>,
}

/// Lists plugins and local skills/commands without waiting on potentially slow remote MCP connector probes.
pub async fn list_plugins_and_skills(id: ProviderId, paths: &Paths, refresh: bool) -> Result<Listed, String> {
    let (row, ext) = (cli(id), &cli(id).extensions);
    let program = paths.find(row.cli).ok_or_else(|| format!("{} is not installed.", row.name))?;
    if ext.plugins.is_empty() {
        return Ok(Listed {
            shown: Extensions {
                provider: id,
                plugins: Vec::new(),
                offered: 0,
                plugins_error: None,
                connectors: Vec::new(),
                connectors_error: None,
                skills: Vec::new(),
                switches_plugins: false,
                switches_connectors: false,
            },
            plugins: Vec::new(),
        });
    }
    if let Some(args) = ext.refresh.filter(|_| refresh) {
        // Offline, or a marketplace that is gone: what the CLI has is listed all the same.
        let _ = say(paths, &program, args, Some(REFRESH)).await;
    }
    let mut listed = plugins(id, paths, &program).await;
    if refresh && listed.2.is_none() && listed.0.iter().all(|p| p.installed) && add_marketplace(id, paths, &program).await {
        listed = plugins(id, paths, &program).await;
    }
    let (mut plugins, plugin_folders, plugins_error) = listed;
    plugins.shrink_to_fit();
    let home = home();
    let skill_folders: Vec<PathBuf> = ext.skills.iter().map(|f| home.join(f)).collect();
    let command_folders: Vec<PathBuf> = ext.commands.iter().map(|f| home.join(f)).collect();
    // Run directory traversal off Tokio's async worker threads, skipping markdown body copies (individual skill bodies
    // are loaded lazily via `read_skill` only when a person inspects one).
    let skills = tokio::task::spawn_blocking(move || discover_skills_inner(&skill_folders, &command_folders, &plugin_folders, false)).await.unwrap_or_default();
    let offered = plugins.iter().filter(|p| !p.installed).count();
    let shown = plugins[..plugins.len() - offered + offered.min(FIRST)].to_vec();
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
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
            switches_plugins: ext.switches_plugins,
            switches_connectors: ext.switches_connectors,
        },
        plugins,
    })
}

/// Lists MCP connectors for one CLI. Can be run in parallel with `list_plugins_and_skills` so slow remote MCP health
/// checks (such as `claude mcp list`) never delay showing plugins and skills.
pub async fn list_connectors(id: ProviderId, paths: &Paths) -> Result<(Vec<Connector>, Option<String>), String> {
    let row = cli(id);
    let program = paths.find(row.cli).ok_or_else(|| format!("{} is not installed.", row.name))?;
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
        (listed.shown.connectors, listed.shown.connectors_error) = (connectors, connectors_error);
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
    if !canonical.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("md")) {
        return Err("Only Markdown skill files can be opened.".to_owned());
    }
    let home_dir = home();
    let under_known = [".claude", ".codex", ".agents", ".gemini", ".grok"]
        .iter()
        .filter_map(|r| std::fs::canonicalize(home_dir.join(r)).ok())
        .any(|r| canonical.starts_with(&r));
    if !under_known && !allowed_paths.iter().filter_map(|k| std::fs::canonicalize(k).ok()).any(|k| k == canonical) {
        return Err("That file is outside the CLI skill folders.".to_owned());
    }
    let text = std::fs::read_to_string(&canonical).map_err(|e| format!("Could not read skill file: {e}."))?;
    Ok(clip_body(split_frontmatter(&text).1, SKILL_CONTENT).unwrap_or_default())
}

/// Case-insensitive substring check that allocates zero strings for ASCII needles (the common case in plugin search).
fn contains_ci(haystack: &str, needle_lower: &str, ascii: bool) -> bool {
    needle_lower.is_empty()
        || if ascii {
            haystack.as_bytes().windows(needle_lower.len()).any(|w| w.eq_ignore_ascii_case(needle_lower.as_bytes()))
        } else {
            haystack.to_lowercase().contains(needle_lower)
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
        .filter_map(|p| {
            if words.is_empty() {
                return Some((0, p));
            }
            let mut all_in_name = true;
            for w in &words {
                if !contains_ci(&p.name, w, ascii) {
                    all_in_name = false;
                    if ![p.from.as_deref(), p.description.as_deref(), p.author.as_deref(), p.link.as_deref()]
                        .into_iter()
                        .flatten()
                        .any(|t| contains_ci(t, w, ascii))
                    {
                        return None;
                    }
                }
            }
            let starts = if ascii {
                p.name.as_bytes().get(..query.len()).is_some_and(|w| w.eq_ignore_ascii_case(query.as_bytes()))
            } else {
                p.name.to_lowercase().starts_with(&query)
            };
            Some((
                if starts {
                    0
                } else if all_in_name {
                    1
                } else {
                    2
                },
                p,
            ))
        })
        .collect();
    found.sort_by_key(|(rank, p)| (!p.installed, *rank));
    found.into_iter().take(most.min(MOST)).map(|(_, p)| p.clone()).collect()
}

/// Adds the maker's marketplace to a CLI that knows none. True when it was added.
async fn add_marketplace(id: ProviderId, paths: &Paths, program: &Path) -> bool {
    let Some(source) = cli(id).extensions.marketplace else { return false };
    let empty = say(paths, program, &["plugin", "marketplace", "list", "--json"], Some(PLUGINS_TIMEOUT))
        .await
        .ok()
        .filter(|s| s.ok)
        .and_then(|s| json_in(&s.out))
        .is_some_and(|v| v.as_array().is_some_and(Vec::is_empty));
    empty && say(paths, program, &["plugin", "marketplace", "add", source], Some(CHANGE)).await.is_ok_and(|s| s.ok)
}

/// Lists Codex plugins and marketplaces through `codex app-server`'s `plugin/list` JSON-RPC method, which reads the
/// bundled, runtime, and curated remote catalogues in under a second without stalling like standalone `codex plugin list`.
async fn codex_app_server_plugins(paths: &Paths, program: &Path) -> Option<(Vec<Found>, Vec<Market>)> {
    let mut cmd = paths.command(program);
    cmd.args(["app-server"]).current_dir(std::env::temp_dir()).env("NO_COLOR", "1").stdin(Stdio::piped()).stderr(Stdio::null());
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd.spawn().ok()?;
    let running = Running::of(&child);
    let (mut stdin, stdout) = (child.stdin.take()?, child.stdout.take()?);
    let payload = format!(
        "{}\n{}\n{}\n",
        json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"clientInfo": {"name": "umbratic", "version": env!("CARGO_PKG_VERSION")}}}),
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
            let (plugins, folders) = tokio::task::spawn_blocking(move || told_with_folders(id, found, &app_markets)).await.unwrap_or_default();
            return (plugins, folders, None);
        }
    }
    let listing = async {
        let mut why = String::new();
        for (index, args) in cli(id).extensions.plugins.iter().enumerate() {
            match say(paths, program, args, Some(if index == 0 { PLUGINS_TIMEOUT } else { PLUGINS_LOCAL_TIMEOUT })).await {
                Ok(said) if said.ok => {
                    let out = said.out;
                    if let Some(found) = tokio::task::spawn_blocking(move || plugins_in_text(&out)).await.ok().flatten() {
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
            let (plugins, folders) = tokio::task::spawn_blocking(move || told_with_folders(id, found, &markets)).await.unwrap_or_default();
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
    if cli(id).extensions.catalogues.is_empty() {
        return Vec::new();
    }
    say(paths, program, &["plugin", "marketplace", "list", "--json"], Some(PLUGINS_TIMEOUT))
        .await
        .ok()
        .filter(|s| s.ok)
        .and_then(|s| json_in(&s.out))
        .map(|v| markets_in(&v))
        .unwrap_or_default()
}

/// Claude Code prints an array with each marketplace's `installLocation`, Codex `{"marketplaces": [...]}` with
/// each one's `root`.
fn markets_in(listed: &Value) -> Vec<Market> {
    listed
        .as_array()
        .or_else(|| listed["marketplaces"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|e| {
            Some(Market {
                name: text_at(e, &["name"])?.to_owned(),
                root: text_at(e, &["installLocation", "root"]).map(PathBuf::from).filter(|r| r.is_absolute()),
                link: repository(e).or_else(|| repository(&e["marketplaceSource"])),
            })
        })
        .take(MOST)
        .collect()
}

/// An address a browser opens and nothing else: `https`, without a name and a key before its host, and without what
/// comes after a `?`. It is shown to the person and opened when they click it, whoever wrote it.
fn link(text: &str) -> Option<String> {
    let rest = text.trim().strip_prefix("https://")?.split(['?', '#']).next()?;
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.rsplit('@').next().unwrap_or(host);
    let path = path.trim_end_matches('/').strip_suffix(".git").unwrap_or(path.trim_end_matches('/'));
    let fine = host.contains('.')
        && rest.len() <= 300
        && host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
        && path.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '~' | '/' | '%' | '+' | '@'));
    fine.then(|| if path.is_empty() { format!("https://{host}") } else { format!("https://{host}/{path}") })
}

fn repository_str(text: &str) -> Option<String> {
    link(text).or_else(|| {
        let (o, n) = text.trim().split_once('/')?;
        (word(o) && word(n)).then(|| format!("https://github.com/{o}/{n}"))
    })
}

/// Where a list says a plugin, or a marketplace, comes from: a repository's address, or `owner/name` on GitHub.
fn repository(source: &Value) -> Option<String> {
    ["url", "repo", "value"].iter().filter_map(|k| source[*k].as_str()).find_map(repository_str)
}

/// What a plugin's manifest, or its entry in its marketplace's list, says of it beyond its name.
#[derive(Default)]
struct Told {
    description: Option<String>,
    author: Option<String>,
    link: Option<String>,
}

/// What a plugin is for, as it was written: its row shows the start of it, and all of it when asked.
fn about(text: &str) -> String {
    if text.chars().count() <= ABOUT {
        text.to_owned()
    } else {
        format!("{}…", text.chars().take(ABOUT).collect::<String>().trim_end())
    }
}

/// The folder a list names: as it stands, or in the marketplace's own folder when the list names it from there.
fn folder_of(named: &str, market: Option<&Market>) -> Option<PathBuf> {
    let path = Path::new(named);
    if path.is_absolute() {
        return Some(path.to_owned());
    }
    if path.components().any(|p| matches!(p, std::path::Component::ParentDir)) {
        return None;
    }
    Some(market?.root.as_ref()?.join(path))
}

/// Where a CLI keeps a plugin it has installed, as its maker documents it, for a list that does not say.
fn kept(id: ProviderId, plugin: &Plugin) -> Option<PathBuf> {
    let part = |t: Option<&str>| t.filter(|t| word(t)).map(str::to_owned);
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
    let ext = &cli(id).extensions;
    let mut listed: HashMap<String, Told> = HashMap::new();
    // A plugin kept in the marketplace's own folder comes from where the marketplace does.
    for market in markets {
        let Some(entries) = market.root.as_ref().and_then(|r| ext.catalogues.iter().find_map(|n| catalogue_at(&r.join(n), 16 << 20))) else { continue };
        for raw in entries.into_iter().take(CATALOGUE) {
            let Some(name) = non_empty(raw.name.as_deref()).map(str::to_owned) else { continue };
            let (mut says, is_local) = raw.into_told();
            if says.link.is_none() && is_local {
                says.link.clone_from(&market.link);
            }
            listed.insert(format!("{name}@{}", market.name), says);
        }
    }
    let (mut opened, mut offered_seen, mut enabled_folders) = (0, 0, Vec::new());
    let plugins = found
        .into_iter()
        .map(|Found { mut plugin, folder, inside }| {
            let market = markets.iter().find(|m| plugin.from.as_deref() == Some(m.name.as_str()));
            let mut says = listed.remove(&plugin.id).unwrap_or_default();
            if !plugin.installed {
                offered_seen += 1;
            }
            let folder = folder.and_then(|n| folder_of(&n, market)).or_else(|| plugin.installed.then(|| kept(id, &plugin)).flatten());
            // Only read per-plugin manifests on disk for installed plugins and the first visible offered page;
            // marketplace catalogue entries above already cover offered plugins without thousands of file opens.
            if (plugin.installed || offered_seen <= FIRST) && opened < MANIFESTS && (plugin.description.is_none() || says.author.is_none()) {
                if let Some(ref folder) = folder {
                    opened += 1;
                    if let Some((own, _)) = ext.manifests.iter().find_map(|n| manifest_at(&folder.join(n), 1 << 20)).map(RawManifest::into_told) {
                        says = Told { description: says.description.or(own.description), author: own.author.or(says.author), link: says.link.or(own.link) };
                    }
                }
            }
            plugin.description = plugin.description.or(says.description);
            plugin.author = says.author.or(plugin.author);
            plugin.link = plugin.link.or(says.link).or_else(|| market.filter(|_| inside).and_then(|m| m.link.clone()));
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
    if text.starts_with(['{', '[']) {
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
    text.map(str::trim).filter(|t| !t.is_empty())
}
fn text_at<'a>(entry: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|k| entry[*k].as_str()).map(str::trim).filter(|t| !t.is_empty())
}

// ---------------------------------------------------------------------------
// Lenient derived-serde structs for plugins, manifests & catalogues
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(untagged)]
enum Lenient<T> {
    Ok(T),
    Other(IgnoredAny),
}

impl<T: Default> Default for Lenient<T> {
    fn default() -> Self {
        Self::Ok(T::default())
    }
}
impl<T: Default> Lenient<T> {
    fn into_inner(self) -> T {
        match self {
            Self::Ok(v) => v,
            Self::Other(_) => T::default(),
        }
    }
}

/// Lenient string deserializer that ignores unexpected JSON types without allocating intermediate `Value` trees.
fn opt_str<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(match Lenient::<String>::deserialize(d)? {
        Lenient::Ok(s) => Some(s),
        Lenient::Other(_) => None,
    })
}

fn opt_bool<'de, D: Deserializer<'de>>(d: D) -> Result<Option<bool>, D::Error> {
    Ok(match Lenient::<bool>::deserialize(d)? {
        Lenient::Ok(b) => Some(b),
        Lenient::Other(_) => None,
    })
}

fn lenient_vec<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Vec<T>, D::Error> {
    Ok(match Lenient::<Vec<Lenient<T>>>::deserialize(d)? {
        Lenient::Ok(v) => v
            .into_iter()
            .filter_map(|x| match x {
                Lenient::Ok(t) => Some(t),
                Lenient::Other(_) => None,
            })
            .take(CATALOGUE)
            .collect(),
        Lenient::Other(_) => Vec::new(),
    })
}

#[derive(Deserialize, Default)]
#[serde(untagged)]
enum RawAuthor {
    Str(String),
    Obj {
        #[serde(default, deserialize_with = "opt_str")]
        name: Option<String>,
    },
    #[default]
    Other,
}
impl RawAuthor {
    fn name(&self) -> Option<&str> {
        match self {
            Self::Str(s) => non_empty(Some(s)),
            Self::Obj { name } => non_empty(name.as_deref()),
            Self::Other => None,
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RawInterface {
    #[serde(default, deserialize_with = "opt_str")]
    short_description: Option<String>,
    #[serde(default, deserialize_with = "opt_str")]
    long_description: Option<String>,
    #[serde(default, deserialize_with = "opt_str")]
    developer_name: Option<String>,
    #[serde(default, rename = "websiteURL", deserialize_with = "opt_str")]
    website_url: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(untagged)]
enum RawSource {
    Str(String),
    Obj {
        #[serde(default, alias = "type", deserialize_with = "opt_str")]
        source: Option<String>,
        #[serde(default, deserialize_with = "opt_str")]
        path: Option<String>,
        #[serde(default, deserialize_with = "opt_str")]
        url: Option<String>,
        #[serde(default, deserialize_with = "opt_str")]
        repo: Option<String>,
        #[serde(default, deserialize_with = "opt_str")]
        value: Option<String>,
    },
    #[default]
    Other,
}

impl RawSource {
    fn within(&self) -> Option<&str> {
        match self {
            Self::Str(s) => (s.starts_with("./") || s.starts_with('/')).then_some(s.as_str()),
            Self::Obj { source, path, .. } => path.as_deref().filter(|_| source.as_deref() == Some("local")),
            Self::Other => None,
        }
    }
    fn repository_link(&self) -> Option<String> {
        match self {
            Self::Obj { url, repo, value, .. } => [url.as_deref(), repo.as_deref(), value.as_deref()].into_iter().flatten().find_map(repository_str),
            Self::Str(_) | Self::Other => None,
        }
    }
    fn is_local(&self) -> bool {
        matches!(self, Self::Str(_)) || matches!(self, Self::Obj { source, .. } if source.as_deref() == Some("local"))
    }
}

#[derive(Deserialize, Default)]
#[serde(untagged)]
enum RawRepoField {
    Str(String),
    Obj {
        #[serde(default, deserialize_with = "opt_str")]
        url: Option<String>,
    },
    #[default]
    Other,
}
impl RawRepoField {
    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => non_empty(Some(s)),
            Self::Obj { url } => non_empty(url.as_deref()),
            Self::Other => None,
        }
    }
}

/// Shared schema for both per-plugin manifests (`plugin.json`) and marketplace catalogue entries (`marketplace.json`).
#[derive(Deserialize, Default)]
struct RawManifest {
    #[serde(default, deserialize_with = "opt_str")]
    name: Option<String>,
    #[serde(default, deserialize_with = "opt_str")]
    description: Option<String>,
    #[serde(default)]
    author: Lenient<RawAuthor>,
    #[serde(default)]
    interface: Lenient<RawInterface>,
    #[serde(default, deserialize_with = "opt_str")]
    homepage: Option<String>,
    #[serde(default)]
    repository: Lenient<RawRepoField>,
    #[serde(default)]
    source: Lenient<RawSource>,
}

impl RawManifest {
    /// An author is a name, or `{"name": ...}`; Codex keeps what a person is shown under `interface`. The address is the
    /// repository the code comes from when the entry says, and else the page its maker gives. An author's address for
    /// mail is never read.
    fn into_told(self) -> (Told, bool) {
        let (iface, author, repo, source) = (self.interface.into_inner(), self.author.into_inner(), self.repository.into_inner(), self.source.into_inner());
        let pages = [non_empty(self.homepage.as_deref()), repo.as_str(), non_empty(iface.website_url.as_deref())];
        let told = Told {
            description: non_empty(self.description.as_deref())
                .or_else(|| non_empty(iface.short_description.as_deref()))
                .or_else(|| non_empty(iface.long_description.as_deref()))
                .map(about),
            author: author.name().or_else(|| non_empty(iface.developer_name.as_deref())).map(|n| clip(n, 80)),
            link: source.repository_link().or_else(|| pages.into_iter().flatten().find_map(link)),
        };
        (told, source.is_local())
    }
}

/// A JSON manifest file of the CLI's, when it is there and no larger than such a file gets.
fn manifest_at(path: &Path, most: u64) -> Option<RawManifest> {
    (std::fs::metadata(path).ok()?.len() <= most).then(|| serde_json::from_reader(BufReader::new(File::open(path).ok()?)).ok()).flatten()
}

fn catalogue_at(path: &Path, most: u64) -> Option<Vec<RawManifest>> {
    #[derive(Deserialize)]
    struct RawCat {
        #[serde(default, deserialize_with = "lenient_vec")]
        plugins: Vec<RawManifest>,
    }
    (std::fs::metadata(path).ok()?.len() <= most)
        .then(|| serde_json::from_reader::<_, RawCat>(BufReader::new(File::open(path).ok()?)).ok().map(|c| c.plugins))
        .flatten()
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct RawPluginEntry {
    #[serde(default, deserialize_with = "opt_str")]
    plugin_id: Option<String>,
    #[serde(default, deserialize_with = "opt_str")]
    id: Option<String>,
    #[serde(default, deserialize_with = "opt_str")]
    name: Option<String>,
    #[serde(default, deserialize_with = "opt_str")]
    status: Option<String>,
    #[serde(default, deserialize_with = "opt_bool")]
    installed: Option<bool>,
    #[serde(default, deserialize_with = "opt_str")]
    install_policy: Option<String>,
    #[serde(default, deserialize_with = "opt_bool")]
    enabled: Option<bool>,
    #[serde(default, deserialize_with = "opt_str")]
    marketplace_name: Option<String>,
    #[serde(default, deserialize_with = "opt_str")]
    marketplace: Option<String>,
    #[serde(default, deserialize_with = "opt_str")]
    version: Option<String>,
    #[serde(default, deserialize_with = "opt_str")]
    local_version: Option<String>,
    #[serde(default, deserialize_with = "opt_str")]
    description: Option<String>,
    #[serde(default, deserialize_with = "opt_str")]
    install_path: Option<String>,
    #[serde(default, deserialize_with = "opt_str")]
    installation_path: Option<String>,
    #[serde(default)]
    author: Lenient<RawAuthor>,
    #[serde(default)]
    interface: Lenient<RawInterface>,
    #[serde(default)]
    source: Lenient<RawSource>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawPluginList {
    Array(Vec<Lenient<RawPluginEntry>>),
    Split {
        #[serde(default, deserialize_with = "lenient_vec")]
        installed: Vec<RawPluginEntry>,
        #[serde(default, deserialize_with = "lenient_vec")]
        available: Vec<RawPluginEntry>,
    },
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
    if path.file_name().and_then(|n| n.to_str()) == Some("marketplace.json") {
        // Handles `<root>/.agents/plugins/marketplace.json` and `<root>/.claude-plugin/marketplace.json`.
        let parent = path.parent()?;
        if parent.file_name().and_then(|n| n.to_str()) == Some("plugins")
            && parent.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()) == Some(".agents")
        {
            return parent.parent()?.parent().map(Path::to_path_buf);
        }
        return if parent.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with('.')) {
            parent.parent().map(Path::to_path_buf)
        } else {
            Some(parent.to_path_buf())
        };
    }
    Some(path.to_path_buf())
}

/// Stream-parses a `codex app-server` `plugin/list` JSON-RPC reply line without allocating a `serde_json::Value` tree.
fn codex_app_server_plugins_in_text(line: &str) -> Option<(Vec<Found>, Vec<Market>)> {
    #[derive(Deserialize)]
    struct RawAppMarket {
        #[serde(default, deserialize_with = "opt_str")]
        name: Option<String>,
        #[serde(default, deserialize_with = "opt_str")]
        path: Option<String>,
        #[serde(default, deserialize_with = "lenient_vec")]
        plugins: Vec<RawPluginEntry>,
    }
    #[derive(Deserialize)]
    struct RawAppResult {
        #[serde(deserialize_with = "lenient_vec")]
        marketplaces: Vec<RawAppMarket>,
    }
    #[derive(Deserialize)]
    struct RawAppReply {
        result: Option<RawAppResult>,
    }
    let result = serde_json::from_str::<RawAppReply>(line.trim()).ok()?.result?;
    let (mut installed, mut available, mut markets) = (Vec::new(), Vec::new(), Vec::new());
    for market in result.marketplaces {
        let market_name = non_empty(market.name.as_deref()).map(str::to_owned);
        if let Some(ref name) = market_name {
            markets.push(Market { name: name.clone(), root: market.path.as_deref().and_then(marketplace_root_from_path), link: None });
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
    Some((plugins_from_raw(installed, available), markets))
}

/// Parses a CLI's plugin list directly into `Found` entries without materializing an intermediate `serde_json::Value` tree.
fn plugins_in_text(text: &str) -> Option<Vec<Found>> {
    if let Some(Ok(raw)) = json_slice(text).map(serde_json::from_str::<RawPluginList>) {
        let (installed, available) = match raw {
            RawPluginList::Array(v) => (
                v.into_iter()
                    .filter_map(|x| match x {
                        Lenient::Ok(t) => Some(t),
                        Lenient::Other(_) => None,
                    })
                    .take(CATALOGUE)
                    .collect(),
                Vec::new(),
            ),
            RawPluginList::Split { installed, available } => (installed, available),
        };
        return Some(plugins_from_raw(installed, available));
    }
    // "No plugins installed." is a list too.
    let trimmed = text.trim();
    (trimmed.is_empty() || trimmed.get(..3).is_some_and(|h| h.eq_ignore_ascii_case("no "))).then(Vec::new)
}

fn plugins_from_raw(installed: Vec<RawPluginEntry>, available: Vec<RawPluginEntry>) -> Vec<Found> {
    let total = installed.len().saturating_add(available.len()).min(CATALOGUE);
    let (mut plugins, mut at) = (Vec::<Found>::with_capacity(total), HashMap::<String, usize>::with_capacity(total));
    for (entry, there) in installed.into_iter().map(|e| (e, true)).chain(available.into_iter().map(|e| (e, false))) {
        let Some(id) = non_empty(entry.plugin_id.as_deref()).or_else(|| non_empty(entry.id.as_deref())).or_else(|| non_empty(entry.name.as_deref())) else {
            continue;
        };
        // What is not a plugin's name is never put on a command line, so it is not offered. Claude Code also lists
        // what one run was started with and its skill folders, which are not installed or removed.
        if !plugin_id(id) || id.ends_with("@inline") || id.ends_with("@skills-dir") {
            continue;
        }
        // Grok Build prints a flat array whose items carry `"status": "available" | "installed" | "enabled" | "disabled"`.
        let status_str = non_empty(entry.status.as_deref()).map(str::to_ascii_lowercase);
        let installed = entry.installed.unwrap_or(match status_str.as_deref() {
            Some("available" | "not_installed" | "notinstalled" | "uninstalled") => false,
            Some("installed" | "enabled" | "disabled") => true,
            _ => there,
        });
        // Codex also lists what a marketplace names and does not let anyone install.
        if !installed && non_empty(entry.install_policy.as_deref()).is_some_and(|p| p.to_lowercase().replace(['_', '-', ' '], "") == "notavailable") {
            continue;
        }
        let (short, market) = id.split_once('@').map_or((id, None), |(s, m)| (s, Some(m)));
        let (iface, author, source) = (entry.interface.into_inner(), entry.author.into_inner(), entry.source.into_inner());
        let within = source.within();
        let plugin = Plugin {
            id: id.to_owned(),
            name: non_empty(entry.name.as_deref()).unwrap_or(short).to_owned(),
            from: non_empty(entry.marketplace_name.as_deref()).or_else(|| non_empty(entry.marketplace.as_deref())).or(market).map(str::to_owned),
            version: non_empty(entry.version.as_deref()).or_else(|| non_empty(entry.local_version.as_deref())).filter(|v| *v != "unknown").map(str::to_owned),
            description: non_empty(entry.description.as_deref())
                .or_else(|| non_empty(iface.short_description.as_deref()))
                .or_else(|| non_empty(iface.long_description.as_deref()))
                .map(about),
            author: author.name().or_else(|| non_empty(iface.developer_name.as_deref())).map(|n| clip(n, 80)),
            link: source.repository_link().or_else(|| non_empty(iface.website_url.as_deref()).and_then(link)),
            installed,
            enabled: installed && entry.enabled.unwrap_or_else(|| status_str.as_deref() != Some("disabled")),
            // What came with the CLI or was synced from an account is not the person's to uninstall.
            removable: installed && !matches!(market, Some("builtin" | "synced")),
        };
        let folder = non_empty(entry.install_path.as_deref()).or_else(|| non_empty(entry.installation_path.as_deref())).or(within).map(str::to_owned);
        // Listed as installed and again as offered: one plugin, and the offer says what it is for.
        if let Some(known) = at.get(&plugin.id).map(|i| &mut plugins[*i]) {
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
    // The installed ones lead the list.
    plugins.sort_by_key(|f| !f.plugin.installed);
    plugins
}

#[cfg(test)]
fn plugins_in(listed: &Value) -> Vec<Found> {
    plugins_in_text(&listed.to_string()).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Connectors
// ---------------------------------------------------------------------------

async fn connectors(id: ProviderId, paths: &Paths, program: &Path) -> (Vec<Connector>, Option<String>) {
    // Antigravity's list is for a person to read and its form is not written down; its file is.
    if id == ProviderId::Antigravity {
        return tokio::task::spawn_blocking(|| match std::fs::read_to_string(home().join(".gemini/config/mcp_config.json")) {
            Err(_) => (Vec::new(), None),
            Ok(t) if t.trim().is_empty() => (Vec::new(), None),
            Ok(t) => match serde_json::from_str::<Value>(&t) {
                Ok(v) => (connectors_in(&v), None),
                Err(_) => (Vec::new(), Some("its mcp_config.json could not be read.".to_owned())),
            },
        })
        .await
        .unwrap_or_else(|_| (Vec::new(), None));
    }
    let json = id != ProviderId::Claude;
    match say(paths, program, if json { &["mcp", "list", "--json"] } else { &["mcp", "list"] }, Some(CONNECTORS_TIMEOUT)).await {
        Ok(s) if s.ok && !json => (connectors_said(&s.out), None),
        Ok(s) if s.ok => match json_in(&s.out) {
            Some(v) => (connectors_in(&v), None),
            None if s.out.trim().is_empty() || s.out.trim_start().to_lowercase().starts_with("no ") => (Vec::new(), None),
            None => (Vec::new(), Some("it listed them in a form Umbratic does not read.".to_owned())),
        },
        Ok(s) => (Vec::new(), Some(s.reason())),
        Err(e) => (Vec::new(), Some(e)),
    }
}

fn is_address(text: &str) -> bool {
    text.starts_with("http://") || text.starts_with("https://")
}

/// Builds a connector; strips any query string (`?…`) from HTTP addresses so embedded keys are not shown.
fn connector(name: &str, reached: &str, status: Option<String>, enabled: bool) -> Connector {
    let t = reached.trim();
    let t = if is_address(t) { t.split('?').next().unwrap_or(t) } else { t };
    Connector { name: name.to_owned(), target: clip(t, WORDS), status, enabled, removable: word(name) }
}

/// Claude Code's `mcp list`, a line for each server: `sentry: https://mcp.sentry.dev/mcp (HTTP) - ! Needs authentication`.
fn connectors_said(text: &str) -> Vec<Connector> {
    let mut out = Vec::new();
    for line in text.lines() {
        let Some((name, rest)) = line.trim().split_once(": ") else { continue };
        let Some((reached, status)) = rest.rsplit_once(" - ") else { continue };
        let status = status.trim_start_matches(|c: char| !c.is_alphanumeric()).trim();
        // "(HTTP)" after an address says how it is reached, which the address already does.
        let reached = ["(HTTP)", "(SSE)", "(stdio)"].iter().find_map(|k| reached.trim().strip_suffix(k)).unwrap_or(reached.trim());
        if name.is_empty() || status.is_empty() || out.iter().any(|k: &Connector| k.name == name) || out.len() >= MOST {
            continue;
        }
        out.push(connector(name, reached, Some(clip(status, WORDS)), !status.to_lowercase().starts_with("disabled")));
    }
    out
}

/// The servers in a CLI's JSON: an array of entries with a `name`, or names over their settings, as the CLIs' own
/// files hold them under `mcpServers` or `mcp_servers`. Only the address or the command is taken from an entry.
fn connectors_in(listed: &Value) -> Vec<Connector> {
    if let Some(inner) = ["mcpServers", "mcp_servers", "servers"].iter().find_map(|k| listed.get(*k)) {
        return connectors_in(inner);
    }
    let entries: Vec<(&str, &Value)> = match listed {
        Value::Array(es) => es.iter().filter_map(|e| Some((e["name"].as_str()?, e))).collect(),
        Value::Object(es) => es.iter().filter(|(_, e)| e.is_object()).map(|(n, e)| (n.as_str(), e)).collect(),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => Vec::new(),
    };
    let mut out = Vec::new();
    for (name, e) in entries.into_iter().take(MOST) {
        let name = name.trim();
        if name.is_empty() || out.iter().any(|k: &Connector| k.name == name) {
            continue;
        }
        // Codex puts how a server is reached under `transport`.
        let how = e.get("transport").filter(|h| h.is_object()).unwrap_or(e);
        let reached = text_at(how, &["url", "serverUrl", "server_url"]).map(str::to_owned).or_else(|| {
            let mut line = vec![text_at(how, &["command"])?];
            line.extend(how["args"].as_array().into_iter().flatten().filter_map(Value::as_str));
            Some(line.join(" "))
        });
        let enabled = e["enabled"].as_bool().unwrap_or(true) && e["disabled"].as_bool() != Some(true);
        let status = text_at(e, &["status"]).map(|s| clip(s, WORDS)).or_else(|| {
            text_at(e, &["auth_status", "authStatus"]).filter(|a| *a == "not_logged_in" || *a == "notLoggedIn").map(|_| "Needs authentication".to_owned())
        });
        out.push(connector(name, &reached.unwrap_or_default(), status, enabled));
    }
    out
}

// ---------------------------------------------------------------------------
// Skills & Commands discovery
// ---------------------------------------------------------------------------

/// Normalizes repository or homepage links (`https://`, `git+https://`, `git://`, `ssh://`, `git@host:owner/repo`,
/// `github.com/owner/repo`, and optionally `owner/repo`) via `link()`.
fn normalized_link(text: &str, allow_owner_repo: bool) -> Option<String> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    link(t)
        .or_else(|| t.strip_prefix("git+").and_then(link))
        .or_else(|| t.strip_prefix("git://").and_then(|r| link(&format!("https://{r}"))))
        .or_else(|| t.strip_prefix("ssh://").and_then(|r| link(&format!("https://{}", r.rsplit('@').next().unwrap_or(r)))))
        .or_else(|| {
            (!t.contains("://")).then(|| t.split_once('@')).flatten().and_then(|(u, rest)| {
                (!u.is_empty() && !u.contains(['/', '\\', ' ']))
                    .then(|| rest.split_once(':'))
                    .flatten()
                    .filter(|(h, p)| !h.is_empty() && !p.is_empty())
                    .and_then(|(h, p)| link(&format!("https://{h}/{p}")))
            })
        })
        .or_else(|| t.starts_with("github.com/").then(|| link(&format!("https://{t}"))).flatten())
        .or_else(|| allow_owner_repo.then(|| repository_str(t)).flatten())
}

/// Checks `start` and up to 2 parent directories for a `.git/config` `[remote "origin"]` URL.
fn git_remote_link(start: &Path) -> Option<String> {
    let mut dir = Some(start);
    for _ in 0..3 {
        let current = dir?;
        let config = current.join(".git/config");
        if std::fs::metadata(&config).ok().is_some_and(|m| m.is_file() && m.len() <= (1 << 20)) {
            if let Ok(text) = std::fs::read_to_string(&config) {
                let mut in_origin = false;
                for raw in text.lines() {
                    let line = raw.trim();
                    if line.starts_with('[') && line.ends_with(']') {
                        in_origin = line[1..line.len() - 1]
                            .trim()
                            .split_once(char::is_whitespace)
                            .is_some_and(|(s, sub)| s.eq_ignore_ascii_case("remote") && sub.trim() == "\"origin\"");
                    } else if let Some((k, v)) = in_origin.then(|| line.split_once('=')).flatten() {
                        let url = v.trim().trim_matches('"');
                        if k.trim().eq_ignore_ascii_case("url") && !url.is_empty() {
                            if let Some(found) = normalized_link(url, false) {
                                return Some(found);
                            }
                        }
                    }
                }
            }
        }
        dir = current.parent();
    }
    None
}

/// Splits optional `---` YAML frontmatter from the remaining markdown body.
fn split_frontmatter(text: &str) -> (Option<&str>, &str) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.split_inclusive('\n');
    let Some(first) = lines.next().filter(|l| l.trim() == "---") else { return (None, text) };
    let (mut offset, start) = (first.len(), first.len());
    for line in lines {
        if line.trim() == "---" {
            return (Some(&text[start..offset]), &text[offset + line.len()..]);
        }
        offset += line.len();
    }
    (None, text)
}

fn clip_body(text: &str, limit: usize) -> Option<String> {
    let norm = text.replace("\r\n", "\n");
    let t = norm.trim();
    (!t.is_empty()).then(|| if t.chars().count() <= limit { t.to_owned() } else { format!("{}…", t.chars().take(limit).collect::<String>().trim_end()) })
}

struct SkillScan {
    include_content: bool,
    git_cache: HashMap<PathBuf, Option<String>>,
    skills: Vec<Skill>,
    seen: HashSet<(Option<String>, String)>,
}

impl SkillScan {
    fn git_link(&mut self, dir: &Path) -> Option<String> {
        if let Some(found) = self.git_cache.get(dir) {
            return found.clone();
        }
        let found = git_remote_link(dir);
        self.git_cache.insert(dir.to_path_buf(), found.clone());
        found
    }

    fn push(&mut self, mut skill: Skill, plugin: Option<&PluginFolder>) {
        if let Some(p) = plugin {
            skill.from = Some(p.name.clone());
            skill.author = skill.author.or_else(|| p.author.clone());
            skill.link = skill.link.or_else(|| p.link.clone());
        }
        if self.seen.insert((skill.kind.clone(), skill.name.to_lowercase())) {
            self.skills.push(skill);
        }
    }

    fn gather(&mut self, folder: &Path, deeper: usize, prefix: &str, commands: bool, plugin: Option<&PluginFolder>) {
        let Ok(entries) = std::fs::read_dir(folder) else { return };
        let mut entries: Vec<_> = entries.filter_map(Result::ok).collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            if self.skills.len() >= MOST {
                break;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            if !commands {
                if !path.is_dir() {
                    continue;
                }
                let file = path.join("SKILL.md");
                if std::fs::metadata(&file).ok().is_some_and(|m| m.is_file() && m.len() <= (1 << 20)) {
                    if let Ok(text) = std::fs::read_to_string(&file) {
                        let s = skill_in_inner(&text, &name, Some(&file), self.include_content, Some(self));
                        self.push(s, plugin);
                        continue;
                    }
                }
                // A folder of skills in the folder: the ones a CLI brings, or the ones synced from an account.
                if deeper > 0 {
                    self.gather(&path, deeper - 1, "", false, plugin);
                }
            } else if path.is_dir() {
                if deeper > 0 {
                    let next = if prefix.is_empty() { name } else { format!("{prefix}:{name}") };
                    self.gather(&path, deeper - 1, &next, true, plugin);
                }
            } else if path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("md"))
                && std::fs::metadata(&path).ok().is_some_and(|m| m.is_file() && m.len() <= (1 << 20))
            {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(&name);
                    let fallback = if prefix.is_empty() { stem.to_owned() } else { format!("{prefix}:{stem}") };
                    let mut s = skill_in_inner(&text, &fallback, Some(&path), self.include_content, Some(self));
                    s.kind = Some("command".to_owned());
                    self.push(s, plugin);
                }
            }
        }
    }
}

/// Discovers skills and commands from user folders and installed, enabled plugin folders, deduplicated by `(kind, name)`.
#[cfg(test)]
fn discover_skills(skill_folders: &[PathBuf], command_folders: &[PathBuf], plugin_folders: &[PluginFolder]) -> Vec<Skill> {
    discover_skills_inner(skill_folders, command_folders, plugin_folders, true)
}

fn discover_skills_inner(skill_folders: &[PathBuf], command_folders: &[PathBuf], plugin_folders: &[PluginFolder], include_content: bool) -> Vec<Skill> {
    let mut scan = SkillScan { include_content, git_cache: HashMap::new(), skills: Vec::new(), seen: HashSet::new() };
    for f in skill_folders {
        scan.gather(f, 1, "", false, None);
    }
    for f in command_folders {
        scan.gather(f, 1, "", true, None);
    }
    for p in plugin_folders {
        scan.gather(&p.folder.join("skills"), 1, "", false, Some(p));
        scan.gather(&p.folder.join("commands"), 1, "", true, Some(p));
    }
    scan.skills.sort_by(|a, b| (a.name.to_lowercase(), a.kind.as_deref()).cmp(&(b.name.to_lowercase(), b.kind.as_deref())));
    scan.skills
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

fn skill_in_inner(text: &str, folder: &str, path: Option<&Path>, include_content: bool, scan: Option<&mut SkillScan>) -> Skill {
    fn strip_quotes(s: &str) -> &str {
        let s = s.trim();
        ['"', '\''].iter().find_map(|q| s.strip_prefix(*q)?.strip_suffix(*q)).unwrap_or(s).trim()
    }
    let (head, body) = split_frontmatter(text);
    let (mut name, mut description) = (None, None);
    let (mut authors, mut links): ([Option<String>; 4], [Option<String>; 5]) = Default::default();
    if let Some(head) = head {
        let lines: Vec<&str> = head.lines().collect();
        let mut at = 0;
        while at < lines.len() {
            let line = lines[at];
            at += 1;
            let Some((key, raw_val)) = line.split_once(':').filter(|_| !line.starts_with([' ', '\t'])) else { continue };
            let (key, raw_trimmed) = (key.trim(), raw_val.trim());
            let (mut nested, mut value) = (Vec::new(), raw_trimmed.to_owned());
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
            let value = strip_quotes(&value);
            let sub = |keys: &[&str]| {
                raw_trimmed
                    .is_empty()
                    .then(|| {
                        nested.iter().find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            keys.contains(&k.trim()).then(|| strip_quotes(v)).filter(|v| !v.is_empty()).map(str::to_owned)
                        })
                    })
                    .flatten()
            };
            if key == "name" && !value.is_empty() {
                name = Some(clip(value, 80));
            } else if key == "description" && !value.is_empty() {
                description = Some(about(value));
            } else if let Some(idx) = ["author", "developer", "creator", "owner"].iter().position(|k| *k == key) {
                let v = sub(&["name"]).unwrap_or_else(|| value.to_owned());
                if !v.is_empty() {
                    authors[idx] = Some(clip(&v, 80));
                }
            } else if let Some((idx, (_, nested_ok, owner_repo))) =
                [("homepage", false, false), ("repository", true, true), ("source", true, true), ("url", false, false), ("github", false, true)]
                    .iter()
                    .enumerate()
                    .find(|(_, (k, _, _))| *k == key)
            {
                let v = if *nested_ok { sub(&["url", "repo"]).unwrap_or_else(|| value.to_owned()) } else { value.to_owned() };
                links[idx] = normalized_link(&v, *owner_repo);
            }
        }
    }
    let link = links.into_iter().flatten().next().or_else(|| {
        let dir = path?.parent()?;
        match scan {
            Some(s) => s.git_link(dir),
            None => git_remote_link(dir),
        }
    });
    Skill {
        name: name.unwrap_or_else(|| clip(folder, 80)),
        description,
        author: authors.into_iter().flatten().next(),
        link,
        path: path.map(|p| p.display().to_string()),
        content: include_content.then(|| clip_body(body, SKILL_CONTENT)).flatten(),
        from: None,
        kind: Some("skill".to_owned()),
    }
}

// ---------------------------------------------------------------------------
// Extension changes (table-driven via `cli(id).extensions`)
// ---------------------------------------------------------------------------

fn word(text: &str) -> bool {
    text.len() <= 100
        && text.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && text.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// A plugin as a CLI's command takes it: `formatter` or `formatter@acme`. A name is checked before it goes on a
/// command line, whoever it comes from: a marketplace is somebody's list.
fn plugin_id(text: &str) -> bool {
    let (name, market) = text.split_once('@').map_or((text, None), |(n, m)| (n, Some(m)));
    word(name) && market.is_none_or(word)
}

/// A command as it is typed, in its words: quotes keep a word with spaces in it together.
fn words(line: &str) -> Result<Vec<String>, String> {
    let (mut out, mut cur, mut open, mut quote) = (Vec::new(), String::new(), false, None);
    for ch in line.chars() {
        match quote {
            Some(end) if ch == end => quote = None,
            Some(_) => cur.push(ch),
            None if ch == '"' || ch == '\'' => {
                (quote, open) = (Some(ch), true);
            }
            None if ch.is_whitespace() => {
                if open {
                    out.push(std::mem::take(&mut cur));
                    open = false;
                }
            }
            None => {
                cur.push(ch);
                open = true;
            }
        }
    }
    if quote.is_some() {
        return Err("The command has a quote that is never closed.".to_owned());
    }
    if open {
        out.push(cur);
    }
    Ok(out)
}

/// The CLI's own command for one change.
fn arguments(id: ProviderId, kind: ExtensionKind, action: ExtensionAction, name: &str, target: Option<&str>) -> Result<Vec<String>, String> {
    use ExtensionAction::{Disable, Enable, Install, Remove};
    let (row, ext, name) = (cli(id), &cli(id).extensions, name.trim());
    let cannot = || format!("{} has no command for that.", row.name);
    let line = |ws: &[&str]| ws.iter().map(|w| (*w).to_owned()).collect::<Vec<String>>();
    if ext.plugins.is_empty() {
        return Err(cannot());
    }
    match kind {
        ExtensionKind::Plugin => {
            if !plugin_id(name) {
                return Err("A plugin is named in letters, digits, dots and dashes, with its marketplace after an @.".to_owned());
            }
            let verb = match action {
                Install => ext.install,
                Remove => ext.remove,
                Enable if ext.switches_plugins => "enable",
                Disable if ext.switches_plugins => "disable",
                Enable | Disable => return Err(cannot()),
            };
            let mut args = line(&["plugin", verb, name]);
            if ext.plugin_json_flag {
                args.push("--json".to_owned());
            }
            if ext.plugin_trust_flag && action == Install {
                args.push("--trust".to_owned());
            }
            Ok(args)
        }
        ExtensionKind::Connector => {
            if !word(name) {
                return Err("Name the connector in letters, digits, dots and dashes.".to_owned());
            }
            match action {
                Remove => Ok(line(&["mcp", "remove", name])),
                Enable if ext.switches_connectors => Ok(line(&["mcp", "enable", name])),
                Disable if ext.switches_connectors => Ok(line(&["mcp", "disable", name])),
                Install => {
                    let target = target.map(str::trim).filter(|t| !t.is_empty()).ok_or("Give the connector its address or its command.")?;
                    if is_address(target) {
                        if target.chars().any(char::is_whitespace) {
                            return Err("An address has no spaces in it.".to_owned());
                        }
                        let mut args = line(ext.mcp_add_http_prefix);
                        args.push(name.to_owned());
                        if let Some(flag) = ext.mcp_add_http_url_flag {
                            args.push(flag.to_owned());
                        }
                        args.push(target.to_owned());
                        return Ok(args);
                    }
                    let command = words(target)?;
                    if command.first().is_none_or(|p| p.starts_with('-')) {
                        return Err("A command starts with the program to run.".to_owned());
                    }
                    let mut args = line(ext.mcp_add_stdio_prefix);
                    args.extend([name.to_owned(), "--".to_owned()]);
                    args.extend(command);
                    Ok(args)
                }
                Enable | Disable => Err(cannot()),
            }
        }
    }
}

/// How a change went. Claude Code ends what it prints with a line of JSON that says so, and counts a plugin that
/// is already as asked as a failure, which it is not.
fn outcome(said: &Said) -> Result<(), String> {
    let report = said.out.lines().rev().find_map(|l| serde_json::from_str::<Value>(l.trim()).ok()).filter(|r| r["outcome"].is_string());
    match report {
        Some(r) if r["outcome"] == "ok" || r["alreadyInGoalState"] == true => Ok(()),
        Some(r) => Err(text_at(&r, &["message"]).map(|m| clip(m, 600)).unwrap_or_else(|| said.reason())),
        None if said.ok => Ok(()),
        None => Err(said.reason()),
    }
}

/// Makes one change with the CLI's own command: a plugin installed, removed or switched, a connector added, removed
/// or switched. `name` is the plugin or the connector.
pub async fn change(id: ProviderId, paths: &Paths, kind: ExtensionKind, action: ExtensionAction, name: &str, target: Option<&str>) -> Result<(), String> {
    let row = cli(id);
    let program = paths.find(row.cli).ok_or_else(|| format!("{} is not installed.", row.name))?;
    let args = arguments(id, kind, action, name, target)?;
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let said = say(paths, &program, &arg_refs, Some(CHANGE)).await.map_err(|why| format!("{} could not do that: {why}", row.name))?;
    outcome(&said).map_err(|why| format!("{} could not do that: {why}", row.name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
        assert_eq!(
            plugins.iter().map(|p| (p.name.as_str(), p.installed, p.enabled)).collect::<Vec<_>>(),
            [("git-tools", true, true), ("lint", true, false), ("vercel", false, false),]
        );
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
}
