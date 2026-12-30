//! How the interface and the engine know each other. `packages/app/src/link.ts` is the other end and
//! `packages/app/src/protocol.ts` describes the exchange.
//!
//! The app that starts the engine reads a 256-bit key from the engine's first line and hands it to its interface;
//! the key itself never crosses the socket. Each side opens with 32 random bytes and proves that it holds the key by
//! what HKDF-SHA256 makes of the key and both. A program without it gets no further than the opening. The frames after
//! that are plain JSON: the socket is open to this computer only, and a server's comes through the person's own SSH.

use hkdf::Hkdf;
use serde_json::{json, Value};
use sha2::Sha256;

pub const VERSION: u64 = 2;
const FROM_INTERFACE: &[u8] = b"umbratic interface";
const FROM_ENGINE: &[u8] = b"umbratic engine";
const MEDIA_TOKEN: &[u8] = b"umbratic media";

const HEX: &[u8; 16] = b"0123456789abcdef";

const UNHEX: [u8; 256] = {
    let mut table = [0xffu8; 256];
    let mut i = 0u8;
    while i < 10 {
        table[(b'0' + i) as usize] = i;
        i += 1;
    }
    let mut i = 0u8;
    while i < 6 {
        table[(b'a' + i) as usize] = 10 + i;
        table[(b'A' + i) as usize] = 10 + i;
        i += 1;
    }
    table
};

const HEX_PAIRS: [[u8; 2]; 256] = {
    let mut table = [[0u8; 2]; 256];
    let mut i = 0usize;
    while i < 256 {
        table[i] = [HEX[i >> 4], HEX[i & 0x0f]];
        i += 1;
    }
    table
};

fn random() -> [u8; 32] {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("the system has no source of random numbers");
    bytes
}

fn hex(bytes: &[u8]) -> String {
    let mut out = Vec::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.extend_from_slice(&HEX_PAIRS[byte as usize]);
    }
    // SAFETY: every byte pushed comes from the ASCII table `HEX`.
    unsafe { String::from_utf8_unchecked(out) }
}

/// Generates a fresh 256-bit lowercase hex bearer token from OS entropy.
pub fn fresh_token() -> String {
    hex(&random())
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return None;
    }
    bytes
        .chunks_exact(2)
        .map(|pair| {
            let (hi, lo) = (UNHEX[pair[0] as usize], UNHEX[pair[1] as usize]);
            ((hi | lo) & 0xf0 == 0).then_some((hi << 4) | lo)
        })
        .collect()
}

/// Whether two secrets are the same, in a time that does not say where they differ.
pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

/// The key of one launch of the engine.
pub struct Key([u8; 32]);

impl Key {
    pub fn new() -> Key {
        Key(random())
    }

    /// The key the app that starts the engine chose, as 64 hex digits, so an engine it starts again after a crash
    /// answers its interface on the same key. `None` for anything else.
    pub fn from_hex(text: &str) -> Option<Key> {
        let bytes: [u8; 32] = unhex(text)?.try_into().ok()?;
        Some(Key(bytes))
    }

    /// As the app that started the engine passes it to its interface.
    pub fn hex(&self) -> String {
        hex(&self.0)
    }

    /// Separate one-way token derived from the launch key for authenticating local HTTP `/media` image fetches
    /// without ever exposing the launch key itself.
    pub fn media_token(&self) -> String {
        let mut token = [0u8; 32];
        Hkdf::<Sha256>::new(None, &self.0)
            .expand(MEDIA_TOKEN, &mut token)
            .expect("32 bytes is a length HKDF-SHA256 gives");
        hex(&token)
    }

    /// The engine's side of a connection: what it answers the interface's opening line with, and what the interface has
    /// to send next. `None` when the line is not an opening.
    pub fn accept(&self, opening: &str) -> Option<(String, Expected)> {
        let opening: Value = serde_json::from_str(opening).ok()?;
        let theirs = unhex(opening["salt"].as_str()?).filter(|salt| salt.len() == 32 && opening["umbratic"] == VERSION)?;
        let ours = random();
        let (interface, engine) = self.proofs(&theirs, &ours);
        Some((json!({"umbratic": VERSION, "salt": hex(&ours), "proof": hex(&engine)}).to_string(), Expected(interface)))
    }

    /// What proves that the interface, and the engine, hold the key.
    fn proofs(&self, interface_salt: &[u8], engine_salt: &[u8]) -> ([u8; 32], [u8; 32]) {
        let schedule = Hkdf::<Sha256>::new(Some(&[interface_salt, engine_salt].concat()), &self.0);
        let proof = |name: &[u8]| {
            let mut proof = [0u8; 32];
            schedule.expand(name, &mut proof).expect("32 bytes is a length HKDF-SHA256 gives");
            proof
        };
        (proof(FROM_INTERFACE), proof(FROM_ENGINE))
    }
}

/// The proof the interface owes before anything it says is read.
pub struct Expected([u8; 32]);

impl Expected {
    pub fn is(&self, frame: &str) -> bool {
        let given = serde_json::from_str::<Value>(frame).ok().and_then(|frame| unhex(frame["proof"].as_str()?));
        given.is_some_and(|given| same(&given, &self.0))
    }
}

impl Default for Key {
    fn default() -> Self {
        Key::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chosen_key_is_read_back_and_nothing_else_is() {
        let key = Key::new();
        assert_eq!(Key::from_hex(&key.hex()).map(|again| again.0), Some(key.0));
        assert!(Key::from_hex(&key.hex()[2..]).is_none());
        assert!(Key::from_hex(&format!("{}00", key.hex())).is_none());
        assert!(Key::from_hex(&"g".repeat(64)).is_none());
        assert!(Key::from_hex("").is_none());
    }

    #[test]
    fn only_the_holder_of_the_key_gets_past_the_opening() {
        let key = Key::new();
        let salt = random();
        let opening = json!({"umbratic": VERSION, "salt": hex(&salt)}).to_string();
        let (reply, expected) = key.accept(&opening).unwrap();
        let reply: Value = serde_json::from_str(&reply).unwrap();
        let (interface, engine) = key.proofs(&salt, &unhex(reply["salt"].as_str().unwrap()).unwrap());
        assert_eq!(reply["proof"], hex(&engine));
        assert!(expected.is(&json!({"proof": hex(&interface)}).to_string()));
        // Not the engine's own proof sent back, nor one of another key or another connection, nor anything else.
        let (stranger, _) = Key::new().proofs(&salt, &unhex(reply["salt"].as_str().unwrap()).unwrap());
        let (earlier, _) = key.proofs(&salt, &random());
        for wrong in [hex(&engine), hex(&stranger), hex(&earlier), hex(&interface)[2..].to_owned(), String::new()] {
            assert!(!expected.is(&json!({"proof": wrong}).to_string()));
        }
        assert!(!expected.is(r#"{"id":1,"method":"snapshot","params":{}}"#) && !expected.is(""));
    }

    #[test]
    fn an_opening_line_must_be_one() {
        let key = Key::new();
        assert!(key.accept("hello").is_none());
        assert!(key.accept(r#"{"umbratic":2,"salt":"00"}"#).is_none());
        assert!(key.accept(&json!({"umbratic": 1, "salt": hex(&random())}).to_string()).is_none());
    }

    /// `tests/app/link.test.mjs` has the same values.
    #[test]
    fn the_proofs_are_those_of_the_interface() {
        let key = Key([0x11; 32]);
        let (interface, engine) = key.proofs(&[0x22; 32], &[0x33; 32]);
        assert_eq!(hex(&interface), "581736cf3f1d6a484a27d28ea07d7b6172ff24751ca60a0bfaeccd313d3a1ac5");
        assert_eq!(hex(&engine), "38a543aaf72702a2b023475bd7efdb42e93257c2294d9e9aa0c5fc0c0ec4bc34");
        assert_eq!(key.media_token(), "7866ca48597d4f4561a1ff55834fd4e7344f2ee90dd56de3f363952ac0ea6775");
    }
}
