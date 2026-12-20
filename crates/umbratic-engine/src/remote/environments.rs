//! Other computers this one reaches through remote control, as a phone does (`docs/remote.md`, Another computer as
//! the device). The interface on this computer pairs with them and runs the session itself; the engine only keeps
//! each pairing for it, as the phone keeps its own in the Keychain, in `remote/environments.json`, readable by the
//! person alone. For the interface on this computer alone: a phone's session never reaches these (`role.rs`).

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::Value;
use zeroize::Zeroizing;

use super::{cut, direct, held, make_folder, unb64, write_private, Answer};
use crate::model::Environment;

/// The most computers kept, and the longest a pairing may be, as JSON.
const MOST: usize = 16;
const LONGEST_PAIRING: usize = 8 * 1024;

pub struct Environments {
    path: PathBuf,
    list: Mutex<Vec<Environment>>,
}

impl Environments {
    /// Those kept in `<data>/remote/environments.json`; none, and no file made, until one is added.
    pub fn new(data: &Path) -> Environments {
        let path = data.join("remote").join("environments.json");
        let list = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&Zeroizing::new(text)).unwrap_or_else(|error| {
                crate::log_warn!("remote", "the other computers could not be read: {error}");
                Vec::new()
            }),
            Err(_) => Vec::new(),
        };
        Environments { path, list: Mutex::new(list) }
    }

    pub fn list(&self) -> Vec<Environment> {
        held(&self.list).clone()
    }

    /// Answers `environments.resolve`: resolves a Tailscale IPv4 or MagicDNS hostname to its `100.64.0.0/10` IPv4.
    pub async fn resolve_host(&self, host: &str) -> Option<String> {
        direct::resolve_tailnet_host(host).await.map(|ip| ip.to_string())
    }

    /// Answers `environments.add`, `.update` and `.remove` with the whole list as it is after.
    pub fn call(&self, method: &str, params: &Value) -> Answer<Vec<Environment>> {
        let mut list = held(&self.list);
        let mut changed = list.clone();
        match method {
            "environments.add" => {
                let pairing = pairing(&params["pairing"])?;
                let id = pairing["pairingId"].as_str().expect("checked").to_owned();
                let name = name(params.get("name"), &pairing)?;
                let environment = Environment { id, name, pairing, disconnected: false };
                match changed.iter().position(|kept| kept.id == environment.id) {
                    Some(at) => changed[at] = environment,
                    None if changed.len() >= MOST => return Err(format!("At most {MOST} computers can be added.")),
                    None => changed.push(environment),
                }
            }
            "environments.update" => {
                let id = params["id"].as_str().ok_or("That `id` value is not the right shape.")?;
                let kept = changed.iter_mut().find(|kept| kept.id == id).ok_or("That computer is not here anymore.")?;
                if let Some(given) = params.get("pairing").filter(|given| !given.is_null()) {
                    let given = pairing(given)?;
                    if given["pairingId"].as_str() != Some(id) {
                        return Err("That pairing is for another computer.".to_owned());
                    }
                    kept.pairing = given;
                }
                if let Some(given) = params.get("name").filter(|given| !given.is_null()) {
                    kept.name = name(Some(given), &kept.pairing)?;
                }
                if let Some(given) = params.get("disconnected").filter(|given| !given.is_null()) {
                    kept.disconnected = given.as_bool().ok_or("That `disconnected` value is not the right shape.")?;
                }
            }
            "environments.remove" => {
                let id = params["id"].as_str().ok_or("That `id` value is not the right shape.")?;
                changed.retain(|kept| kept.id != id);
            }
            _ => return Err(format!("The engine does not know `{method}`.")),
        }
        if changed != *list {
            self.save(&changed)?;
            *list = changed;
        }
        Ok(list.clone())
    }

    /// Writes the list all at once, readable by the person alone. Called with the list held, so writes never cross.
    fn save(&self, list: &[Environment]) -> Answer<()> {
        make_folder(self.path.parent().expect("a file in a folder"))?;
        let text = Zeroizing::new(serde_json::to_string(list).expect("the list serializes"));
        write_private(&self.path, text.as_bytes(), false).map(|_| ()).map_err(|error| format!("The other computers could not be kept: {error}."))
    }
}

/// A pairing as the interface's remote client keeps it, checked only as far as the engine needs: an object with the
/// pairing's id (16 bytes, or 8 bytes for a short-id relay phrase) and the relay's origin, not too long.
fn pairing(given: &Value) -> Answer<Value> {
    let fine = given.is_object()
        && given["pairingId"].as_str().and_then(unb64).is_some_and(|id| id.len() == 16 || id.len() == 8)
        && given["relay"].as_str().and_then(host).is_some()
        && given.to_string().len() <= LONGEST_PAIRING;
    if fine {
        Ok(given.clone())
    } else {
        Err("That pairing cannot be read.".to_owned())
    }
}

/// The name given, or the relay's host when none is.
fn name(given: Option<&Value>, pairing: &Value) -> Answer<String> {
    let name = match given.filter(|given| !given.is_null()) {
        Some(given) => cut(given.as_str().ok_or("That `name` value is not the right shape.")?),
        None => String::new(),
    };
    if !name.is_empty() {
        return Ok(name);
    }
    Ok(pairing["relay"].as_str().and_then(host).unwrap_or_default())
}

/// The host of an `http` or `https` origin, without its port.
fn host(origin: &str) -> Option<String> {
    let (scheme, rest) = origin.trim().split_once("://")?;
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
        return None;
    }
    let host = rest.split('/').next().unwrap_or_default();
    let host = host.rsplit_once(':').filter(|(_, port)| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())).map_or(host, |(name, _)| name);
    let fine = !host.is_empty() && host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    fine.then(|| host.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::b64;
    use serde_json::json;

    fn stored(id: u8, relay: &str) -> Value {
        json!({"v": 1, "relay": relay, "pairingId": b64(&[id; 16]), "computerKey": b64(&[1; 32]), "secret": null, "deviceKey": b64(&[2; 32]), "sessionKey": b64(&[3; 32]), "claimed": true})
    }

    fn ids(list: &[Environment]) -> Vec<String> {
        list.iter().map(|environment| environment.id.clone()).collect()
    }

    #[test]
    fn added_updated_and_removed_in_the_order_added() {
        let data = tempfile::tempdir().unwrap();
        let environments = Environments::new(data.path());
        assert!(environments.list().is_empty());
        assert!(!data.path().join("remote").exists(), "nothing is made until one is added");

        let list = environments.call("environments.add", &json!({"name": "  Mini PC  ", "pairing": stored(7, "https://relay.example.com")})).unwrap();
        assert_eq!(list, [Environment { id: b64(&[7; 16]), name: "Mini PC".into(), pairing: stored(7, "https://relay.example.com"), disconnected: false }]);
        let list = environments.call("environments.add", &json!({"name": "", "pairing": stored(8, "http://100.64.1.2:8787")})).unwrap();
        assert_eq!(list[1].name, "100.64.1.2");
        assert_eq!(ids(&list), [b64(&[7; 16]), b64(&[8; 16])]);

        // The same id again replaces it where it was.
        let again = environments.call("environments.add", &json!({"name": "Studio", "pairing": stored(7, "https://other.example.com")})).unwrap();
        assert_eq!(ids(&again), [b64(&[7; 16]), b64(&[8; 16])]);
        assert_eq!((again[0].name.as_str(), again[0].pairing["relay"].as_str()), ("Studio", Some("https://other.example.com")));

        let mut claimed = stored(8, "http://100.64.1.2:8787");
        claimed["claimed"] = json!(false);
        let updated = environments.call("environments.update", &json!({"id": b64(&[8; 16]), "name": "Desk", "pairing": claimed})).unwrap();
        assert_eq!((updated[1].name.as_str(), &updated[1].pairing["claimed"]), ("Desk", &json!(false)));
        let renamed = environments.call("environments.update", &json!({"id": b64(&[8; 16]), "name": "Den"})).unwrap();
        assert_eq!((renamed[1].name.as_str(), &renamed[1].pairing["claimed"]), ("Den", &json!(false)));

        // Disconnected until connected again; a rename leaves that be.
        let off = environments.call("environments.update", &json!({"id": b64(&[8; 16]), "disconnected": true})).unwrap();
        assert!(off[1].disconnected && !off[0].disconnected);
        assert!(environments.call("environments.update", &json!({"id": b64(&[8; 16]), "name": "Den 2"})).unwrap()[1].disconnected);
        assert!(environments.call("environments.update", &json!({"id": b64(&[8; 16]), "disconnected": "yes"})).is_err());
        assert!(Environments::new(data.path()).list()[1].disconnected, "kept across a restart");
        let on = environments.call("environments.update", &json!({"id": b64(&[8; 16]), "name": "Den", "disconnected": false})).unwrap();
        assert!(!on[1].disconnected);
        assert!(serde_json::to_value(&on[1]).unwrap().get("disconnected").is_none(), "a connected one is kept as before");

        let left = environments.call("environments.remove", &json!({"id": b64(&[7; 16])})).unwrap();
        assert_eq!(ids(&left), [b64(&[8; 16])]);
        assert_eq!(environments.call("environments.remove", &json!({"id": "gone"})).unwrap(), left);

        // Kept across a restart, as they were.
        assert_eq!(Environments::new(data.path()).list(), left);
    }

    #[test]
    fn what_cannot_be_read_is_refused() {
        let data = tempfile::tempdir().unwrap();
        let environments = Environments::new(data.path());
        let mut long = stored(1, "https://relay.example.com");
        long["padding"] = json!("x".repeat(LONGEST_PAIRING));
        let mut short_id = stored(1, "https://relay.example.com");
        short_id["pairingId"] = json!(b64(&[1; 15]));
        let mut no_relay = stored(1, "https://relay.example.com");
        no_relay.as_object_mut().unwrap().remove("relay");
        for bad in [json!(null), json!("umbratic://pair?v=1"), json!([]), long, short_id, no_relay, stored(1, "file:///etc"), stored(1, "https://")] {
            assert_eq!(environments.call("environments.add", &json!({"name": "x", "pairing": bad})), Err("That pairing cannot be read.".to_owned()), "{bad}");
        }
        assert!(environments.call("environments.add", &json!({"name": 3, "pairing": stored(1, "https://relay.example.com")})).is_err());
        assert!(environments.list().is_empty());

        // A name too long is cut, one with nothing in it becomes the relay's host.
        let list = environments.call("environments.add", &json!({"name": "n".repeat(80), "pairing": stored(1, "https://Relay.Example.com/")})).unwrap();
        assert_eq!(list[0].name, "n".repeat(60));
        let list = environments.call("environments.update", &json!({"id": b64(&[1; 16]), "name": " \n "})).unwrap();
        assert_eq!(list[0].name, "relay.example.com");

        assert_eq!(environments.call("environments.update", &json!({"id": b64(&[2; 16]), "name": "x"})), Err("That computer is not here anymore.".to_owned()));
        assert_eq!(
            environments.call("environments.update", &json!({"id": b64(&[1; 16]), "pairing": stored(2, "https://relay.example.com")})),
            Err("That pairing is for another computer.".to_owned())
        );
        assert!(environments.call("environments.remove", &json!({})).is_err());

        for id in 2..=MOST as u8 {
            environments.call("environments.add", &json!({"name": "x", "pairing": stored(id, "https://relay.example.com")})).unwrap();
        }
        let one_more = environments.call("environments.add", &json!({"name": "x", "pairing": stored(99, "https://relay.example.com")}));
        assert_eq!(one_more, Err(format!("At most {MOST} computers can be added.")));
        // Replacing one is not adding one.
        assert!(environments.call("environments.add", &json!({"name": "y", "pairing": stored(1, "https://relay.example.com")})).is_ok());
        assert_eq!(environments.list().len(), MOST);
    }

    #[test]
    fn the_file_is_the_persons_alone() {
        let data = tempfile::tempdir().unwrap();
        let environments = Environments::new(data.path());
        environments.call("environments.add", &json!({"name": "Mini PC", "pairing": stored(7, "https://relay.example.com")})).unwrap();
        let folder = data.path().join("remote");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(folder.join("environments.json")).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(&folder).unwrap().permissions().mode() & 0o777, 0o700);
        }
        // Written all at once: no file is left behind under another name.
        let names: Vec<String> = std::fs::read_dir(&folder).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["environments.json"]);
        let kept: Vec<Environment> = serde_json::from_str(&std::fs::read_to_string(folder.join("environments.json")).unwrap()).unwrap();
        assert_eq!(kept, environments.list());
    }
}
