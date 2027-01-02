# Remote control

How a phone reaches the engine on a computer: over the person's Tailscale network, or through a relay of their own
that can read none of it. Three programs follow this page: the relay (`relay/`), the engine
(`crates/umbratic-engine/src/remote*`) and the phone's side of the interface (`packages/app/src/remote/`). Change the page in the same commit as any of them.

## What holds

- Remote is off until the person turns it on. With it off the engine makes no connection, and Umbratic needs no account.
- There is no relay of Umbratic's, and Umbratic has no account, no sign-in and no server. A phone reaches a computer
  one of two ways, chosen in Settings › Phone & remote: over the person's own Tailscale network, where the engine is its own
  relay and nothing stands between the two; or through a relay the person runs, which no one else's computer can use.
  Settings offers the relay as two of its three ways, **Cloudflare** and **Your own server**, which differ only in
  where the person runs it and the guide they are pointed to; an address on `workers.dev` is shown as Cloudflare.
- Either way the session is sealed end to end between the phone and the engine. Over Tailscale that is on top of
  Tailscale's own encryption, so plain HTTP is used there.
- The relay forwards sealed frames. It never holds a key that opens them, nor anything that lets it speak for a device:
  what it is set up with is a public key.
- A relay's address shows nothing to someone who only found it. Without a computer's signature, a pairing id the relay
  made, or a computer's code, every request is answered 404 by the Worker and never reaches the Durable Object.
- A relay answers to the computers whose keys it was set up with. Reaching a relay does not give access to a computer:
  a phone must also hold a key the computer took during pairing.
- A phone may call only what the engine lists for it. What can harm the computer is not on the list.
- The limits of the relay in `relay/` keep one person's use inside Cloudflare's free plan, where going over a limit
  is refused and never billed.
- The link between the interface and the engine on one computer (`link.rs`, `link.ts`) is not part of this and stays as it is.

## Keys

Every key is 32 bytes. In JSON and links bytes are base64url without padding.

| Key | Held by | For |
| --- | --- | --- |
| Device key, Ed25519 | each device | proving to the relay which device joins; a computer's also signs what it asks of the relay |
| Session key, X25519 | each device | the static key of the Noise handshake, end to end |
| Pairing secret | the computer and the QR or 16-word phrase | once: the `psk` of the first handshake |

The relay knows only the Ed25519 public keys. A computer keeps its private keys in `remote/identity.json` in the data
folder, readable by the user alone (0600); a phone keeps its in the Keychain, behind Face ID, on this device only.
Each end also keeps the other's X25519 public key from pairing on.

From the pairing secret both ends take the **claim**, the 32 bytes the relay may see:
`HKDF-SHA256(salt = empty, ikm = secret, info = "umbratic relay claim", 32)`.

A computer's **code** is twelve digits of its Ed25519 public key, written `0000-0000-0000`: the first five bytes of
`SHA-256("umbratic relay code\n" ‖ key)` as a big-endian number, modulo 10^12, with leading zeros. Settings no longer shows it,
since the engine checks a relay's answer before it keeps its address; a relay that answers to that computer has a page at that code, `https://<relay>/0000-0000-0000`, and at no other:
opening it shows that the relay is that computer's. The code opens nothing else.

## The relay

One Cloudflare Worker and one Durable Object, `Relay`, of which there is a single instance; no database, no email and
nothing else. The whole of it is `relay/src/relay.js`, which is deployed as it is written, with no build.

Its settings are plain variables:

| Variable | What |
| --- | --- |
| `OWNER` | The Ed25519 public keys of the computers it answers to, base64url, separated by spaces or commas. Without one that reads, it answers 503 to everything |

A relay is reached at an `https` origin with no path: its `workers.dev` address, or a domain of the person's.

### What a computer asks of it

Bodies are JSON. An error is `{"error": {"code": "...", "message": "..."}}` with a fitting status; `message` can be
shown to the person.

A computer signs each request. It sends

`Authorization: Umbratic <its Ed25519 public key>.<the time, ms since 1970>.<signature>`

where the signature is over the UTF-8 text
`umbratic-relay-api-v1\n<METHOD>\n<path, with its query>\n<the time>\n<SHA-256 of the body, base64url>` (of no bytes,
for a request without a body). The relay answers 404 to a request without that header, as to anything a stranger asks,
`unauthorized` (401) to a key that is not in `OWNER` or a signature that does not hold, and `clock` (401) to a time more than five minutes from its own, with its own time as `now` beside
`error`. Nothing a computer sends is a secret, so a request sent to the wrong address gives nothing away; one that is
recorded can be sent again only within those minutes, and only to repeat what it already did. Only a request whose
signature holds is told `clock`, so no one else learns the relay's time. A body of more than 16 KiB is refused as
`too_large` (413), and one that does not read as `invalid` (400).

| Request | Who | Body | Answer |
| --- | --- | --- | --- |
| `GET /api/relay` | computer | | `{version, limits: Limits, frames}`: the relay's version, a string, and the frames counted today |
| `POST /api/pairings` | computer | `{claimHash, short?}` | `{pairingId, expiresAt}`; `claimHash` is SHA-256 of the claim; `short: true` asks for an 8-byte id for a 16-word phrase; `expiresAt` is in ms, a day on |
| `GET /api/pairings` | computer | | `{pairings: [{pairingId, phoneName, pairedAt}]}`, this computer's claimed ones |
| `DELETE /api/pairings/:id` | computer | | `{}`; both ends are cut off at once. Asked again for one it removed, `{}` again |
| `POST /api/pairings/:id/claim` | phone, unsigned | `{claim, publicKey, name}` | `{}`; once, before it expires. The same key claiming again is answered `{}` |
| `GET /v1/rooms/:id?role=desktop` or `phone` | both | WebSocket | below |
| `GET /<a computer's code>` | who knows the code | | the relay's page |

A computer sees and removes only the pairings it made. A claim that does not match, or names no pairing, is the error
`not_found` (404); the right claim past its time is `expired` (410), and one another phone took is `taken` (409). A
computer may pair as many devices as its owner pairs: only that computer can make a pairing. At most eight pairings wait
to be claimed at once; the oldest makes way.

A pairing id is 16 bytes in base64url (ten at random, then the first six bytes of their HMAC-SHA256 under the relay's
**mark key**), or 8 bytes when `short: true` is asked for a 16-word phrase (four at random, then the first four bytes of
their HMAC-SHA256). The mark key is 32 random bytes the relay makes for itself and keeps in its storage. The Worker asks
the object for that key once and checks the mark of every id in a claim or a room's address, so an id the relay did not
make is answered 404 without reaching the object. The mark key opens nothing and speaks for no one: with it, a made-up
id would reach the object and be refused there. Names are cut to 60 characters and shown as plain text.

Anything else is answered 404 by the Worker, `GET /` among it, and the Worker also checks a computer's signature, so
that none of it reaches the Durable Object.

### The page

`GET /0000-0000-0000`, with the code of a computer the relay answers to, answers a page with no script, no form and no
link: the words "Umbratic relay" and that code. Any other code is 404. It is sent with `Cache-Control: no-store`, `X-Robots-Tag: noindex, nofollow`, `Referrer-Policy:
no-referrer`, `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY` and
`Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'`.

### The room

Each pairing has a room: the sockets of its computer and its phone, in the one Durable Object. It uses the hibernation
API and sets no timer and no alarm: everything it decides, it decides when a frame or a request arrives. Text frames
are between a device and the room, in JSON; binary frames are the devices' own, and the room passes each on as it came.

A socket for a pairing that was removed is accepted and closed with 4403, for as long as the relay remembers it (the
last 256 removed); one for an id the relay made and has no more is answered 404, and so is one for a pairing whose
computer is no longer in `OWNER`. A phone's socket for a pairing no phone has claimed is accepted and closed with 4401.

1. The room accepts the socket and sends `{"type":"challenge","nonce":"<32 bytes>"}`.
2. The device answers `{"type":"hello","signature":"<64 bytes>"}`, an Ed25519 signature with its device key over the
   UTF-8 text `umbratic-relay-v1\n<pairing id>\n<role>\n<nonce>`.
3. The room checks it against the key it has for that role (the computer that made the pairing; the phone that claimed
   it) and sends `{"type":"joined","peer":<whether the other end is here>,"limits":Limits,"framesLeft":<frames left today>}`.

Until then nothing is passed on, the peer hears nothing, and any other frame closes the socket with 4401. At most four
sockets of a pairing wait to be proved; a fifth closes the oldest with 4401. A device that joins again takes the place
of its earlier socket, which closes with 4409. After joining, text other than `ping` closes the socket with 1008.

Then the room says `{"type":"peer","here":true}` or `false` as the other end joins and leaves, and
`{"type":"pace","everyMs":<n>}` to the computer whenever its pace changes, the first time as soon as both ends are
here. Either end may send the text `ping`, which is answered `pong` without waking the relay.

A binary frame longer than `maxFrameBytes` closes its sender with 4413. A binary frame when the other end is not here is
dropped, and the sender told `{"type":"peer","here":false}`, at most once a second. A socket that sends more than 2048
frames at once, or more than 512 a second after that, is closed with 4429.

### Limits

`Limits` is `{maxFrameBytes, dailyFrames, fastFrames, fastEveryMs, slowFrames, slowEveryMs, lastEveryMs,
idleAfterSeconds, idleEveryMs, pauseAfterSeconds}`. They are constants of the relay:

| Limit | Value | |
| --- | --- | --- |
| `maxFrameBytes` | 65536 | |
| `dailyFrames` | 1 600 000 | frames a day, from every device together |
| `fastFrames`, `fastEveryMs` | 800 000, 250 | below `fastFrames`, the computer's pace |
| `slowFrames`, `slowEveryMs` | 1 400 000, 1000 | from `fastFrames` to `slowFrames` |
| `lastEveryMs` | 5000 | from `slowFrames` to `dailyFrames` |
| `idleAfterSeconds`, `idleEveryMs` | 120, 5000 | the phone sent nothing for that long |
| `pauseAfterSeconds` | 600 | the phone sent nothing for that long |

A **frame** is anything a device sends the relay on a socket but `ping`: Cloudflare counts those, twenty of them as one
request. A request that reaches the Durable Object (a socket opening, a pairing made, listed, removed or claimed) is
counted as twenty frames. The count is for one UTC day and begins again with the next.

- The computer's **pace** is how often it may send what it holds back (Pace and resync): the greater of the day's
  pace, by the frames counted so far, and `idleEveryMs` once the phone has sent nothing for `idleAfterSeconds`. The
  phone's next frame, or a phone joining, ends the idle pace.
- At `dailyFrames` every phone's socket closes with 4429 and the reason `{"until": <the next UTC day, ms>}`, and none
  joins until then. The computers stay.
- After `pauseAfterSeconds` without a frame from the phone, the next frame from the computer closes the phone's socket
  with 4408. The phone shows that it is paused and joins again when touched or returned to.

Why these fit Cloudflare's free plan, whose limits are for one UTC day and are refused past, never billed:

| Cloudflare's limit a day | What uses it | The most a relay uses |
| --- | --- | --- |
| 100 000 Durable Object requests | frames, 20 to a request, and requests | 80 000, at `dailyFrames` |
| 13 000 GB-s of Durable Object duration | the one object while it runs, at 128 MB | 11 060 were it awake every second of the day; it sleeps between frames |
| 100 000 Worker requests | sockets opening and the requests above | a few hundred |
| 100 000 rows written | the day's count, kept once every 2000 frames and when a socket closes | under 2000 |

A phone joined all day beside a computer that sends at `fastEveryMs` without a break makes 345 600 frames, a fifth of
`dailyFrames`: the slower paces are for a day of long answers and pictures on top of that. Two relays on one Cloudflare
account share its free plan.

| Close code | Meaning | What the device does |
| --- | --- | --- |
| 4401 | not proved | stops; a phone says it is no longer paired |
| 4403 | the pairing was removed | forgets the pairing |
| 4408 | idle pause | the phone waits for the person: a touch, or coming back to the app or the window |
| 4409 | joined from elsewhere | stops; does not join again by itself |
| 4413 | frame too long | a fault: reconnects |
| 4429 | over a limit | waits; the reason is JSON `{"until": <ms>}` where there is a time |
| others | network | reconnects (below) |

**Reconnecting.** A device that loses the room joins again after half a second, then 1 s doubling to 15 s, with jitter.
The waits start over once a connection has held for 30 s, and at once when the app opens, the window is returned to, the
network comes back (where the host says so) or the computer wakes. It pings every 15 s and gives a pong 8 s, or 3 s
after a sleep or a return, when a socket is often dead without saying so. The computer pings every 10 s, joins again
after 25 s of silence, and at once after a sleep.

What the person sees follows the outage, not each attempt: nothing for the first second, then **Reconnecting…**; that
the computer can't be reached only after 10 s without a connection, and that it is offline once it has been missing from
the room for 5 s. Until then what the interface asks waits for the connection, and what only reads (`READS` in
`unreachable.ts`) is asked once more when the connection is lost before the answer; anything else in flight fails, since the
computer may have done it.

## Over Tailscale

With Tailscale the engine is its own relay (`remote/direct.rs`): it serves what "What a computer asks of it" and "The
room" describe, itself, and a phone or another computer on the same tailnet joins it there.

- It listens on a port chosen at random among 20000–36383 when Tailscale is first used (below Windows Hyper-V and WSL2's
  dynamic excluded ranges), and kept: on `127.0.0.1`, where the engine's WebSocket client reaches its own room, and on
  this computer's Tailscale address, where other devices do. On no other address. The engine creates, lists and removes
  direct pairings in process rather than calling its own HTTP API.
- The Tailscale address is what Tailscale's own program says (`tailscale ip -4` or `tailscale status --json`), an IPv4
  address in `100.64.0.0/10`; on macOS and Linux, where that program is not found, the address in that range the system
  would reach `100.100.100.100` from (Windows avoids binding a UDP probe socket so Windows Firewall does not prompt while
  remote is off). The engine also reads this computer's MagicDNS name (`Self.DNSName`) from `tailscale status --json` so
  paired devices can follow IP changes. It checks every two seconds while waiting for Tailscale and every ten seconds
  once bound. A debug build takes `UMBRATIC_TAILSCALE` in its place, for tests.
- On Windows, Windows Defender Firewall blocks inbound connections to a program it has no rule for, and the alert it
  shows the first time the engine listens needs an administrator to allow, while dismissing it leaves rules that block
  the engine. Setup installs without an administrator, so the engine itself (`remote/firewall.rs`), the first time it
  serves on the Tailscale address, checks for its rule (`Umbratic.RemoteControl.<8 hex of the engine's path>`, shown as
  "Umbratic remote control") and, when it is not there, asks Windows to run as administrator what removes the inbound
  rules that block the engine and allows TCP in to it on `100.64.0.0/10` alone, in any network profile. Declined, the
  **Remote control** row says so; turning remote off and on asks again.
- It answers to this computer alone: its `OWNER` is this computer's device key. It has no page, and to a request
  without a computer's signature it answers 404.
- A pairing id is 16 bytes (derived from the pairing phrase's raw secret). Claimed pairings, with each device's key, are
  kept in `remote/direct.json`, readable by the person alone; a pairing waiting to be claimed is kept in memory only.
- It tells no pace and counts no frames: `joined` is `{"type":"joined","peer":<…>,"limits":{maxFrameBytes}}`,
  with `maxFrameBytes = 65536`, and it pairs as many devices as the person pairs. A socket that does not prove its device within ten seconds is closed
  with 4401, and a joined socket that sends nothing (not even `ping`) for 45 seconds or cannot keep up with outbound frames is closed so dead peers do not linger.
- The link's `r` is `http://<the Tailscale address>:<port>`, and the 16-word phrase encodes that same IPv4 and port. A
  device accepts `http` for an address in `100.64.0.0/10`, and for no other but this computer's own in a debug build.
- Turning remote off, or no longer using Tailscale, closes every connection it took, with 1001.

## A relay of your own

The person runs `relay/` themselves (`relay/README.md` says where and how), with `OWNER` set to the key the
Relay address dialog shows, and gives Umbratic its address. The engine keeps the address once `GET /api/relay` there answers this computer.

An address is only kept as an `https` origin, except `http://127.0.0.1` and `http://localhost` in a debug build.

## Pairing

1. The computer makes a secret (for a phrase, 14 random bytes over Tailscale or 10 over a relay, expanded via HKDF-SHA256
   to the 32-byte pairing secret), registers the claim's hash (with `short: true` on a relay so the pairing id is 8 bytes),
   and joins the new room as its desktop.
2. It shows a QR of `umbratic://pair?v=1&r=<relay origin, percent-encoded>&p=<pairing id>&k=<computer's X25519 public key>&s=<secret>`
   for an iPhone camera, together with a **16-word pairing phrase** (`remote/phrase.rs`, `packages/app/src/remote/phrase.ts`)
   for typing or copying to another computer, for at most a day. With a relay, it also shows the relay address (or
   falls back to the pairing link if an older relay returns a 16-byte id). Closing the dialog leaves the pairing waiting
   until a device takes it or it expires; asking to pair again meanwhile shows the same one.
3. The device makes its two keys, claims the pairing with its Ed25519 public key, and joins.
4. They do the pairing handshake. The computer takes the device's X25519 key only if that handshake succeeds, then forgets
   the secret. A secret works for one device. Three failed handshakes end the pairing.

### Pairing phrase

A pairing phrase is 16 common everyday English words (3–6 letters) from a sorted 1,024-word list: 10 bits per word,
packed big-endian into 20 bytes, with the last byte a check `SHA-256("umbratic-phrase-v1" ‖ bytes[0..19])[0]`.

| Kind | Bits 0..2 | Payload (bytes 0..19) | Derived values |
| --- | --- | --- | --- |
| Tailscale | `0` | 2-bit kind + 22-bit IPv4 offset from `100.64.0.0`, 16-bit port, 14-byte raw secret | `secret = HKDF-SHA256(empty, raw, "umbratic phrase secret", 32)`; `pairingId = base64url(HKDF-SHA256(empty, raw, "umbratic phrase id", 16))` |
| Custom relay | `1` | `0x40`, 8-byte short pairing id, 10-byte raw secret | `secret = HKDF-SHA256(empty, raw, "umbratic phrase secret", 32)`; device also takes the relay address |
| Debug loopback | `2` | `0x80, 0x00, 0x00`, 16-bit port, 14-byte raw secret (debug builds only) | same as Tailscale, targeting `http://127.0.0.1:<port>` |

The device accepts `r` only as an `https` origin, except `http` to an address in `100.64.0.0/10` (Over Tailscale), and
`http://127.0.0.1` and `http://localhost` in a debug build.

## Session

Every time both ends are in the room, the device begins a new session, and all earlier keys are dropped.

- First time with a QR link (computer's X25519 key already known): `Noise_IKpsk2_25519_AESGCM_SHA256`, with the pairing
  secret as `psk` (2 messages).
- First time with a 16-word phrase (computer's X25519 key learned and authenticated by `psk`):
  `Noise_XXpsk0_25519_AESGCM_SHA256`, with the pairing secret as `psk` (3 messages).
- After that: `Noise_IK_25519_AESGCM_SHA256`, using the computer's learned X25519 key (2 messages).

The device is the initiator. The prologue is `umbratic-remote-v1\n<pairing id>`.
- For `IK` / `IKpsk2`: message 1's payload is `{"v":1,"name":"<device's name>","batch":true}` (plus `"kind":"computer"` when pairing from another desktop window); message 2's payload is
  `{"v":1,"name":"<computer's name>","version":"<engine's version>","role":"phone"|"computer","dns":"<optional MagicDNS name>"}`.
- For `XXpsk0`: message 1 carries `{"v":1,"name":"<device's name>","batch":true}` (plus `"kind":"computer"` for a desktop window, authenticated under `psk`); message 2 carries the computer's static key and
  `{"v":1,"name":"<computer's name>","version":"<engine's version>","role":"phone"|"computer","dns":"<optional MagicDNS name>"}`; message 3 carries the device's static key with an empty payload.

`batch` says the device reads a batch (Pace and resync); one that leaves it out is sent none. `dns`, when present on a
Tailscale computer, lets the device re-resolve the computer's Tailscale IP if it later changes.

Each binary frame starts with one byte: `1` `IKpsk2` message 1, `2` `IK` message 1 for a later session, `3` `IK`/`IKpsk2`
message 2, `4` a sealed chunk, `5` `XXpsk0` message 1, `6` `XXpsk0` message 2, `7` `XXpsk0` message 3. The rest is the
Noise message.

The computer refuses a message 1 of kind `2` whose static key is not one it took in pairing for this very pairing id. A
message 1 at any time begins the session again. An `IK` message 1 could be a recording: the computer does nothing for a
session, and tells it nothing, before the first chunk from the device opens.

### Chunks

A sealed chunk opens to one flag byte, `0` more follows or `1` the last, then up to 49152 bytes of the message. A message is
the UTF-8 JSON that `protocol.ts` describes: requests and answers with ids, and events. Chunks of one message are never
mixed with another's. A message from the phone is at most 24 MB, one from the computer at most 32 MB; a longer answer is
replaced with an error.

Any chunk that does not open, is out of order or breaks these rules ends the session: the device closes its socket with
1008 and joins again. Nothing after it is read. A chunk that comes to a device before the handshake of its new session is
over was sealed for the session before, and is dropped.

### Pace and resync

The computer sends events no more often than its pace. Between two sends it holds them back, keeps of whole `stream`,
`activity`, `snapshot`, `channel` and `context` events only the newest of each subject, and then sends what it holds as one
message, a **batch**: `{"batch": [<event>, ...]}`, the events in the order they were held, which the phone takes one
after another. To a phone that did not say `batch` it sends them as messages of their own. Answers are never held.
Until it is told a pace, the computer holds nothing in the room loop.

Each remote connection (`Role::Computer`, `Role::Phone`, and any `Role::Window` that opts in) also paces `stream`
events inside the session (`server.rs`) to at most once every 50 ms — the first update after a quiet time and empty
end-of-stream clears go at once, and held stream updates are flushed before any other event or `channels.open` answer so
a stale stream never arrives after the `message` that replaces it. With `streams.watch {channelId, delta: true}` a
connection chooses which chat's streams it hears (`null` for none while off screen), receives a whole-text replay of
active streams in that chat, and opts in to incremental UTF-16 deltas (`{"event":"stream","data":{channelId,handle,at,add}}`)
whenever the new text extends what was last sent (falling back to whole `text` otherwise). Deltas carry no pacing
subject so relay pacing never drops one; whole `stream` events keep their subject. A client that never calls
`streams.watch` receives whole texts as before and filters to its last `channels.open` chat. Consecutive byte-identical
`snapshot` events are skipped on remote connections.

A session always begins with no events; they start with its first request, and the phone asks for all it shows again, as
the interface does after any reconnect. The engine sends `behind` when it dropped events and forgets what stream text
and snapshot it last sent so the next update is whole.

## The phone app

A phone may be paired with several computers, each with a pairing of its own (its own device keys and pairing id), and
shows one at a time: the open one's projects, each with its Chats and Direct chats, archived ones folded away. Under
**Environments** it lists the computers, adds one by the same pairing flow, switches to one by closing the open link and
joining the other's room, and renames or removes one; only the open one is linked. The Keychain holds them all as one
entry, `{"v": 2, "open": <pairing id>, "list": [{"pairing": <the pairing>, "name"?: <the name the person gave it>}]}`
(`packages/app/src/phone/computers.ts`); a single pairing as kept before reads as that one computer, open. Removing a
computer forgets its keys on the phone; the computer lists that phone until it is revoked there.

## What a phone may do

The engine has a list for the phone role; a method that is not on it is answered with the error "Not available from
another device." and has no effect.

Allowed: `snapshot`, `board`, `automations.list`, `automations.set`, `automations.remove`, `automations.run`,
`skills.list`, `skills.get`, `projects.create`, `projects.update`,
`projects.remove`, `channels.open`, `channels.earlier`, `channels.read`, `channels.create`, `channels.rename`,
`channels.remove`, `channels.git`, `channels.autoContinue`, `channels.continue`, `team.set`, `providers.limits`, `steps`, `steps.watch`, `streams.watch`, `dms.create`, `dms.setModel`,
`dms.setEffort`, `dms.archive`, `dms.unarchive`, `send`, `send.now`, `send.cancel`, `stop`, `channels.allow`,
`images.read`, `tasks.diff`, `artifacts.list`, `artifacts.read`, `artifacts.preview`, `files.page`, `files.part`,
`dictation.transcribe`, `dictation.feed`, `settings.set`.

Narrowed: `channels.open` never makes the chat `current` on the computer. `channels.allow` drops `always` so a phone
answers once and never keeps a rule. `projects.create` takes only `name` and a
`folder` that a project or chat already has (or none). `projects.update` takes only `id`, `name` and `notes`. `settings.set`
takes only what the phone's Settings shows of the computer (`userName`, `queueMessages`, `suggestReplies`, `keepAwake`,
`boardWorkers`, `boardHours`) and the effort last chosen for a model (`efforts`), and a change of none of them is refused. `send` takes
images only as `data:` URLs, never paths. `files.page` and `files.part` read only the file of an artifact.

Dictation: the phone records with its own microphone and sends the sound as it goes, never opening the computer's. While
it records it sends what it heard every 0.6 seconds with `dictation.feed` (`{id, audio, end}`: base64 16-bit
little-endian samples, one channel at 16 kHz; no `id` starts a dictation), and the answer is the words written so far,
which the field shows faint until the last piece (`end: true`) is answered with all of them. The computer writes them
as it does its own microphone's (`crates/umbratic-engine/src/dictation.rs`): it asks the model again as the sound grows
and cuts it where it is quiet before it is longer than the model takes at once (28 seconds), so a dictation can be as
long as an hour. Sound that waited on a slow link goes in pieces of at most 1 MB of base64, far under a message's 24
MB. A dictation nothing was sent to for 30 seconds is given up, and at most four phones' dictations go at once.
`dictation.transcribe` takes a whole WAV recording, as phones of 0.3.8 and before send it, and cuts it the same way.

Held back: everything else, among it every other setting, sign-in, installs, browsing and reading files, changing a
chat's folders, running shell commands, applying or pushing changes, local models, the computer's microphone, `remote.*`
and `environments.*`, among them `environments.resolve`. They are held back by not being listed.

What the phone hears is narrowed too: only the events `snapshot`, `settings`, `channel`, `message`, `messageremoved`,
`activity`, `context`, `step`, `task`, `automations`, `artifacts`, `skills` and `stream`. In a snapshot, a sign-in link or code of a
CLI, its account, and unsent drafts are left out.

Notifications: the phone posts them itself (`native/ios/UMNotifications.mm`) from the events it hears, as the desktop
does (`packages/app/src/notify.ts`), so they come only while its link is up: while the app is open, and for 25 seconds
after it is left, which the phone asks iOS for before the link rests. There is no push service, and the relay and the
computer send the phone nothing more for them.

## On the computer

Methods for the interface on the computer alone. Each answers with, and every change sends as the event `remote`, the whole state:

```ts
type Remote = {
  on: boolean;
  /** This computer's device key, for a relay's `OWNER`, and its code. Null while remote is off. */
  key: string | null;
  code: string | null;
  /**
   * The way to this computer. `tailscale`: `origin` is this computer's address there, `http://100.x.y.z:<port>`,
   * while Tailscale runs, else null. `address`: a relay of the person's own, and its address.
   */
  relay: {kind: 'tailscale' | 'address'; origin: string | null} | null;
  /** A pairing under way: the QR's modules by row, "1" dark, the link it holds, and its 16-word phrase when supported. */
  pairing: {rows: string[]; link: string; phrase: string | null; expiresAt: number} | null;
  phones: {id: string; name: string; pairedAt: number; here: boolean; seenAt: number | null}[];
  status: 'off' | 'connecting' | 'ready' | 'offline';
  error: string | null;
};
```

`remote.get`, `remote.set {on}`, `remote.tailscale`, `remote.relay {origin}`, `remote.forget`, `remote.pair`,
`remote.revoke {id}`.

`remote.tailscale` is refused while Tailscale is not running on this computer, and `remote.relay` until the relay at
that address answers this computer; one is not taken beside the other. `remote.forget` removes every phone and then
forgets the relay, or stops using Tailscale; a relay of the person's own stays where they run it.

Turning remote off closes every connection at once, whatever the network does; phones stay paired and can return when
it is on again. Revoking forgets the phone's key on the computer first and tells the relay after, so a phone is out even
when the relay cannot be reached; the relay is told again later.

`remote/state.json` keeps whether remote is on, the relay's address or the port used with Tailscale, and the phones.

## Another computer as the device

A desktop reaches another computer running Umbratic over the same Noise-encrypted tunnel (`packages/app/src/remote/client.ts`):
it pairs with the 16-word pairing phrase (or link) that computer shows under Settings › Phone & remote. When pairing from another
desktop window, the initiator sends `"kind": "computer"` in message 1 (for both `IKpsk2` and `XXpsk0`); the host records
that role at pairing time (`Phone.computer`) and runs its sessions as `Role::Computer`, which grants full desktop control
(managing coding agent CLIs, installing/updating/signing in to runners, creating projects and chats, browsing folders, changing
team/settings, landing git changes, and managing local models) while keeping `remote.*`, `environments.*`, local mic
dictation, and feedback strictly local to the host computer. A phone paired without `"kind": "computer"` remains on the
restricted `Role::Phone` allowlist and can never elevate on reconnect.

Paired environments have no link at launch. One connects when the person opens it or chooses **Connect** in its
sidebar menu, then stays connected in the background for that session, for instant switching and its presence dot,
until they choose **Disconnect**, which closes the link.

With no Keychain, the desktop's own engine keeps its pairings for it in `remote/environments.json`, readable by the
person alone, in the order they were added. Methods for the interface on that computer alone; each answers with, and
every change sends as the event `environments`, the whole list:

```ts
type Environment = {id: string; name: string; pairing: unknown; ssh?: string; identity?: string; clis?: ProviderId[]};
```

`environments.list`, `environments.add {name, pairing}` or `{name, ssh}`, `environments.update {id, name?, pairing?}`,
`environments.remove {id}`, `environments.resolve {host}`, `environments.connect {id}`, `environments.serverUpdate {id}`, `environments.disconnect {id}`.

`environments.resolve {host}` resolves a Tailscale IPv4 or MagicDNS hostname to `{ip: string | null}` (an IPv4 address
in `100.64.0.0/10`, checking OS lookup and `tailscale status --json`, plus `127.0.0.1` in debug builds). The client uses
it when the user enters a custom Tailscale hostname in **Add environment**, and automatically after repeated disconnects
when a paired computer's MagicDNS name was recorded so Tailscale IP changes recover without re-pairing.

`pairing` is kept as the client gives it, once it is an object with an 8-byte or 16-byte `pairingId`, which is the id,
and an `http` or `https` `relay`, in at most 8 KiB. Adding the same id again replaces it. A name is cut to 60 characters;
with none, it is the relay's host. As many are kept as the person adds. A device never lists, changes or hears of them, and they are not
in a snapshot.

## Servers over SSH

A server needs no pairing: the person's own SSH signs in and encrypts (`crates/umbratic-engine/src/remote/ssh.rs`).
**Add environment › SSH** keeps `user@host` (or `user@host:port`, or a name from `~/.ssh/config`) as the environment's
`ssh`, with a random 16-byte id and no pairing; with no name, it is the host. Nothing that `ssh` could read as an option
is kept. **Private key**, when filled in, is kept as `identity`: a full path (or `~/…`) to a file that is there, given to
`ssh` as `-i <path> -o IdentitiesOnly=yes`. Without it, `ssh` signs in as it would in a terminal: `~/.ssh/config`, the
agent, the usual keys.

`environments.connect {id}` runs, through the person's `ssh`, `bash -s -- --server v<this engine's version>` there, with
`scripts/install-linux.sh`, built into the engine, on its standard input. On the server, the script:

- installs that version in `~/.local/lib/umbratic` when another one, or none, is there (no sudo, no menu entry), and
  stops the engine there only once the new one is in;
- starts `umbratic-engine` in a session of its own (`setsid`), so it goes on after SSH disconnects, with its data in
  `~/.local/share/umbratic-server`, apart from a desktop install's, and one key kept in `engine.key` there;
- prints the engine's `{url, key}` line, as the engine prints it, from `engine.json`: a second connect finds it running.

The engine then opens `ssh -N -L 127.0.0.1:<free port>:127.0.0.1:<server's port>`, waits for that port, and answers
`{url: "ws://127.0.0.1:<port>/ws", key}`. The window talks to that engine as to its own, with the limits of a paired
computer with full control (`LOCAL_ONLY_METHODS`). When the tunnel closes, the engine sets the server up again and
reopens it on the same port, waiting from 1 up to 15 seconds between tries; the key stays, so the window's link resumes.
`environments.disconnect {id}`, removing the environment, or this engine stopping closes the tunnel. The server's
engine and its agents go on. The Linux package keeps ALSA, which the engine links for dictation, in `lib/` beside the
engine (`$ORIGIN/lib`), so a server without sound runs it.

The agents of a server run there, so its CLIs are installed and signed in there. Once both engines have looked for
their CLIs, the window (`ServerEnvironment` in `App.tsx`, `serverSetup` in `environments.ts`) installs on the server,
with its engine's `providers.install`, each CLI signed in on this computer that the environment's `clis` does not name
and the server does not have, and adds every such CLI to `clis` (`environments.update {id, clis}`), installed there or
found there. `clis` is this computer's record of the server, so a CLI the person removes there is not installed again,
and one they sign in to here later is installed there the next time. A CLI busy there waits. When it starts an install,
the window shows the server's **Connect at least one**, as it does for a server with no CLI signed in: the installs show
there, and **Sign in** runs the CLI's own sign-in on the server (`providers.signIn`), its link and code shown here and
a pasted code sent with `providers.submitCode`. No token or credential goes from one computer to the other.
Codex's browser sign-in returns to `localhost` on the computer that ran it, so on a Linux computer with no display
(`DISPLAY` and `WAYLAND_DISPLAY` unset, as for an engine started over SSH) `providers::sign_in_arguments` runs
`codex login --device-auth`, which shows a link and a one-time code instead.

What `ssh` would ask in a terminal (a password, a key's passphrase, whether to trust a host key it has not seen) it
asks the window, as T3 Code and Zed do: `SSH_ASKPASS` is this engine, with `SSH_ASKPASS_REQUIRE=force` and
`UMBRATIC_SSH_ASK=<port>:<word>:<run>`. Run that way, the engine sends the question to a door on `127.0.0.1` that only
answers that word, and prints the answer. The engine sends the window `serverprompt {id, environment, name, prompt,
kind, again}` (`kind` is `confirm` for a yes/no question, else `secret`), and the window answers with
`environments.answer {id, answer}` (`null` is **Cancel**), or gets `serverprompt {id, closed: true}`. Answers stay in
this engine's memory for that environment, so a reconnect asks again only when one was wrong (the same question twice in
one run, shown with `again`), until Disconnect. A password or passphrase (not a code) also says `canSave` when this
computer has a store of passwords (`keyring`: the Keychain, Credential Manager, or the Secret Service); answered with
`remember: true`, it is kept there under the service `Umbratic SSH`, one entry an environment (its id), holding each
question's answer, and answers that question in later runs and after a restart without asking. One that turns out wrong
is forgotten there before the person is asked again; `remember: false` forgets it; removing the environment deletes the
entry. Nothing is written to Umbratic's own files. **Cancel** ends that connect: later questions in it are not shown. A
changed host key is refused by `ssh` itself.

The window adds the **Port** to the address as `user@host:port`, and **Choose…** picks the key with the folder browser
of this computer's engine (`browse` from `~/.ssh`), whichever environment is open. `scripts/install-linux.sh` is LF in
every checkout (`.gitattributes`): bash on the server reads a carriage return as part of a line.

Agents add one with the `umbratic_add_server {ssh, name?, key?}` tool, which a direct chat's agent and a chat's lead both have: it
keeps the server (the same one again if it is there), sets it up as `environments.connect` does, and answers that it is
ready or why it is not.

To reach an SSH server from an iPhone, open the server under **Environments** on the desktop, go to its
**Settings › Phone & remote**, turn on **Remote control**, choose Tailscale or a relay on the server, and pair the iPhone as
with any computer. Because the desktop connects over SSH as `Role::Window`, it can configure Remote and create pairings
for the server, while paired phones remain limited to `Role::Phone` and can never call `remote.*`. Once paired, the
phone connects directly to the server over Tailscale or the relay (even when the desktop is off) and lists it by the
server's hostname.
