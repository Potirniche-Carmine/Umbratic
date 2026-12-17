# Remote control

How a phone reaches the engine on a computer, through a relay that can read none of it. Three programs follow this
page: the relay (`relay/`), the engine (`crates/umbratic-engine/src/remote*`) and the phone's side of the interface
(`packages/app/src/remote/`). Change the page in the same commit as any of them.

## What holds

- Remote is off until the person turns it on. With it off the engine makes no connection, and Umbratic needs no account.
- The relay forwards sealed frames. It never holds a key that opens them, nor anything that lets it speak for a device.
- The account decides limits and which devices may meet. Taking over the account does not give access to the computer:
  a phone must also hold a key the computer took during pairing.
- A phone may call only what the engine lists for it. What can harm the computer is not on the list.
- The link between the interface and the engine on one computer (`link.rs`, `link.ts`) is not part of this and stays as it is.

## Keys

Every key is 32 bytes. In JSON and links bytes are base64url without padding.

| Key | Held by | For |
| --- | --- | --- |
| Device key, Ed25519 | each device | proving to the relay which device joins |
| Session key, X25519 | each device | the static key of the Noise handshake, end to end |
| Pairing secret | the computer and the QR | once: the `psk` of the first handshake |

The relay knows only the Ed25519 public keys. A computer keeps its private keys in `remote/identity.json` in the data
folder, readable by the user alone (0600); a phone keeps its in the Keychain, behind Face ID, on this device only.
Each end also keeps the other's X25519 public key from pairing on.

From the pairing secret both ends take the **claim**, the 32 bytes the relay may see:
`HKDF-SHA256(salt = empty, ikm = secret, info = "umbratic relay claim", 32)`.

## Accounts

Better Auth on D1: an email with a six-digit code, as Relua does it, and the device flow for the computer. The phone
has no account: it belongs to the pairing.

All paths are on the relay's origin, `https://relay.umbratic.ai`. Bodies are JSON. An error is
`{"error": {"code": "...", "message": "..."}}` with a fitting status; `message` can be shown to the person.

| Request | Who | Body | Answer |
| --- | --- | --- | --- |
| `POST /api/app/device/code` | engine | `{}` | `{deviceCode, userCode, verificationUrl, expiresIn, interval}`; the page is `/device?code=<userCode>` |
| `POST /api/app/device/token` | engine | `{deviceCode}` | `{token, email}`, or the error `authorization_pending` (400), `slow_down` (429), `access_denied` (403), `expired_token` (410) |
| `POST /api/app/sign-out` | engine, bearer | `{}` | `{}`; ends the session |
| `GET /api/me` | bearer or cookie | | `{email, plan: "free", limits: Limits}` |
| `PUT /api/desktop` | engine, bearer | `{publicKey, name}` | `{deviceId}`; the same key again gives the same device |
| `POST /api/pairings` | engine, bearer | `{deviceId, claimHash}` | `{pairingId, expiresAt}`; `claimHash` is SHA-256 of the claim; `expiresAt` is in ms, five minutes on |
| `GET /api/pairings` | engine (bearer) or cookie | | `{pairings: [{pairingId, deviceId, phoneName, pairedAt, deviceName}]}`, the claimed ones |
| `DELETE /api/pairings/:id` | engine (bearer) or cookie | | `{}`; both ends are cut off at once. `503` if the room could not be told yet: ask again |
| `POST /api/pairings/:id/claim` | phone, no account | `{claim, publicKey, name}` | `{}`; once, before it expires. The same key claiming again is answered `{}` |
| `DELETE /api/account` | cookie | | `{}`; every session, device and pairing goes with it |
| `GET /v1/rooms/:id?role=desktop` or `phone` | both | WebSocket | below |

`Limits` is `{dailyLiveSeconds, slowAfterSeconds, slowEveryMs, pauseAfterSeconds, maxFrameBytes, maxPhones}`.

A claim that does not match, or names no pairing, is the error `not_found` (404); the right claim past its time is
`expired` (410), one another phone took is `taken` (409), and one past `maxPhones` is `too_many_phones` (409), which
`POST /api/pairings` answers too.

A pairing id is 16 random bytes in base64url. Names are cut to 60 characters and shown as plain text.

## The room

One Durable Object for each pairing. It uses the hibernation API and sets no timer and no alarm: everything it decides,
it decides when a frame or a request arrives. Text frames are between a device and the room, in JSON; binary frames are
the devices' own, and the room passes each on as it came.

1. The room accepts the socket and sends `{"type":"challenge","nonce":"<32 bytes>"}`.
2. The device answers `{"type":"hello","signature":"<64 bytes>"}`, an Ed25519 signature with its device key over the
   UTF-8 text `umbratic-relay-v1\n<pairing id>\n<role>\n<nonce>`.
3. The room checks it against the key it has for that role and sends
   `{"type":"joined","peer":<whether the other end is here>,"limits":Limits,"liveLeft":<seconds left today>}`.

Until then nothing is passed on, the peer hears nothing, and any other frame closes the socket with 4401. At most four
sockets wait to be proved; a fifth closes the oldest with 4401. A device that joins again takes the place of its earlier
socket, which closes with 4409. After joining, text other than `ping` closes the socket with 1008.

Then the room says `{"type":"peer","here":true}` or `false` as the other end joins and leaves, and
`{"type":"pace","everyMs":<n>}` when the computer should send no more often than that (0: as it likes). Either end may send
the text `ping`, which is answered `pong` without waking the room.

A binary frame longer than `maxFrameBytes` closes its sender with 4413. A binary frame when the other end is not here is
dropped, and the sender told `{"type":"peer","here":false}`, at most once a second. A socket that sends more than 2048
frames at once, or more than 512 a second after that, is closed with 4429.

### Limits on the free plan

Time is **live** while both ends are joined, and counts between one binary frame and the next, at most 30 seconds for a gap.

- `dailyLiveSeconds`: past it in one UTC day, counted for the account with all its phones together, the phone's socket
  closes with 4429 and cannot join until the day ends.
- After `slowAfterSeconds` without a frame from the phone, the room tells the computer to slow to `slowEveryMs`. The
  phone's next frame, or a phone joining, ends that. A computer that sends far more often than it was told is closed
  with 4429: more than three sends in one interval, a send being frames less than 250 ms apart within one second.
- After `pauseAfterSeconds` without a frame from the phone, the next frame from the computer closes the phone's socket
  with 4408. The phone shows that it is paused and joins again when touched.

| Close code | Meaning | What the device does |
| --- | --- | --- |
| 4401 | not proved | stops; a phone says it is no longer paired |
| 4403 | the pairing was revoked | forgets the pairing |
| 4408 | idle pause | the phone waits for a touch |
| 4409 | joined from elsewhere | stops; does not join again by itself |
| 4413 | frame too long | a fault: reconnects |
| 4429 | over a limit | waits; the reason is JSON `{"until": <ms>}` where there is a time |
| others | network | reconnects, 1 s doubling to 60 s with jitter, at once when the app opens or the computer wakes |

## Pairing

1. The computer makes a secret, posts the claim's hash, and joins the new room as its desktop.
2. It shows a QR of `umbratic://pair?v=1&r=<relay origin, percent-encoded>&p=<pairing id>&k=<computer's X25519 public key>&s=<secret>`,
   for at most five minutes, with the same text to copy.
3. The phone makes its two keys, claims the pairing with its Ed25519 public key, and joins.
4. They do the pairing handshake. The computer takes the phone's X25519 key only if that handshake succeeds, then
   forgets the secret. A secret works for one phone. Three failed handshakes end the pairing.

The phone accepts `r` only as an `https` origin, except `http://127.0.0.1` and `http://localhost` in a debug build.

## Session

Every time both ends are in the room, the phone begins a new session, and all earlier keys are dropped.

- First time: `Noise_IKpsk2_25519_ChaChaPoly_SHA256`, with the pairing secret as `psk`.
- After that: `Noise_IK_25519_ChaChaPoly_SHA256`.

The phone is the initiator. The prologue is `umbratic-remote-v1\n<pairing id>`. The payload of message 1 is
`{"v":1,"name":"<phone's name>"}`, that of message 2 is `{"v":1,"name":"<computer's name>","version":"<engine's version>"}`.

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

When told to slow down the computer holds events back, keeps of `stream`, `activity`, `snapshot`, `channel` and
`context` only the newest of each subject, and sends what it holds together at the interval. Answers are never held.
A session always begins with no events; they start with its first request, and the phone asks for all it shows again, as
the interface does after any reconnect. The engine sends `behind` when it dropped events.

## What a phone may do

The engine has a list for the phone role; a method that is not on it is answered with the error "Not available from a phone."
and has no effect.

Allowed: `snapshot`, `board`, `automations.list`, `channels.open`, `channels.earlier`, `channels.read`, `steps`,
`steps.watch`, `dms.open`, `dms.newSession`, `dms.past`, `send`, `send.now`, `send.cancel`, `stop`, `channels.allow`,
`images.read`, `tasks.diff`.

Narrowed: `channels.open` never makes the chat `current` on the computer. `dms.open` takes only a folder that a channel or
chat already has. `send` takes images only as `data:` URLs, never paths.

Held back: everything else, among it settings, access, teams, sign-in, installs, browsing and reading files, applying or
pushing changes, removing and clearing, local models, dictation, and `remote.*`. They are held back by not being listed.

What the phone hears is narrowed too: only the events `snapshot`, `channel`, `message`, `messageremoved`, `cleared`, `activity`,
`context`, `step`, `task`, `automations` and `stream`. In a snapshot, a sign-in link or code of a CLI, its account, and
unsent drafts are left out.

## On the computer

Methods for the interface on the computer alone. Each answers with, and every change sends as the event `remote`, the whole state:

```ts
type Remote = {
  on: boolean;
  /** The account it is signed in to. */
  email: string | null;
  /** A sign-in under way: the code to compare and the page it opens. */
  signIn: {code: string; url: string} | null;
  /** A pairing under way: the QR's modules by row, "1" dark, and the link it holds. */
  pairing: {rows: string[]; link: string; expiresAt: number} | null;
  phones: {id: string; name: string; pairedAt: number; here: boolean; seenAt: number | null}[];
  status: 'off' | 'connecting' | 'ready' | 'offline';
  /** Seconds of today's live time left on the free plan, once the relay said. */
  liveLeft: number | null;
  error: string | null;
};
```

`remote.get`, `remote.set {on}`, `remote.signIn`, `remote.cancelSignIn`, `remote.signOut`, `remote.pair`,
`remote.cancelPair`, `remote.revoke {id}`.

Turning remote off closes every connection at once, whatever the network does; phones stay paired and can return when
it is on again. Revoking forgets the phone's key on the computer first and tells the relay after, so a phone is out even
when the relay cannot be reached; the relay is told again later. Signing out revokes every phone.

`UMBRATIC_RELAY` names another relay, for development and tests. Only a debug build reads it.
