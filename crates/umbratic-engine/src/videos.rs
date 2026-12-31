//! Videos an agent shows: what counts as one, a still of it for the chat, and its bytes a piece at a time for the
//! viewer, so that one on another computer never holds up what else the link carries.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crate::providers::plain_std_command;

/// The largest video kept and played: the viewer holds it whole.
pub const MOST_VIDEO_BYTES: u64 = 64 << 20;
const PART_BYTES: u64 = 3 << 20;
const STILL_LIMIT: Duration = Duration::from_secs(5);

/// Whether a file is a video by its name. The interface has the same list (`isVideo` in `documents.ts`).
pub fn is_video(path: &Path) -> bool {
    path.extension()
        .and_then(|ending| ending.to_str())
        .is_some_and(|ending| ["mp4", "m4v", "mov", "webm"].iter().any(|known| ending.eq_ignore_ascii_case(known)))
}

/// What FFmpeg calls the container a file really holds, whatever its name says.
fn container(path: &Path) -> Option<&'static str> {
    let mut head = [0u8; 12];
    std::fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
    if &head[4..8] == b"ftyp" {
        Some("mov")
    } else if head.starts_with(b"\x1a\x45\xdf\xa3") {
        Some("matroska")
    } else {
        None
    }
}

/// Whether a file is a video that can be kept and played.
pub fn playable(path: &Path) -> bool {
    is_video(path) && std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() <= MOST_VIDEO_BYTES) && container(path).is_some()
}

/// The piece of a video that starts at `offset`.
pub fn part(path: &Path, offset: u64) -> Result<Vec<u8>, String> {
    const UNREAD: &str = "This video could not be read.";
    let mut file = std::fs::File::open(path).map_err(|_| UNREAD)?;
    if file.metadata().map_err(|_| UNREAD)?.len() > MOST_VIDEO_BYTES {
        return Err("This video is too large to play here.".to_owned());
    }
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(offset)).and_then(|_| file.take(PART_BYTES).read_to_end(&mut bytes)).map_err(|_| UNREAD)?;
    Ok(bytes)
}

/// Writes a still of `video` to `still`, a JPEG: one that stands for its first seconds, as the first frame is often
/// black. False without FFmpeg, or Quick Look on a Mac, or when it takes too long.
pub fn make_still(video: &Path, still: &Path) -> bool {
    let Some(container) = container(video) else { return false };
    if let Some(program) = ffmpeg() {
        let mut command = plain_std_command(&program);
        // The container is named and only files are read, so a playlist under a video's name reaches nothing.
        command
            .args(["-v", "error", "-nostdin", "-y", "-protocol_whitelist", "file", "-f", container, "-i"])
            .arg(video)
            .args(["-map", "0:v:0", "-vf", "thumbnail=60,scale='min(1280,iw)':-2", "-frames:v", "1", "-q:v", "3", "-f", "image2", "-update", "1"])
            .arg(still);
        if finishes(command) && still.is_file() {
            return true;
        }
    }
    let _ = std::fs::remove_file(still);
    quick_look(video, still)
}

fn ffmpeg() -> Option<PathBuf> {
    let name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let on_path = std::env::var_os("PATH").map(|path| std::env::split_paths(&path).collect::<Vec<_>>()).unwrap_or_default();
    // An app opened from the Finder does not have Homebrew on its PATH.
    on_path.into_iter().chain(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from)).map(|folder| folder.join(name)).find(|path| path.is_file())
}

fn finishes(mut command: Command) -> bool {
    let Ok(mut child) = command.spawn() else { return false };
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if started.elapsed() < STILL_LIMIT => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn quick_look(video: &Path, still: &Path) -> bool {
    let (Some(folder), Some(name)) = (still.parent(), video.file_name()) else { return false };
    let mut command = plain_std_command(Path::new("/usr/bin/qlmanage"));
    command.args(["-t", "-s", "1280", "-o"]).arg(folder).arg(video);
    let made = folder.join(format!("{}.png", name.to_string_lossy()));
    let mut convert = plain_std_command(Path::new("/usr/bin/sips"));
    convert.args(["-s", "format", "jpeg"]).arg(&made).arg("--out").arg(still);
    let done = finishes(command) && made.is_file() && finishes(convert) && still.is_file();
    let _ = std::fs::remove_file(&made);
    done
}

#[cfg(not(target_os = "macos"))]
fn quick_look(_video: &Path, _still: &Path) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_video_is_known_by_its_name_and_what_it_holds() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path
        };
        assert!(playable(&file("a.MP4", b"\0\0\0\x20ftypisom0000")));
        assert!(playable(&file("a.webm", b"\x1a\x45\xdf\xa300000000")));
        assert!(!playable(&file("list.mp4", b"#EXTM3U\nfile:///etc/passwd")));
        assert!(!playable(&file("a.txt", b"\0\0\0\x20ftypisom0000")));
        assert!(!playable(&file("empty.mp4", b"")));
        assert!(!make_still(&dir.path().join("list.mp4"), &dir.path().join("still.jpg")));
    }

    #[test]
    fn a_video_is_read_a_piece_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.mp4");
        let whole: Vec<u8> = (0..PART_BYTES as usize + 10).map(|at| at as u8).collect();
        std::fs::write(&path, &whole).unwrap();
        let first = part(&path, 0).unwrap();
        assert_eq!(first.len() as u64, PART_BYTES);
        let rest = part(&path, PART_BYTES).unwrap();
        assert_eq!([first, rest].concat(), whole);
        assert!(part(&path, whole.len() as u64).unwrap().is_empty());
    }
}
