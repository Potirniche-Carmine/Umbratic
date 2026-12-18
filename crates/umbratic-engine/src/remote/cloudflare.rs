//! Setting a relay up on the person's own Cloudflare account (`docs/remote.md`, Setting a relay up): with an API
//! token they give once, the relay's one file is uploaded as a Worker that answers to this computer alone. The token
//! is held only while this runs: it is never written down or logged, and goes nowhere but to Cloudflare.

use std::time::Duration;

use serde_json::{json, Value};
use zeroize::Zeroizing;

use super::relay::{self, Api, Failure};
use super::{b64, random32};

/// The relay, as it is deployed: the file is uploaded as it is written.
pub const RELAY: &str = include_str!("../../../../relay/src/relay.js");
/// The date of the Workers runtime the relay is written for, as `relay/wrangler.jsonc` has it.
const COMPATIBILITY_DATE: &str = "2026-11-14";
const MODULE: &str = "relay.js";

/// How long a new relay may take to answer at its address, and how often it is asked.
const ANSWERS_WITHIN: Duration = Duration::from_secs(5 * 60);
const ASK_EVERY: Duration = Duration::from_secs(3);

/// How far setting up is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Account,
    Upload,
    Wait,
}

/// A relay that was set up: its address, and where on Cloudflare it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Deployed {
    pub origin: String,
    pub account: String,
    pub worker: String,
}

/// Cloudflare's API, with the token it is asked with.
pub struct Cloudflare {
    api: String,
    /// In a test, the address the relay answers at, in place of the Worker's own.
    address: Option<String>,
    token: Zeroizing<String>,
}

/// `count` lowercase letters and digits at random, the first a letter.
fn random_name(count: usize) -> String {
    const LETTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyz";
    const ALL: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let bytes = random32();
    (0..count).map(|at| if at == 0 { LETTERS[usize::from(bytes[at]) % LETTERS.len()] } else { ALL[usize::from(bytes[at]) % ALL.len()] } as char).collect()
}

/// The parts of the upload: the Worker's settings, and its one module.
fn upload_body(boundary: &str, owner: &[u8; 32]) -> String {
    let metadata = json!({
        "main_module": MODULE,
        "compatibility_date": COMPATIBILITY_DATE,
        "bindings": [
            {"type": "durable_object_namespace", "name": "RELAY", "class_name": "Relay"},
            {"type": "plain_text", "name": "OWNER", "text": b64(owner)},
        ],
        "migrations": {"new_tag": "v1", "new_sqlite_classes": ["Relay"]},
    });
    format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"metadata\"\r\nContent-Type: application/json\r\n\r\n{metadata}\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"{MODULE}\"; filename=\"{MODULE}\"\r\nContent-Type: application/javascript+module\r\n\r\n{RELAY}\r\n\
         --{boundary}--\r\n"
    )
}

impl Cloudflare {
    /// Cloudflare's API. A debug build can be told a stand-in for it, and the address its relay answers at, with
    /// `UMBRATIC_CLOUDFLARE` (`<the API's address> <the relay's address>`), for tests.
    pub fn new(token: Zeroizing<String>) -> Cloudflare {
        if cfg!(debug_assertions) {
            if let Some((api, address)) = std::env::var("UMBRATIC_CLOUDFLARE").ok().as_deref().and_then(|told| told.split_once(' ')) {
                return Cloudflare { api: api.to_owned(), address: Some(address.to_owned()), token };
            }
        }
        Cloudflare { api: "https://api.cloudflare.com/client/v4".to_owned(), address: None, token }
    }

    /// One request: the `result` of its answer, or Cloudflare's status and first error code with what to show.
    async fn ask(&self, method: &str, path: &str, body: Option<(&str, &str)>) -> Result<Value, (u16, i64, String)> {
        let header = Zeroizing::new(format!("Authorization: Bearer {}", self.token.as_str()));
        let headers = Zeroizing::new(vec![header.as_str().to_owned()]);
        let reached = relay::fetch(method, &format!("{}{path}", self.api), &headers, body).await;
        let (status, said) = reached.map_err(|_| (0, 0, "Cloudflare could not be reached.".to_owned()))?;
        let answer: Value = serde_json::from_str(&said).unwrap_or_default();
        if (200..300).contains(&status) && answer["success"] != false {
            return Ok(answer["result"].clone());
        }
        let error = &answer["errors"][0];
        let code = error["code"].as_i64().unwrap_or(0);
        let shown = match (status, error["message"].as_str().map(str::trim).filter(|message| !message.is_empty())) {
            (401, _) => "Cloudflare did not take that token.".to_owned(),
            (403, _) => "That token may not do this. It needs to edit Workers scripts on your account.".to_owned(),
            (_, Some(message)) => format!("Cloudflare: {}", message.chars().take(160).collect::<String>()),
            _ => format!("Cloudflare answered {status}."),
        };
        Err((status, code, shown))
    }

    /// Sets a relay up that answers to `device`, and waits until it does. `said` hears each step as it begins.
    pub async fn deploy(&self, device: &ed25519_dalek::SigningKey, said: impl Fn(Step)) -> Result<Deployed, String> {
        let shown = |(_, _, shown): (u16, i64, String)| shown;
        said(Step::Account);
        let accounts = self.ask("GET", "/accounts?per_page=50", None).await.map_err(shown)?;
        let account = match accounts.as_array().map(Vec::as_slice) {
            Some([account]) => account["id"].as_str().filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric())).ok_or("Cloudflare's answer could not be read.")?.to_owned(),
            Some([]) | None => return Err("That token reaches no Cloudflare account.".to_owned()),
            Some(_) => return Err("That token reaches more than one Cloudflare account. Make one for a single account.".to_owned()),
        };
        let subdomain = match self.ask("GET", &format!("/accounts/{account}/workers/subdomain"), None).await {
            Ok(result) => result["subdomain"].as_str().unwrap_or_default().to_owned(),
            // An account that never had a Worker has no subdomain yet.
            Err((404, _, _)) | Err((_, 10007, _)) => String::new(),
            Err(failed) => return Err(shown(failed)),
        };
        let subdomain = if subdomain.is_empty() {
            let wanted = json!({"subdomain": random_name(12)}).to_string();
            let made = self.ask("PUT", &format!("/accounts/{account}/workers/subdomain"), Some(("application/json", &wanted))).await.map_err(shown)?;
            made["subdomain"].as_str().unwrap_or_default().to_owned()
        } else {
            subdomain
        };
        if subdomain.is_empty() || !subdomain.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err("Cloudflare's answer could not be read.".to_owned());
        }

        said(Step::Upload);
        let worker = format!("umbratic-relay-{}", random_name(8));
        let boundary = format!("umbratic-{}", random_name(24));
        let body = upload_body(&boundary, &device.verifying_key().to_bytes());
        let script = format!("/accounts/{account}/workers/scripts/{worker}");
        self.ask("PUT", &script, Some((&format!("multipart/form-data; boundary={boundary}"), &body))).await.map_err(shown)?;
        let open = json!({"enabled": true, "previews_enabled": false}).to_string();
        if let Err(failed) = self.ask("POST", &format!("{script}/subdomain"), Some(("application/json", &open))).await {
            // A Worker with no address is of no use: it is not left behind.
            let _ = self.ask("DELETE", &format!("{script}?force=true"), None).await;
            return Err(shown(failed));
        }

        said(Step::Wait);
        let address = self.address.clone().unwrap_or_else(|| format!("https://{worker}.{subdomain}.workers.dev"));
        let origin = relay::usable(&address).ok_or("Cloudflare's answer could not be read.")?;
        let api = Api::new(&origin, device);
        let started = std::time::Instant::now();
        loop {
            match api.ask("GET", "/api/relay", None).await {
                Ok(_) => return Ok(Deployed { origin, account, worker }),
                // An answer that is the relay's own means it is up, and will not come to take this computer.
                Err(failure @ Failure::Said { .. }) if !failure.code().is_empty() => return Err(failure.shown()),
                Err(_) if started.elapsed() > ANSWERS_WITHIN => {
                    return Err(format!("The relay is on Cloudflare but does not answer yet. Add {origin} as a relay address in a few minutes."));
                }
                Err(_) => tokio::time::sleep(ASK_EVERY).await,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_upload_names_the_owner_and_the_class() {
        let body = upload_body("edge", &[3u8; 32]);
        assert!(body.starts_with("--edge\r\nContent-Disposition: form-data; name=\"metadata\"\r\n"));
        assert!(body.ends_with("\r\n--edge--\r\n"));
        let metadata: Value = serde_json::from_str(body.split("\r\n\r\n").nth(1).unwrap().split("\r\n--edge").next().unwrap()).unwrap();
        assert_eq!(metadata["main_module"], "relay.js");
        assert_eq!(metadata["bindings"][0], json!({"type": "durable_object_namespace", "name": "RELAY", "class_name": "Relay"}));
        assert_eq!(metadata["bindings"][1]["text"], b64(&[3u8; 32]));
        assert_eq!(metadata["migrations"], json!({"new_tag": "v1", "new_sqlite_classes": ["Relay"]}));
        assert!(body.contains("Content-Type: application/javascript+module\r\n\r\n"));
        // The relay is uploaded as it is written, and is the single-owner one.
        assert!(body.contains(RELAY) && RELAY.contains("export class Relay") && RELAY.contains("OWNER"));
        // No line of the relay can be taken for the end of a part.
        assert!(!RELAY.contains("--edge"));
    }

    #[test]
    fn names_are_letters_and_digits_and_begin_with_a_letter() {
        for _ in 0..50 {
            let name = random_name(12);
            assert_eq!(name.len(), 12);
            assert!(name.as_bytes()[0].is_ascii_lowercase());
            assert!(name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()));
        }
    }
}
