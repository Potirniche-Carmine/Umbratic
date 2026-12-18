# Umbratic relay

The relay of remote control: how a phone reaches Umbratic on a computer without Tailscale. Each person who wants one
runs their own, on Cloudflare or on a server of theirs, and it answers only to the computers whose keys it was set up
with. There is no relay of Umbratic's, and no account. What it does is [docs/remote.md](../docs/remote.md); change that
page in the same commit as this code.

It is one Cloudflare Worker and one Durable Object, and the whole of it is one file, `src/relay.js`, run as it is
written, with no build: by Cloudflare, or by Cloudflare's open-source runtime on a computer of yours.

## What it sees

It passes sealed frames between a computer and its phones. It never holds a key that opens them, nor anything that lets
it speak for a device: it is set up with public keys only.

It can see:

- the public keys of your computers (`OWNER`) and of the phones paired with them, and each phone's name;
- when a device is connected, and how many frames it sends and how long they are;
- the addresses devices connect from, as any web server does. It keeps none of them, and logs nothing.

It cannot see what you ask, what the agents answer, your files, or anything else inside a frame. Reaching the relay does
not give access to a computer: a phone must also hold a key the computer took when it was paired, and even a paired
phone may call only what Umbratic lists for phones.

To someone who only found its address it shows nothing: every request is answered 404 unless it is signed by one of
your computers, names a pairing the relay itself made, or asks for a computer's code. A made-up pairing never reaches
the Durable Object, so a stranger cannot use up your day's frames.

The address by itself, `/`, is 404. When you give Umbratic the address, it asks the relay whether it answers to this
computer, and keeps the address only if it does.

## Setting it up

You only need this if you are not using Tailscale: with Tailscale, Umbratic is its own relay and there is nothing to
run. Here are three places a relay can live, easiest first. Each ends with an `https://` address, which you give
Umbratic in **Settings › Remote**: click **Add** beside **Cloudflare** for the first, and beside **Your own server** for
the other two. The **Relay address** dialog that opens shows **This computer's key** with **Copy**: that is the
`OWNER` every way below asks for. Paste the address under **Address** and click **Use**.

### 1. Cloudflare

The free plan is enough, and the relay's limits keep you inside it.

1. Make a Cloudflare account, and install [Node](https://nodejs.org).
2. Download this repository and open a terminal in its `relay` folder.
3. `npm ci`
4. `npx wrangler login`
5. `npx wrangler deploy --var OWNER:<this computer's key>`
6. It prints an address ending in `workers.dev`. Give that to Umbratic.

There is also a button, [Deploy to Cloudflare](https://deploy.workers.cloudflare.com/?url=https://github.com/Potirniche-Carmine/Umbratic/tree/main/relay),
which copies the relay to your account from the browser. Set `OWNER` where it asks, or afterwards in Cloudflare
(Workers › the relay › Settings › Variables).

### 2. A server of your own

Any small Linux server with a domain name pointed at it. The relay runs on Cloudflare's open-source runtime, and
[Caddy](https://caddyserver.com) gives it HTTPS.

1. On the server, install [Node](https://nodejs.org) and Caddy.
2. Download this repository and open a terminal in its `relay` folder.
3. `npm ci`
4. `npm start -- --owner <this computer's key>` and leave it running. It listens on `127.0.0.1:8787` only, and keeps
   its pairings in `relay/state`.
5. In another terminal: `caddy reverse-proxy --from relay.example.com --to 127.0.0.1:8787`, with your own domain.
6. Give `https://relay.example.com` to Umbratic.

To keep both running after you log out and across restarts, use the two files in [`deploy/`](deploy/):
`umbratic-relay.service` runs the relay under systemd (put your key in it, and the folder you downloaded to), and
`Caddyfile` is the same Caddy setup as step 5, for Caddy's own service (`/etc/caddy/Caddyfile`). The relay keeps its
pairings in `/var/lib/umbratic-relay` there; back that folder up, or pair your phones again if it is lost.

### 3. A computer at home, through a tunnel

No server to rent: the relay runs on a computer that stays on, and a tunnel gives it a public HTTPS address.

1. Do steps 1 to 4 of "A server of your own" on that computer, without Caddy.
2. Open a tunnel to port 8787. With Tailscale installed, `tailscale funnel 8787` prints an `https://` address ending in
   `ts.net`. Cloudflare Tunnel and ngrok do the same with a domain or an account of theirs.
3. Give that address to Umbratic.

Whichever you choose, a relay with no key in `OWNER` answers 503 to everything.

## A second computer

`OWNER` takes several keys, separated by spaces or commas: the key of each computer, from Settings › Remote on that
computer. On Cloudflare, change it under Workers › the relay › Settings › Variables, or deploy again with all of them:
a `wrangler deploy` sets `OWNER` to what it is given, and to nothing without `--var`. On your own server, give
`npm start` all of them, separated by commas. Each
computer sees and removes only its own phones.

Taking a key out of `OWNER` cuts that computer off, and its phones with it, until it is put back.

## Removing it

On Cloudflare, delete the Worker (Workers › the relay › Settings › Delete). On your own server, stop it and delete
`relay/state`. Either removes its storage and every pairing with it. Removing the relay in Settings › Remote does not
delete it.

## Limits

The relay keeps one person's use inside Cloudflare's free plan, whose limits are for one UTC day and are refused past,
never billed. It counts the **frames** devices send it, from every device together, for the UTC day; a request that
reaches the Durable Object counts as twenty. As the count rises the computer is told to send less often, and at the day's
limit phones are turned away until the next UTC day.

| Limit | Value | |
| --- | --- | --- |
| `maxFrameBytes` | 65536 | |
| `maxPhones` | 3 | paired with one computer |
| `dailyFrames` | 1 600 000 | frames a day, from every device together |
| `fastFrames`, `fastEveryMs` | 800 000, 250 | below `fastFrames`, the computer sends at most every 250 ms |
| `slowFrames`, `slowEveryMs` | 1 400 000, 1000 | from `fastFrames` to `slowFrames` |
| `lastEveryMs` | 5000 | from `slowFrames` to `dailyFrames` |
| `idleAfterSeconds`, `idleEveryMs` | 120, 5000 | the phone sent nothing for that long |
| `pauseAfterSeconds` | 600 | the phone sent nothing for that long: it is paused until touched |

Why these fit:

| Cloudflare's limit a day | What uses it | The most a relay uses |
| --- | --- | --- |
| 100 000 Durable Object requests | frames, 20 to a request, and requests | 80 000, at `dailyFrames` |
| 13 000 GB-s of Durable Object duration | the one object while it runs, at 128 MB | 11 060 were it awake every second of the day; it sleeps between frames |
| 100 000 Worker requests | sockets opening and the requests above | a few hundred |
| 100 000 rows written | the day's count, kept once every 2000 frames and when a socket closes | under 2000 |

A phone joined all day beside a computer that sends every 250 ms without a break makes 345 600 frames, a fifth of
`dailyFrames`: the slower paces are for a day of long answers and pictures on top of that. Two relays on one Cloudflare
account share its free plan.

Besides those: at most eight pairings wait to be claimed at once, at most four sockets of a pairing wait to prove their
key, and a socket that sends more than 2048 frames at once, or more than 512 a second after that, is closed.

## Layout

| Path | What |
| --- | --- |
| `src/relay.js` | The relay: the Worker and the Durable Object `Relay`. What is deployed, and what Umbratic uploads |
| `wrangler.jsonc` | For deploying it to Cloudflare, on the free plan |
| `scripts/serve.mjs` | `npm start`: the relay on a server of your own |
| `src/test-entry.js`, `wrangler.test.jsonc` | The relay for local tests, with `/test/` routes; never deployed |
| `scripts/dev-test.mjs`, `test/` | The local relay for tests, and the tests |

## Local tests

It is its own package, not a workspace of the repository: `npm ci` here, not at the root.

```sh
cd relay
npm ci
npm test            # type check, then the end-to-end tests against a local relay
```

`npm test` first checks that `src/relay.js` imports nothing but `cloudflare:workers`, holds none of the test routes and
builds with `wrangler.jsonc`, then starts the local relay below on a free port with new storage and runs `test/e2e.mjs`
against it. The tests sign as computers with Node's Ed25519 and compute each code on their own.

Serving on a port needs local port binding: in a sandboxed shell, run it outside the sandbox or allow local binding.

### Local relay for tests

```sh
npm run dev:test -- --port 8799 [--owner <key>,<key>] [--state <folder>]
```

Serves `wrangler.test.jsonc` (`src/test-entry.js`) at `http://127.0.0.1:8799`, with `OWNER` set to `--owner`. Its
storage lives in a new folder each time unless `--state` names one to keep. It prints `ready http://127.0.0.1:8799`
once it answers, then `state <folder>`, and stops when it is stopped. A debug build of Umbratic takes
`http://127.0.0.1:8799` as a relay's address (docs/remote.md "Setting a relay up").

On top of the relay it answers, on 127.0.0.1 only:

| Request | Answer |
| --- | --- |
| `POST /test/owner {owner}` | Sets `OWNER` until the relay stops |
| `POST /test/clock {advanceMs}` | Moves the relay's clock forward: `{now}` |
| `POST /test/frames {frames}` | Sets the day's frame count, for the paces and the daily limit |
| `GET /test/count` | `{day, frames, stored}`: the day's count, and what storage keeps of it |
| `GET /test/stats` | `{objectRequests}`, requests passed on to the Durable Object |

None of this exists in production: `wrangler.jsonc` names `src/relay.js`, which never imports `src/test-entry.js`, and
`npm test` checks it.

### What the tests do not show

- Hibernation and eviction. The relay keeps on each socket what must outlive hibernation, its own part of the day's
  count among it, and builds the count again from storage and the sockets when it wakes; the local runtime does not
  hibernate the way production does, so this is checked by reading the code, not by a test. An eviction drops the
  sockets too, and with them at most 2000 frames of the count.
- Cloudflare's own limits and its CPU time for each event: the local runtime enforces neither.
- A fifth waiting socket: locally the oldest may be sent its close frame while its connection is left open, so the test
  accepts a socket that is closing as well as one closed with 4401.
