//! Human-friendly pairing secrets: a 16-word Brave-Sync-style pairing phrase (encoding a direct Tailscale or local
//! Wi-Fi IP + port + ephemeral secret + checksum with zero central server) and a short 6-character code (`K7M-4NP`)
//! for manual IP/hostname or local Wi-Fi pairing.

use std::net::Ipv4Addr;

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use sha2::{Digest, Sha256};

use super::direct::{in_private_lan, in_tailnet};
use super::tailnet::TAILNET_PAIR_PORT;
use super::{b64, random32, unb64};

/// Unambiguous 32-character alphabet for short 6-character pairing codes (no 0/O/1/I).
const CODE_ALPHABET: &[u8; 32] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
/// Fixed 12-byte nonce used only once per ephemeral pairing secret.
const SEAL_NONCE: &[u8; 12] = b"umbraticphr1";

/// 256 short, distinct English words (1 byte per word): 16 words = 16 bytes.
pub const WORDS: [&str; 256] = [
    "acorn", "agate", "alder", "amber", "anchor", "anise", "anvil", "apple",
    "apron", "arbor", "arrow", "aspen", "atlas", "attic", "badge", "baker",
    "banjo", "baron", "basil", "basin", "batch", "bayou", "beach", "beech",
    "bench", "berry", "birch", "bison", "blade", "blaze", "bloom", "bluff",
    "board", "boats", "bongo", "booth", "boxer", "braid", "brake", "brass",
    "bread", "brick", "bride", "brine", "brisk", "broad", "brook", "broom",
    "brush", "buck", "bugle", "cabin", "cable", "cacao", "cacti", "cairn",
    "camel", "canal", "candy", "canoe", "caper", "cargo", "carol", "carve",
    "cedar", "cello", "chalk", "champ", "chart", "chase", "cheek", "chess",
    "chest", "chime", "chimp", "china", "chirp", "chord", "cider", "cigar",
    "cinch", "citrus", "civic", "clamp", "clasp", "clean", "clear", "cleft",
    "clerk", "click", "cliff", "climb", "cloak", "clock", "clone", "cloud",
    "clove", "clown", "coach", "coast", "cobra", "cocoa", "comet", "coral",
    "corps", "couch", "craft", "crane", "crate", "crave", "creek", "crest",
    "crisp", "crook", "cross", "crowd", "crown", "crumb", "crush", "crust",
    "cubic", "cumin", "curio", "curve", "cycle", "daisy", "dance", "dandy",
    "datum", "delta", "denim", "depot", "derby", "diner", "dingo", "disco",
    "ditch", "diver", "dizzy", "dodge", "donor", "donut", "dowry", "dozen",
    "draft", "drain", "drake", "drama", "drape", "drawl", "dream", "drift",
    "drill", "drink", "drive", "drone", "droop", "dross", "drums", "dryer",
    "duchy", "dunce", "dunes", "dusky", "dwarf", "dwell", "eagle", "earth",
    "easel", "ebony", "edict", "edify", "egret", "elbow", "elder", "elect",
    "elfin", "elite", "elude", "ember", "emcee", "empty", "enact", "endow",
    "enema", "enoki", "enter", "entry", "envoy", "epoch", "equal", "equip",
    "erase", "erect", "ergot", "erode", "essay", "ester", "ether", "ethic",
    "evade", "event", "every", "evict", "evoke", "exact", "exalt", "excel",
    "exert", "exile", "exist", "expel", "extol", "extra", "exude", "fable",
    "facet", "faint", "fairy", "faith", "fakir", "false", "fancy", "farce",
    "fauna", "favor", "feast", "femur", "fence", "feral", "ferry", "fetch",
    "fever", "fiber", "fiche", "field", "fiend", "fiery", "fifth", "fifty",
    "fight", "filch", "filet", "filly", "filmy", "filth", "final", "finch",
    "finer", "first", "fishy", "fjord", "flack", "flail", "flair", "flake",
];

/// Decoded contents of a 16-word pairing phrase.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedPhrase {
    pub address: Ipv4Addr,
    pub port: u16,
    pub secret: Vec<u8>,
}

/// Generates a fresh 6-character pairing code formatted as `XXX-XXX` (30 bits of OS entropy).
pub fn fresh_code() -> String {
    let bytes = random32();
    let mut out = String::with_capacity(7);
    for i in 0..6 {
        if i == 3 {
            out.push('-');
        }
        out.push(CODE_ALPHABET[(bytes[i] & 0x1f) as usize] as char);
    }
    out
}

/// Normalizes a typed pairing code (strips whitespace/dashes, uppercases).
pub fn normalize_code(text: &str) -> String {
    text.chars().filter(|ch| ch.is_ascii_alphanumeric()).map(|ch| ch.to_ascii_uppercase()).collect()
}

fn address_tag_and_suffix(addr: Ipv4Addr) -> Option<(u8, [u8; 3])> {
    let [a, b, c, d] = addr.octets();
    if in_tailnet(addr) {
        Some((1, [b - 64, c, d]))
    } else if a == 192 && b == 168 {
        Some((2, [0, c, d]))
    } else if a == 10 {
        Some((3, [b, c, d]))
    } else if a == 172 && (16..=31).contains(&b) {
        Some((4, [b - 16, c, d]))
    } else if cfg!(debug_assertions) && addr.is_loopback() {
        Some((0, [b, c, d]))
    } else {
        None
    }
}

fn address_from_tag(tag: u8, suffix: [u8; 3]) -> Option<Ipv4Addr> {
    match tag {
        1 if suffix[0] < 64 => Some(Ipv4Addr::new(100, 64 + suffix[0], suffix[1], suffix[2])),
        2 if suffix[0] == 0 => Some(Ipv4Addr::new(192, 168, suffix[1], suffix[2])),
        3 => Some(Ipv4Addr::new(10, suffix[0], suffix[1], suffix[2])),
        4 if suffix[0] < 16 => Some(Ipv4Addr::new(172, 16 + suffix[0], suffix[1], suffix[2])),
        0 if cfg!(debug_assertions) && suffix == [0, 0, 1] => Some(Ipv4Addr::LOCALHOST),
        _ => None,
    }
}

fn checksum(bytes: &[u8]) -> u8 {
    let mut hasher = Sha256::new();
    hasher.update(b"umbratic-phrase-v1\n");
    hasher.update(bytes);
    hasher.finalize()[0]
}

/// Encodes a direct address (Tailscale or private LAN), pairing port, and ephemeral secret into 16 words.
/// Returns `None` if `addr` is not a direct Tailscale/LAN address.
pub fn encode_phrase(addr: Ipv4Addr, port: u16, secret: &[u8; 11]) -> Option<String> {
    if !in_tailnet(addr) && !in_private_lan(addr) && !(cfg!(debug_assertions) && addr.is_loopback()) {
        return None;
    }
    let (base_tag, suffix) = address_tag_and_suffix(addr)?;
    let mut raw = [0u8; 16];
    if port == TAILNET_PAIR_PORT {
        raw[0] = base_tag;
        raw[1..4].copy_from_slice(&suffix);
        raw[4..15].copy_from_slice(secret);
    } else {
        raw[0] = base_tag | 0x80;
        raw[1..4].copy_from_slice(&suffix);
        raw[4..6].copy_from_slice(&port.to_be_bytes());
        raw[6..15].copy_from_slice(&secret[..9]);
    }
    raw[15] = checksum(&raw[..15]);
    Some(raw.iter().map(|&b| WORDS[b as usize]).collect::<Vec<_>>().join(" "))
}

/// Decodes a 16-word pairing phrase back to its address, pairing port, and secret bytes.
pub fn decode_phrase(text: &str) -> Result<DecodedPhrase, String> {
    let parts: Vec<String> = text
        .split(|ch: char| ch.is_whitespace() || ch == '-' || ch == ',')
        .filter(|word| !word.is_empty())
        .map(|word| word.to_ascii_lowercase())
        .collect();
    if parts.len() != 16 {
        return Err("A pairing phrase has 16 words.".to_owned());
    }
    let mut raw = [0u8; 16];
    for (idx, word) in parts.iter().enumerate() {
        let Some(pos) = WORDS.iter().position(|known| known == word) else {
            return Err(format!("“{word}” is not a pairing word. Check the spelling."));
        };
        raw[idx] = pos as u8;
    }
    if checksum(&raw[..15]) != raw[15] {
        return Err("That pairing phrase has a typo. Check each word and try again.".to_owned());
    }
    let custom_port = (raw[0] & 0x80) != 0;
    let base_tag = raw[0] & 0x7f;
    let address = address_from_tag(base_tag, [raw[1], raw[2], raw[3]]).ok_or("That pairing phrase cannot be read.")?;
    let (port, secret) = if custom_port {
        let port = u16::from_be_bytes([raw[4], raw[5]]);
        if port == 0 {
            return Err("That pairing phrase cannot be read.".to_owned());
        }
        (port, raw[6..15].to_vec())
    } else {
        (TAILNET_PAIR_PORT, raw[4..15].to_vec())
    };
    Ok(DecodedPhrase { address, port, secret })
}

/// The non-secret proof the joining computer sends over HTTP to prove it knows the phrase secret.
pub fn proof(secret: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"umbratic-pair-phrase-proof-v1\n");
    hasher.update(secret);
    hasher.finalize().into()
}

fn seal_key(secret: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"umbratic-pair-phrase-key-v1\n");
    hasher.update(secret);
    hasher.finalize().into()
}

/// Encrypts the pairing link under the phrase secret so even on plain Wi-Fi no eavesdropper sees the link.
pub fn seal_link(secret: &[u8], link: &str) -> String {
    let cipher = Aes256Gcm::new(&seal_key(secret).into());
    let ciphertext = cipher.encrypt(Nonce::from_slice(SEAL_NONCE), link.as_bytes()).expect("AES-GCM seals pairing link");
    b64(&ciphertext)
}

/// Opens a sealed pairing link using the phrase secret.
pub fn open_link(secret: &[u8], sealed: &str) -> Option<String> {
    let bytes = unb64(sealed)?;
    let cipher = Aes256Gcm::new(&seal_key(secret).into());
    let plain = cipher.decrypt(Nonce::from_slice(SEAL_NONCE), bytes.as_slice()).ok()?;
    String::from_utf8(plain).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn wordlist_has_256_unique_lowercase_words() {
        assert_eq!(WORDS.len(), 256);
        let unique: HashSet<&str> = WORDS.iter().copied().collect();
        assert_eq!(unique.len(), 256);
        assert!(WORDS.iter().all(|word| !word.is_empty() && word.bytes().all(|b| b.is_ascii_lowercase())));
    }

    #[test]
    fn phrase_round_trips_tailscale_lan_and_custom_ports_and_catches_typos() {
        let secret = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
        for addr in ["100.119.21.116", "192.168.1.42", "10.0.4.99", "172.20.10.5"] {
            let ip: Ipv4Addr = addr.parse().unwrap();
            let phrase = encode_phrase(ip, TAILNET_PAIR_PORT, &secret).unwrap();
            assert_eq!(phrase.split_whitespace().count(), 16);
            let decoded = decode_phrase(&phrase.to_uppercase().replace(' ', "-\n")).unwrap();
            assert_eq!(decoded, DecodedPhrase { address: ip, port: TAILNET_PAIR_PORT, secret: secret.to_vec() });

            // Custom port round-trip
            let custom = encode_phrase(ip, 51234, &secret).unwrap();
            let decoded_custom = decode_phrase(&custom).unwrap();
            assert_eq!(decoded_custom, DecodedPhrase { address: ip, port: 51234, secret: secret[..9].to_vec() });

            // Flipping one word is caught by the checksum
            let mut words: Vec<&str> = phrase.split_whitespace().collect();
            words[3] = if words[3] == WORDS[0] { WORDS[1] } else { WORDS[0] };
            assert!(decode_phrase(&words.join(" ")).is_err());
        }
        // Public IPs are refused
        assert!(encode_phrase("8.8.8.8".parse().unwrap(), TAILNET_PAIR_PORT, &secret).is_none());
    }

    #[test]
    fn sealed_link_opens_only_with_the_right_secret() {
        let secret = [7u8; 11];
        let link = "umbratic://pair?v=1&r=http%3A%2F%2F100.119.21.116%3A50000&p=id&k=key&s=sec";
        let sealed = seal_link(&secret, link);
        assert_eq!(open_link(&secret, &sealed).as_deref(), Some(link));
        assert!(open_link(&[8u8; 11], &sealed).is_none());
        assert_ne!(proof(&secret), proof(&[8u8; 11]));
    }

    #[test]
    fn short_codes_format_and_normalize_cleanly() {
        let code = fresh_code();
        assert_eq!(code.len(), 7);
        assert_eq!(code.as_bytes()[3], b'-');
        let norm = normalize_code(&format!("  {}  ", code.to_lowercase()));
        assert_eq!(norm.len(), 6);
        assert_eq!(norm, normalize_code(&code));
    }
}
