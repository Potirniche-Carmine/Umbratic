# Umbratic

A team of coding agents in one chat.

You write to a lead. It splits the work between workers, a reviewer verifies what each worker did, and the lead comes back to you with the result. Every agent is a coding CLI you already use — Claude Code, Codex, Antigravity or Grok Build — running in its own headless mode with its own tools. Umbratic is the room they work in.

## How it works

- **Folders and workstreams.** Add a folder on your computer and open workstreams in it. A workstream is a channel: one chat with one team, working in that folder.
- **What needs you.** A workstream turns yellow when the lead asks you something or its run stopped, and blue when it has an answer you have not read. **Home** lists every one of them, across all your folders.
- **A team.** Each workstream has a lead, workers and a reviewer. On **Auto** you choose only which of the CLIs you are signed in to leads, works and reviews, and how fast the team works: Umbratic puts the lead and the reviewer on that CLI's strongest model and the workers on its everyday one. On **Custom** you choose the CLI, the model and the reasoning effort for every seat, so Claude can lead while Codex and Antigravity do the work, or any other mix. A team on Auto has up to three workers, or the number in Settings, and one on Custom the workers you add; the lead decides how many of them a request needs.
- **By role, not by name.** The agents know each other only as `@lead`, `@worker-1`, `@reviewer`. Which CLI and model sits in a seat is yours to see and is never told to the team, so nobody can write for the reviewer they expect.
- **One request, start to finish.** The lead answers a small request itself. A larger one it hands out by starting a line with a teammate's handle, such as `@worker-1`, after telling you what it is starting. Workers run at the same time. Each worker's report goes to `@reviewer`, who checks the work and sends it back until it passes. Then everything returns to the lead, which answers you.
- **Read along.** The chat adds a line for each step the team takes: who started, whose work went to the reviewer, what the reviewer said. A line opens what it is about: the tasks, the reports and the reviews, and for one agent everything it did, with its tools, its commands and what they printed.
- **One voice.** You talk to the lead and only it talks to you, the way you would with a senior colleague: it says what it is starting, asks when only you can decide, with choices to click, and answers when the work is in. Whoever you name in a message, it decides who does what.
- **Access.** Per team: **Read only**, **Auto** (each CLI's own safe mode for unattended work) or **Full access**.
- **Usage limits.** A ring for each CLI on the team shows how much of its five-hour or weekly limit is used, as the CLI itself reports it.
- **Accounts.** A CLI's page in Settings says who is signed in and on which plan, as the CLI says, and signs it out with the CLI's own command.
- **Plugins, connectors and skills.** Each CLI has a page in Settings with its plugins, its connectors (MCP servers) and its skills. The plugins to pick from are whatever the CLI's marketplaces offer, asked for as Umbratic starts and again when the page opens, and searched there; installing, switching and removing run the CLI's own commands, so Umbratic keeps none of it.
- **Yours and local.** Umbratic signs in nowhere and has no account. Each CLI keeps its own sign-in and its own conversation, which Umbratic continues turn after turn. Everything Umbratic stores is in one folder on your computer (`~/Library/Application Support/Umbratic` on macOS, `%APPDATA%\Umbratic` on Windows), and what its two halves say to each other is encrypted with AES-256.

## Install

Download the latest release for macOS or Windows from [Releases](https://github.com/Potirniche-Carmine/umbratic-releases/releases). Umbratic updates itself from there.

You need at least one of the four CLIs, installed and signed in. Umbratic shows which it found, installs one with its maker's own installer, starts the sign-in, and offers an update when the maker has a newer version. In a terminal they are:

| CLI | Install | Sign in |
|---|---|---|
| Claude Code | `curl -fsSL https://claude.ai/install.sh \| bash` | `claude auth login` |
| Codex | `curl -fsSL https://chatgpt.com/codex/install.sh \| sh` | `codex login` |
| Antigravity | `curl -fsSL https://antigravity.google/cli/install.sh \| bash` | run `agy` once |
| Grok Build | `curl -fsSL https://x.ai/cli/install.sh \| bash` | `grok login` |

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

On Windows:

```powershell
powershell -ExecutionPolicy Bypass -File scripts/windows/bootstrap.ps1   # once (elevated)
npm run build:windows                                                    # build the app
npm run install:windows                                                  # build, install and launch
```

`crates/umbratic-engine` is the engine (Rust), `packages/app` the interface (React Native), `macos` and `native` the Mac app, `apps/windows` the Windows app, `apps/web` the browser preview. `AGENTS.md` says how they fit together.

## Later

Local models through llama.cpp, and syncing your chats between your devices with remote control of a team from another one.

## License

[Proprietary software license](LICENSE). Official Umbratic application binaries are free for personal and commercial use. Third-party components keep their own licenses.
