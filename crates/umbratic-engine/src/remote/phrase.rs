//! 16-word pairing phrases (`docs/remote.md`, Pairing phrase): 16 common everyday English words
//! from a sorted 1,024-word list (10 bits each = 160 bits = 20 bytes), with an 8-bit SHA-256 check byte.
//!
//! Layout of the 20 bytes (big-endian):
//! - `kind = 0` (Tailscale direct): 2-bit kind + 22-bit IPv4 offset from `100.64.0.0`, 16-bit port,
//!   14-byte raw secret, 1-byte check.
//! - `kind = 1` (Custom relay): `0x40`, 8-byte short pairing id, 10-byte raw secret, 1-byte check.
//! - `kind = 2` (Debug loopback `127.0.0.1`): `[0x80, 0x00, 0x00]`, 16-bit port, 14-byte raw secret,
//!   1-byte check.

use std::net::Ipv4Addr;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use hkdf::Hkdf;
use sha2::{Digest, Sha256};

pub const WORD_COUNT: usize = 16;
const TAILNET_BASE: u32 = u32::from_be_bytes([100, 64, 0, 0]);
const TAILNET_SPAN: u32 = 1 << 22;

const KIND_TAILSCALE: u8 = 0;
const KIND_RELAY: u8 = 1;
const KIND_LOOPBACK: u8 = 2;

const CHECK_DOMAIN: &[u8] = b"umbratic-phrase-v1";
const SECRET_INFO: &[u8] = b"umbratic phrase secret";
const ID_INFO: &[u8] = b"umbratic phrase id";

pub const WORDS: [&str; 1024] = [
    "acorn", "actor", "adult", "after", "again", "agree", "ahead", "air", "alarm", "album",
    "alive", "almond", "alone", "amber", "anchor", "angel", "angle", "animal", "ankle", "answer",
    "ant", "apple", "april", "apron", "arch", "area", "arm", "army", "around", "arrow",
    "art", "artist", "ask", "atom", "attic", "audio", "august", "author", "autumn", "awake",
    "baby", "back", "bacon", "badge", "bag", "bagel", "bake", "ball", "bamboo", "banana",
    "band", "bank", "bark", "barn", "barrel", "base", "basket", "bath", "beach", "bean",
    "bear", "beard", "bed", "bee", "bell", "belt", "bench", "berry", "best", "bike",
    "bird", "black", "blank", "block", "bloom", "blue", "board", "boat", "body", "bold",
    "bolt", "bone", "book", "boot", "bottle", "bottom", "bowl", "box", "boy", "brain",
    "branch", "brave", "bread", "breeze", "brick", "bridge", "bright", "brook", "broom", "brown",
    "brush", "bubble", "bucket", "bug", "bulb", "bunny", "burger", "bus", "butter", "button",
    "cabin", "cable", "cactus", "cafe", "cage", "cake", "calm", "camel", "camera", "camp",
    "candle", "candy", "canoe", "canyon", "cap", "cape", "car", "card", "carpet", "carrot",
    "cart", "castle", "cat", "cave", "celery", "center", "cereal", "chain", "chair", "chalk",
    "chance", "change", "chart", "chat", "check", "cheek", "cheese", "chef", "cherry", "chest",
    "chick", "child", "chili", "chin", "chip", "circle", "circus", "city", "clam", "class",
    "clay", "clean", "clear", "cliff", "climb", "clock", "closet", "cloth", "cloud", "clover",
    "clown", "club", "coach", "coast", "coat", "cocoa", "coffee", "coin", "cold", "color",
    "comet", "cookie", "copper", "coral", "corn", "corner", "cotton", "couch", "cow", "crown",
    "dad", "daily", "dairy", "daisy", "dance", "dark", "dart", "dash", "data", "date",
    "dawn", "day", "deck", "deep", "deer", "degree", "denim", "desert", "design", "desk",
    "detail", "device", "dial", "diary", "dice", "diet", "dime", "dinner", "dish", "disk",
    "dive", "dock", "doctor", "dog", "doll", "dollar", "dome", "donkey", "donut", "door",
    "dot", "double", "dough", "dove", "dozen", "dragon", "drama", "draw", "drawer", "dream",
    "dress", "drink", "drive", "drum", "duck", "dune", "eagle", "ear", "early", "earth",
    "east", "easy", "eat", "echo", "edge", "edit", "egg", "eight", "elbow", "eleven",
    "elf", "elk", "elm", "email", "empty", "energy", "engine", "enjoy", "enough", "enter",
    "equal", "event", "extra", "eye", "fabric", "face", "fact", "fair", "fairy", "faith",
    "fall", "family", "famous", "fan", "fancy", "farm", "farmer", "fast", "father", "faucet",
    "feast", "feel", "feet", "fence", "fern", "ferry", "field", "fifty", "fig", "file",
    "film", "filter", "final", "fine", "finger", "fire", "first", "fish", "five", "flag",
    "flame", "flash", "flat", "flavor", "flight", "float", "floor", "flower", "flute", "fly",
    "foam", "focus", "fog", "folder", "food", "foot", "forest", "fork", "fort", "fossil",
    "four", "fox", "frame", "fresh", "gadget", "galaxy", "game", "garage", "garden", "garlic",
    "gas", "gate", "gear", "gecko", "gem", "gentle", "ghost", "giant", "gift", "giggle",
    "ginger", "girl", "glad", "glass", "glide", "globe", "glove", "glow", "glue", "goal",
    "goat", "gold", "golden", "golf", "good", "goose", "grace", "grade", "grain", "grand",
    "grape", "graph", "grass", "gravel", "gray", "great", "green", "grill", "ground", "group",
    "grove", "guitar", "habit", "hair", "half", "hall", "ham", "hammer", "hand", "handle",
    "happy", "harbor", "hard", "harp", "hat", "hawk", "hay", "hazel", "head", "health",
    "heart", "heat", "heavy", "hedge", "hello", "helmet", "help", "hen", "herb", "hero",
    "high", "hike", "hill", "hippo", "hobby", "hockey", "holly", "home", "honest", "honey",
    "hood", "hook", "hope", "horn", "horse", "hotel", "hour", "house", "human", "humor",
    "ice", "icicle", "icing", "icon", "idea", "ideal", "igloo", "image", "inch", "index",
    "indoor", "ink", "inner", "input", "insect", "inside", "iron", "island", "jacket", "jade",
    "jaguar", "jam", "jar", "jaw", "jazz", "jeans", "jeep", "jelly", "jersey", "jet",
    "jewel", "job", "jog", "join", "joke", "juice", "kayak", "keep", "kettle", "key",
    "kick", "kid", "kind", "king", "kiss", "kit", "kite", "kitten", "kiwi", "knee",
    "knock", "koala", "label", "lace", "ladder", "lady", "lagoon", "lake", "lamb", "lamp",
    "land", "lane", "laptop", "large", "laser", "laugh", "lava", "lawn", "layer", "leaf",
    "league", "learn", "leash", "left", "leg", "legend", "lemon", "lens", "lesson", "letter",
    "level", "lid", "life", "light", "lilac", "lily", "lime", "line", "lion", "list",
    "little", "lizard", "llama", "lock", "lodge", "log", "lotus", "lunch", "magic", "magnet",
    "mail", "main", "major", "mall", "mama", "mango", "map", "maple", "marble", "march",
    "market", "mask", "master", "mat", "match", "math", "mayor", "maze", "meadow", "meal",
    "medal", "melon", "memory", "menu", "merry", "metal", "meter", "metro", "middle", "mile",
    "milk", "mill", "mind", "mint", "minute", "mirror", "mist", "mitten", "mixer", "mobile",
    "mocha", "model", "modern", "monday", "money", "monkey", "month", "moon", "moose", "moss",
    "mother", "mouse", "movie", "music", "nail", "name", "nap", "napkin", "narrow", "nation",
    "nature", "navy", "near", "neat", "neck", "needle", "neon", "nest", "net", "new",
    "next", "nice", "nickel", "night", "nine", "noise", "noodle", "noon", "north", "nose",
    "number", "nut", "oak", "oar", "oasis", "oat", "object", "ocean", "odd", "offer",
    "office", "oil", "okay", "old", "olive", "once", "one", "onion", "online", "open",
    "opera", "orange", "orbit", "orchid", "order", "otter", "oven", "owl", "pack", "paddle",
    "page", "paint", "palace", "palm", "pan", "panda", "panel", "paper", "parade", "parent",
    "park", "parrot", "party", "pasta", "pastry", "patch", "path", "patio", "paw", "pea",
    "peace", "peach", "peak", "peanut", "pear", "pearl", "pebble", "pedal", "pen", "pencil",
    "penny", "people", "pepper", "person", "pet", "petal", "phone", "photo", "piano", "pickle",
    "picnic", "pie", "pig", "pigeon", "pillow", "pilot", "pin", "pine", "pink", "pipe",
    "pixel", "pizza", "place", "plan", "plane", "planet", "plant", "plate", "plum", "pocket",
    "pond", "pony", "pool", "porch", "potato", "puppy", "purple", "puzzle", "quack", "quake",
    "quart", "quartz", "queen", "quest", "quick", "quiet", "quilt", "quiz", "rabbit", "race",
    "rack", "radar", "radio", "radish", "raft", "rail", "rain", "raisin", "rake", "ramp",
    "ranch", "range", "rapid", "raven", "ray", "razor", "ready", "real", "recipe", "record",
    "red", "reef", "region", "relax", "remote", "repair", "report", "rescue", "resort", "rest",
    "reward", "rhino", "ribbon", "rice", "rich", "riddle", "ride", "right", "ring", "river",
    "road", "robin", "robot", "rock", "rocket", "roof", "room", "rope", "rose", "round",
    "safe", "sail", "sailor", "salad", "salmon", "salt", "sand", "sauce", "scarf", "school",
    "score", "scout", "screen", "sea", "seal", "search", "season", "seat", "second", "secret",
    "seed", "seven", "shade", "shadow", "shape", "shark", "sharp", "sheep", "sheet", "shelf",
    "shell", "shield", "shine", "ship", "shirt", "shoe", "shop", "shore", "short", "shovel",
    "shower", "sign", "signal", "silent", "silk", "silver", "simple", "singer", "sink", "sister",
    "six", "skate", "ski", "sky", "sleep", "slice", "slide", "slow", "small", "smart",
    "smile", "smoke", "smooth", "snack", "snail", "snake", "snow", "soap", "soccer", "sock",
    "soda", "sofa", "soft", "solar", "song", "sound", "soup", "south", "space", "spark",
    "spring", "star", "stone", "storm", "street", "sugar", "summer", "sun", "sweet", "swing",
    "table", "taco", "tail", "tailor", "talk", "tall", "tank", "tape", "target", "task",
    "taste", "taxi", "tea", "team", "teeth", "temple", "ten", "tennis", "tent", "test",
    "text", "theme", "thick", "thin", "think", "third", "thirty", "thread", "three", "throne",
    "thumb", "ticket", "tide", "tie", "tiger", "tile", "time", "tiny", "tire", "title",
    "toad", "toast", "today", "toe", "tomato", "tool", "tooth", "top", "torch", "towel",
    "tower", "town", "toy", "track", "trail", "train", "tree", "truck", "tulip", "tunnel",
    "turkey", "turtle", "ultra", "uncle", "under", "undo", "unfold", "union", "unique", "unit",
    "unite", "unlock", "unpack", "until", "update", "upper", "urban", "useful", "vacuum", "valid",
    "valley", "value", "valve", "van", "vapor", "vase", "vast", "vault", "vegan", "velvet",
    "vent", "verb", "verse", "vest", "video", "view", "vine", "violet", "waffle", "wagon",
    "waist", "wait", "wake", "walk", "wall", "wallet", "walnut", "wand", "warm", "wash",
    "wasp", "watch", "water", "wave", "wax", "way", "wealth", "wear", "web", "wedge",
    "week", "well", "west", "whale", "wheat", "wheel", "white", "whole", "wide", "wife",
    "wild", "willow", "win", "wind", "window", "wine", "wing", "winter", "wire", "wise",
    "wish", "wizard", "wolf", "woman", "wood", "world", "yacht", "yak", "yam", "yard",
    "yarn", "year", "yellow", "yes", "yoga", "yogurt", "zap", "zebra", "zero", "zigzag",
    "zip", "zipper", "zone", "zoo",
];

/// What a 16-word phrase decodes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decoded {
    /// Direct Tailscale host (`100.64.0.0/10`).
    Tailscale { ip: Ipv4Addr, port: u16, pairing_id: String, secret: [u8; 32] },
    /// Self-hosted relay (address is entered alongside the phrase).
    Relay { pairing_id: String, secret: [u8; 32] },
    /// Debug-only loopback host (`127.0.0.1`).
    Loopback { port: u16, pairing_id: String, secret: [u8; 32] },
}

/// Derives the 32-byte Noise PSK / claim input from the phrase's raw secret bytes.
pub fn derive_secret(raw_secret: &[u8]) -> [u8; 32] {
    let mut secret = [0u8; 32];
    Hkdf::<Sha256>::new(None, raw_secret).expand(SECRET_INFO, &mut secret).expect("32 bytes is valid HKDF-SHA256 output");
    secret
}

/// Derives the 16-byte (22-char base64url) pairing id for Tailscale/loopback phrases so the id
/// does not consume separate bits in the 16-word payload.
pub fn derive_pairing_id(raw_secret: &[u8]) -> String {
    let mut id = [0u8; 16];
    Hkdf::<Sha256>::new(None, raw_secret).expand(ID_INFO, &mut id).expect("16 bytes is valid HKDF-SHA256 output");
    URL_SAFE_NO_PAD.encode(id)
}

fn check_byte(head: &[u8; 19]) -> u8 {
    let mut hasher = Sha256::new();
    hasher.update(CHECK_DOMAIN);
    hasher.update(head);
    hasher.finalize()[0]
}

fn pack_words(bytes: &[u8; 20]) -> String {
    let mut words = Vec::with_capacity(WORD_COUNT);
    for chunk in bytes.chunks_exact(5) {
        let b0 = chunk[0] as usize;
        let b1 = chunk[1] as usize;
        let b2 = chunk[2] as usize;
        let b3 = chunk[3] as usize;
        let b4 = chunk[4] as usize;
        let w0 = (b0 << 2) | (b1 >> 6);
        let w1 = ((b1 & 0x3f) << 4) | (b2 >> 4);
        let w2 = ((b2 & 0x0f) << 6) | (b3 >> 2);
        let w3 = ((b3 & 0x03) << 8) | b4;
        words.push(WORDS[w0]);
        words.push(WORDS[w1]);
        words.push(WORDS[w2]);
        words.push(WORDS[w3]);
    }
    words.join(" ")
}

fn unpack_words(text: &str) -> Result<[u8; 20], String> {
    let tokens: Vec<String> = text
        .split(|c: char| !c.is_ascii_alphabetic())
        .filter(|part| !part.is_empty())
        .map(|part| part.to_ascii_lowercase())
        .collect();
    if tokens.is_empty() {
        return Err("Enter a 16-word pairing phrase.".into());
    }
    let mut indices = Vec::with_capacity(tokens.len());
    for token in &tokens {
        let Ok(index) = WORDS.binary_search(&token.as_str()) else {
            return Err(format!("Unknown word \"{token}\". Check the spelling."));
        };
        indices.push(index);
    }
    if indices.len() != WORD_COUNT {
        return Err(format!("A pairing phrase has {WORD_COUNT} words ({} entered).", indices.len()));
    }
    let mut bytes = [0u8; 20];
    for (group, pair) in indices.chunks_exact(4).enumerate() {
        let (w0, w1, w2, w3) = (pair[0], pair[1], pair[2], pair[3]);
        let at = group * 5;
        bytes[at] = (w0 >> 2) as u8;
        bytes[at + 1] = (((w0 & 0x03) << 6) | (w1 >> 4)) as u8;
        bytes[at + 2] = (((w1 & 0x0f) << 4) | (w2 >> 6)) as u8;
        bytes[at + 3] = (((w2 & 0x3f) << 2) | (w3 >> 8)) as u8;
        bytes[at + 4] = (w3 & 0xff) as u8;
    }
    Ok(bytes)
}

/// Encodes a Tailscale direct pairing into 16 words. Returns `None` if `ip` is outside `100.64.0.0/10` or `port == 0`.
pub fn encode_tailscale(ip: Ipv4Addr, port: u16, raw_secret: &[u8; 14]) -> Option<String> {
    if port == 0 {
        return None;
    }
    let offset = u32::from(ip).checked_sub(TAILNET_BASE)?;
    if offset >= TAILNET_SPAN {
        return None;
    }
    let mut bytes = [0u8; 20];
    bytes[0] = (KIND_TAILSCALE << 6) | ((offset >> 16) as u8 & 0x3f);
    bytes[1] = (offset >> 8) as u8;
    bytes[2] = offset as u8;
    bytes[3..5].copy_from_slice(&port.to_be_bytes());
    bytes[5..19].copy_from_slice(raw_secret);
    let head: &[u8; 19] = bytes[..19].try_into().unwrap();
    bytes[19] = check_byte(head);
    Some(pack_words(&bytes))
}

/// Encodes a custom-relay pairing (with an 8-byte short pairing id) into 16 words.
pub fn encode_relay(pairing_id_bytes: &[u8; 8], raw_secret: &[u8; 10]) -> String {
    let mut bytes = [0u8; 20];
    bytes[0] = KIND_RELAY << 6;
    bytes[1..9].copy_from_slice(pairing_id_bytes);
    bytes[9..19].copy_from_slice(raw_secret);
    let head: &[u8; 19] = bytes[..19].try_into().unwrap();
    bytes[19] = check_byte(head);
    pack_words(&bytes)
}

/// Encodes a debug-only loopback (`127.0.0.1`) pairing into 16 words.
pub fn encode_loopback(port: u16, raw_secret: &[u8; 14]) -> Option<String> {
    if port == 0 {
        return None;
    }
    let mut bytes = [0u8; 20];
    bytes[0] = KIND_LOOPBACK << 6;
    bytes[3..5].copy_from_slice(&port.to_be_bytes());
    bytes[5..19].copy_from_slice(raw_secret);
    let head: &[u8; 19] = bytes[..19].try_into().unwrap();
    bytes[19] = check_byte(head);
    Some(pack_words(&bytes))
}

/// Decodes a 16-word pairing phrase. Loopback phrases are accepted only when `debug` is true.
pub fn decode(text: &str, debug: bool) -> Result<Decoded, String> {
    let bytes = unpack_words(text)?;
    let head: &[u8; 19] = bytes[..19].try_into().unwrap();
    if bytes[19] != check_byte(head) {
        return Err("That phrase does not check out. Make sure all 16 words are in order.".into());
    }
    match bytes[0] >> 6 {
        KIND_TAILSCALE => {
            let offset = (((bytes[0] & 0x3f) as u32) << 16) | ((bytes[1] as u32) << 8) | (bytes[2] as u32);
            let ip = Ipv4Addr::from(TAILNET_BASE + offset);
            let port = u16::from_be_bytes([bytes[3], bytes[4]]);
            if port == 0 {
                return Err("That phrase does not check out.".into());
            }
            let raw = &bytes[5..19];
            Ok(Decoded::Tailscale { ip, port, pairing_id: derive_pairing_id(raw), secret: derive_secret(raw) })
        }
        KIND_RELAY => {
            if (bytes[0] & 0x3f) != 0 {
                return Err("That phrase does not check out.".into());
            }
            let pairing_id = URL_SAFE_NO_PAD.encode(&bytes[1..9]);
            let secret = derive_secret(&bytes[9..19]);
            Ok(Decoded::Relay { pairing_id, secret })
        }
        KIND_LOOPBACK if debug => {
            if (bytes[0] & 0x3f) != 0 || bytes[1] != 0 || bytes[2] != 0 {
                return Err("That phrase does not check out.".into());
            }
            let port = u16::from_be_bytes([bytes[3], bytes[4]]);
            if port == 0 {
                return Err("That phrase does not check out.".into());
            }
            let raw = &bytes[5..19];
            Ok(Decoded::Loopback { port, pairing_id: derive_pairing_id(raw), secret: derive_secret(raw) })
        }
        _ => Err("That phrase does not check out.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wordlist_is_exact_sorted_unique_and_simple() {
        assert_eq!(WORDS.len(), 1024);
        for (index, word) in WORDS.iter().enumerate() {
            assert!((3..=6).contains(&word.len()), "word length: {word}");
            assert!(word.bytes().all(|b| b.is_ascii_lowercase()), "word ascii: {word}");
            if index > 0 {
                assert!(WORDS[index - 1] < *word, "not strictly sorted at {index}: {} >= {word}", WORDS[index - 1]);
            }
        }
    }

    #[test]
    fn tailscale_phrase_roundtrips_across_tailnet_range() {
        let raw = [0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee];
        for (ip, port) in [
            (Ipv4Addr::new(100, 64, 0, 0), 1),
            (Ipv4Addr::new(100, 101, 102, 103), 24512),
            (Ipv4Addr::new(100, 127, 255, 255), 65535),
        ] {
            let phrase = encode_tailscale(ip, port, &raw).unwrap();
            assert_eq!(phrase.split_whitespace().count(), WORD_COUNT);
            let decoded = decode(&phrase.to_uppercase().replace(' ', "-"), false).unwrap();
            assert_eq!(
                decoded,
                Decoded::Tailscale { ip, port, pairing_id: derive_pairing_id(&raw), secret: derive_secret(&raw) }
            );
        }
        assert!(encode_tailscale(Ipv4Addr::new(100, 63, 255, 255), 24000, &raw).is_none());
        assert!(encode_tailscale(Ipv4Addr::new(100, 128, 0, 0), 24000, &raw).is_none());
        assert!(encode_tailscale(Ipv4Addr::new(100, 64, 0, 1), 0, &raw).is_none());
    }

    #[test]
    fn relay_and_loopback_phrases_roundtrip_and_check_errors() {
        let id = [1, 2, 3, 4, 5, 6, 7, 8];
        let raw10 = [9, 8, 7, 6, 5, 4, 3, 2, 1, 0];
        let relay = encode_relay(&id, &raw10);
        assert_eq!(relay.split_whitespace().count(), WORD_COUNT);
        assert_eq!(
            decode(&relay, false).unwrap(),
            Decoded::Relay { pairing_id: URL_SAFE_NO_PAD.encode(id), secret: derive_secret(&raw10) }
        );

        let raw14 = [0x5a; 14];
        let loopback = encode_loopback(28123, &raw14).unwrap();
        assert!(decode(&loopback, false).is_err());
        assert_eq!(
            decode(&loopback, true).unwrap(),
            Decoded::Loopback { port: 28123, pairing_id: derive_pairing_id(&raw14), secret: derive_secret(&raw14) }
        );

        // Swapping two words breaks the check byte.
        let mut parts: Vec<&str> = relay.split_whitespace().collect();
        parts.swap(0, 1);
        assert!(decode(&parts.join(" "), false).unwrap_err().contains("does not check out"));
        assert!(decode("notaword apple", false).unwrap_err().contains("notaword"));
        assert!(decode("apple river cloud", false).unwrap_err().contains("16 words"));
    }
}
