//! The seal on everything the interface and the engine say to each other. `packages/app/src/link.ts` is the other
//! end and `packages/app/src/protocol.ts` describes the exchange.
//!
//! The app that starts the engine reads a 256-bit key from the engine's first line and hands it to its interface;
//! the key itself never crosses the socket. Each side opens with 32 random bytes, both keys of a connection come
//! from the launch's key and those bytes (HKDF-SHA256), and every later frame is AES-256-GCM under a counter. A
//! frame that does not open ends the connection, so a program without the key can neither read nor say anything.

use std::borrow::Cow;

use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use hkdf::Hkdf;
use serde_json::{json, Value};
use sha2::Sha256;

pub const VERSION: u64 = 1;
const FROM_INTERFACE: &[u8] = b"umbratic interface";
const FROM_ENGINE: &[u8] = b"umbratic engine";
const MEDIA_TOKEN: &[u8] = b"umbratic media";
const SCRATCH_RETAIN_CAP: usize = 256 * 1024;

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

fn unhex_into(text: &str, out: &mut Vec<u8>) -> bool {
    let bytes = text.as_bytes();
    if !bytes.len().is_multiple_of(2) {
        return false;
    }
    out.clear();
    out.reserve(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = UNHEX[pair[0] as usize];
        let lo = UNHEX[pair[1] as usize];
        if (hi | lo) & 0xf0 != 0 {
            return false;
        }
        out.push((hi << 4) | lo);
    }
    true
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() / 2);
    unhex_into(text, &mut out).then_some(out)
}

/// JSON with every character outside ASCII written as `\uXXXX`, so the interface needs no UTF-8 decoder.
fn ascii_into(json: &str, out: &mut Vec<u8>) {
    out.clear();
    if json.is_ascii() {
        out.reserve(json.len() + 16);
        out.extend_from_slice(json.as_bytes());
        return;
    }
    let bytes = json.as_bytes();
    out.reserve(bytes.len() + 48);
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] < 0x80 {
            i += 1;
            continue;
        }
        if start < i {
            out.extend_from_slice(&bytes[start..i]);
        }
        let ch = json[i..].chars().next().expect("valid utf-8 boundary");
        let mut units = [0u16; 2];
        for &unit in ch.encode_utf16(&mut units).iter() {
            out.push(b'\\');
            out.push(b'u');
            out.push(HEX[((unit >> 12) & 0x0f) as usize]);
            out.push(HEX[((unit >> 8) & 0x0f) as usize]);
            out.push(HEX[((unit >> 4) & 0x0f) as usize]);
            out.push(HEX[(unit & 0x0f) as usize]);
        }
        i += ch.len_utf8();
        start = i;
    }
    if start < bytes.len() {
        out.extend_from_slice(&bytes[start..]);
    }
}

#[allow(dead_code)]
fn ascii(json: &str) -> Cow<'_, str> {
    if json.is_ascii() {
        return Cow::Borrowed(json);
    }
    let mut out = Vec::with_capacity(json.len() + 32);
    ascii_into(json, &mut out);
    // SAFETY: only ASCII bytes from `json` and ASCII `\uXXXX` escapes were pushed.
    Cow::Owned(unsafe { String::from_utf8_unchecked(out) })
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

    /// The engine's side of a connection: its opening line, and the two ends that line and the interface's make.
    /// `None` when the interface's opening line is not one.
    pub fn accept(&self, opening: &str) -> Option<(String, Sealer, Opener)> {
        let (reply, sealer, opener, _) = self.accept_mode(opening)?;
        Some((reply, sealer, opener))
    }

    /// Like `accept`, also negotiating optional raw binary WebSocket framing when the client sends `"binary": true`
    /// in its opening handshake (eliminating hex encoding/decoding and cutting wire frame sizes in half).
    pub fn accept_mode(&self, opening: &str) -> Option<(String, Sealer, Opener, bool)> {
        let opening: Value = serde_json::from_str(opening).ok()?;
        let theirs = unhex(opening["salt"].as_str()?).filter(|salt| salt.len() == 32 && opening["umbratic"] == VERSION)?;
        let binary = opening["binary"].as_bool() == Some(true);
        let ours = random();
        let (to_engine, to_interface) = self.derive(&theirs, &ours);
        let reply = if binary {
            json!({"umbratic": VERSION, "salt": hex(&ours), "binary": true, "media": true}).to_string()
        } else {
            json!({"umbratic": VERSION, "salt": hex(&ours), "media": true}).to_string()
        };
        Some((
            reply,
            Sealer { cipher: to_interface, sent: 0, scratch: Vec::with_capacity(4096) },
            Opener { cipher: to_engine, opened: 0 },
            binary,
        ))
    }

    /// The keys for what the interface sends and for what the engine sends.
    fn derive(&self, interface_salt: &[u8], engine_salt: &[u8]) -> (Aes256Gcm, Aes256Gcm) {
        let schedule = Hkdf::<Sha256>::new(Some(&[interface_salt, engine_salt].concat()), &self.0);
        let cipher = |direction: &[u8]| {
            let mut key = [0u8; 32];
            schedule.expand(direction, &mut key).expect("32 bytes is a length HKDF-SHA256 gives");
            Aes256Gcm::new(&key.into())
        };
        (cipher(FROM_INTERFACE), cipher(FROM_ENGINE))
    }
}

impl Default for Key {
    fn default() -> Self {
        Key::new()
    }
}

fn nonce(counter: u64) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[4..].copy_from_slice(&counter.to_be_bytes());
    nonce
}

/// Seals what the engine sends on one connection.
pub struct Sealer {
    cipher: Aes256Gcm,
    sent: u64,
    scratch: Vec<u8>,
}

impl Sealer {
    pub fn seal(&mut self, json: &str) -> String {
        ascii_into(json, &mut self.scratch);
        self.cipher
            .encrypt_in_place(Nonce::from_slice(&nonce(self.sent)), b"", &mut self.scratch)
            .expect("a frame is far below what AES-GCM can seal");
        self.sent += 1;
        let encoded = hex(&self.scratch);
        if self.scratch.capacity() > SCRATCH_RETAIN_CAP {
            self.scratch = Vec::with_capacity(4096);
        }
        encoded
    }

    /// Seals directly to raw AES-256-GCM ciphertext+tag bytes for binary WebSocket frames (no hex overhead).
    pub fn seal_bytes(&mut self, json: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(json.len() + 32);
        ascii_into(json, &mut out);
        self.cipher
            .encrypt_in_place(Nonce::from_slice(&nonce(self.sent)), b"", &mut out)
            .expect("a frame is far below what AES-GCM can seal");
        self.sent += 1;
        out
    }
}

/// Opens what the interface sends on one connection, in the order it was sent.
pub struct Opener {
    cipher: Aes256Gcm,
    opened: u64,
}

impl Opener {
    /// What a frame holds. `None` for anything the holder of the key did not seal as this connection's next frame.
    pub fn open(&mut self, frame: &str) -> Option<Vec<u8>> {
        let mut buf = Vec::with_capacity(frame.len() / 2);
        if !unhex_into(frame, &mut buf) {
            return None;
        }
        self.cipher.decrypt_in_place(Nonce::from_slice(&nonce(self.opened)), b"", &mut buf).ok()?;
        self.opened += 1;
        Some(buf)
    }

    /// Opens a raw binary AES-256-GCM frame directly without hex decoding.
    pub fn open_bytes(&mut self, frame: &[u8]) -> Option<Vec<u8>> {
        let mut buf = frame.to_vec();
        self.cipher.decrypt_in_place(Nonce::from_slice(&nonce(self.opened)), b"", &mut buf).ok()?;
        self.opened += 1;
        Some(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes_gcm::aead::Aead;

    /// The interface's side, as `link.ts` does it.
    fn interface(key: &Key, salt: &[u8; 32], reply: &str) -> (Aes256Gcm, Aes256Gcm) {
        let reply: Value = serde_json::from_str(reply).unwrap();
        key.derive(salt, &unhex(reply["salt"].as_str().unwrap()).unwrap())
    }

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
    fn both_ends_read_each_other_and_nobody_else() {
        let key = Key::new();
        let salt = random();
        let (reply, mut sealer, mut opener) = key.accept(&json!({"umbratic": 1, "salt": hex(&salt)}).to_string()).unwrap();
        let (to_engine, to_interface) = interface(&key, &salt, &reply);

        let frame = sealer.seal(r#"{"event":"message","data":"héllo 🙂"}"#);
        let plain = to_interface.decrypt(Nonce::from_slice(&nonce(0)), unhex(&frame).unwrap().as_slice()).unwrap();
        assert!(plain.is_ascii());
        assert_eq!(serde_json::from_slice::<Value>(&plain).unwrap()["data"], "héllo 🙂");

        let request = |counter: u64, text: &str| hex(&to_engine.encrypt(Nonce::from_slice(&nonce(counter)), text.as_bytes()).unwrap());
        assert_eq!(opener.open(&request(0, r#"{"id":1}"#)).unwrap(), br#"{"id":1}"#);
        // The same frame again, a frame out of order, and a frame under another launch's key all fail.
        assert!(opener.open(&request(0, r#"{"id":1}"#)).is_none());
        assert!(opener.open(&request(2, r#"{"id":3}"#)).is_none());
        assert_eq!(opener.open(&request(1, r#"{"id":2}"#)).unwrap(), br#"{"id":2}"#);
        let (_, _, mut stranger) = Key::new().accept(&json!({"umbratic": 1, "salt": hex(&salt)}).to_string()).unwrap();
        assert!(stranger.open(&request(0, r#"{"id":1}"#)).is_none());
    }

    #[test]
    fn an_opening_line_must_be_one() {
        let key = Key::new();
        assert!(key.accept("hello").is_none());
        assert!(key.accept(r#"{"umbratic":1,"salt":"00"}"#).is_none());
        assert!(key.accept(&json!({"umbratic": 2, "salt": hex(&random())}).to_string()).is_none());
    }

    #[test]
    fn deterministic_wire_vector_matches_typescript_link() {
        let key = Key([0x11; 32]);
        let interface_salt = [0x22; 32];
        let engine_salt = [0x33; 32];
        let (to_engine, to_interface) = key.derive(&interface_salt, &engine_salt);
        let mut sealer = Sealer { cipher: to_interface, sent: 0, scratch: Vec::new() };
        let mut opener = Opener { cipher: to_engine, opened: 0 };

        let engine_frame = sealer.seal(r#"{"event":"message","data":"héllo 🙂"}"#);
        assert_eq!(
            engine_frame,
            "7a44d14041a57dc22379ec67f6ea73e98c8cd54972d979405ab9d806a7e7d9d92a6dc208439749dfb64bc308d2e14fd6f5e40a42961c3348760c508c0068e3aabb818ee0"
        );
        let client_frame = hex(
            &key.derive(&interface_salt, &engine_salt)
                .0
                .encrypt(Nonce::from_slice(&nonce(0)), br#"{"id":1,"method":"snapshot","params":{}}"#.as_slice())
                .unwrap(),
        );
        assert_eq!(opener.open(&client_frame).unwrap(), br#"{"id":1,"method":"snapshot","params":{}}"#);
        assert_eq!(
            key.media_token(),
            "7866ca48597d4f4561a1ff55834fd4e7344f2ee90dd56de3f363952ac0ea6775"
        );
    }
}
