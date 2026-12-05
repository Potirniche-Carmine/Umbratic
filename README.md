# Umbratic

A team of coding agents in one chat.

You write to an orchestrator. It splits the work between workers, a QA agent verifies what each worker did, and the orchestrator comes back to you with the result. Every agent is a coding CLI you already use — Claude Code, Codex or Antigravity — running in its own headless mode with its own tools. Umbratic is the room they work in.

## How it works

- **Folders and workstreams.** Add a folder on your computer and open workstreams in it. A workstream is a channel: one chat with one team, working in that folder.
- **A team.** Each workstream has an orchestrator, one to six workers, and QA if you want it. Choose the CLI and the model for every seat from the ones you are signed in to, so Claude can lead while Codex and Antigravity do the work, or any other mix.
- **One request, start to finish.** The orchestrator answers a small request itself. A larger one it hands out by starting a line with a teammate's handle, such as `@worker-1`. Workers run at the same time. Each worker's report goes to `@qa`, who checks the work and sends it back until it passes. Then everything returns to the orchestrator, which answers you.
- **Read along.** Under an answer, **sub-agent threads** opens what the team said to each other: the tasks, the reports and QA's reviews.
- **Talk to anyone.** Start a line with `@worker-2` or `@qa` to address a teammate directly.
- **Access.** Per team: **Read only**, **Auto** (each CLI's own safe mode for unattended work) or **Full access**.
- **Yours and local.** Umbratic signs in nowhere and has no account. Each CLI keeps its own sign-in and its own conversation, which Umbratic continues turn after turn. Everything Umbratic stores is in one folder on your computer (`~/Library/Application Support/Umbratic` on a Mac), and what its two halves say to each other is encrypted with AES-256.

## Install

Download the latest release for your Mac from [Releases](https://github.com/Potirniche-Carmine/Umbratic/releases). Umbratic updates itself from there.

You need at least one of the three CLIs, installed and signed in. Umbratic shows which it found and can start the sign-in for you.

| CLI | Install | Sign in |
|---|---|---|
| Claude Code | `curl -fsSL https://claude.ai/install.sh \| bash` | `claude auth login` |
| Codex | `npm install -g @openai/codex` | `codex login` |
| Antigravity | `curl -fsSL https://antigravity.google/cli/install.sh \| bash` | run `agy` once |

## Build it

Rust (the version in `rust-toolchain.toml`) and Node 20 or later; for the Mac app also Xcode.

```sh
npm install
npm run preview          # the interface in a browser, against the real engine
npm test                 # every check that runs without a Mac
```

On a Mac:

```sh
bash scripts/bootstrap-macos.sh   # once
npm run macos                     # build and run
npm run install:macos             # build and put Umbratic in /Applications
```

`crates/umbratic-engine` is the engine (Rust), `packages/app` the interface (React Native), `macos` and `native` the Mac app, `apps/web` the browser preview. `AGENTS.md` says how they fit together.

## Later

Local models through llama.cpp, Windows, and syncing your chats between your devices with remote control of a team from another one.

## License

MIT
