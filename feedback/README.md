# Feedback box

What runs at `feedback.umbratic.ai`: a Cloudflare Worker and a D1 database that keep the reports Umbratic's **Send feedback** sends.

**Leave feedback**, at the right of the line above Umbratic's message box and at the bottom right of the **Board**, opens **Send feedback**: **Bug**, **Idea** or **Feedback**, a message, and **Include logs**. Nothing leaves the computer before **Send**. Then the engine (`crates/umbratic-engine/src/feedback.rs`) seals the report:

1. It makes an X25519 key for this report alone and agrees a secret with Umbratic's feedback key, whose public half is in the engine and whose private half only the maintainer holds.
2. HKDF-SHA256 over that secret, salted with both public keys, gives an AES-256-GCM key used once.
3. The message, and the end of the logs when **Include logs** is ticked, are encrypted with it. The kind and one line naming Umbratic's version and the system stay in the clear, bound to the ciphertext so they cannot be moved onto another report.

The box keeps:

| Kept | In the clear |
|---|---|
| The day it arrived | yes |
| Bug, Idea or Feedback | yes |
| Umbratic's version, the system and its architecture, as `Umbratic 0.3.1 · macOS 15.1 · arm64` | yes |
| The message, and the end of the logs if the box was ticked | no: sealed |

No address, account, exact time or header is kept. The sender's address is hashed with the day and given only to Cloudflare's rate limiter (3 reports a minute), and the box takes 500 reports a day in all.

## Logs

The engine writes warnings, errors and panics to `<data>/logs/engine.log`, rotated at 2 MiB into `engine.log.1`; Windows' desktop host writes `engine-start.log` there when the engine does not start. Logs hold no keys, codes, prompts or messages, and nothing sends them on its own. **Settings › About › Logs** copies their end, with the home folder written `~` and the account's name left out, or opens the folder; **Include logs** puts the same text, up to 160 KiB, in the sealed part of a report.

## Deploy

```bash
npx wrangler d1 execute umbratic-feedback --remote --file schema.sql
npx wrangler deploy
```

## Read

The private key is `UMBRATIC_FEEDBACK_KEY` (64 hex characters), the macOS Keychain item **Umbratic feedback**, or the file `feedback-key` in Umbratic's data folder (`~/.local/share/umbratic`, `~/Library/Application Support/Umbratic` or `%APPDATA%\Umbratic`). A key in `~/.umbratic-feedback-key`, its older place, is still read. Keep a copy of it in a password manager: without it, no report opens. Reports are fetched with Wrangler, so run `npx wrangler login` once.

```bash
npm run feedback
```

From the repository's root, this opens every report, newest first, on a page at `http://127.0.0.1:4180/`, with **Logs** and **Delete** on each. Reports are opened on this computer; the key goes nowhere.

`node read.mjs` prints them instead: `--since 2026-12-01` from that day on, `--logs` with their logs, and `--delete <id>…` removes reports once read.
