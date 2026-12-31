//! Local diagnostics for the Umbratic engine (`<data>/logs/engine.log`, rotating at 2 MiB).
//! Never logs keys, auth codes, bearer tokens, prompts, or message contents.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Level {
    Off = 0,
    Error = 1,
    Warn = 2,
    Info = 3,
    Debug = 4,
    Trace = 5,
}

impl Level {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "none" | "0" | "false" => Some(Self::Off),
            "error" | "err" => Some(Self::Error),
            "warn" | "warning" => Some(Self::Warn),
            "info" => Some(Self::Info),
            "debug" | "verbose" | "1" | "true" => Some(Self::Debug),
            "trace" => Some(Self::Trace),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "OFF",
            Self::Error => "ERROR",
            Self::Warn => "WARN",
            Self::Info => "INFO",
            Self::Debug => "DEBUG",
            Self::Trace => "TRACE",
        }
    }
}

static MAX_LEVEL: AtomicU8 = AtomicU8::new(Level::Error as u8);
static FILE_SINK: OnceLock<Mutex<FileSink>> = OnceLock::new();

struct FileSink {
    path: PathBuf,
    file: Option<File>,
    written: u64,
}

impl FileSink {
    fn open(path: PathBuf) -> Self {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
            }
        }
        let written = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        Self { file: open_private_append(&path).ok(), path, written }
    }

    fn write_line(&mut self, line: &str) {
        if self.written + line.len() as u64 > MAX_LOG_BYTES {
            self.file = None;
            let mut backup = self.path.as_os_str().to_os_string();
            backup.push(".1");
            let backup = PathBuf::from(backup);
            let _ = fs::remove_file(&backup);
            let _ = fs::rename(&self.path, &backup);
            self.written = 0;
        }
        if self.file.is_none() {
            self.file = open_private_append(&self.path).ok();
        }
        if let Some(file) = self.file.as_mut() {
            if file.write_all(line.as_bytes()).is_ok() {
                self.written += line.len() as u64;
            }
        }
    }
}

fn open_private_append(path: &Path) -> std::io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    opts.open(path)
}

pub fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join("logs")
}

pub fn init(cli_level: Option<Level>, cli_file: Option<PathBuf>, data_dir: &Path) {
    let level = cli_level.or_else(|| std::env::var("UMBRATIC_LOG").ok().and_then(|v| Level::parse(&v))).unwrap_or(Level::Warn);
    MAX_LEVEL.store(level as u8, Ordering::Relaxed);

    let file_path = cli_file.or_else(|| {
        let raw = std::env::var("UMBRATIC_LOG_FILE").unwrap_or_default();
        let trimmed = raw.trim();
        if matches!(trimmed.to_ascii_lowercase().as_str(), "0" | "false" | "off" | "none") {
            None
        } else if trimmed.is_empty() || matches!(trimmed.to_ascii_lowercase().as_str(), "1" | "true") {
            Some(folder(data_dir).join("engine.log"))
        } else {
            Some(PathBuf::from(trimmed))
        }
    });
    if let Some(path) = file_path {
        let _ = FILE_SINK.set(Mutex::new(FileSink::open(path)));
    }

    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let place = info.location().map(|at| format!(" at {}:{}", at.file(), at.line())).unwrap_or_default();
        let what = info
            .payload()
            .downcast_ref::<&str>()
            .map(|t| (*t).to_owned())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "a panic".to_owned());
        record(Level::Error, "panic", format_args!("{what}{place} (thread {})", std::thread::current().name().unwrap_or("unnamed")));
        previous(info);
    }));
}

pub fn tail(folder: &Path, max: usize) -> String {
    let mut files: Vec<(SystemTime, PathBuf)> = fs::read_dir(folder)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(".log") || n.ends_with(".log.1")))
                .map(|p| (fs::metadata(&p).and_then(|m| m.modified()).unwrap_or(UNIX_EPOCH), p))
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    let mut text = String::new();
    for (_, path) in files {
        let Ok(bytes) = fs::read(&path) else { continue };
        if bytes.is_empty() {
            continue;
        }
        text.push_str(&format!("== {} ==\n{}", path.file_name().and_then(|n| n.to_str()).unwrap_or_default(), String::from_utf8_lossy(&bytes)));
        if !text.ends_with('\n') {
            text.push('\n');
        }
    }
    let text = anonymous(&text);
    if text.len() <= max {
        return text;
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[text[start..].find('\n').map_or(start, |l| start + l + 1)..].to_owned()
}

fn anonymous(text: &str) -> String {
    let home = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap_or_default();
    let mut text = if home.len() > 1 { text.replace(&home, "~").replace(&home.replace('\\', "/"), "~") } else { text.to_owned() };
    for var in ["USER", "USERNAME"] {
        if let Ok(name) = std::env::var(var) {
            if name.len() > 2 {
                text = text.replace(&name, "you");
            }
        }
    }
    text
}

#[inline]
pub fn enabled(level: Level) -> bool {
    let max = MAX_LEVEL.load(Ordering::Relaxed);
    max > 0 && (level as u8) <= max
}

pub fn current_level() -> Level {
    match MAX_LEVEL.load(Ordering::Relaxed) {
        0 => Level::Off,
        1 => Level::Error,
        2 => Level::Warn,
        3 => Level::Info,
        4 => Level::Debug,
        _ => Level::Trace,
    }
}

pub fn record(level: Level, target: &str, args: std::fmt::Arguments<'_>) {
    if !enabled(level) {
        return;
    }
    let ts = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ");
    let line = format!("{ts} [{}] {target}: {args}\n", level.as_str());
    let _ = std::io::stderr().write_all(line.as_bytes());
    if let Some(sink) = FILE_SINK.get() {
        if let Ok(mut guard) = sink.lock() {
            guard.write_line(&line);
        }
    }
}

#[macro_export]
macro_rules! log_error { ($target:expr, $($arg:tt)+) => { if $crate::logging::enabled($crate::logging::Level::Error) { $crate::logging::record($crate::logging::Level::Error, $target, format_args!($($arg)+)); } }; }
#[macro_export]
macro_rules! log_warn  { ($target:expr, $($arg:tt)+) => { if $crate::logging::enabled($crate::logging::Level::Warn)  { $crate::logging::record($crate::logging::Level::Warn,  $target, format_args!($($arg)+)); } }; }
#[macro_export]
macro_rules! log_info  { ($target:expr, $($arg:tt)+) => { if $crate::logging::enabled($crate::logging::Level::Info)  { $crate::logging::record($crate::logging::Level::Info,  $target, format_args!($($arg)+)); } }; }
#[macro_export]
macro_rules! log_debug { ($target:expr, $($arg:tt)+) => { if $crate::logging::enabled($crate::logging::Level::Debug) { $crate::logging::record($crate::logging::Level::Debug, $target, format_args!($($arg)+)); } }; }
#[macro_export]
macro_rules! log_trace { ($target:expr, $($arg:tt)+) => { if $crate::logging::enabled($crate::logging::Level::Trace) { $crate::logging::record($crate::logging::Level::Trace, $target, format_args!($($arg)+)); } }; }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_log_levels_and_rotates_bounded_file() {
        for (input, expected) in [
            ("off", Some(Level::Off)),
            ("error", Some(Level::Error)),
            ("warn", Some(Level::Warn)),
            ("info", Some(Level::Info)),
            ("debug", Some(Level::Debug)),
            ("verbose", Some(Level::Debug)),
            ("1", Some(Level::Debug)),
            ("trace", Some(Level::Trace)),
            ("bogus", None),
        ] {
            assert_eq!(Level::parse(input), expected, "{input}");
        }
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("logs").join("engine.log");
        let mut sink = FileSink::open(log_path.clone());
        sink.write_line("first\n");
        assert_eq!(fs::read_to_string(&log_path).unwrap(), "first\n");
        sink.written = MAX_LOG_BYTES;
        sink.write_line("second\n");
        assert_eq!(fs::read_to_string(&log_path).unwrap(), "second\n");
        assert_eq!(fs::read_to_string(dir.path().join("logs").join("engine.log.1")).unwrap(), "first\n");
    }
}
