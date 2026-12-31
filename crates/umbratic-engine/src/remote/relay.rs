//! What the engine says to a relay (`docs/remote.md`, The relay): its HTTP API through the system's own curl,
//! with everything read from curl's stdin, and the room, a WebSocket over TLS.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;

use ed25519_dalek::{Signer, SigningKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::b64;
use crate::providers;

pub fn usable(origin: &str) -> Option<String> {
    let origin = origin.trim().trim_end_matches('/');
    let (scheme, host) = origin.split_once("://")?;
    let name = host.rsplit_once(':').map_or(host, |(n, p)| if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) { n } else { "" });
    let fine = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'));
    match scheme.to_ascii_lowercase().as_str() {
        "https" if fine => Some(format!("https://{}", host.to_ascii_lowercase())),
        "http" if fine && cfg!(debug_assertions) && matches!(name, "127.0.0.1" | "localhost") => Some(format!("http://{host}")),
        _ => None,
    }
}

pub fn code(key: &[u8; 32]) -> String {
    let digest = Sha256::new().chain_update(b"umbratic relay code\n").chain_update(key).finalize();
    let number = digest[..5].iter().fold(0u64, |n, &b| (n << 8) | u64::from(b)) % 1_000_000_000_000;
    let d = format!("{number:012}");
    format!("{}-{}-{}", &d[..4], &d[4..8], &d[8..])
}

pub fn request_text(method: &str, path: &str, time: i64, body: &[u8]) -> String {
    format!("umbratic-relay-api-v1\n{method}\n{path}\n{time}\n{}", b64(&Sha256::digest(body)))
}

pub fn room(origin: &str, pairing_id: &str) -> String {
    let socket = origin.strip_prefix("https://").map_or_else(|| format!("ws://{}", origin.trim_start_matches("http://")), |r| format!("wss://{r}"));
    format!("{socket}/v1/rooms/{pairing_id}?role=desktop")
}

#[derive(Debug, Clone, PartialEq)]
pub enum Failure {
    Network(String),
    Said { status: u16, code: String, message: String },
}

impl Failure {
    pub fn code(&self) -> &str {
        match self {
            Failure::Said { code, .. } => code,
            Failure::Network(_) => "",
        }
    }

    pub fn shown(&self) -> String {
        match self {
            Failure::Network(_) => "The relay could not be reached.".to_owned(),
            Failure::Said { code, .. } if code == "clock" => "This computer's clock is off, so the relay does not take what it asks.".to_owned(),
            Failure::Said { code, .. } if code == "unauthorized" => "This relay does not answer to this computer.".to_owned(),
            Failure::Said { message, .. } if !message.trim().is_empty() => message.chars().take(200).collect(),
            Failure::Said { status, .. } => format!("The relay answered {status}."),
        }
    }
}

fn setting(name: &str, value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    for ch in value.chars() {
        match ch {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            ch => quoted.push(ch),
        }
    }
    format!("{name} = \"{quoted}\"\n")
}

fn configuration(method: &str, url: &str, headers: &[String], body: Option<(&str, &str)>) -> String {
    let mut config = setting("url", url) + &setting("request", method) + &setting("header", "Accept: application/json");
    for header in headers {
        config += &setting("header", header);
    }
    if let Some((kind, body)) = body {
        config += &setting("header", &format!("Content-Type: {kind}"));
        config += &setting("data-raw", body);
    }
    config
}

fn curl_program() -> PathBuf {
    if cfg!(windows) {
        std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\Windows")).join("System32").join("curl.exe")
    } else {
        PathBuf::from("/usr/bin/curl")
    }
}

fn environment() -> Vec<(String, OsString)> {
    let base: &[&str] = if cfg!(windows) { &["SystemRoot", "windir", "SystemDrive", "TEMP", "TMP"] } else { &["LANG", "TMPDIR"] };
    base.iter()
        .chain(["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy", "NO_PROXY", "no_proxy"].iter())
        .filter_map(|key| Some(((*key).to_owned(), std::env::var_os(key)?)))
        .collect()
}

pub async fn fetch(method: &str, url: &str, headers: &[String], body: Option<(&str, &str)>) -> Result<(u16, String), String> {
    let protocols = if url.starts_with("http://") { "=http" } else { "=https" };
    let args: Vec<OsString> = [
        "-q",
        "--silent",
        "--show-error",
        "--proto",
        protocols,
        "--proto-redir",
        protocols,
        "--max-redirs",
        "0",
        "--connect-timeout",
        "15",
        "--max-time",
        "30",
        "--max-filesize",
        "1000000",
        "--noproxy",
        "127.0.0.1,localhost",
        "--write-out",
        "\n%{http_code}",
        "--config",
        "-",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    let mut curl = providers::start_process(&curl_program(), &args, &environment(), None, (Stdio::piped(), Stdio::piped(), Stdio::piped()))
        .map_err(|e| format!("curl could not start: {e}"))?;
    let config = zeroize::Zeroizing::new(configuration(method, url, headers, body));
    if let Some(mut input) = curl.child.stdin.take() {
        let _ = input.write_all(config.as_bytes()).await;
    }
    let (mut said, mut complaint) = (Vec::new(), Vec::new());
    if let Some(mut output) = curl.child.stdout.take() {
        let _ = output.read_to_end(&mut said).await;
    }
    if let Some(mut errors) = curl.child.stderr.take() {
        let _ = errors.read_to_end(&mut complaint).await;
    }
    let status = curl.child.wait().await.map_err(|e| e.to_string())?;
    curl.ended();
    let said = String::from_utf8_lossy(&said);
    let (body, code) = said.rsplit_once('\n').unwrap_or(("", &said));
    let code: u16 = code.trim().parse().unwrap_or(0);
    if !status.success() || code == 0 {
        return Err(String::from_utf8_lossy(&complaint).trim().chars().take(200).collect());
    }
    Ok((code, body.to_owned()))
}

#[derive(Clone)]
pub struct Api {
    origin: Arc<String>,
    device: Arc<SigningKey>,
}

impl Api {
    pub fn new(origin: &str, device: &SigningKey) -> Api {
        Api { origin: Arc::new(origin.to_owned()), device: Arc::new(device.clone()) }
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }

    pub async fn ask(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, Failure> {
        let body = body.map(Value::to_string);
        let time = crate::store::now();
        let sig = self.device.sign(request_text(method, path, time, body.as_deref().unwrap_or_default().as_bytes()).as_bytes());
        let proof = format!("Authorization: Umbratic {}.{time}.{}", b64(&self.device.verifying_key().to_bytes()), b64(&sig.to_bytes()));
        let (code, said) =
            fetch(method, &format!("{}{path}", self.origin), &[proof], body.as_deref().map(|b| ("application/json", b))).await.map_err(|why| {
                crate::log_warn!("remote", "the relay was not reached ({method} {})", path.split('/').take(3).collect::<Vec<_>>().join("/"));
                Failure::Network(why)
            })?;
        let answer: Value = if said.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(&said).map_err(|_| Failure::Network(format!("an answer of {code} that is not JSON")))?
        };
        if (200..300).contains(&code) {
            return Ok(answer);
        }
        Err(Failure::Said {
            status: code,
            code: answer["error"]["code"].as_str().unwrap_or_default().to_owned(),
            message: answer["error"]["message"].as_str().unwrap_or_default().to_owned(),
        })
    }
}

/// The rustls settings of the room's connection: the roots browsers trust, and ring's cryptography.
#[expect(deprecated, reason = "ring is the sole TLS provider built for the desktop hosts and rustls 0.23 deprecates its only provider constructor")]
pub fn tls() -> Arc<rustls::ClientConfig> {
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    Arc::new(
        rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .expect("ring offers the default protocol versions")
            .with_root_certificates(roots)
            .with_no_client_auth(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_or_this_computer() {
        for (input, expected) in [
            ("https://relay.example/", Some("https://relay.example")),
            (" HTTPS://Umbratic-Relay-ab12cd34.Example.workers.dev ", Some("https://umbratic-relay-ab12cd34.example.workers.dev")),
            ("https://relay.example:8443", Some("https://relay.example:8443")),
            ("http://127.0.0.1:8787", Some("http://127.0.0.1:8787")),
            ("http://localhost", Some("http://localhost")),
            ("http://relay.example", None),
            ("https://relay.example/path", None),
            ("https://user@relay", None),
            ("ftp://relay", None),
            ("relay.example", None),
        ] {
            assert_eq!(usable(input).as_deref(), expected, "{input}");
        }
        assert_eq!(room("https://relay.example", "abc"), "wss://relay.example/v1/rooms/abc?role=desktop");
        assert_eq!(room("http://127.0.0.1:9", "abc"), "ws://127.0.0.1:9/v1/rooms/abc?role=desktop");
    }

    #[test]
    fn what_curl_reads_is_quoted_and_holds_what_is_sent() {
        let config = configuration(
            "POST",
            "https://r/api/x",
            &["Authorization: Bearer secret-token".to_owned()],
            Some(("application/json", &json!({"a": "q\"uote\\"}).to_string())),
        );
        assert!(config.contains("header = \"Authorization: Bearer secret-token\"\n"));
        assert!(config.contains("header = \"Content-Type: application/json\"\n"));
        assert!(config.contains(r#"data-raw = "{\"a\":\"q\\\"uote\\\\\"}""#), "{config}");
        assert_eq!(setting("url", "a\nb"), "url = \"a\\nb\"\n");
        assert_eq!(configuration("PUT", "https://r", &[], Some(("text/plain", "a\r\nb"))).lines().count(), 5);
    }

    #[test]
    fn the_code_and_the_signed_text_are_what_the_page_says() {
        let key = [7u8; 32];
        let digest = Sha256::new().chain_update(b"umbratic relay code\n").chain_update(key).finalize();
        let number = u64::from_be_bytes([0, 0, 0, digest[0], digest[1], digest[2], digest[3], digest[4]]) % 1_000_000_000_000;
        let shown = code(&key);
        assert_eq!(shown.replace('-', ""), format!("{number:012}"));
        assert_eq!((shown.len(), shown.as_bytes()[4], shown.as_bytes()[9]), (14, b'-', b'-'));
        assert_ne!(code(&[8u8; 32]), shown);
        assert_eq!(request_text("GET", "/api/relay", 5, b""), "umbratic-relay-api-v1\nGET\n/api/relay\n5\n47DEQpj8HBSa-_TImW-5JCeuQeRkm5NMpJWZG3hSuFU");
    }
}
