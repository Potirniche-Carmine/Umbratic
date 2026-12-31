//! Send feedback (feedback/README.md). What a person writes, and the end of the logs when they ask for it, is sealed on
//! this computer to Umbratic's feedback key and kept by feedback.umbratic.ai in a database that cannot read it. Only
//! the kind (bug, idea or feedback) and one line naming Umbratic's version and the system travel in the clear, and
//! nothing names the person or the computer.
//!
//! The seal: an X25519 key made for this report alone, agreed with the feedback key; HKDF-SHA256 over that secret,
//! salted with both public keys, gives an AES-256-GCM key used once, and the clear line is the associated data, so it
//! cannot be swapped onto another report. What is sent is the report's public key and then the ciphertext.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use hkdf::Hkdf;
use serde_json::{json, Value};
use sha2::Sha256;
use std::path::Path;
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

/// Where reports go (`feedback/` in this repository is what runs there).
pub const ENDPOINT: &str = "https://feedback.umbratic.ai/";
/// The public half of the key that opens reports; its private half never leaves the maintainer's computer.
const FEEDBACK_KEY: &str = "08dd8c1766f0b4c1415817a308aadb09c1d6ebd2cced692cf28fb24ca808d621";
/// The longest message, in characters.
pub const MESSAGE_MAX: usize = 4000;
/// The most of the logs a report carries.
pub const LOGS_MAX: usize = 160 * 1024;
const INFO: &[u8] = b"umbratic feedback v1";

pub const KINDS: &[&str] = &["bug", "idea", "feedback"];

/// Seals `plain` to `recipient`, bound to `clear`: the report's public key, then the ciphertext and its tag.
pub fn seal(recipient: &[u8; 32], clear: &[u8], plain: &[u8]) -> Vec<u8> {
    let secret = StaticSecret::from(*crate::remote::random32());
    let public = PublicKey::from(&secret);
    let shared = Zeroizing::new(secret.diffie_hellman(&PublicKey::from(*recipient)).to_bytes());
    let mut salt = [0u8; 64];
    salt[..32].copy_from_slice(public.as_bytes());
    salt[32..].copy_from_slice(recipient);
    let mut key = Zeroizing::new([0u8; 32]);
    Hkdf::<Sha256>::new(Some(&salt), shared.as_slice()).expand(INFO, key.as_mut_slice()).expect("32 bytes is a valid HKDF-SHA256 length");
    // The key is used for this one message, so a nonce of zeros is never used twice with it.
    let sealed = Aes256Gcm::new_from_slice(key.as_slice())
        .expect("a 32 byte key")
        .encrypt(Nonce::from_slice(&[0u8; 12]), Payload { msg: plain, aad: clear })
        .expect("AES-GCM seals any message this short");
    let mut out = public.as_bytes().to_vec();
    out.extend_from_slice(&sealed);
    out
}

/// "Umbratic 0.3.1 · macOS 15.1 · arm64": the one line a report carries in the clear.
pub async fn system() -> String {
    let architecture = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    };
    format!("Umbratic {} · {} · {architecture}", env!("CARGO_PKG_VERSION"), os_name().await)
}

#[cfg(windows)]
fn windows_build_number() -> Option<u32> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(key: isize, subkey: *const u16, value: *const u16, flags: u32, kind: *mut u32, data: *mut u8, size: *mut u32) -> i32;
    }
    const HKEY_LOCAL_MACHINE: isize = 0x8000_0002_u32 as i32 as isize;
    const RRF_RT_REG_SZ: u32 = 0x0000_0002;
    let wide = |text: &str| std::ffi::OsStr::new(text).encode_wide().chain(Some(0)).collect::<Vec<u16>>();
    let subkey = wide(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
    let value = wide("CurrentBuildNumber");
    let mut data = [0u8; 64];
    let mut bytes = data.len() as u32;
    // SAFETY: `subkey` and `value` are NUL-terminated UTF-16 strings; `data` holds `bytes` bytes.
    if unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, subkey.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), data.as_mut_ptr(), &mut bytes) } != 0 {
        return None;
    }
    let units: Vec<u16> = data[..bytes as usize].chunks_exact(2).map(|pair| u16::from_le_bytes([pair[0], pair[1]])).take_while(|&unit| unit != 0).collect();
    String::from_utf16_lossy(&units).trim().parse::<u32>().ok()
}

async fn os_name() -> String {
    #[cfg(target_os = "macos")]
    {
        use std::ffi::OsString;
        use std::path::PathBuf;
        use std::process::Stdio;
        use std::time::Duration;
        use tokio::io::AsyncReadExt;
        let environment: Vec<(String, OsString)> =
            ["SystemRoot", "windir"].into_iter().filter_map(|key| Some((key.to_owned(), std::env::var_os(key)?))).collect();
        let arguments: Vec<OsString> = vec![OsString::from("-productVersion")];
        if let Ok(mut process) =
            crate::providers::start_process(&PathBuf::from("/usr/bin/sw_vers"), &arguments, &environment, None, (Stdio::null(), Stdio::piped(), Stdio::null()))
        {
            let mut out = Vec::new();
            if let Some(mut stdout) = process.child.stdout.take() {
                if tokio::time::timeout(Duration::from_secs(3), stdout.read_to_end(&mut out)).await.is_ok_and(|res| res.is_ok()) {
                    let _ = tokio::time::timeout(Duration::from_secs(1), process.child.wait()).await;
                    process.ended();
                    let version = String::from_utf8_lossy(&out).trim().to_owned();
                    if !version.is_empty() {
                        return format!("macOS {}", version.trim_end_matches(".0"));
                    }
                }
            }
        }
        return "macOS".to_owned();
    }
    #[cfg(windows)]
    {
        return match windows_build_number() {
            Some(build) => format!("Windows {} ({build})", if build >= 22000 { 11 } else { 10 }),
            None => "Windows".to_owned(),
        };
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        std::env::consts::OS.to_owned()
    }
}

fn feedback_key() -> [u8; 32] {
    let mut key = [0u8; 32];
    for (index, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&FEEDBACK_KEY[index * 2..index * 2 + 2], 16).expect("the feedback key is hex");
    }
    key
}

/// Sends one report. `Err` is a sentence a person can read.
pub async fn send(data: &Path, kind: &str, message: &str, logs: bool) -> Result<(), String> {
    let message = message.trim();
    if !KINDS.contains(&kind) {
        return Err("Choose Bug, Idea or Feedback.".to_owned());
    }
    if message.is_empty() || message.chars().count() > MESSAGE_MAX {
        return Err(format!("Write something, up to {MESSAGE_MAX} characters."));
    }
    let app = system().await;
    let clear = format!("{kind}\n{app}");
    let mut plain = json!({"message": message});
    if logs {
        plain["logs"] = Value::String(crate::logging::tail(&crate::logging::folder(data), LOGS_MAX));
    }
    let plain = Zeroizing::new(plain.to_string());
    let recipient = feedback_key();
    let sealed = seal(&recipient, clear.as_bytes(), plain.as_bytes());
    let body = json!({"v": 1, "kind": kind, "app": app, "sealed": crate::remote::b64(&sealed)}).to_string();
    let (code, said) = crate::remote::relay::fetch("POST", ENDPOINT, &[], Some(("application/json", &body)))
        .await
        .map_err(|_| "Could not reach umbratic.ai. Check your connection and try again.".to_owned())?;
    if (200..300).contains(&code) {
        return Ok(());
    }
    let answer: Value = serde_json::from_str(&said).unwrap_or_default();
    match answer["error"]["message"].as_str() {
        Some(text) if !text.is_empty() => Err(text.to_owned()),
        _ if code == 429 => Err("Feedback was sent a moment ago. Try again in a few minutes.".to_owned()),
        _ => Err("Feedback could not be sent. Try again later.".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The maintainer's reader (feedback/read.mjs) opens what this seals: the same steps, done the other way.
    fn open(secret: &[u8; 32], clear: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
        let secret = StaticSecret::from(*secret);
        let recipient = PublicKey::from(&secret);
        let theirs: [u8; 32] = sealed.get(..32)?.try_into().ok()?;
        let shared = secret.diffie_hellman(&PublicKey::from(theirs));
        let mut salt = [0u8; 64];
        salt[..32].copy_from_slice(&theirs);
        salt[32..].copy_from_slice(recipient.as_bytes());
        let mut key = [0u8; 32];
        Hkdf::<Sha256>::new(Some(&salt), shared.as_bytes()).expand(INFO, &mut key).ok()?;
        Aes256Gcm::new_from_slice(&key).ok()?.decrypt(Nonce::from_slice(&[0u8; 12]), Payload { msg: &sealed[32..], aad: clear }).ok()
    }

    #[test]
    fn a_sealed_report_opens_only_with_the_key_and_its_own_clear_line() {
        let secret = [7u8; 32];
        let public = PublicKey::from(&StaticSecret::from(secret)).to_bytes();
        let sealed = seal(&public, b"bug\nUmbratic 0.3.1", b"{\"message\":\"hi\"}");
        assert_eq!(open(&secret, b"bug\nUmbratic 0.3.1", &sealed).as_deref(), Some(&b"{\"message\":\"hi\"}"[..]));
        assert!(open(&secret, b"idea\nUmbratic 0.3.1", &sealed).is_none(), "the clear line is bound to the report");
        assert!(open(&[8u8; 32], b"bug\nUmbratic 0.3.1", &sealed).is_none(), "another key opens nothing");
        assert_ne!(seal(&public, b"x", b"same")[..32], seal(&public, b"x", b"same")[..32], "each report has a key of its own");
    }

    /// Sends one real report to feedback.umbratic.ai: `cargo test -p umbratic-engine feedback -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn a_report_reaches_the_feedback_box() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(folder.path().join("logs")).unwrap();
        std::fs::write(folder.path().join("logs").join("engine.log"), "WARN test: a line of logs\n").unwrap();
        send(folder.path(), "feedback", "A test report from cargo test.", true).await.unwrap();
    }

    #[test]
    fn the_feedback_key_is_a_key() {
        assert_eq!(FEEDBACK_KEY.len(), 64);
        assert_ne!(feedback_key(), [0u8; 32]);
    }

    #[test]
    fn the_logs_name_no_one() {
        let folder = tempfile::tempdir().unwrap();
        // The home folder as the engine finds it: HOME, or USERPROFILE on Windows.
        let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) else { return };
        let path = Path::new(&home).join("Projects").join("x");
        std::fs::write(folder.path().join("engine.log"), format!("WARN could not read {}\n", path.display())).unwrap();
        let text = crate::logging::tail(folder.path(), 1000);
        assert!(text.contains("~"), "{text}");
        assert!(!text.contains(&home), "{text}");
    }
}
