//! The seal between the engine and a phone (`docs/remote.md`, Session and Chunks): a Noise handshake whenever both
//! ends are in the room, then the messages cut into sealed chunks. The relay passes the frames on and reads none.

use hkdf::Hkdf;
use sha2::{Digest, Sha256};
use snow::{HandshakeState, TransportState};

/// The first handshake, with the pairing secret as `psk` (QR / pairing link, where the phone has the computer's key).
pub const PAIRING: &str = "Noise_IKpsk2_25519_AESGCM_SHA256";
/// The first handshake from a 16-word pairing phrase (the joining device learns the computer's key during the handshake).
pub const PAIRING_PHRASE: &str = "Noise_XXpsk0_25519_AESGCM_SHA256";
/// Every later one.
pub const SESSION: &str = "Noise_IK_25519_AESGCM_SHA256";

/// The first byte of a binary frame: what the rest of it is.
pub const HELLO_PAIRING: u8 = 1;
pub const HELLO_SESSION: u8 = 2;
pub const REPLY: u8 = 3;
pub const CHUNK: u8 = 4;
pub const HELLO_PHRASE: u8 = 5;
pub const PHRASE_REPLY: u8 = 6;
pub const PHRASE_FINISH: u8 = 7;

/// The most of a message one chunk holds.
pub const MOST_IN_CHUNK: usize = 49152;
/// The longest message a phone may send, and the computer.
pub const MOST_FROM_PHONE: usize = 24 * 1024 * 1024;
pub const MOST_FROM_COMPUTER: usize = 32 * 1024 * 1024;

/// What the relay may see of the pairing secret: `HKDF-SHA256(salt = empty, ikm = secret, info = "umbratic relay claim")`.
pub fn claim(secret: &[u8; 32]) -> [u8; 32] {
    let mut claim = [0u8; 32];
    Hkdf::<Sha256>::new(None, secret).expand(b"umbratic relay claim", &mut claim).expect("32 bytes is a length HKDF-SHA256 gives");
    claim
}

/// What the computer posts of the claim.
pub fn claim_hash(claim: &[u8; 32]) -> [u8; 32] {
    Sha256::digest(claim).into()
}

pub fn prologue(pairing_id: &str) -> Vec<u8> {
    format!("umbratic-remote-v1\n{pairing_id}").into_bytes()
}

/// The text a device signs to prove itself to the room.
pub fn hello_text(pairing_id: &str, role: &str, nonce: &str) -> String {
    format!("umbratic-relay-v1\n{pairing_id}\n{role}\n{nonce}")
}

/// The public half of an X25519 private key.
pub fn public_key(private: &[u8; 32]) -> [u8; 32] {
    x25519_dalek::PublicKey::from(&x25519_dalek::StaticSecret::from(*private)).to_bytes()
}

fn builder<'a>(pattern: &str, prologue: &'a [u8], private: &'a [u8; 32], psk: Option<(u8, &'a [u8; 32])>) -> Result<snow::Builder<'a>, snow::Error> {
    let mut builder = snow::Builder::new(pattern.parse()?).prologue(prologue)?.local_private_key(private)?;
    if let Some((slot, psk)) = psk {
        builder = builder.psk(slot, psk)?;
    }
    Ok(builder)
}

/// The computer's side of a handshake: message 1 has been read, message 2 is still to write.
pub struct Answering {
    state: HandshakeState,
    /// The phone's X25519 public key.
    pub phone: [u8; 32],
    /// What message 1 carried.
    pub payload: Vec<u8>,
}

/// Reads message 1 (`kind` `HELLO_PAIRING` with `psk`, or `HELLO_SESSION` without). `None` for one that does not read.
pub fn answer(kind: u8, message: &[u8], pairing_id: &str, private: &[u8; 32], psk: Option<&[u8; 32]>) -> Option<Answering> {
    let pattern = match (kind, psk) {
        (HELLO_PAIRING, Some(_)) => PAIRING,
        (HELLO_SESSION, None) => SESSION,
        _ => return None,
    };
    let prologue = prologue(pairing_id);
    let mut state = builder(pattern, &prologue, private, psk.map(|p| (2, p))).ok()?.build_responder().ok()?;
    let mut payload = vec![0u8; message.len()];
    let read = state.read_message(message, &mut payload).ok()?;
    payload.truncate(read);
    let phone: [u8; 32] = state.get_remote_static()?.try_into().ok()?;
    Some(Answering { state, phone, payload })
}

impl Answering {
    /// Message 2, as its frame, and the session it opens.
    pub fn reply(mut self, payload: &[u8]) -> Option<(Vec<u8>, Channel)> {
        let mut message = vec![0u8; payload.len() + 128];
        let written = self.state.write_message(payload, &mut message).ok()?;
        let mut frame = Vec::with_capacity(written + 1);
        frame.push(REPLY);
        frame.extend_from_slice(&message[..written]);
        let transport = self.state.into_transport_mode().ok()?;
        Some((frame, Channel::new(transport, MOST_FROM_PHONE)))
    }
}

/// The computer's side of a phrase handshake (`Noise_XXpsk0`): message 1 has been verified with `psk`.
pub struct AnsweringPhrase {
    state: HandshakeState,
    /// What message 1 carried.
    pub payload: Vec<u8>,
}

/// After sending message 2 of `Noise_XXpsk0`, waiting for message 3 (`PHRASE_FINISH`).
pub struct FinishingPhrase {
    state: HandshakeState,
}

/// Reads message 1 (`HELLO_PHRASE`) of `Noise_XXpsk0`. Fails immediately if `psk` is wrong.
pub fn answer_phrase(message: &[u8], pairing_id: &str, private: &[u8; 32], psk: &[u8; 32]) -> Option<AnsweringPhrase> {
    let prologue = prologue(pairing_id);
    let mut state = builder(PAIRING_PHRASE, &prologue, private, Some((0, psk))).ok()?.build_responder().ok()?;
    let mut payload = vec![0u8; message.len()];
    let read = state.read_message(message, &mut payload).ok()?;
    payload.truncate(read);
    Some(AnsweringPhrase { state, payload })
}

impl AnsweringPhrase {
    /// Writes message 2 (`PHRASE_REPLY`), authenticating the computer's static key and reply payload.
    pub fn reply(mut self, payload: &[u8]) -> Option<(Vec<u8>, FinishingPhrase)> {
        let mut message = vec![0u8; payload.len() + 160];
        let written = self.state.write_message(payload, &mut message).ok()?;
        let mut frame = Vec::with_capacity(written + 1);
        frame.push(PHRASE_REPLY);
        frame.extend_from_slice(&message[..written]);
        Some((frame, FinishingPhrase { state: self.state }))
    }
}

impl FinishingPhrase {
    /// Reads message 3 (`PHRASE_FINISH`), returning the joining device's static key, payload, and session.
    pub fn finish(mut self, frame: &[u8]) -> Option<([u8; 32], Vec<u8>, Channel)> {
        let (&kind, message) = frame.split_first()?;
        if kind != PHRASE_FINISH {
            return None;
        }
        let mut payload = vec![0u8; message.len()];
        let read = self.state.read_message(message, &mut payload).ok()?;
        payload.truncate(read);
        let phone: [u8; 32] = self.state.get_remote_static()?.try_into().ok()?;
        let transport = self.state.into_transport_mode().ok()?;
        Some((phone, payload, Channel::new(transport, MOST_FROM_PHONE)))
    }
}

/// The phone's side of a handshake, for tests and the phone's vectors: message 1's frame, and the state that reads 2.
pub fn initiate(
    kind: u8,
    pairing_id: &str,
    (private, computer): (&[u8; 32], &[u8; 32]),
    (psk, ephemeral): (Option<&[u8; 32]>, Option<&[u8; 32]>),
    payload: &[u8],
) -> Result<(Vec<u8>, Initiating), String> {
    let pattern = if kind == HELLO_PAIRING { PAIRING } else { SESSION };
    let prologue = prologue(pairing_id);
    let mut builder = builder(pattern, &prologue, private, psk.map(|p| (2, p)))
        .map_err(|error| error.to_string())?
        .remote_public_key(computer)
        .map_err(|error| error.to_string())?;
    if let Some(ephemeral) = ephemeral {
        builder = builder.fixed_ephemeral_key_for_testing_only(ephemeral);
    }
    let mut state = builder.build_initiator().map_err(|error| error.to_string())?;
    let mut message = vec![0u8; payload.len() + 256];
    let written = state.write_message(payload, &mut message).map_err(|error| error.to_string())?;
    let mut frame = vec![kind];
    frame.extend_from_slice(&message[..written]);
    Ok((frame, Initiating { state }))
}

/// The joining device's side of a 16-word phrase handshake (`Noise_XXpsk0`), for tests and vectors.
pub fn initiate_phrase(
    pairing_id: &str,
    private: &[u8; 32],
    psk: &[u8; 32],
    ephemeral: Option<&[u8; 32]>,
    payload: &[u8],
) -> Result<(Vec<u8>, InitiatingPhrase), String> {
    let prologue = prologue(pairing_id);
    let mut builder = builder(PAIRING_PHRASE, &prologue, private, Some((0, psk))).map_err(|error| error.to_string())?;
    if let Some(ephemeral) = ephemeral {
        builder = builder.fixed_ephemeral_key_for_testing_only(ephemeral);
    }
    let mut state = builder.build_initiator().map_err(|error| error.to_string())?;
    let mut message = vec![0u8; payload.len() + 256];
    let written = state.write_message(payload, &mut message).map_err(|error| error.to_string())?;
    let mut frame = vec![HELLO_PHRASE];
    frame.extend_from_slice(&message[..written]);
    Ok((frame, InitiatingPhrase { state }))
}

pub struct InitiatingPhrase {
    state: HandshakeState,
}

pub type PhraseReply = ([u8; 32], Vec<u8>, Vec<u8>, Channel);

impl InitiatingPhrase {
    /// Reads message 2 (`PHRASE_REPLY`), writes message 3 (`PHRASE_FINISH`), and returns the computer's static key,
    /// message 2 payload, message 3 frame, and opened transport channel.
    pub fn finish(mut self, reply_frame: &[u8], finish_payload: &[u8]) -> Result<PhraseReply, String> {
        let (&kind, message) = reply_frame.split_first().ok_or("empty frame")?;
        if kind != PHRASE_REPLY {
            return Err(format!("frame of kind {kind}, not a phrase reply"));
        }
        let mut payload = vec![0u8; message.len()];
        let read = self.state.read_message(message, &mut payload).map_err(|error| error.to_string())?;
        payload.truncate(read);
        let computer: [u8; 32] = self.state.get_remote_static().ok_or("no remote static key")?.try_into().map_err(|_| "bad remote static key")?;
        let mut finish_msg = vec![0u8; finish_payload.len() + 128];
        let written = self.state.write_message(finish_payload, &mut finish_msg).map_err(|error| error.to_string())?;
        let mut finish_frame = Vec::with_capacity(written + 1);
        finish_frame.push(PHRASE_FINISH);
        finish_frame.extend_from_slice(&finish_msg[..written]);
        let transport = self.state.into_transport_mode().map_err(|error| error.to_string())?;
        Ok((computer, payload, finish_frame, Channel::new(transport, MOST_FROM_COMPUTER)))
    }
}

pub struct Initiating {
    state: HandshakeState,
}

impl Initiating {
    /// Reads message 2's frame: what it carried, and the session.
    pub fn finish(mut self, frame: &[u8]) -> Result<(Vec<u8>, Channel), String> {
        let (&kind, message) = frame.split_first().ok_or("empty frame")?;
        if kind != REPLY {
            return Err(format!("frame of kind {kind}, not a reply"));
        }
        let mut payload = vec![0u8; message.len()];
        let read = self.state.read_message(message, &mut payload).map_err(|error| error.to_string())?;
        payload.truncate(read);
        let transport = self.state.into_transport_mode().map_err(|error| error.to_string())?;
        Ok((payload, Channel::new(transport, MOST_FROM_COMPUTER)))
    }
}

/// Why a session ends: a chunk that does not open, comes out of order, or breaks the rules of chunks.
#[derive(Debug, PartialEq, Eq)]
pub struct Broken;

/// One session's sealed messages, both ways.
pub struct Channel {
    transport: TransportState,
    /// The most a message from the other end may hold.
    most: usize,
    /// What has come of a message that is not whole yet.
    gathered: Vec<u8>,
}

impl Channel {
    fn new(transport: TransportState, most: usize) -> Channel {
        Channel { transport, most, gathered: Vec::new() }
    }

    /// The frames that carry `message`, in order. Never more than one message's chunks are mixed.
    pub fn seal(&mut self, message: &[u8]) -> Vec<Vec<u8>> {
        let mut frames = Vec::with_capacity(message.len() / MOST_IN_CHUNK + 1);
        let mut parts = message.chunks(MOST_IN_CHUNK).peekable();
        let mut plain = Vec::with_capacity(MOST_IN_CHUNK + 1);
        if parts.peek().is_none() {
            frames.push(self.seal_chunk(&mut plain, 1, &[]));
        }
        while let Some(part) = parts.next() {
            let flag = if parts.peek().is_none() { 1 } else { 0 };
            frames.push(self.seal_chunk(&mut plain, flag, part));
        }
        frames
    }

    fn seal_chunk(&mut self, plain: &mut Vec<u8>, flag: u8, part: &[u8]) -> Vec<u8> {
        plain.clear();
        plain.push(flag);
        plain.extend_from_slice(part);
        let mut frame = vec![0u8; plain.len() + 17];
        frame[0] = CHUNK;
        let written = self.transport.write_message(plain, &mut frame[1..]).expect("a chunk is far below what Noise seals");
        frame.truncate(written + 1);
        frame
    }

    /// Opens one frame of kind `CHUNK`: a whole message once its last chunk is here.
    pub fn open(&mut self, frame: &[u8]) -> Result<Option<Vec<u8>>, Broken> {
        let (&kind, sealed) = frame.split_first().ok_or(Broken)?;
        if kind != CHUNK || sealed.len() > MOST_IN_CHUNK + 1 + 16 {
            return Err(Broken);
        }
        let mut plain = vec![0u8; sealed.len()];
        let read = self.transport.read_message(sealed, &mut plain).map_err(|_| Broken)?;
        let (&flag, part) = plain[..read].split_first().ok_or(Broken)?;
        if flag > 1 || part.len() > MOST_IN_CHUNK || self.gathered.len() + part.len() > self.most {
            return Err(Broken);
        }
        self.gathered.extend_from_slice(part);
        Ok((flag == 1).then(|| std::mem::take(&mut self.gathered)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len()).step_by(2).map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap()).collect()
    }

    fn key(text: &str) -> [u8; 32] {
        unhex(text).try_into().unwrap()
    }

    /// Snow is run against the published Cacophony vectors for both patterns used here: same keys, same bytes.
    #[test]
    fn both_patterns_match_the_published_vectors() {
        let vectors: Value = serde_json::from_str(include_str!("noise-vectors.json")).unwrap();
        for vector in vectors["vectors"].as_array().unwrap() {
            let name = vector["protocol_name"].as_str().unwrap();
            let params: snow::params::NoiseParams = name.parse().unwrap();
            let psk = vector["init_psks"].as_array().and_then(|psks| psks.first()).map(|psk| key(psk.as_str().unwrap()));
            let side = |prefix: &str| {
                let prologue = unhex(vector[format!("{prefix}_prologue")].as_str().unwrap());
                let statik = key(vector[format!("{prefix}_static")].as_str().unwrap());
                let ephemeral = key(vector[format!("{prefix}_ephemeral")].as_str().unwrap());
                (prologue, statik, ephemeral)
            };
            let (ip, is, ie) = side("init");
            let (rp, rs, re) = side("resp");
            let remote = key(vector["init_remote_static"].as_str().unwrap());
            let mut init = snow::Builder::new(params.clone())
                .prologue(&ip)
                .unwrap()
                .local_private_key(&is)
                .unwrap()
                .remote_public_key(&remote)
                .unwrap()
                .fixed_ephemeral_key_for_testing_only(&ie);
            let mut resp = snow::Builder::new(params).prologue(&rp).unwrap().local_private_key(&rs).unwrap().fixed_ephemeral_key_for_testing_only(&re);
            if let Some(psk) = &psk {
                init = init.psk(2, psk).unwrap();
                resp = resp.psk(2, psk).unwrap();
            }
            let (mut init, mut resp) = (init.build_initiator().unwrap(), resp.build_responder().unwrap());
            let messages = vector["messages"].as_array().unwrap();
            let mut buf = vec![0u8; 65535];
            let mut out = vec![0u8; 65535];
            for (index, message) in messages.iter().take(2).enumerate() {
                let payload = unhex(message["payload"].as_str().unwrap());
                let (writer, reader) = if index == 0 { (&mut init, &mut resp) } else { (&mut resp, &mut init) };
                let written = writer.write_message(&payload, &mut buf).unwrap();
                assert_eq!(buf[..written], unhex(message["ciphertext"].as_str().unwrap())[..], "{name} message {index}");
                let read = reader.read_message(&buf[..written], &mut out).unwrap();
                assert_eq!(out[..read], payload[..]);
            }
            assert_eq!(init.get_handshake_hash(), unhex(vector["handshake_hash"].as_str().unwrap()).as_slice(), "{name}");
            let (mut init, mut resp) = (init.into_transport_mode().unwrap(), resp.into_transport_mode().unwrap());
            for (index, message) in messages.iter().enumerate().skip(2) {
                let payload = unhex(message["payload"].as_str().unwrap());
                let (writer, reader) = if index % 2 == 0 { (&mut init, &mut resp) } else { (&mut resp, &mut init) };
                let written = writer.write_message(&payload, &mut buf).unwrap();
                assert_eq!(buf[..written], unhex(message["ciphertext"].as_str().unwrap())[..], "{name} message {index}");
                let read = reader.read_message(&buf[..written], &mut out).unwrap();
                assert_eq!(out[..read], payload[..]);
            }
        }
    }

    /// A pairing handshake, then a session: both ends hold the same session, and only the computer's key opens it.
    fn pair() -> (Channel, Channel) {
        let (computer, phone, secret) = ([7u8; 32], [9u8; 32], [3u8; 32]);
        let (hello, phone_side) = initiate(HELLO_PAIRING, "room", (&phone, &public_key(&computer)), (Some(&secret), None), b"{\"v\":1}").unwrap();
        let answering = answer(hello[0], &hello[1..], "room", &computer, Some(&secret)).unwrap();
        assert_eq!(answering.phone, public_key(&phone));
        assert_eq!(answering.payload, b"{\"v\":1}");
        let (reply, at_computer) = answering.reply(b"{\"v\":1,\"name\":\"Mac\"}").unwrap();
        let (said, at_phone) = phone_side.finish(&reply).unwrap();
        assert_eq!(said, b"{\"v\":1,\"name\":\"Mac\"}");
        (at_computer, at_phone)
    }

    #[test]
    fn messages_go_in_chunks_both_ways() {
        let (mut computer, mut phone) = pair();
        for size in [0, 1, MOST_IN_CHUNK - 1, MOST_IN_CHUNK, MOST_IN_CHUNK + 1, 3 * MOST_IN_CHUNK + 5] {
            let message: Vec<u8> = (0..size).map(|at| at as u8).collect();
            let frames = phone.seal(&message);
            assert_eq!(frames.len(), size.div_ceil(MOST_IN_CHUNK).max(1), "{size}");
            assert!(frames.iter().all(|frame| frame[0] == CHUNK && frame.len() <= 1 + 1 + MOST_IN_CHUNK + 16));
            let mut whole = None;
            for (index, frame) in frames.iter().enumerate() {
                let opened = computer.open(frame).unwrap();
                assert_eq!(opened.is_some(), index + 1 == frames.len());
                whole = whole.or(opened);
            }
            assert_eq!(whole.unwrap(), message);
            let back = computer.seal(&message);
            let mut opened = None;
            for frame in &back {
                opened = phone.open(frame).unwrap();
            }
            assert_eq!(opened.unwrap(), message);
        }
    }

    #[test]
    fn a_tampered_reordered_or_repeated_chunk_ends_the_session() {
        let message = vec![5u8; 2 * MOST_IN_CHUNK + 10];

        let (mut computer, mut phone) = pair();
        let mut frames = phone.seal(&message);
        let last = frames[0].len() - 1;
        frames[0][last] ^= 1;
        assert_eq!(computer.open(&frames[0]), Err(Broken));

        let (mut computer, mut phone) = pair();
        let frames = phone.seal(&message);
        assert_eq!(computer.open(&frames[1]), Err(Broken));

        let (mut computer, mut phone) = pair();
        let frames = phone.seal(&message);
        assert_eq!(computer.open(&frames[0]), Ok(None));
        assert_eq!(computer.open(&frames[0]), Err(Broken));

        // A frame of another kind is not a chunk.
        let (mut computer, mut phone) = pair();
        let mut frames = phone.seal(b"{}");
        frames[0][0] = REPLY;
        assert_eq!(computer.open(&frames[0]), Err(Broken));
    }

    #[test]
    fn the_size_limits_hold() {
        let (mut computer, mut phone) = pair();
        // A chunk with more than its share, sealed by a phone that breaks the rules, is refused.
        let mut plain = vec![1u8];
        plain.extend(vec![0u8; MOST_IN_CHUNK + 1]);
        let mut sealed = vec![0u8; plain.len() + 16];
        let written = phone.transport.write_message(&plain, &mut sealed).unwrap();
        let mut frame = vec![CHUNK];
        frame.extend_from_slice(&sealed[..written]);
        assert_eq!(computer.open(&frame), Err(Broken));

        // A message longer than a phone may send ends the session before it is all here.
        let (mut computer, mut phone) = pair();
        computer.most = 3 * MOST_IN_CHUNK;
        let frames = phone.seal(&vec![0u8; 3 * MOST_IN_CHUNK + 1]);
        assert_eq!(computer.open(&frames[0]), Ok(None));
        assert_eq!(computer.open(&frames[1]), Ok(None));
        assert_eq!(computer.open(&frames[2]), Ok(None));
        assert_eq!(computer.open(&frames[3]), Err(Broken));

        // An unknown flag breaks the rules.
        let (mut computer, mut phone) = pair();
        let mut sealed = vec![0u8; 64];
        let written = phone.transport.write_message(&[2, b'x'], &mut sealed).unwrap();
        let mut frame = vec![CHUNK];
        frame.extend_from_slice(&sealed[..written]);
        assert_eq!(computer.open(&frame), Err(Broken));
    }

    #[test]
    fn a_pairing_hello_needs_the_secret_and_a_session_hello_none() {
        let (computer, phone, secret) = ([7u8; 32], [9u8; 32], [3u8; 32]);
        // Message 1 of the pairing pattern reads without the psk (it enters in message 2), but the phone that lacks
        // the secret cannot read message 2, and the computer's first chunk is never opened.
        let (hello, phone_side) = initiate(HELLO_PAIRING, "room", (&phone, &public_key(&computer)), (Some(&[4u8; 32]), None), b"{}").unwrap();
        let answering = answer(HELLO_PAIRING, &hello[1..], "room", &computer, Some(&secret)).unwrap();
        let (reply, _) = answering.reply(b"{}").unwrap();
        assert!(phone_side.finish(&reply).is_err());
        // The wrong kind for the pattern, and another room's prologue, do not read.
        assert!(answer(HELLO_SESSION, &hello[1..], "room", &computer, Some(&secret)).is_none());
        let (hello, _) = initiate(HELLO_SESSION, "room", (&phone, &public_key(&computer)), (None, None), b"{}").unwrap();
        assert!(answer(HELLO_SESSION, &hello[1..], "other", &computer, None).is_none());
        assert!(answer(HELLO_SESSION, &hello[1..], "room", &[8u8; 32], None).is_none());
        assert!(answer(HELLO_SESSION, &hello[1..], "room", &computer, None).is_some());
    }

    #[test]
    fn the_claim_is_derived_from_the_secret() {
        let secret = [0u8; 32];
        let claim = claim(&secret);
        assert_ne!(claim, secret);
        assert_eq!(claim_hash(&claim), <[u8; 32]>::from(Sha256::digest(claim)));
        assert_eq!(hello_text("p", "desktop", "n"), "umbratic-relay-v1\np\ndesktop\nn");
    }

    #[test]
    fn phrase_handshake_authenticates_both_ends_and_rejects_wrong_psk() {
        let (computer, phone, secret) = ([7u8; 32], [9u8; 32], [3u8; 32]);
        let (hello, phone_side) = initiate_phrase("room", &phone, &secret, None, br#"{"v":1,"name":"Laptop"}"#).unwrap();
        assert_eq!(hello[0], HELLO_PHRASE);
        // Wrong PSK is rejected immediately on message 1 before the computer replies.
        assert!(answer_phrase(&hello[1..], "room", &computer, &[4u8; 32]).is_none());
        let answering = answer_phrase(&hello[1..], "room", &computer, &secret).unwrap();
        assert_eq!(answering.payload, br#"{"v":1,"name":"Laptop"}"#);
        let (reply, finishing) = answering.reply(br#"{"v":1,"name":"Mac"}"#).unwrap();
        assert_eq!(reply[0], PHRASE_REPLY);
        let (seen_computer, said, finish_frame, mut at_phone) = phone_side.finish(&reply, b"").unwrap();
        assert_eq!(seen_computer, public_key(&computer));
        assert_eq!(said, br#"{"v":1,"name":"Mac"}"#);
        assert_eq!(finish_frame[0], PHRASE_FINISH);
        let (seen_phone, finish_payload, mut at_computer) = finishing.finish(&finish_frame).unwrap();
        assert_eq!(seen_phone, public_key(&phone));
        assert!(finish_payload.is_empty());
        let sent = at_phone.seal(b"hello")[0].clone();
        assert_eq!(at_computer.open(&sent).unwrap().unwrap(), b"hello");
        let back = at_computer.seal(b"world")[0].clone();
        assert_eq!(at_phone.open(&back).unwrap().unwrap(), b"world");
    }

    /// The vectors the phone's side is tested against (`tests/app/remote-vectors.json`), made here with fixed keys.
    /// Run with `UMBRATIC_WRITE_VECTORS=1` to write them again.
    #[test]
    fn phone_vectors_are_current() {
        use crate::remote::{b64, phrase};
        use ed25519_dalek::Signer;
        use serde_json::json;
        use std::net::Ipv4Addr;
        let fixed = |byte: u8| [byte; 32];
        let (phone_static, phone_ephemeral, computer_static, computer_ephemeral) = (fixed(0x11), fixed(0x22), fixed(0x33), fixed(0x44));
        let pairing_id = "AAECAwQFBgcICQoLDA0ODw";
        let secret = fixed(0x55);
        let mut patterns = Vec::new();
        for (kind, pattern, psk) in [(HELLO_PAIRING, PAIRING, Some(&secret)), (HELLO_SESSION, SESSION, None)] {
            let prologue = prologue(pairing_id);
            let hello = br#"{"v":1,"name":"Ada's iPhone"}"#;
            let answer = br#"{"v":1,"name":"Ada's Mac","version":"0.3.0"}"#;
            let (frame1, phone) = initiate(kind, pairing_id, (&phone_static, &public_key(&computer_static)), (psk, Some(&phone_ephemeral)), hello).unwrap();
            let mut responder = builder(pattern, &prologue, &computer_static, psk.map(|p| (2, p)))
                .unwrap()
                .fixed_ephemeral_key_for_testing_only(&computer_ephemeral)
                .build_responder()
                .unwrap();
            let mut read = vec![0u8; frame1.len()];
            let length = responder.read_message(&frame1[1..], &mut read).unwrap();
            assert_eq!(&read[..length], hello);
            let answering = Answering { state: responder, phone: public_key(&phone_static), payload: read[..length].to_vec() };
            let (frame2, mut computer) = answering.reply(answer).unwrap();
            let (said, mut phone) = phone.finish(&frame2).unwrap();
            assert_eq!(said, answer);
            let mut transport = Vec::new();
            for (from, text) in [("phone", r#"{"id":1,"method":"snapshot","params":{}}"#), ("phone", r#"{"id":2,"method":"board","params":{}}"#)] {
                let frame = phone.seal(text.as_bytes()).remove(0);
                assert_eq!(computer.open(&frame).unwrap().unwrap(), text.as_bytes());
                transport.push(json!({"from": from, "plaintext": text, "frame": b64(&frame)}));
            }
            for (from, text) in [("computer", r#"{"id":1,"ok":true,"result":null}"#), ("computer", r#"{"event":"message","data":{"body":"héllo"}}"#)] {
                let frame = computer.seal(text.as_bytes()).remove(0);
                assert_eq!(phone.open(&frame).unwrap().unwrap(), text.as_bytes());
                transport.push(json!({"from": from, "plaintext": text, "frame": b64(&frame)}));
            }
            patterns.push(json!({
                "protocol": pattern,
                "kind": kind,
                "pairingId": pairing_id,
                "prologue": String::from_utf8(prologue).unwrap(),
                "psk": psk.map(|psk| b64(psk)),
                "phoneStatic": b64(&phone_static),
                "phoneStaticPublic": b64(&public_key(&phone_static)),
                "phoneEphemeral": b64(&phone_ephemeral),
                "computerStatic": b64(&computer_static),
                "computerStaticPublic": b64(&public_key(&computer_static)),
                "computerEphemeral": b64(&computer_ephemeral),
                "payload1": String::from_utf8(hello.to_vec()).unwrap(),
                "payload2": String::from_utf8(answer.to_vec()).unwrap(),
                "frame1": b64(&frame1),
                "frame2": b64(&frame2),
                "transport": transport,
            }));
        }
        // XXpsk0 phrase pairing handshake vector
        {
            let prologue = prologue(pairing_id);
            let hello = br#"{"v":1,"name":"Ada's Laptop"}"#;
            let answer = br#"{"v":1,"name":"Ada's Mac","version":"0.3.3","dns":"ada-mac.tail.ts.net"}"#;
            let (frame1, phone) = initiate_phrase(pairing_id, &phone_static, &secret, Some(&phone_ephemeral), hello).unwrap();
            let mut responder = builder(PAIRING_PHRASE, &prologue, &computer_static, Some((0, &secret)))
                .unwrap()
                .fixed_ephemeral_key_for_testing_only(&computer_ephemeral)
                .build_responder()
                .unwrap();
            let mut read = vec![0u8; frame1.len()];
            let length = responder.read_message(&frame1[1..], &mut read).unwrap();
            assert_eq!(&read[..length], hello);
            let answering = AnsweringPhrase { state: responder, payload: read[..length].to_vec() };
            let (frame2, finishing) = answering.reply(answer).unwrap();
            let (seen_computer, said, frame3, mut phone) = phone.finish(&frame2, b"").unwrap();
            assert_eq!(seen_computer, public_key(&computer_static));
            assert_eq!(said, answer);
            let (seen_phone, finish_payload, mut computer) = finishing.finish(&frame3).unwrap();
            assert_eq!(seen_phone, public_key(&phone_static));
            assert!(finish_payload.is_empty());
            let mut transport = Vec::new();
            for (from, text) in [("phone", r#"{"id":1,"method":"snapshot","params":{}}"#), ("computer", r#"{"id":1,"ok":true,"result":null}"#)] {
                let frame = if from == "phone" {
                    let frame = phone.seal(text.as_bytes()).remove(0);
                    assert_eq!(computer.open(&frame).unwrap().unwrap(), text.as_bytes());
                    frame
                } else {
                    let frame = computer.seal(text.as_bytes()).remove(0);
                    assert_eq!(phone.open(&frame).unwrap().unwrap(), text.as_bytes());
                    frame
                };
                transport.push(json!({"from": from, "plaintext": text, "frame": b64(&frame)}));
            }
            patterns.push(json!({
                "protocol": PAIRING_PHRASE,
                "kind": HELLO_PHRASE,
                "pairingId": pairing_id,
                "prologue": String::from_utf8(prologue).unwrap(),
                "psk": b64(&secret),
                "phoneStatic": b64(&phone_static),
                "phoneStaticPublic": b64(&public_key(&phone_static)),
                "phoneEphemeral": b64(&phone_ephemeral),
                "computerStatic": b64(&computer_static),
                "computerStaticPublic": b64(&public_key(&computer_static)),
                "computerEphemeral": b64(&computer_ephemeral),
                "payload1": String::from_utf8(hello.to_vec()).unwrap(),
                "payload2": String::from_utf8(answer.to_vec()).unwrap(),
                "frame1": b64(&frame1),
                "frame2": b64(&frame2),
                "frame3": b64(&frame3),
                "transport": transport,
            }));
        }
        let raw14 = [0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80, 0x90, 0xa0, 0xb0, 0xc0, 0xd0, 0xe0];
        let ts_phrase = phrase::encode_tailscale(Ipv4Addr::new(100, 101, 102, 103), 24512, &raw14).unwrap();
        let short_id = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08];
        let raw10 = [0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0x11, 0x22, 0x33, 0x44, 0x55];
        let relay_phrase = phrase::encode_relay(&short_id, &raw10);
        let device = ed25519_dalek::SigningKey::from_bytes(&fixed(0x66));
        let hello = hello_text(pairing_id, "phone", "AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA");
        let claim = claim(&secret);
        let vectors = json!({
            "about": "Made by crates/umbratic-engine/src/remote/noise.rs (phone_vectors_are_current) with fixed keys. Bytes are base64url without padding; frames start with their kind byte (docs/remote.md).",
            "handshakes": patterns,
            "phrases": {
                "tailscale": {
                    "phrase": ts_phrase,
                    "relay": "http://100.101.102.103:24512",
                    "pairingId": phrase::derive_pairing_id(&raw14),
                    "secret": b64(&phrase::derive_secret(&raw14)),
                },
                "relay": {
                    "phrase": relay_phrase,
                    "pairingId": b64(&short_id),
                    "secret": b64(&phrase::derive_secret(&raw10)),
                },
            },
            "claim": {"secret": b64(&secret), "claim": b64(&claim), "claimHash": b64(&claim_hash(&claim))},
            "signature": {
                "devicePrivate": b64(&fixed(0x66)),
                "devicePublic": b64(&device.verifying_key().to_bytes()),
                "text": hello,
                "signature": b64(&device.sign(hello.as_bytes()).to_bytes()),
            },
        });
        let text = serde_json::to_string_pretty(&vectors).unwrap() + "\n";
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/app/remote-vectors.json");
        if std::env::var_os("UMBRATIC_WRITE_VECTORS").is_some() {
            std::fs::write(&path, &text).unwrap();
        }
        // Git on Windows checks the file out with its own line endings.
        let kept = std::fs::read_to_string(&path).unwrap_or_default().replace("\r\n", "\n");
        assert_eq!(kept, text, "run with UMBRATIC_WRITE_VECTORS=1 to write them again");
    }
}
