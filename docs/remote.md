# Remote control

How a phone reaches the engine on a computer: over the person's Tailscale network, or through a relay of their own
that can read none of it. Three programs follow this page: the relay (`relay/`), the engine
(`crates/umbratic-engine/src/remote*`) and the phone's side of the interface (`packages/app/src/remote/`). Change the page in the same commit as any of them.

## What holds

- Remote is off until the person turns it on. With it off the engine makes no connection, and Umbratic needs no account.
- There is no relay of Umbratic's, and Umbratic has no account, no sign-in and no server. A phone reaches a computer
  one of two ways, chosen in Settings › Remote: over the person's own Tailscale network, where the engine is its own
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
| Pairing secret | the computer and the QR | once: the `psk` of the first handshake |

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
| `POST /api/pairings` | computer | `{claimHash}` | `{pairingId, expiresAt}`; `claimHash` is SHA-256 of the claim; `expiresAt` is in ms, five minutes on |
| `GET /api/pairings` | computer | | `{pairings: [{pairingId, phoneName, pairedAt}]}`, this computer's claimed ones |
| `DELETE /api/pairings/:id` | computer | | `{}`; both ends are cut off at once. Asked again for one it removed, `{}` again |
| `POST /api/pairings/:id/claim` | phone, unsigned | `{claim, publicKey, name}` | `{}`; once, before it expires. The same key claiming again is answered `{}` |
| `GET /v1/rooms/:id?role=desktop` or `phone` | both | WebSocket | below |
| `GET /<a computer's code>` | who knows the code | | the relay's page |

A computer sees and removes only the pairings it made. A claim that does not match, or names no pairing, is the error
`not_found` (404); the right claim past its time is `expired` (410), one another phone took is `taken` (409), and one
past `maxPhones` is `too_many_phones` (409), which `POST /api/pairings` answers too. At most eight pairings wait to be
claimed at once; the oldest makes way.

A pairing id is 16 bytes in base64url: ten at random, then the first six bytes of their HMAC-SHA256 under the relay's
**mark key**, 32 random bytes the relay makes for itself and keeps in its storage. The Worker asks the object for that
key once and checks the mark of every id in a claim or a room's address, so an id the relay did not make is answered
404 without reaching the object. The mark key opens nothing and speaks for no one: with it, a made-up id would reach
the object and be refused there. Names are cut to 60 characters and shown as plain text.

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

`Limits` is `{maxFrameBytes, maxPhones, dailyFrames, fastFrames, fastEveryMs, slowFrames, slowEveryMs, lastEveryMs,
idleAfterSeconds, idleEveryMs, pauseAfterSeconds}`. They are constants of the relay:

| Limit | Value | |
| --- | --- | --- |
| `maxFrameBytes` | 65536 | |
| `maxPhones` | 3 | paired with one computer |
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
  with 4408. The phone shows that it is paused and joins again when touched.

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
| 4408 | idle pause | the phone waits for a touch |
| 4409 | joined from elsewhere | stops; does not join again by itself |
| 4413 | frame too long | a fault: reconnects |
| 4429 | over a limit | waits; the reason is JSON `{"until": <ms>}` where there is a time |
| others | network | reconnects, 1 s doubling to 60 s with jitter, at once when the app opens or the computer wakes |

## Over Tailscale

With Tailscale the engine is its own relay (`remote/direct.rs`): it serves what "What a computer asks of it" and "The
room" describe, itself, and a phone on the same tailnet joins it there.

- It listens on a port chosen at random among 49152–65535 when Tailscale is first used, and kept: on `127.0.0.1`,
  where the engine itself reaches it as it would any relay, and on this computer's Tailscale address, where phones do.
  On no other address.
- The Tailscale address is what Tailscale's own program says (`tailscale ip -4`), an IPv4 address in `100.64.0.0/10`;
  where that program is not found, the address in that range the system would reach `100.100.100.100` from. The engine
  looks every ten seconds, and serves there for as long as there is one. A debug build takes `UMBRATIC_TAILSCALE` in
  its place, for tests.
- It answers to this computer alone: its `OWNER` is this computer's device key. It has no page, and to a request
  without a computer's signature it answers 404.
- A pairing id is 16 random bytes. Claimed pairings, with each phone's device key, are kept in `remote/direct.json`,
  readable by the person alone; a pairing waiting to be claimed is kept in memory only.
- It tells no pace and counts no frames: `joined` is `{"type":"joined","peer":<…>,"limits":{maxFrameBytes, maxPhones}}`,
  with the same two limits. A socket that does not prove its device within ten seconds is closed with 4401.
- The link's `r` is `http://<the Tailscale address>:<port>`. A phone accepts `http` for an address in `100.64.0.0/10`,
  and for no other but this computer's own in a debug build.
- Turning remote off, or no longer using Tailscale, closes every connection it took, with 1001.

### Pairing with no link

The person's own computers pair over Tailscale without a link: which computers are theirs is which ones are signed in
to their Tailscale account (`remote/tailnet.rs`).

- While remote uses Tailscale, the engine also listens on port 47311 of its Tailscale address, and on no other address,
  for as long as it serves there. A debug build takes `UMBRATIC_TAILNET_PAIR_PORT` in its place, for tests. When the
  port is taken it carries on without it, and links still work.
- It answers a computer only when that computer's address is in `100.64.0.0/10` and `tailscale whois --json` names a
  node with no tags whose `UserProfile.ID` is this computer's own user (`Self.UserID` of `tailscale status --json`).
  Everyone else, and every other request, is answered 404.

| Request | Body | Answer |
| --- | --- | --- |
| `GET /api/tailnet/hello` | | `{name, version}`: this computer's name, as the handshake gives it, and the engine's version |
| `POST /api/tailnet/pair` | `{name}`, the asking computer's | `{link}`: a pairing made as `remote.pair` makes one, waiting to be claimed and not shown |

At most three pairings asked for this way wait at once; the oldest makes way. Each counts toward `maxPhones` once
claimed, and the computer that claims it is listed among the phones by the name its claim gives.

## A relay of your own

The person runs `relay/` themselves (`relay/README.md` says where and how), with `OWNER` set to the key the
Relay address dialog shows, and gives Umbratic its address. The engine keeps the address once `GET /api/relay` there answers this computer.

An address is only kept as an `https` origin, except `http://127.0.0.1` and `http://localhost` in a debug build.

## Pairing

1. The computer makes a secret, posts the claim's hash, and joins the new room as its desktop.
2. It shows a QR of `umbratic://pair?v=1&r=<relay origin, percent-encoded>&p=<pairing id>&k=<computer's X25519 public key>&s=<secret>`,
   for at most five minutes, with the same text to copy.
3. The phone makes its two keys, claims the pairing with its Ed25519 public key, and joins.
4. They do the pairing handshake. The computer takes the phone's X25519 key only if that handshake succeeds, then
   forgets the secret. A secret works for one phone. Three failed handshakes end the pairing.

The phone accepts `r` only as an `https` origin, except `http` to an address in `100.64.0.0/10` (Over Tailscale), and
`http://127.0.0.1` and `http://localhost` in a debug build.

## Session

Every time both ends are in the room, the phone begins a new session, and all earlier keys are dropped.

- First time: `Noise_IKpsk2_25519_AESGCM_SHA256`, with the pairing secret as `psk`.
- After that: `Noise_IK_25519_AESGCM_SHA256`.

The phone is the initiator. The prologue is `umbratic-remote-v1\n<pairing id>`. The payload of message 1 is
`{"v":1,"name":"<phone's name>","batch":true}`, that of message 2 is
`{"v":1,"name":"<computer's name>","version":"<engine's version>"}`. `batch` says the phone reads a batch (Pace and
resync); a phone that leaves it out is sent none.

Each binary frame starts with one byte: `1` handshake message 1 for pairing, `2` handshake message 1 for a later
session, `3` handshake message 2, `4` a sealed chunk. The rest is the Noise message.

The computer refuses a message 1 of kind `2` whose static key is not one it took in pairing for this very pairing id. A
message 1 at any time begins the session again. Message 1 could be a recording: the computer does nothing for a session,
and tells it nothing, before the first chunk from the phone opens.

### Chunks

A sealed chunk opens to one flag byte, `0` more follows or `1` the last, then up to 49152 bytes of the message. A message is
the UTF-8 JSON that `protocol.ts` describes: requests and answers with ids, and events. Chunks of one message are never
mixed with another's. A message from the phone is at most 24 MB, one from the computer at most 32 MB; a longer answer is
replaced with an error.

Any chunk that does not open, is out of order or breaks these rules ends the session: the device closes its socket with
1008 and joins again. Nothing after it is read. A chunk that comes to a device before the handshake of its new session is
over was sealed for the session before, and is dropped.

### Pace and resync

The computer sends events no more often than its pace. Between two sends it holds them back, keeps of `stream`,
`activity`, `snapshot`, `channel` and `context` only the newest of each subject, and then sends what it holds as one
message, a **batch**: `{"batch": [<event>, ...]}`, the events in the order they were held, which the phone takes one
after another. To a phone that did not say `batch` it sends them as messages of their own. Answers are never held.
Until it is told a pace, the computer holds nothing.

A session always begins with no events; they start with its first request, and the phone asks for all it shows again, as
the interface does after any reconnect. The engine sends `behind` when it dropped events.

## What a phone may do

The engine has a list for the phone role; a method that is not on it is answered with the error "Not available from
another device." and has no effect.

Allowed: `snapshot`, `board`, `automations.list`, `channels.open`, `channels.earlier`, `channels.read`, `steps`,
`steps.watch`, `dms.open`, `dms.newSession`, `dms.past`, `send`, `send.now`, `send.cancel`, `stop`, `channels.allow`,
`images.read`, `tasks.diff`.

Narrowed: `channels.open` never makes the chat `current` on the computer. `dms.open` takes only a folder that a channel or
chat already has. `send` takes images only as `data:` URLs, never paths.

Held back: everything else, among it settings, access, teams, sign-in, installs, browsing and reading files, applying or
pushing changes, removing and clearing, local models, dictation, `remote.*` and `environments.*`, among them `environments.tailnet` and `environments.pairTailnet`. They are held back by
not being listed.

What the phone hears is narrowed too: only the events `snapshot`, `channel`, `message`, `messageremoved`, `cleared`, `activity`,
`context`, `step`, `task`, `automations` and `stream`. In a snapshot, a sign-in link or code of a CLI, its account, and
unsent drafts are left out.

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
  /** A pairing under way: the QR's modules by row, "1" dark, and the link it holds. */
  pairing: {rows: string[]; link: string; expiresAt: number} | null;
  phones: {id: string; name: string; pairedAt: number; here: boolean; seenAt: number | null}[];
  status: 'off' | 'connecting' | 'ready' | 'offline';
  error: string | null;
};
```

`remote.get`, `remote.set {on}`, `remote.tailscale`, `remote.relay {origin}`, `remote.forget`, `remote.pair`,
`remote.cancelPair`, `remote.revoke {id}`.

`remote.tailscale` is refused while Tailscale is not running on this computer, and `remote.relay` until the relay at
that address answers this computer; one is not taken beside the other. `remote.forget` removes every phone and then
forgets the relay, or stops using Tailscale; a relay of the person's own stays where they run it.

Turning remote off closes every connection at once, whatever the network does; phones stay paired and can return when
it is on again. Revoking forgets the phone's key on the computer first and tells the relay after, so a phone is out even
when the relay cannot be reached; the relay is told again later.

`remote/state.json` keeps whether remote is on, the relay's address or the port used with Tailscale, and the phones.

## Another computer as the device

A desktop reaches another computer running Umbratic over the same Noise-encrypted tunnel (`packages/app/src/remote/client.ts`).
When pairing from another desktop window, the initiator sends `"kind": "computer"` in message 1; the host records that
role at pairing time (`Phone.computer`) and runs its sessions as `Role::Computer`, which grants full desktop control
(managing coding agent CLIs, installing/updating/signing in to runners, creating channels, browsing folders, changing
team/settings, landing git changes, and managing local models) while keeping `remote.*`, `environments.*`, local mic
dictation, and feedback strictly local to the host computer. A phone paired without `"kind": "computer"` remains on the
restricted `Role::Phone` allowlist and can never elevate on reconnect.

With no Keychain, the desktop's own engine keeps its pairings for it in `remote/environments.json`, readable by the
person alone, in the order they were added. Methods for the interface on that computer alone; each answers with, and
every change sends as the event `environments`, the whole list:

```ts
type Environment = {id: string; name: string; pairing: unknown};
```

`environments.list`, `environments.add {name, pairing}`, `environments.update {id, name?, pairing?}`,
`environments.remove {id}`, `environments.tailnet`, `environments.discover`, `environments.pairTailnet {address}`,
`environments.pairCode {address, code, port?}`, `environments.pairPhrase {phrase}`.

`environments.tailnet` answers the person's other computers on Tailscale, `{address, name, host}[]` by name: of
`tailscale status --json`, those online, with no tags and signed in as this one, that answer
`GET http://<their 100.x address>:47311/api/tailnet/hello` within 4 seconds, with the name it gives and their
Tailscale host name. `environments.discover` combines Tailscale peers (marking those answering `ready: true` and online
Tailscale peers not answering yet `ready: false` so the UI shows why) with local Wi-Fi peers discovered over link-local
UDP multicast (`239.255.73.11:47312`, TTL 1).

While **Settings › Remote › Pair a device** is open, the host also exposes `POST /api/pair/exchange` on its Tailscale
and private LAN pairing port (`47311`, rate-limited to 5 failed guesses per pairing):
- **Short 6-character code** (`environments.pairCode`): works over Tailscale (including across different Tailscale
  accounts) or local Wi-Fi/LAN by IP address or hostname.
- **16-word pairing phrase** (`environments.pairPhrase`): packs the host's Tailscale or private LAN IPv4 address, port,
  an ephemeral secret, and a SHA-256 checksum into 16 English words (zero central server). The joining computer sends a
  SHA-256 proof of the secret and decrypts the AES-256-GCM sealed pairing link.

`pairing` is kept as the client gives it, once it is an object with a 16-byte `pairingId`, which is the id, and an
`http` (Tailscale or RFC-1918 private LAN) or `https` `relay`, in at most 8 KiB. Adding the same id again replaces it.
A name is cut to 60 characters; with none, it is the relay's host. At most 16 are kept. A device never lists, changes or
hears of them, and they are not in a snapshot.
