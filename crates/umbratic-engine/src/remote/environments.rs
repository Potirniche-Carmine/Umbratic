//! Other computers this one reaches through remote control, as a phone does (`docs/remote.md`).
//! Kept in `<data>/remote/environments.json`, readable by the person alone.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::Value;
use zeroize::Zeroizing;

use super::{b64, cut, direct, held, make_folder, ssh, unb64, write_private, Answer};
use crate::model::{Environment, ProviderId};

const LONGEST_PAIRING: usize = 8 * 1024;

pub struct Environments {
    path: PathBuf,
    list: Mutex<Vec<Environment>>,
}

impl Environments {
    pub fn new(data: &Path) -> Environments {
        let path = data.join("remote").join("environments.json");
        let list = std::fs::read_to_string(&path)
            .ok()
            .map(|text| {
                serde_json::from_str(&Zeroizing::new(text)).unwrap_or_else(|e| {
                    crate::log_warn!("remote", "the other computers could not be read: {e}");
                    Vec::new()
                })
            })
            .unwrap_or_default();
        Environments { path, list: Mutex::new(list) }
    }

    pub fn list(&self) -> Vec<Environment> {
        held(&self.list).clone()
    }

    pub fn clear(&self) {
        held(&self.list).clear();
        let _ = std::fs::remove_file(&self.path);
    }

    pub async fn resolve_host(&self, host: &str) -> Option<String> {
        direct::resolve_tailnet_host(host).await.map(|ip| ip.to_string())
    }

    pub fn call(&self, method: &str, params: &Value) -> Answer<Vec<Environment>> {
        let mut list = held(&self.list);
        let mut changed = list.clone();
        match method {
            "environments.add" if params.get("ssh").is_some_and(|v| !v.is_null()) => {
                let destination = ssh::destination(params["ssh"].as_str().ok_or("That `ssh` value is not the right shape.")?)
                    .ok_or("Type the server as user@host, such as carmine@mini-pc.")?;
                let mut id = [0u8; 16];
                getrandom::fill(&mut id).expect("the system has no source of random numbers");
                let identity = match params.get("identity").filter(|v| !v.is_null()) {
                    Some(v) => ssh::identity(v.as_str().ok_or("That `identity` value is not the right shape.")?)?,
                    None => None,
                };
                let mut env = Environment { id: b64(&id), name: String::new(), pairing: Value::Null, ssh: Some(destination), identity, clis: Vec::new() };
                env.name = name(params.get("name"), &env)?;
                changed.push(env);
            }
            "environments.add" => {
                let pairing = pairing(&params["pairing"])?;
                let id = pairing["pairingId"].as_str().expect("checked").to_owned();
                let mut env = Environment { id, name: String::new(), pairing, ssh: None, identity: None, clis: Vec::new() };
                env.name = name(params.get("name"), &env)?;
                match changed.iter().position(|k| k.id == env.id) {
                    Some(at) => changed[at] = env,
                    None => changed.push(env),
                }
            }
            "environments.update" => {
                let id = params["id"].as_str().ok_or("That `id` value is not the right shape.")?;
                let kept = changed.iter_mut().find(|k| k.id == id).ok_or("That computer is not here anymore.")?;
                if let Some(given) = params.get("pairing").filter(|v| !v.is_null()) {
                    let given = pairing(given)?;
                    if given["pairingId"].as_str() != Some(id) {
                        return Err("That pairing is for another computer.".to_owned());
                    }
                    kept.pairing = given;
                }
                if let Some(given) = params.get("name").filter(|v| !v.is_null()) {
                    kept.name = name(Some(given), kept)?;
                }
                if let Some(given) = params.get("clis").filter(|v| !v.is_null()) {
                    let given: Vec<ProviderId> = serde_json::from_value(given.clone()).map_err(|_| "That `clis` value is not the right shape.")?;
                    let mut seen = std::collections::HashSet::new();
                    kept.clis = given.into_iter().filter(|id| seen.insert(*id)).collect();
                }
            }
            "environments.remove" => {
                let id = params["id"].as_str().ok_or("That `id` value is not the right shape.")?;
                changed.retain(|k| k.id != id);
            }
            _ => return Err(format!("The engine does not know `{method}`.")),
        }
        if changed != *list {
            self.save(&changed)?;
            *list = changed;
        }
        Ok(list.clone())
    }

    fn save(&self, list: &[Environment]) -> Answer<()> {
        make_folder(self.path.parent().expect("a file in a folder"))?;
        let text = Zeroizing::new(serde_json::to_string(list).expect("the list serializes"));
        write_private(&self.path, text.as_bytes(), false).map(|_| ()).map_err(|e| format!("The other computers could not be kept: {e}."))
    }
}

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

fn name(given: Option<&Value>, env: &Environment) -> Answer<String> {
    let name = match given.filter(|v| !v.is_null()) {
        Some(v) => cut(v.as_str().ok_or("That `name` value is not the right shape.")?),
        None => String::new(),
    };
    if !name.is_empty() {
        return Ok(name);
    }
    Ok(env.ssh.as_deref().map_or_else(|| env.pairing["relay"].as_str().and_then(host).unwrap_or_default(), ssh::host_name))
}

fn host(origin: &str) -> Option<String> {
    let (scheme, rest) = origin.trim().split_once("://")?;
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
        return None;
    }
    let host = rest.split('/').next().unwrap_or_default();
    let host = host.rsplit_once(':').filter(|(_, p)| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())).map_or(host, |(n, _)| n);
    (!host.is_empty() && host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))).then(|| host.to_ascii_lowercase())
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
        list.iter().map(|e| e.id.clone()).collect()
    }

    #[test]
    fn added_updated_and_removed_in_the_order_added() {
        let data = tempfile::tempdir().unwrap();
        let environments = Environments::new(data.path());
        assert!(environments.list().is_empty());
        assert!(!data.path().join("remote").exists());

        let list = environments.call("environments.add", &json!({"name": "  Mini PC  ", "pairing": stored(7, "https://relay.example.com")})).unwrap();
        assert_eq!(
            list,
            [Environment {
                id: b64(&[7; 16]),
                name: "Mini PC".into(),
                pairing: stored(7, "https://relay.example.com"),
                ssh: None,
                identity: None,
                clis: Vec::new()
            }]
        );
        let list = environments.call("environments.add", &json!({"name": "", "pairing": stored(8, "http://100.64.1.2:8787")})).unwrap();
        assert_eq!(list[1].name, "100.64.1.2");
        assert_eq!(ids(&list), [b64(&[7; 16]), b64(&[8; 16])]);

        let again = environments.call("environments.add", &json!({"name": "Studio", "pairing": stored(7, "https://other.example.com")})).unwrap();
        assert_eq!(ids(&again), [b64(&[7; 16]), b64(&[8; 16])]);
        assert_eq!((again[0].name.as_str(), again[0].pairing["relay"].as_str()), ("Studio", Some("https://other.example.com")));

        let mut claimed = stored(8, "http://100.64.1.2:8787");
        claimed["claimed"] = json!(false);
        let updated = environments.call("environments.update", &json!({"id": b64(&[8; 16]), "name": "Desk", "pairing": claimed})).unwrap();
        assert_eq!((updated[1].name.as_str(), &updated[1].pairing["claimed"]), ("Desk", &json!(false)));
        let renamed = environments.call("environments.update", &json!({"id": b64(&[8; 16]), "name": "Den"})).unwrap();
        assert_eq!((renamed[1].name.as_str(), &renamed[1].pairing["claimed"]), ("Den", &json!(false)));

        let left = environments.call("environments.remove", &json!({"id": b64(&[7; 16])})).unwrap();
        assert_eq!(ids(&left), [b64(&[8; 16])]);
        assert_eq!(environments.call("environments.remove", &json!({"id": "gone"})).unwrap(), left);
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

        for id in 2..=40u8 {
            environments.call("environments.add", &json!({"name": "x", "pairing": stored(id, "https://relay.example.com")})).unwrap();
        }
        assert!(environments.call("environments.add", &json!({"name": "y", "pairing": stored(1, "https://relay.example.com")})).is_ok());
        assert_eq!(environments.list().len(), 40);
    }

    #[test]
    fn a_server_is_added_by_its_ssh_address() {
        let data = tempfile::tempdir().unwrap();
        let environments = Environments::new(data.path());
        let list = environments.call("environments.add", &json!({"name": "", "ssh": "ssh carmine@mini-pc"})).unwrap();
        assert_eq!((list[0].name.as_str(), list[0].ssh.as_deref(), &list[0].pairing), ("mini-pc", Some("carmine@mini-pc"), &Value::Null));
        assert_eq!(unb64(&list[0].id).map(|id| id.len()), Some(16));
        let two = environments.call("environments.add", &json!({"name": "Build box", "ssh": "me@build.example.com:2222"})).unwrap();
        assert_eq!((two[1].name.as_str(), two[1].ssh.as_deref()), ("Build box", Some("ssh://me@build.example.com:2222")));
        assert_ne!(two[0].id, two[1].id);
        let renamed = environments.call("environments.update", &json!({"id": two[0].id, "name": ""})).unwrap();
        assert_eq!(renamed[0].name, "mini-pc");
        assert!(environments.call("environments.add", &json!({"ssh": "-oProxyCommand=x"})).is_err());
        assert!(environments.call("environments.add", &json!({"ssh": 3})).is_err());
        let key = data.path().join("id_test");
        std::fs::write(&key, "key").unwrap();
        let keyed = environments.call("environments.add", &json!({"ssh": "me@box", "identity": key.to_str()})).unwrap();
        assert_eq!(keyed[2].identity.as_deref(), key.to_str());
        assert!(environments.call("environments.add", &json!({"ssh": "me@box", "identity": "/nowhere/id"})).is_err());
        environments.call("environments.remove", &json!({"id": keyed[2].id})).unwrap();
        let kept: Value = serde_json::from_str(&std::fs::read_to_string(data.path().join("remote/environments.json")).unwrap()).unwrap();
        assert_eq!((&kept[0]["ssh"], &kept[0]["pairing"]), (&json!("carmine@mini-pc"), &Value::Null));
        assert_eq!(Environments::new(data.path()).list(), renamed);
    }

    #[test]
    fn a_server_remembers_the_clis_set_up_there() {
        let data = tempfile::tempdir().unwrap();
        let environments = Environments::new(data.path());
        let list = environments.call("environments.add", &json!({"name": "", "ssh": "carmine@mini-pc"})).unwrap();
        let id = list[0].id.clone();
        assert!(list[0].clis.is_empty());
        assert!(!std::fs::read_to_string(data.path().join("remote/environments.json")).unwrap().contains("clis"));
        let list = environments.call("environments.update", &json!({"id": id, "clis": ["claude", "codex", "claude"]})).unwrap();
        assert_eq!(list[0].clis, [ProviderId::Claude, ProviderId::Codex]);
        let list = environments.call("environments.update", &json!({"id": id, "name": "Pi"})).unwrap();
        assert_eq!((list[0].name.as_str(), list[0].clis.as_slice()), ("Pi", [ProviderId::Claude, ProviderId::Codex].as_slice()));
        assert_eq!(environments.call("environments.update", &json!({"id": id, "clis": ["nope"]})), Err("That `clis` value is not the right shape.".to_owned()));
        assert_eq!(environments.call("environments.update", &json!({"id": id, "clis": "claude"})), Err("That `clis` value is not the right shape.".to_owned()));
        assert_eq!(Environments::new(data.path()).list(), list);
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
        let names: Vec<String> = std::fs::read_dir(&folder).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["environments.json"]);
        let kept: Vec<Environment> = serde_json::from_str(&std::fs::read_to_string(folder.join("environments.json")).unwrap()).unwrap();
        assert_eq!(kept, environments.list());
    }
}
