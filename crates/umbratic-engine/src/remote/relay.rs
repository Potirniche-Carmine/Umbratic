//! What the engine says to the relay (`docs/remote.md`, Accounts and The room): its HTTP API through the system's
//! own curl, as the engine reaches the network elsewhere (`local.rs`), with the bearer token and the body read from
//! curl's standard input, never its arguments; and the room, a WebSocket over TLS.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::providers;

/// The relay that is used unless a debug build is told another with `UMBRATIC_RELAY`.
pub const ORIGIN: &str = "https://relay.umbratic.ai";

/// The relay's origin: `UMBRATIC_RELAY` in a debug build, if it is one that may be used, else `ORIGIN`.
pub fn origin() -> String {
    if cfg!(debug_assertions) {
        if let Some(chosen) = std::env::var("UMBRATIC_RELAY").ok().and_then(|chosen| usable(&chosen)) {
            return chosen;
        }
    }
    ORIGIN.to_owned()
}

/// An origin the engine may reach: `https://host[:port]`, or `http://127.0.0.1` / `http://localhost` for
/// development. Without a path, and without a trailing slash.
pub fn usable(origin: &str) -> Option<String> {
    let origin = origin.trim().trim_end_matches('/');
    let (scheme, host) = origin.split_once("://")?;
    let name = host.rsplit_once(':').map_or(host, |(name, port)| if port.bytes().all(|b| b.is_ascii_digit()) && !port.is_empty() { name } else { "" });
    let fine = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    match scheme {
        "https" if fine => Some(origin.to_owned()),
        "http" if fine && matches!(name, "127.0.0.1" | "localhost") => Some(origin.to_owned()),
        _ => None,
    }
}

/// The room's address for this computer.
pub fn room(origin: &str, pairing_id: &str) -> String {
    let socket = if let Some(rest) = origin.strip_prefix("https://") { format!("wss://{rest}") } else { format!("ws://{}", origin.trim_start_matches("http://")) };
    format!("{socket}/v1/rooms/{pairing_id}?role=desktop")
}

/// Why a request to the relay did not do what was asked.
#[derive(Debug, Clone, PartialEq)]
pub enum Failure {
    /// It was not reached, or answered with something that is not the relay's.
    Network(String),
    /// It answered with an error: its code, and a message that can be shown to the person.
    Said { status: u16, code: String, message: String },
}

impl Failure {
    pub fn code(&self) -> &str {
        match self {
            Failure::Said { code, .. } => code,
            Failure::Network(_) => "",
        }
    }

    /// What the person is shown.
    pub fn shown(&self) -> String {
        match self {
            Failure::Network(_) => "The relay could not be reached.".to_owned(),
            Failure::Said { message, .. } if !message.trim().is_empty() => message.chars().take(200).collect(),
            Failure::Said { status, .. } => format!("The relay answered {status}."),
        }
    }
}

/// A line of curl's configuration: `name = "value"`, the value quoted as curl reads it.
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

/// What curl is told on its standard input for one request.
fn configuration(method: &str, url: &str, token: Option<&str>, body: Option<&Value>) -> String {
    let mut config = setting("url", url) + &setting("request", method) + &setting("header", "Accept: application/json");
    if let Some(token) = token {
        config += &setting("header", &format!("Authorization: Bearer {token}"));
    }
    if let Some(body) = body {
        config += &setting("header", "Content-Type: application/json");
        // `data-raw`, unlike `data`, never reads a file for a value that starts with `@`.
        config += &setting("data-raw", &body.to_string());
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

/// None of the person's environment but what curl needs: the system's places and the proxy it goes through.
fn environment() -> Vec<(String, OsString)> {
    let mut kept: Vec<&str> = if cfg!(windows) { vec!["SystemRoot", "windir", "SystemDrive", "TEMP", "TMP"] } else { vec!["LANG", "TMPDIR"] };
    kept.extend(["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy", "NO_PROXY", "no_proxy"]);
    kept.into_iter().filter_map(|key| Some((key.to_owned(), std::env::var_os(key)?))).collect()
}

/// The relay's HTTP API.
#[derive(Clone)]
pub struct Api {
    origin: Arc<String>,
}

impl Api {
    pub fn new(origin: &str) -> Api {
        Api { origin: Arc::new(origin.to_owned()) }
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }

    /// One request: its answer's JSON for a 2xx, else the relay's error. Nothing of what is sent or answered is logged.
    pub async fn ask(&self, method: &str, path: &str, token: Option<&str>, body: Option<&Value>) -> Result<Value, Failure> {
        let url = format!("{}{path}", self.origin);
        let protocols = if self.origin.starts_with("http://") { "=http" } else { "=https" };
        let arguments: Vec<OsString> = [
            // Not the person's .curlrc: it comes first, or it is read.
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
        let network = |why: String| Failure::Network(why);
        let mut curl = providers::start_process_fed(&curl_program(), &arguments, &environment(), None, Stdio::piped(), Stdio::piped(), Stdio::piped())
            .map_err(|error| network(format!("curl could not start: {error}")))?;
        let config = configuration(method, &url, token, body);
        if let Some(mut input) = curl.child.stdin.take() {
            let _ = input.write_all(config.as_bytes()).await;
            drop(input);
        }
        let mut said = Vec::new();
        if let Some(mut output) = curl.child.stdout.take() {
            let _ = output.read_to_end(&mut said).await;
        }
        let mut complaint = Vec::new();
        if let Some(mut errors) = curl.child.stderr.take() {
            let _ = errors.read_to_end(&mut complaint).await;
        }
        let status = curl.child.wait().await.map_err(|error| network(error.to_string()))?;
        curl.ended();
        let said = String::from_utf8_lossy(&said);
        let (body, code) = said.rsplit_once('\n').unwrap_or(("", &said));
        let code: u16 = code.trim().parse().unwrap_or(0);
        if !status.success() || code == 0 {
            crate::log_warn!("remote", "the relay was not reached ({method} {})", path.split('/').take(3).collect::<Vec<_>>().join("/"));
            return Err(network(String::from_utf8_lossy(&complaint).trim().chars().take(200).collect()));
        }
        let answer: Value = if body.trim().is_empty() { json!({}) } else { serde_json::from_str(body).map_err(|_| network(format!("an answer of {code} that is not JSON")))? };
        if (200..300).contains(&code) {
            return Ok(answer);
        }
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        Err(Failure::Said { status: code, code: text(&answer["error"]["code"]), message: text(&answer["error"]["message"]) })
    }
}

/// The rustls settings of the room's connection: the roots browsers trust, and ring's cryptography.
#[allow(deprecated)]
pub fn tls() -> Arc<rustls::ClientConfig> {
    let roots = rustls::RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .expect("ring offers the default protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    Arc::new(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_or_this_computer() {
        assert_eq!(usable("https://relay.umbratic.ai/").as_deref(), Some("https://relay.umbratic.ai"));
        assert_eq!(usable("https://relay.example:8443").as_deref(), Some("https://relay.example:8443"));
        assert_eq!(usable("http://127.0.0.1:8787").as_deref(), Some("http://127.0.0.1:8787"));
        assert_eq!(usable("http://localhost").as_deref(), Some("http://localhost"));
        assert!(usable("http://relay.umbratic.ai").is_none());
        assert!(usable("https://relay.umbratic.ai/path").is_none());
        assert!(usable("https://user@relay").is_none());
        assert!(usable("ftp://relay").is_none());
        assert_eq!(room("https://relay.umbratic.ai", "abc"), "wss://relay.umbratic.ai/v1/rooms/abc?role=desktop");
        assert_eq!(room("http://127.0.0.1:9", "abc"), "ws://127.0.0.1:9/v1/rooms/abc?role=desktop");
    }

    #[test]
    fn what_curl_reads_is_quoted_and_the_token_stays_in_it() {
        let config = configuration("POST", "https://r/api/x", Some("secret-token"), Some(&json!({"a": "q\"uote\\"})));
        assert!(config.contains("header = \"Authorization: Bearer secret-token\"\n"));
        assert!(config.contains(r#"data-raw = "{\"a\":\"q\\\"uote\\\\\"}""#), "{config}");
        assert_eq!(setting("url", "a\nb"), "url = \"a\\nb\"\n");
    }
}
