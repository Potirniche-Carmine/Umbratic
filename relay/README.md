# Umbratic relay

The relay of remote control, at `https://relay.umbratic.ai`: one Cloudflare Worker for accounts, the API and the two
pages, and one Durable Object room for each pairing of a computer and a phone. It forwards sealed frames and can read
none of them. What it does is [docs/remote.md](../docs/remote.md); change that page in the same commit as this code.

It is its own package, not a workspace of the repository: `npm ci` here, not at the root.

## Layout

| Path | What |
| --- | --- |
| `src/index.ts` | The Worker: routes, the way into a room, the hourly clean-up |
| `src/room.ts` | `Room`, the Durable Object of one pairing |
| `src/auth.ts` | Better Auth on D1: email code, bearer, device flow, Turnstile, the signup cap |
| `src/api.ts` | `/api/me`, `/api/desktop`, `/api/pairings` |
| `src/deletion.ts`, `src/cron.ts` | Deleting an account; the hourly clean-up |
| `src/env.ts` | Bindings, vars, and the free plan's limits, read in one place |
| `src/limits.ts`, `src/http.ts`, `src/log.ts`, `src/mail.ts` | Taken from Relua's API |
| `src/pages.ts`, `public/` | `/` (sign in, paired phones, sign out, delete the account) and `/device` (approve a computer) |
| `src/test-entry.ts`, `wrangler.test.jsonc` | The relay for local tests, with `/test/` routes; never deployed |
| `migrations/` | D1 |
| `scripts/dev-test.mjs`, `test/` | The local relay for tests, and the tests |

## Local development and tests

```sh
cd relay
npm ci
npm test            # type check, then the end-to-end tests against a local relay
```

`npm test` first builds what `wrangler deploy` would upload and fails if it holds any of the test routes, then starts the
local relay below on a free port with a new database and runs `test/e2e.mjs` against it.

Serving on a port needs local port binding: in a sandboxed shell, run it outside the sandbox or allow local binding.

### Local relay for tests

```sh
npm run dev:test -- --port 8799 [--state <folder>]
```

Serves `wrangler.test.jsonc` (`src/test-entry.ts`) at `http://127.0.0.1:8799` with a local D1, migrated first. The
database lives in a new folder each time unless `--state` names one to keep. It prints `ready http://127.0.0.1:8799`
once it answers, then `state <folder>`, and stops when it is stopped. The engine's end-to-end test and the iPhone
simulator use it with `UMBRATIC_RELAY=http://127.0.0.1:8799`.

Email is not sent: it is kept in the local database. On top of the relay it answers, on 127.0.0.1 only:

| Request | Answer |
| --- | --- |
| `GET /test/code?email=<address>` | `{code}`, the last sign-in code emailed to that address |
| `POST /test/sql {sql, params}` | `{results}` of one statement on the local database |
| `POST /test/rooms/:id/clock {advanceMs}` | Moves that room's clock forward, for pace, pause and the daily budget |
| `POST /test/cron` | Runs the hourly clean-up now |
| `GET /test/stats` | `{roomRequests}`, connections passed on to a room |

To sign a computer in by hand: start signing in from the engine, open the page it shows, enter any address, read the
code with `curl 'http://127.0.0.1:8799/test/code?email=you@example.test'`, and approve.

None of this can be switched on in production: `wrangler.jsonc` names `src/index.ts`, which never imports
`src/test-entry.ts`, and `npm test` checks the deployed bundle for it. The test config holds its own secret and
higher rate limits, and captures email.

### What the tests do not show

- Hibernation and eviction. The room keeps what must outlive hibernation on its sockets and writes live time to
  storage and D1 once a minute of it; the local runtime does not hibernate the way production does, so this is
  checked by reading the code, not by a test.
- A fifth waiting socket: locally the oldest is sent its close frame but the connection is left open, so the test
  checks that it is closing, not its close code.
- Turnstile and sending email: both are off locally. Turnstile is checked against Cloudflare's siteverify, and email
  goes through Cloudflare Email Sending, only in production.
- The rate limiters' production values, which the test config raises.

## Deploying

The relay runs at `relay.umbratic.ai`, on the Cloudflare account that holds the zone `umbratic.ai`. What was made
there, once:

- The D1 database `umbratic-relay`, whose id is in `wrangler.jsonc`.
- The Turnstile widget "Umbratic relay sign-in" for the hostname `relay.umbratic.ai`, whose site key is in
  `wrangler.jsonc` and whose secret is the Worker's `TURNSTILE_SECRET_KEY`.
- The Email Sending domain `mail.umbratic.ai`, with its DNS records (below).
- The two secrets (below).

To put a change out, with `npx wrangler login` done:

1. `npx wrangler d1 migrations apply umbratic-relay --remote`, if `migrations/` has a new file.
2. `npx wrangler deploy`. This uploads the Worker and the `Room` class, and keeps `relay.umbratic.ai` attached as a
   custom domain (Cloudflare made its DNS record and certificate). `workers_dev` and preview URLs are off, so that
   domain is the only way in.
3. `curl -i https://relay.umbratic.ai/api/me` answers 401 with `{"error":{"code":"unauthorized",…}}`.

The account needs the Workers Paid plan (spending limits and `limits.cpu_ms` need it). Only in the dashboard:

- *Billing > Spend Management*: a Workers spending limit. It covers Workers requests and CPU time after the
  included usage; past it Cloudflare refuses new invocations (visitors see error 1103). It is not an exact cap:
  reporting lags, so usage can run past it. It does **not** cover Durable Objects, D1 or other products, whose
  charges keep accruing; what bounds the rooms is the relay's own limits (docs/remote.md).
- *Manage Account > Billing > Billable Usage*: a budget alert on the account's usage-based spend, with an email
  to someone who reads it. It only emails, once per crossing per billing period; it stops nothing. It covers the
  whole account, rooms and D1 included, which is why it is the one to have.

### Secrets

Set with `npx wrangler secret put <NAME>`, never committed:

- `BETTER_AUTH_SECRET`: signs sessions and keys the rate limit counts; `openssl rand -base64 32`. Without one at
  least 32 characters long the relay answers 503 to everything. Changing it signs everyone out.
- `TURNSTILE_SECRET_KEY`: Turnstile's secret; with `TURNSTILE_SITE_KEY` set, sign-in on the pages asks for it.
  Without it the check is skipped.

### Email

Sign-in codes come from `EMAIL_FROM`, `login@mail.umbratic.ai`, through Cloudflare Email Sending (`EMAIL_PROVIDER` is
`cloudflare`), by the `EMAIL` binding, which may send from that address only. `mail.umbratic.ai` is a sending domain
of the zone, with Cloudflare's records under it: the bounce address's MX and SPF at `cf-bounce`, DKIM at
`cf-bounce._domainkey`, and DMARC. The account may send 1000 emails a day; `SIGNUP_CODES_PER_DAY` (500) is the day's
ceiling on codes to addresses with no account, kept well under that.

To send through Amazon SES instead, as Relua does: set `EMAIL_PROVIDER` to `ses` and `AWS_REGION`, verify the domain
in SES with DKIM, and set the secrets `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` of an IAM user that may only
`ses:SendEmail` from that address.

## Limits

The free plan's limits are vars in `wrangler.jsonc`, read only in `src/env.ts`: `DAILY_LIVE_SECONDS` 7200,
`SLOW_AFTER_SECONDS` 120, `SLOW_EVERY_MS` 5000, `PAUSE_AFTER_SECONDS` 600, `MAX_FRAME_BYTES` 65536, `MAX_PHONES` 3. If
any is missing or not a whole number above zero the relay answers 503 rather than run without it.

Besides those: rate limiters per connecting address for signing in (120 a minute), room connections (60 a minute) and
claims (20 a minute), and per account for the API (600 a minute); per account a day, 50 pairings and 20 new
computers, and at most 20 computers; sign-in codes counted as Relua counts them; in a room, at most four sockets
waiting to be proved, 2048 frames at once and 512 a second per socket.

## The log

One JSON line per API request and per event, through `src/log.ts` only, kept seven days by Workers Logs. Invocation
logs are off. No line holds an address (IP or email), an id, a key, a code, a token, a device's name or a body.
