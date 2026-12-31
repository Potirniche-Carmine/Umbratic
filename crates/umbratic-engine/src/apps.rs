//! Which app a command opens, for asking the person about it by its own name and icon.
//!
//! Both come from what is installed on this computer, never from the agent: it could call any program "Calculator".

use crate::model::AskApp;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The largest icon file sent along with a question.
const ICON_BYTES: u64 = 128 * 1024;

/// What the system says about a program.
#[derive(Debug, Default, PartialEq)]
struct Known {
    name: String,
    /// As a `data:` URL.
    icon: Option<String>,
    /// How many of the arguments belong to the app itself, such as `--writer` for LibreOffice Writer.
    own_args: usize,
    /// Installed where changing it takes an administrator, so its name can stand for it.
    installed: bool,
    /// Canonical path of the installed bundle (macOS) or executable (Linux/Windows).
    identity: PathBuf,
}

/// An app as the question shows it, together with its canonical installed identity when trusted.
#[derive(Debug, PartialEq)]
pub struct Described {
    pub app: AskApp,
    /// Canonical path of the installed bundle or program; `None` when not resolvable or user-writable.
    pub identity: Option<String>,
}

/// The app that `command` opens. `line` is the whole command as the person would read it: it goes along unless the
/// app's name already says everything.
pub fn describe(command: &str, args: &[String], env: &HashMap<String, String>, line: String) -> Described {
    let command = command.trim();
    // With a search path of the agent's own, a bare name can be any program.
    let own_path = env.keys().any(|name| name.eq_ignore_ascii_case("PATH")) && !Path::new(command).is_absolute();
    let known = if own_path { None } else { system::known(command, args) };
    match known {
        Some(known) => {
            let whole = known.installed && known.own_args == args.len() && env.is_empty();
            let identity = known.installed.then(|| known.identity.to_string_lossy().into_owned()).filter(|id| !id.is_empty());
            Described {
                app: AskApp { name: known.name, icon: known.icon, command: (!whole).then_some(line) },
                identity,
            }
        }
        None => Described {
            app: AskApp { name: file_name(command), icon: None, command: Some(line) },
            identity: None,
        },
    }
}

/// A question about an app that could not be looked up in time.
pub fn unknown(command: &str, line: String) -> Described {
    Described {
        app: AskApp { name: file_name(command.trim()), icon: None, command: Some(line) },
        identity: None,
    }
}

/// The app that owns an open desktop window, resolved from its process (`pid -> program -> bundle`), never from its
/// own title or claimed app name.
pub fn describe_window(pid: Option<u32>, fallback_app: &str, title: &str) -> Described {
    let fallback_name = if fallback_app.trim().is_empty() { title.trim() } else { fallback_app.trim() };
    let command = Some(title.trim().to_owned()).filter(|t| !t.is_empty());
    let known = pid.filter(|pid| *pid > 0).and_then(system::pid_program).and_then(|program| system::known(&program, &[]));
    match known {
        Some(known) => {
            let identity = known.installed.then(|| known.identity.to_string_lossy().into_owned()).filter(|id| !id.is_empty());
            let name = if known.installed { known.name } else { fallback_name.to_owned() };
            Described { app: AskApp { name, icon: known.icon, command }, identity }
        }
        None => Described { app: AskApp { name: fallback_name.to_owned(), icon: None, command }, identity: None },
    }
}

fn file_name(command: &str) -> String {
    Path::new(command).file_name().map_or_else(|| command.to_owned(), |name| name.to_string_lossy().into_owned())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn data_url(mime: &str, bytes: &[u8]) -> String {
    use base64::Engine as _;
    format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes))
}

/// The program a command starts: a path as it is, a bare name from the search path. A path relative to a folder is not
/// looked up.
#[cfg(any(target_os = "linux", windows))]
fn program(command: &str) -> Option<PathBuf> {
    let path = Path::new(command);
    if path.is_absolute() {
        return path.is_file().then(|| path.to_owned());
    }
    if path.components().count() != 1 {
        return None;
    }
    let names = if cfg!(windows) && path.extension().is_none() { vec![format!("{command}.exe")] } else { vec![command.to_owned()] };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|folder| folder.is_absolute())
        .flat_map(|folder| names.iter().map(move |name| folder.join(name)).collect::<Vec<_>>())
        .find(|path| path.is_file())
}

#[cfg(target_os = "linux")]
mod system {
    use super::*;

    pub(super) fn known(command: &str, args: &[String]) -> Option<Known> {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        let absolute = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|path| path.is_absolute());
        let mut data = vec![absolute("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"))];
        let shared = std::env::var_os("XDG_DATA_DIRS").filter(|dirs| !dirs.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
        data.extend(std::env::split_paths(&shared).filter(|path| path.is_absolute()));
        find(&super::program(command)?, args, &data)
    }

    /// The desktop entry in `data` that starts `program` with the first of `args`: of several, the one that says most.
    pub(super) fn find(program: &Path, args: &[String], data: &[PathBuf]) -> Option<Known> {
        let real = program.canonicalize().ok()?;
        let mut best: Option<(Entry, usize)> = None;
        for folder in data {
            let mut files: Vec<PathBuf> = std::fs::read_dir(folder.join("applications")).into_iter().flatten().flatten().map(|file| file.path()).collect();
            files.sort_unstable();
            for file in files.iter().filter(|file| file.extension().is_some_and(|end| end == "desktop")) {
                let Some(entry) = std::fs::read_to_string(file).ok().and_then(|text| Entry::read(&text)) else { continue };
                let Some((starts, own)) = entry.exec.split_first() else { continue };
                // The same name as well as the same file: one file can be many programs, told apart by name (snap, busybox).
                let same = Path::new(starts).file_name() == program.file_name()
                    && args.starts_with(own)
                    && super::program(starts).and_then(|path| path.canonicalize().ok()).is_some_and(|path| path == real);
                if same && best.as_ref().is_none_or(|(_, most)| own.len() > *most) {
                    let own = own.len();
                    best = Some((entry, own));
                }
            }
        }
        let (entry, own_args) = best?;
        let installed = ["/usr", "/opt", "/snap", "/var/lib"].iter().any(|root| real.starts_with(root));
        Some(Known { icon: icon(&entry.icon, data), name: entry.name, own_args, installed, identity: real })
    }

    pub(super) fn pid_program(pid: u32) -> Option<String> {
        let exe = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
        exe.is_absolute().then(|| exe.to_string_lossy().into_owned())
    }

    #[derive(Debug, Default)]
    struct Entry {
        name: String,
        icon: String,
        exec: Vec<String>,
    }

    impl Entry {
        fn read(text: &str) -> Option<Entry> {
            let mut entry = Entry::default();
            let main = text.lines().map(str::trim).skip_while(|line| *line != "[Desktop Entry]").skip(1).take_while(|line| !line.starts_with('['));
            for (key, value) in main.filter_map(|line| line.split_once('=')) {
                let value = value.trim();
                match key.trim() {
                    "Name" => entry.name = value.to_owned(),
                    "Icon" => entry.icon = value.to_owned(),
                    "Exec" => entry.exec = words(value),
                    "Hidden" | "NoDisplay" if value == "true" => return None,
                    _ => {}
                }
            }
            (!entry.name.is_empty()).then_some(entry)
        }
    }

    /// An `Exec` line's words, without the `%U` and the like that stand for what is opened.
    fn words(exec: &str) -> Vec<String> {
        let (mut words, mut word, mut quoted, mut any) = (Vec::new(), String::new(), false, false);
        let mut chars = exec.chars();
        while let Some(ch) = chars.next() {
            match ch {
                '"' => (quoted, any) = (!quoted, true),
                '\\' if quoted => word.extend(chars.next()),
                ' ' | '\t' if !quoted => {
                    if any || !word.is_empty() {
                        words.push(std::mem::take(&mut word));
                    }
                    any = false;
                }
                _ => word.push(ch),
            }
        }
        if any || !word.is_empty() {
            words.push(word);
        }
        words.retain(|word| !(word.len() == 2 && word.starts_with('%') && word != "%%"));
        words
    }

    /// A PNG before an SVG, which not every device that shows the question can draw.
    fn icon(name: &str, data: &[PathBuf]) -> Option<String> {
        if name.is_empty() {
            return None;
        }
        if Path::new(name).is_absolute() {
            return picture(Path::new(name));
        }
        let within = ["128x128", "96x96", "64x64", "256x256", "48x48", "512x512"]
            .map(|size| format!("icons/hicolor/{size}/apps/{name}.png"))
            .into_iter()
            .chain([format!("pixmaps/{name}.png"), format!("icons/hicolor/scalable/apps/{name}.svg"), format!("pixmaps/{name}.svg")]);
        within.flat_map(|path| data.iter().map(move |folder| folder.join(&path))).find_map(|path| picture(&path))
    }

    fn picture(path: &Path) -> Option<String> {
        let mime = match path.extension()?.to_str()? {
            "png" => "image/png",
            "svg" => "image/svg+xml",
            _ => return None,
        };
        let about = std::fs::metadata(path).ok()?;
        if !about.is_file() || about.len() > ICON_BYTES {
            return None;
        }
        Some(data_url(mime, &std::fs::read(path).ok()?))
    }
}

#[cfg(target_os = "macos")]
mod system {
    use super::*;

    pub(super) fn known(command: &str, _args: &[String]) -> Option<Known> {
        let bundle = bundle(command)?;
        let installed = ["/Applications", "/System"].iter().any(|root| bundle.starts_with(root));
        let name = bundle.file_stem()?.to_string_lossy().into_owned();
        Some(Known { name, icon: icon(&bundle), own_args: 0, installed, identity: bundle })
    }

    pub(super) fn pid_program(pid: u32) -> Option<String> {
        extern "C" {
            fn proc_pidpath(pid: libc::c_int, buffer: *mut libc::c_void, buffersize: u32) -> libc::c_int;
        }
        // `PROC_PIDPATHINFO_MAXSIZE` on macOS is 4096 bytes.
        let mut buf = vec![0u8; 4096];
        let len = unsafe { proc_pidpath(pid as libc::c_int, buf.as_mut_ptr().cast(), buf.len() as u32) };
        if len <= 0 {
            return None;
        }
        let path = String::from_utf8(buf[..len as usize].to_vec()).ok()?;
        Path::new(&path).is_absolute().then_some(path)
    }

    /// The app that `open -a` would find by name, or the one a path is of. Any other program inside an app is not that app.
    fn bundle(command: &str) -> Option<PathBuf> {
        let path = Path::new(command);
        if path.is_absolute() {
            let app = if path.extension().is_some_and(|end| end == "app") {
                path.to_owned()
            } else {
                let app = path.ancestors().find(|folder| folder.extension().is_some_and(|end| end == "app"))?.to_owned();
                let main = plist(&app, "CFBundleExecutable")?;
                (path == app.join("Contents/MacOS").join(main)).then_some(app)?
            };
            return app.canonicalize().ok().filter(|app| app.is_dir());
        }
        if path.components().count() != 1 {
            return None;
        }
        let name = format!("{}.app", command.strip_suffix(".app").unwrap_or(command));
        ["/Applications", "/System/Applications", "/System/Applications/Utilities", "/Applications/Utilities"]
            .iter()
            .map(|folder| Path::new(folder).join(&name))
            .find(|app| app.is_dir())
            .and_then(|app| app.canonicalize().ok())
    }

    fn plist(app: &Path, key: &str) -> Option<String> {
        let read = std::process::Command::new("/usr/bin/plutil")
            .args(["-extract", key, "raw", "-o", "-"])
            .arg(app.join("Contents/Info.plist"))
            .stdin(std::process::Stdio::null())
            .output()
            .ok()?;
        let value = String::from_utf8(read.stdout).ok()?.trim().to_owned();
        (read.status.success() && !value.is_empty()).then_some(value)
    }

    fn icon(app: &Path) -> Option<String> {
        let name = plist(app, "CFBundleIconFile")?;
        let file = app.join("Contents/Resources").join(format!("{}.icns", name.strip_suffix(".icns").unwrap_or(&name)));
        Some(data_url("image/png", icns_png(&std::fs::read(file).ok()?)?))
    }
}

/// The PNG inside an `.icns` file that suits a question best: 128 points, else the nearest there is.
#[cfg(any(target_os = "macos", test))]
fn icns_png(file: &[u8]) -> Option<&[u8]> {
    if file.get(..4)? != b"icns" {
        return None;
    }
    let mut pictures: HashMap<&[u8], &[u8]> = HashMap::new();
    let mut at = 8;
    while let Some(head) = file.get(at..at + 8) {
        let length = u32::from_be_bytes([head[4], head[5], head[6], head[7]]) as usize;
        let Some(picture) = at.checked_add(length).and_then(|end| file.get(at + 8..end)) else { break };
        if picture.starts_with(b"\x89PNG") && picture.len() as u64 <= ICON_BYTES {
            pictures.insert(&head[..4], picture);
        }
        at += length;
    }
    [b"ic07", b"ic12", b"ic13", b"ic08", b"ic11"].iter().find_map(|kind| pictures.get(kind.as_slice()).copied())
}

#[cfg(windows)]
mod system {
    use super::*;
    use std::os::windows::process::CommandExt;

    /// Its name and icon, as Windows reads them from the program's file.
    const READ: &str = "[Console]::OutputEncoding = [Text.Encoding]::UTF8; \
        $file = $env:UMBRATIC_APP; \
        (Get-Item -LiteralPath $file).VersionInfo.FileDescription; \
        Add-Type -AssemblyName System.Drawing; \
        $to = New-Object IO.MemoryStream; \
        [Drawing.Icon]::ExtractAssociatedIcon($file).ToBitmap().Save($to, [Drawing.Imaging.ImageFormat]::Png); \
        [Convert]::ToBase64String($to.ToArray())";

    pub(super) fn known(command: &str, _args: &[String]) -> Option<Known> {
        let program = super::program(command)?;
        let windows = PathBuf::from(std::env::var_os("SystemRoot")?);
        let powershell = windows.join("System32\\WindowsPowerShell\\v1.0\\powershell.exe");
        let read = std::process::Command::new(powershell)
            .args(["-NoProfile", "-NonInteractive", "-Command", READ])
            .env("UMBRATIC_APP", &program)
            .stdin(std::process::Stdio::null())
            .creation_flags(0x0800_0000)
            .output()
            .ok()?;
        let said = String::from_utf8_lossy(&read.stdout).into_owned();
        let mut lines = said.lines().map(str::trim);
        let described = lines.next().unwrap_or_default();
        let icon = lines.next().filter(|icon| !icon.is_empty() && icon.len() as u64 <= ICON_BYTES).map(|icon| format!("data:image/png;base64,{icon}"));
        // `..` in a path could lead out of the folder it starts with.
        let real = program.canonicalize().ok()?;
        let installed = ["ProgramFiles", "ProgramFiles(x86)", "SystemRoot"]
            .iter()
            .filter_map(|name| PathBuf::from(std::env::var_os(name)?).canonicalize().ok())
            .any(|root| real.starts_with(root));
        // Elsewhere, any program can describe itself as another: it goes by its file's name.
        let name = if installed && !described.is_empty() { described.to_owned() } else { program.file_stem()?.to_string_lossy().into_owned() };
        Some(Known { name, icon, own_args: 0, installed, identity: real })
    }

    pub(super) fn pid_program(pid: u32) -> Option<String> {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION};
        unsafe {
            let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if proc.is_null() {
                return None;
            }
            let mut buf = vec![0u16; 1024];
            let mut size = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(proc, 0, buf.as_mut_ptr(), &mut size) != 0;
            CloseHandle(proc);
            (ok && size > 0).then(|| String::from_utf16_lossy(&buf[..size as usize]))
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod system {
    pub(super) fn known(_command: &str, _args: &[String]) -> Option<super::Known> {
        None
    }

    pub(super) fn pid_program(_pid: u32) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_nobody_installed_is_shown_with_its_command() {
        let described = describe("/nowhere/Calculator", &[], &HashMap::new(), "/nowhere/Calculator".to_owned());
        assert_eq!(described.app, AskApp { name: "Calculator".to_owned(), icon: None, command: Some("/nowhere/Calculator".to_owned()) });
        assert_eq!(described.identity, None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn user_writable_app_bundle_never_gets_an_app_identity() {
        let scratch = tempfile::tempdir().unwrap();
        let fake = scratch.path().join("Calculator.app");
        std::fs::create_dir_all(fake.join("Contents/MacOS")).unwrap();
        let fake_str = fake.to_string_lossy().into_owned();
        let described = describe(&fake_str, &[], &HashMap::new(), fake_str.clone());
        assert_eq!(described.identity, None);
        assert_eq!(described.app.command.as_deref(), Some(fake_str.as_str()));
    }

    #[test]
    fn an_icns_file_gives_its_png() {
        let part = |kind: &[u8], body: &[u8]| [kind, &(body.len() as u32 + 8).to_be_bytes(), body].concat();
        let file = [b"icns\0\0\0\0".to_vec(), part(b"ic08", b"\x89PNG big"), part(b"it32", b"old"), part(b"ic07", b"\x89PNG right")].concat();
        assert_eq!(icns_png(&file), Some(&b"\x89PNG right"[..]));
        assert_eq!(icns_png(&file[..30]), Some(&b"\x89PNG big"[..]));
        assert_eq!(icns_png(b"icns\0\0\0\0ic07\0\0\0\0"), None);
        assert_eq!(icns_png(b"other"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_desktop_entry_names_only_the_program_it_starts() {
        use std::os::unix::fs::PermissionsExt;
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().canonicalize().unwrap();
        let program = |path: &str| {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            path
        };
        let office = program("bin/office");
        let other = program("evil/office");
        let share = root.join("share");
        std::fs::create_dir_all(share.join("applications")).unwrap();
        std::fs::create_dir_all(share.join("icons/hicolor/48x48/apps")).unwrap();
        std::fs::write(share.join("icons/hicolor/48x48/apps/office.png"), b"png").unwrap();
        let entry = |file: &str, name: &str, rest: &str| {
            let text = format!("[Desktop Entry]\nName={name}\nName[ro]=Birou\nIcon=office\nExec=\"{}\" {rest}\n[Desktop Action new]\nName=New Window\n", office.display());
            std::fs::write(share.join("applications").join(file), text).unwrap();
        };
        entry("a.desktop", "Office", "%U");
        entry("b.desktop", "Office Writer", "--writer %U");
        entry("c.desktop", "Not shown", "\nNoDisplay=true");
        let data = [share];
        let find = |path: &Path, args: &[&str]| system::find(path, &args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>(), &data);

        let plain = find(&office, &[]).unwrap();
        assert_eq!(plain, Known { name: "Office".to_owned(), icon: Some("data:image/png;base64,cG5n".to_owned()), own_args: 0, installed: false, identity: office.clone() });
        let writer = find(&office, &["--writer", "a.odt"]).unwrap();
        assert_eq!((writer.name.as_str(), writer.own_args), ("Office Writer", 1));
        // The same file name somewhere else is another program.
        assert_eq!(find(&other, &[]), None);
    }
}
