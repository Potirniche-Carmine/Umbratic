//! This copy of Umbratic as it is installed: updating it with the install command (README.md, Install), and whether it
//! opens at login.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const LATEST: &str = "https://github.com/Potirniche-Carmine/Umbratic/releases/latest";
/// The install command itself, which checks what it downloads and replaces the app in one move.
const INSTALL: &str = "set -o pipefail; curl -fsSL https://umbratic.ai/install.sh | bash";

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

/// The executable this process was started from, links followed. Asked once, at the start: an update replaces it.
pub fn executable() -> PathBuf {
    std::env::current_exe().and_then(|exe| exe.canonicalize()).unwrap_or_default()
}

/// Installs the latest release over this copy: true when it did, and false when this is the latest already.
pub fn update(exe: &Path) -> Result<bool, String> {
    if exe != home().join(".local/lib/umbratic/umbratic") {
        return Err("This copy was not installed with the install command. Update it the way you installed it.".to_owned());
    }
    // Where the page of the latest release leads names its version, so the current one is not downloaded again.
    let page = run(Command::new("curl").args(["-fsSI", "--max-time", "20", "-o", "/dev/null", "-w", "%{redirect_url}", LATEST]))
        .map_err(|_| "Could not reach GitHub. Check your connection and try again.".to_owned())?;
    let latest = page.trim().rsplit('/').next().and_then(version).ok_or("GitHub returned no release. Try again later.")?;
    if version(env!("CARGO_PKG_VERSION")).is_some_and(|here| here >= latest) {
        return Ok(false);
    }
    run(Command::new("bash").args(["-c", INSTALL]).current_dir(home())).map(|_| true)
}

/// "v0.4.2" as numbers that compare.
fn version(tag: &str) -> Option<[u64; 3]> {
    let parts: Vec<u64> = tag.strip_prefix('v').unwrap_or(tag).split('.').map(|part| part.parse().ok()).collect::<Option<_>>()?;
    parts.try_into().ok()
}

/// Runs a command to its end: what it printed, or the last line it said went wrong.
fn run(command: &mut Command) -> Result<String, String> {
    let done = command.stdin(Stdio::null()).output().map_err(|error| format!("The update could not be started: {error}."))?;
    if done.status.success() {
        return Ok(String::from_utf8_lossy(&done.stdout).into_owned());
    }
    let said = String::from_utf8_lossy(&done.stderr).into_owned();
    Err(said.lines().rev().map(str::trim).find(|line| !line.is_empty()).unwrap_or("The update did not finish. Try again.").to_owned())
}

/// The entry desktops start at login (XDG autostart).
pub fn login_entry() -> PathBuf {
    let config = std::env::var_os("XDG_CONFIG_HOME").filter(|config| !config.is_empty()).map(PathBuf::from);
    config.unwrap_or_else(|| home().join(".config")).join("autostart/umbratic.desktop")
}

/// Whether Umbratic opens at login: its entry is there, and no desktop's own settings turned it off.
pub fn opens_at_login(entry: &Path) -> bool {
    let off = |line: &str| matches!(line.trim(), "Hidden=true" | "X-GNOME-Autostart-enabled=false");
    std::fs::read_to_string(entry).is_ok_and(|text| !text.lines().any(off))
}

/// Has Umbratic open at login, in the tray, or not.
pub fn open_at_login(entry: &Path, exe: &Path, on: bool) -> std::io::Result<()> {
    if !on {
        return match std::fs::remove_file(entry) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    }
    if let Some(folder) = entry.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let text = format!("[Desktop Entry]\nType=Application\nName=Umbratic\nExec={} --hidden\nIcon=umbratic\nTerminal=false\n", quoted(exe));
    std::fs::write(entry, text)
}

/// A path as an `Exec` key takes it: quoted, with what the desktop entry format reads specially escaped.
fn quoted(path: &Path) -> String {
    let mut out = String::from("\"");
    for letter in path.to_string_lossy().chars() {
        match letter {
            '"' | '`' | '$' => out.extend(["\\\\", &letter.to_string()]),
            '\\' => out.push_str("\\\\\\\\"),
            '%' => out.push_str("%%"),
            letter => out.push(letter),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_tag_compares_by_its_numbers() {
        assert_eq!(version("v0.4.10"), Some([0, 4, 10]));
        assert!(version("v0.4.10") > version("0.4.9"));
        assert_eq!(version("latest"), None);
        assert_eq!(version("v1.2"), None);
    }

    #[test]
    fn only_the_installed_copy_updates_itself() {
        assert!(update(Path::new("/usr/bin/umbratic")).unwrap_err().contains("the way you installed it"));
    }

    #[test]
    fn the_login_entry_comes_and_goes() {
        let folder = std::env::temp_dir().join(format!("umbratic-login-{}", std::process::id()));
        let entry = folder.join("autostart/umbratic.desktop");
        assert!(!opens_at_login(&entry));
        open_at_login(&entry, Path::new("/home/a b/umbratic"), true).unwrap();
        assert!(opens_at_login(&entry));
        assert!(std::fs::read_to_string(&entry).unwrap().contains("Exec=\"/home/a b/umbratic\" --hidden\n"));
        std::fs::write(&entry, "[Desktop Entry]\nHidden=true\n").unwrap();
        assert!(!opens_at_login(&entry));
        open_at_login(&entry, Path::new("/x"), false).unwrap();
        open_at_login(&entry, Path::new("/x"), false).unwrap();
        assert!(!entry.exists());
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
