//! Managed Playwright browser discovery, Chromium download, and Claude MCP config generation.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};

use super::run::{bridge_binary, BridgeEnv, ComputerEnv, Paths, Running, COMPUTER_MCP_NAME, UMBRATIC_MCP_NAME};
use crate::model::Browser;

/// The MCP server name Umbratic uses for managed Playwright browser access so it never collides with a user's own
/// manually-configured `playwright` connector.
pub const BROWSER_MCP_NAME: &str = "umbratic_browser";

/// The one version of Microsoft's Playwright MCP server Umbratic runs, so the browser it needs stays the same.
pub(crate) const PLAYWRIGHT_MCP: &str = "@playwright/mcp@0.0.87";

/// Chromium's folder in Playwright's cache for `PLAYWRIGHT_MCP`: what its `install-browser --dry-run
/// chromium-headless-shell` names. It is Chrome's headless shell: the server always runs headless, and the shell is
/// half the size of the whole Chrome for Testing.
pub(crate) const CHROMIUM_FOLDER: &str = "chromium_headless_shell-1259";

/// About how many megabytes downloading Chromium takes on this computer.
pub const CHROMIUM_MEGABYTES: u32 = if cfg!(windows) {
    135
} else if cfg!(target_os = "macos") {
    if cfg!(target_arch = "aarch64") {
        110
    } else {
        120
    }
} else {
    140
};

/// A command and its arguments.
pub type McpCommand = (String, Vec<String>);

/// The possible executable paths for `browser` on `os`, checked in order.
fn browser_paths_on(browser: Browser, os: &str, env: &impl Fn(&str) -> Option<String>) -> Vec<String> {
    let mut paths = Vec::new();
    match os {
        "macos" => {
            let suffix = match browser {
                Browser::Chrome => "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
                Browser::Edge => "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
                Browser::Chromium => return paths,
            };
            paths.push(suffix.to_owned());
            if let Some(home) = env("HOME").filter(|h| !h.is_empty()) {
                paths.push(format!("{home}{suffix}"));
            }
        }
        "windows" => {
            let suffix = match browser {
                Browser::Chrome => "\\Google\\Chrome\\Application\\chrome.exe",
                Browser::Edge => "\\Microsoft\\Edge\\Application\\msedge.exe",
                Browser::Chromium => return paths,
            };
            let drive = env("HOMEDRIVE");
            for prefix in ["LOCALAPPDATA", "PROGRAMFILES", "PROGRAMFILES(X86)"]
                .into_iter()
                .filter_map(env)
                .chain(drive.iter().flat_map(|d| [format!("{d}\\Program Files"), format!("{d}\\Program Files (x86)")]))
            {
                paths.push(format!("{prefix}{suffix}"));
            }
        }
        _ => {
            let (fixed, names): (&str, &[&str]) = match browser {
                Browser::Chrome => ("/opt/google/chrome/chrome", &["google-chrome", "google-chrome-stable"]),
                Browser::Edge => ("/opt/microsoft/msedge/msedge", &["microsoft-edge", "microsoft-edge-stable"]),
                Browser::Chromium => return paths,
            };
            paths.push(fixed.to_owned());
            if let Some(path) = env("PATH") {
                for dir in path.split(':').filter(|d| !d.is_empty()) {
                    for name in names {
                        paths.push(format!("{dir}/{name}"));
                    }
                }
            }
        }
    }
    paths
}

/// Which of Google Chrome and Microsoft Edge there are, looked for where Playwright looks (`_createChromiumChannel` in
/// playwright-core's `coreBundle.js`): `os` is `std::env::consts::OS`, `env` reads a variable and `exists` says whether
/// a file is there.
pub(crate) fn browsers_on(os: &str, env: impl Fn(&str) -> Option<String>, exists: impl Fn(&str) -> bool) -> Vec<Browser> {
    [Browser::Chrome, Browser::Edge]
        .into_iter()
        .filter(|browser| {
            let mut candidates = browser_paths_on(*browser, os, &env);
            if os != "windows" {
                candidates.truncate(1);
            }
            candidates.iter().any(|path| exists(path))
        })
        .collect()
}

/// The program file for `browser` on this computer, checking standard install locations and `PATH` on Linux.
pub fn browser_program(browser: Browser) -> Option<PathBuf> {
    browser_paths_on(browser, std::env::consts::OS, &|name| std::env::var(name).ok()).into_iter().map(PathBuf::from).find(|path| path.is_file())
}

/// Google Chrome and Microsoft Edge, those this computer has.
pub fn installed_browsers() -> Vec<Browser> {
    browsers_on(std::env::consts::OS, |name| std::env::var(name).ok(), |path| Path::new(path).is_file())
}

/// The browser agents use: the one `chosen` when it is there, else Google Chrome, else Microsoft Edge, else Chromium.
/// `installed` is what `installed_browsers` says.
pub fn browser_in_effect(chosen: Option<Browser>, installed: &[Browser]) -> Browser {
    match chosen {
        Some(Browser::Chromium) => Browser::Chromium,
        Some(browser) if installed.contains(&browser) => browser,
        _ => [Browser::Chrome, Browser::Edge].into_iter().find(|b| installed.contains(b)).unwrap_or(Browser::Chromium),
    }
}

/// Where Playwright keeps the browsers it downloads, as it decides (`registryDirectory` in playwright-core): the
/// `PLAYWRIGHT_BROWSERS_PATH` folder, else its cache under the person's caches folder.
pub(crate) fn playwright_browsers_on(os: &str, env: impl Fn(&str) -> Option<String>) -> PathBuf {
    let set = |name: &str| env(name).filter(|value| !value.is_empty());
    if let Some(path) = set("PLAYWRIGHT_BROWSERS_PATH").filter(|path| path != "0") {
        return PathBuf::from(path);
    }
    let home = || PathBuf::from(set(if os == "windows" { "USERPROFILE" } else { "HOME" }).unwrap_or_default());
    let caches = match os {
        "macos" => home().join("Library").join("Caches"),
        "windows" => set("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| home().join("AppData").join("Local")),
        _ => set("XDG_CACHE_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".cache")),
    };
    caches.join("ms-playwright")
}

/// Where Playwright keeps the browsers it downloads on this computer.
pub fn playwright_browsers() -> PathBuf {
    playwright_browsers_on(std::env::consts::OS, |name| std::env::var(name).ok())
}

/// Chromium's program in `browsers`, once its download finished. Playwright marks a finished one with an
/// `INSTALLATION_COMPLETE` file. A Mac may have either build, by the processor Node.js saw.
pub fn chromium_in(browsers: &Path) -> Option<PathBuf> {
    let folder = browsers.join(CHROMIUM_FOLDER);
    if !folder.join("INSTALLATION_COMPLETE").is_file() {
        return None;
    }
    let builds: &[(&str, &str)] = if cfg!(windows) {
        &[("chrome-headless-shell-win64", "chrome-headless-shell.exe")]
    } else if cfg!(target_os = "macos") {
        &[("chrome-headless-shell-mac-arm64", "chrome-headless-shell"), ("chrome-headless-shell-mac-x64", "chrome-headless-shell")]
    } else {
        &[("chrome-headless-shell-linux64", "chrome-headless-shell"), ("chrome-headless-shell-linux-arm64", "chrome-headless-shell")]
    };
    builds.iter().map(|(build, program)| folder.join(build).join(program)).find(|program| program.is_file())
}

/// The command and arguments that start Microsoft's Playwright MCP server with `browser`, in headless isolated mode
/// so parallel workers do not collide on a shared browser profile or steal desktop focus. Chromium is the program
/// `chromium_in` found.
pub(crate) fn browser_command(browser: Browser, chromium: &Path, windows: bool) -> McpCommand {
    let chromium = chromium.display().to_string();
    let mut server = vec!["-y", PLAYWRIGHT_MCP, "--headless", "--isolated"];
    match browser {
        Browser::Chrome => {}
        Browser::Edge => server.extend(["--browser", "msedge"]),
        Browser::Chromium => server.extend(["--browser", "chromium", "--executable-path", &chromium]),
    }
    let server = server.into_iter().map(str::to_owned);
    if windows {
        ("cmd".to_owned(), ["/c", "npx"].map(str::to_owned).into_iter().chain(server).collect())
    } else {
        ("npx".to_owned(), server.collect())
    }
}

/// The command that starts the Playwright MCP server with `browser`, or None while it cannot start: Chromium not
/// downloaded into `browsers`. An agent is never handed browser tools that cannot start.
pub fn playwright_mcp_command(browser: Browser, browsers: &Path) -> Option<McpCommand> {
    match browser {
        Browser::Chromium => chromium_in(browsers).map(|chromium| browser_command(browser, &chromium, cfg!(windows))),
        Browser::Chrome | Browser::Edge => Some(browser_command(browser, Path::new(""), cfg!(windows))),
    }
}

/// How far a line Playwright's installer prints says its download has got: "|■■■■    |  40% of 102.6 MiB".
pub(crate) fn download_percent(line: &str) -> Option<u8> {
    let (before, _) = line.split_once("% of ")?;
    before.rsplit(|c: char| !c.is_ascii_digit()).next()?.parse().ok().filter(|&p| p <= 100)
}

/// Why a line Playwright's installer prints says it failed: "Error: Download failed: … URL: …".
pub(crate) fn download_failure(line: &str) -> Option<String> {
    let reason = line.trim().strip_prefix("Error: ")?;
    Some(reason.split(" URL: ").next().unwrap_or(reason).trim_end_matches('.').to_owned())
}

/// Downloads Chromium into `browsers` with the installer of the very server version Umbratic runs, telling
/// `progress` how far it has got, in percent. When it fails, the installer's own reason is why.
pub async fn download_chromium(paths: &Paths, browsers: &Path, mut progress: impl FnMut(u8)) -> Result<(), String> {
    let npx = paths.find("npx").ok_or_else(|| "Chromium could not be downloaded: Node.js is not installed on this computer.".to_owned())?;
    let mut command = paths.command(&npx);
    command.args(["-y", PLAYWRIGHT_MCP, "install-browser", "chromium-headless-shell"]).env("PLAYWRIGHT_BROWSERS_PATH", browsers);
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn().map_err(|error| format!("Chromium could not be downloaded: {error}."))?;
    let running = Running::of(&child);
    let mut said = BufReader::new(child.stdout.take().expect("stdout is piped")).lines();
    let mut errors = BufReader::new(child.stderr.take().expect("stderr is piped")).lines();
    let mut most = 0;
    // How far it got is on stdout; why a try failed on stderr, and that it gave up on stdout.
    let read = async {
        let out = async {
            let mut why = None;
            while let Ok(Some(line)) = said.next_line().await {
                // After Chromium comes FFmpeg, a far smaller download whose own count starts again from nothing.
                if let Some(percent) = download_percent(&line).filter(|&p| p > most) {
                    most = percent;
                    progress(percent);
                }
                why = why.or_else(|| download_failure(&line));
            }
            why
        };
        let err = async {
            let mut why = None;
            while let Ok(Some(line)) = errors.next_line().await {
                why = why.or_else(|| download_failure(&line));
            }
            why
        };
        let (out, err) = tokio::join!(out, err);
        (child.wait().await, err.or(out))
    };
    let (status, why) =
        tokio::time::timeout(Duration::from_secs(1800), read).await.map_err(|_| "Chromium could not be downloaded: it took too long.".to_owned())?;
    running.ended();
    match status {
        Ok(status) if status.success() && chromium_in(browsers).is_some() => Ok(()),
        Ok(status) => Err(format!("Chromium could not be downloaded: {}.", why.unwrap_or_else(|| format!("the download ended with {status}")))),
        Err(error) => Err(format!("Chromium could not be downloaded: {error}.")),
    }
}

/// Ensures a single Claude `--mcp-config` file exists inside Umbratic's data folder for the requested
/// combination of Umbratic-managed MCP servers (browser, Direct/lead bridge, and/or background computer use).
pub fn ensure_claude_mcp_config(
    data_dir: &Path,
    browser: Option<&McpCommand>,
    bridge: Option<BridgeEnv<'_>>,
    computer: Option<ComputerEnv<'_>>,
) -> Result<Option<PathBuf>, String> {
    let filename = match (browser.is_some(), bridge.is_some(), computer.is_some()) {
        (false, false, false) => return Ok(None),
        (true, false, false) => "playwright-mcp.json",
        (false, true, false) => "umbratic-mcp.json",
        (true, true, false) => "direct-mcp.json",
        (false, false, true) => "computer-mcp.json",
        (true, false, true) => "browser-computer-mcp.json",
        (false, true, true) => "umbratic-computer-mcp.json",
        (true, true, true) => "direct-computer-mcp.json",
    };
    let path = data_dir.join(filename);
    let mut servers = serde_json::Map::new();
    if let Some((command, args)) = browser {
        servers.insert(BROWSER_MCP_NAME.to_owned(), json!({ "command": command, "args": args }));
    }
    if bridge.is_some() {
        servers.insert(UMBRATIC_MCP_NAME.to_owned(), json!({ "command": bridge_binary()?, "args": ["--mcp-bridge"] }));
    }
    if computer.is_some() {
        servers.insert(COMPUTER_MCP_NAME.to_owned(), json!({ "command": bridge_binary()?, "args": ["--mcp-computer"] }));
    }
    let text = serde_json::to_string_pretty(&json!({ "mcpServers": Value::Object(servers) })).map_err(|e| e.to_string())?;
    if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
        std::fs::write(&path, text).map_err(|e| format!("Could not write MCP config {}: {e}.", path.display()))?;
    }
    Ok(Some(path))
}
