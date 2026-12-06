//! What a CLI has beyond its own tools: plugins, connectors (its MCP servers) and skills.
//!
//! All of it is the CLI's own. A plugin or a connector is listed and changed by the CLI's own `plugin` and `mcp`
//! commands, for the person on this computer and not for one folder. Where a CLI has no command that lists a thing,
//! the file its maker documents is read: Antigravity's connectors, and every CLI's skill folders. Which plugins
//! there are is never written here: a CLI's marketplaces say, and what they say is what is shown. Umbratic writes
//! none of it down, and never reads out what a connector signs in with: its headers and its environment.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use super::{clip, clip_end, facts, home, strip_ansi, Paths};
use crate::model::{Connector, ExtensionAction, ExtensionKind, Extensions, Plugin, ProviderId, Skill};

/// A list may wait for the CLI to ask each connector whether it answers.
const LIST: Duration = Duration::from_secs(45);
/// An install downloads the plugin.
const CHANGE: Duration = Duration::from_secs(180);
/// Bringing the marketplaces up to date is not waited for longer: what the CLI already has of them is shown.
const REFRESH: Duration = Duration::from_secs(20);
const MOST: usize = 600;
const WORDS: usize = 300;
/// How many of the plugins a CLI's marketplaces offer its page starts with. A marketplace can offer thousands.
const FIRST: usize = 40;
const CATALOGUE: usize = 20_000;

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
    /// The skill folders in the person's home.
    skills: &'static [&'static str],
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
            skills: &[".claude/skills"],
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
            skills: &[".agents/skills", ".codex/skills"],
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
            skills: &[".gemini/config/skills", ".gemini/antigravity-cli/skills", ".gemini/skills"],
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
            skills: &[".grok/skills", ".agents/skills"],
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

/// Runs one of the CLI's own commands to its end, in the person's home so that no folder's settings come into it.
async fn say(paths: &Paths, program: &Path, arguments: &[&str], limit: Duration) -> Result<Said, String> {
    let mut command = paths.command(program);
    command.args(arguments).current_dir(home()).env("NO_COLOR", "1");
    match tokio::time::timeout(limit, command.output()).await {
        Err(_) => Err("it did not answer in time.".to_owned()),
        Ok(Err(error)) => Err(format!("it could not be started: {error}.")),
        Ok(Ok(output)) => Ok(Said {
            ok: output.status.success(),
            out: strip_ansi(&String::from_utf8_lossy(&output.stdout)),
            err: strip_ansi(&String::from_utf8_lossy(&output.stderr)),
        }),
    }
}

/// What a CLI listed: what its page starts with, and every plugin, for a search to look through.
pub struct Listed {
    pub shown: Extensions,
    pub plugins: Vec<Plugin>,
}

/// Everything the CLI lists, asked for at once. With `refresh`, the CLI first brings its copy of its marketplaces up
/// to date, and one whose marketplaces then offer nothing because it knows none yet is given its maker's own: both
/// are what the CLI does for itself when it is open in a terminal, which a CLI that only works in a team never is.
pub async fn list(id: ProviderId, paths: &Paths, refresh: bool) -> Result<Listed, String> {
    let facts = facts(id);
    let ways = ways(id);
    let program = paths.find(facts.cli).ok_or_else(|| format!("{} is not installed.", facts.name))?;
    let offered = async {
        if let Some(arguments) = ways.refresh.filter(|_| refresh) {
            // Offline, or a marketplace that is gone: what the CLI has is listed all the same.
            let _ = say(paths, &program, arguments, REFRESH).await;
        }
        let mut listed = plugins(id, paths, &program).await;
        if refresh && listed.1.is_none() && listed.0.iter().all(|plugin| plugin.installed) && add_marketplace(id, paths, &program).await {
            listed = plugins(id, paths, &program).await;
        }
        listed
    };
    let ((plugins, plugins_error), (connectors, connectors_error)) = tokio::join!(offered, connectors(id, paths, &program));
    let home = home();
    let folders: Vec<PathBuf> = ways.skills.iter().map(|folder| home.join(folder)).collect();
    // The installed ones lead the list.
    let offered = plugins.iter().filter(|plugin| !plugin.installed).count();
    let shown = plugins[..plugins.len() - offered + offered.min(FIRST)].to_vec();
    Ok(Listed {
        shown: Extensions {
            provider: id,
            plugins: shown,
            offered,
            plugins_error,
            connectors,
            connectors_error,
            skills: skills_in(&folders),
            switches_plugins: ways.switches_plugins,
            switches_connectors: ways.switches_connectors,
        },
        plugins,
    })
}

/// The first `most` of the plugins that match what was typed, in the CLI's own order, which puts the ones most used
/// first: those whose name starts with it, then those with it in their name, then those with it in what they are
/// for or where they come from. Every word typed has to be there, and with nothing typed they all match.
pub fn search(plugins: &[Plugin], query: &str, most: usize) -> Vec<Plugin> {
    let query = query.trim().to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    let mut found: Vec<(u8, &Plugin)> = plugins
        .iter()
        .filter_map(|plugin| {
            if words.is_empty() {
                return Some((0, plugin));
            }
            let name = plugin.name.to_lowercase();
            let rest = format!("{} {}", plugin.from.as_deref().unwrap_or_default(), plugin.description.as_deref().unwrap_or_default()).to_lowercase();
            if !words.iter().all(|word| name.contains(word) || rest.contains(word)) {
                return None;
            }
            let rank = if name.starts_with(&query) {
                0
            } else if words.iter().all(|word| name.contains(word)) {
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
    let known = say(paths, program, &["plugin", "marketplace", "list", "--json"], LIST).await.ok().filter(|said| said.ok).and_then(|said| json_in(&said.out));
    if !known.is_some_and(|known| known.as_array().is_some_and(Vec::is_empty)) {
        return false;
    }
    say(paths, program, &["plugin", "marketplace", "add", source], CHANGE).await.is_ok_and(|said| said.ok)
}

async fn plugins(id: ProviderId, paths: &Paths, program: &Path) -> (Vec<Plugin>, Option<String>) {
    let mut why = String::new();
    for arguments in ways(id).plugins {
        match say(paths, program, arguments, LIST).await {
            Ok(said) if said.ok => match json_in(&said.out) {
                Some(listed) => return (plugins_in(&listed), None),
                // "No plugins installed." is a list too.
                None if said.out.trim().is_empty() || said.out.trim_start().to_lowercase().starts_with("no ") => return (Vec::new(), None),
                None => why = "it listed them in a form Umbratic does not read.".to_owned(),
            },
            Ok(said) => why = said.reason(),
            Err(error) => why = error,
        }
    }
    (Vec::new(), Some(why))
}

/// The JSON in what a command printed, which may have a line of its own before it.
fn json_in(text: &str) -> Option<Value> {
    let text = text.trim();
    serde_json::from_str(text).ok().or_else(|| {
        let start = text.lines().position(|line| matches!(line.trim_start().chars().next(), Some('{' | '[')))?;
        serde_json::from_str(&text.lines().skip(start).collect::<Vec<_>>().join("\n")).ok()
    })
}

fn text_at<'a>(entry: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| entry[*key].as_str()).map(str::trim).filter(|text| !text.is_empty())
}

/// The plugins in a CLI's list. Claude Code and Codex print `{"installed": [...], "available": [...]}` or the
/// installed ones alone, Antigravity an array; an entry is named by `pluginId`, `id` or `name`.
fn plugins_in(listed: &Value) -> Vec<Plugin> {
    let none = Vec::new();
    let (installed, available) = match listed {
        Value::Array(entries) => (entries, &none),
        _ => (listed["installed"].as_array().unwrap_or(&none), listed["available"].as_array().unwrap_or(&none)),
    };
    let mut plugins: Vec<Plugin> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for (entry, there) in installed.iter().map(|entry| (entry, true)).chain(available.iter().map(|entry| (entry, false))) {
        let Some(id) = text_at(entry, &["pluginId", "id", "name"]) else { continue };
        // What is not a plugin's name is never put on a command line, so it is not offered. Claude Code also lists
        // what one run was started with and its skill folders, which are not installed or removed.
        if !plugin_id(id) || id.ends_with("@inline") || id.ends_with("@skills-dir") {
            continue;
        }
        let installed = entry["installed"].as_bool().unwrap_or(there);
        // Codex also lists what a marketplace names and does not let anyone install.
        if !installed && text_at(entry, &["installPolicy"]).is_some_and(|policy| policy.to_lowercase().replace(['_', '-', ' '], "") == "notavailable") {
            continue;
        }
        let (short, market) = id.split_once('@').map_or((id, None), |(short, market)| (short, Some(market)));
        let plugin = Plugin {
            id: id.to_owned(),
            name: text_at(entry, &["name"]).unwrap_or(short).to_owned(),
            from: text_at(entry, &["marketplaceName", "marketplace"]).or(market).map(str::to_owned),
            version: text_at(entry, &["version"]).filter(|version| *version != "unknown").map(str::to_owned),
            description: text_at(entry, &["description"]).map(|words| clip(words, WORDS)),
            installed,
            enabled: installed && entry["enabled"].as_bool().unwrap_or(true),
            // What came with the CLI or was synced from an account is not the person's to uninstall.
            removable: installed && !matches!(market, Some("builtin" | "synced")),
        };
        // Listed as installed and again as offered: one plugin, and the offer says what it is for.
        if let Some(known) = at.get(&plugin.id).map(|index| &mut plugins[*index]) {
            known.description = known.description.take().or(plugin.description);
            known.installed |= plugin.installed;
            known.enabled |= plugin.enabled;
            known.removable |= plugin.removable;
        } else if plugins.len() < CATALOGUE {
            at.insert(plugin.id.clone(), plugins.len());
            plugins.push(plugin);
        }
    }
    plugins.sort_by_key(|plugin| !plugin.installed);
    plugins
}

async fn connectors(id: ProviderId, paths: &Paths, program: &Path) -> (Vec<Connector>, Option<String>) {
    // Antigravity's list is for a person to read and its form is not written down; its file is.
    if id == ProviderId::Antigravity {
        return match std::fs::read_to_string(home().join(".gemini/config/mcp_config.json")) {
            Err(_) => (Vec::new(), None),
            Ok(text) if text.trim().is_empty() => (Vec::new(), None),
            Ok(text) => match serde_json::from_str::<Value>(&text) {
                Ok(listed) => (connectors_in(&listed), None),
                Err(_) => (Vec::new(), Some("its mcp_config.json could not be read.".to_owned())),
            },
        };
    }
    let json = id != ProviderId::Claude;
    let arguments: &[&str] = if json { &["mcp", "list", "--json"] } else { &["mcp", "list"] };
    match say(paths, program, arguments, LIST).await {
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

/// The skills in the CLI's own folders: a folder with a `SKILL.md`, which names it and says what it is for.
fn skills_in(folders: &[PathBuf]) -> Vec<Skill> {
    fn gather(folder: &Path, deeper: usize, skills: &mut Vec<Skill>) {
        let Ok(entries) = std::fs::read_dir(folder) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() || skills.len() >= MOST {
                continue;
            }
            match std::fs::read_to_string(path.join("SKILL.md")) {
                Ok(text) => skills.push(skill_in(&text, &entry.file_name().to_string_lossy())),
                // A folder of skills in the folder: the ones a CLI brings, or the ones synced from an account.
                Err(_) if deeper > 0 => gather(&path, deeper - 1, skills),
                Err(_) => {}
            }
        }
    }
    let mut skills = Vec::new();
    for folder in folders {
        gather(folder, 1, &mut skills);
    }
    skills.sort_by_key(|skill| skill.name.to_lowercase());
    skills.dedup_by(|skill, before| skill.name == before.name);
    skills
}

/// A skill from the head of its `SKILL.md`: `name` and `description` between two `---` lines.
fn skill_in(text: &str, folder: &str) -> Skill {
    let mut name = None;
    let mut description = None;
    let mut lines = text.lines();
    if lines.next().map(str::trim) == Some("---") {
        let head: Vec<&str> = lines.take_while(|line| line.trim() != "---").collect();
        let mut at = 0;
        while at < head.len() {
            let line = head[at];
            at += 1;
            let Some((key, value)) = line.split_once(':').filter(|_| !line.starts_with([' ', '\t'])) else { continue };
            let mut value = value.trim().to_owned();
            // A value written on the lines under its key.
            if matches!(value.as_str(), "" | ">" | "|" | ">-" | "|-" | ">+" | "|+") {
                value.clear();
                while at < head.len() && (head[at].starts_with([' ', '\t']) || head[at].trim().is_empty()) {
                    value.push_str(head[at].trim());
                    value.push(' ');
                    at += 1;
                }
            }
            let value = value.trim();
            let value = ['"', '\''].iter().find_map(|quote| value.strip_prefix(*quote)?.strip_suffix(*quote)).unwrap_or(value).trim();
            match key.trim() {
                "name" if !value.is_empty() => name = Some(clip(value, 80)),
                "description" if !value.is_empty() => description = Some(clip(value, WORDS)),
                _ => {}
            }
        }
    }
    Skill { name: name.unwrap_or_else(|| clip(folder, 80)), description }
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
    let said = say(paths, &program, &arguments, CHANGE).await.map_err(|why| format!("{} could not do that: {why}", facts.name))?;
    outcome(&said).map_err(|why| format!("{} could not do that: {why}", facts.name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_installed_plugins_come_first_and_an_offer_says_what_one_is_for() {
        let listed = json!({
            "installed": [
                {"id": "formatter@acme", "version": "1.2.0", "scope": "user", "enabled": false, "installPath": "/x"},
                {"id": "scratch@inline", "version": "unknown", "scope": "session", "enabled": true},
            ],
            "available": [
                {"pluginId": "formatter@acme", "name": "formatter", "marketplaceName": "acme", "description": "Formats on save.", "version": "1.2.0"},
                {"pluginId": "reviewer@acme", "name": "reviewer", "marketplaceName": "acme", "description": "Reviews a change.", "installCount": 12},
                {"pluginId": "--yes", "name": "trick", "marketplaceName": "acme"},
            ],
        });
        let plugins = plugins_in(&listed);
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
        assert_eq!(plugins_in(&listed).iter().map(|plugin| plugin.removable).collect::<Vec<_>>(), [false, false, true]);
    }

    #[test]
    fn a_search_looks_through_everything_the_marketplaces_offer() {
        let plugin = |name: &str, about: &str, installed: bool| Plugin {
            id: format!("{name}@directory"),
            name: name.to_owned(),
            from: Some("directory".to_owned()),
            version: None,
            description: Some(about.to_owned()),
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
        // Nothing typed is all of them, the installed one first, as far as was asked for.
        assert_eq!(names("")[..2], ["redesign-notes", "superpowers"]);
        assert_eq!((names("").len(), search(&plugins, "", 90).len(), search(&plugins, "", 5000).len()), (FIRST, 90, 104));
    }

    #[test]
    fn a_list_of_the_installed_plugins_alone_is_read_too() {
        // Codex says in each entry whether it is installed; Antigravity prints the installed ones as an array.
        let codex = json!({"installed": [], "available": [
            {"pluginId": "linear@openai", "name": "linear", "marketplaceName": "openai", "installed": true, "enabled": true, "version": "0.3.0"},
            {"pluginId": "figma@openai", "name": "figma", "marketplaceName": "openai", "installed": false, "enabled": false, "installPolicy": "AVAILABLE"},
            {"pluginId": "held@openai", "name": "held", "marketplaceName": "openai", "installed": false, "enabled": false, "installPolicy": "NOT_AVAILABLE"},
        ]});
        let plugins = plugins_in(&codex);
        assert!(plugins[0].installed && plugins[0].enabled && !plugins[1].installed);
        // What nobody may install is not offered.
        assert_eq!(plugins.len(), 2);
        let antigravity = json!([{"name": "firebase", "enabled": true, "version": "2.0.0", "source": "antigravity-plugins-official", "skills": ["deploy"]}]);
        let plugins = plugins_in(&antigravity);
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
        let skill = skill_in("---\nname: release-notes\ndescription: \"Writes the notes for a release.\"\nallowed-tools: Read\n---\n# Notes\n", "folder");
        assert_eq!((skill.name.as_str(), skill.description.as_deref()), ("release-notes", Some("Writes the notes for a release.")));
        let folded = skill_in("---\ndescription: >\n  Use when the person asks\n  for a diagram.\nmetadata:\n  name: inner\n---\n", "diagrams");
        assert_eq!((folded.name.as_str(), folded.description.as_deref()), ("diagrams", Some("Use when the person asks for a diagram.")));
        assert_eq!(skill_in("# No head\n", "plain"), Skill { name: "plain".to_owned(), description: None });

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
}
