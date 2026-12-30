# Umbratic

A workspace like Discord for your coding agents — Claude Code, Codex, Antigravity, Grok Build, and OpenCode — in one native desktop app.

Talk in a project's chat: the lead answers, hands the work to workers, a reviewer checks it, and the changes land in your folder. Or open a direct chat with one model, as in its own app. Every agent is a coding CLI you already have signed in on your machine, running headlessly with its own tools on the subscriptions you already pay for.

## What Umbratic does

- **Projects and Chats.** A rail on the left holds your projects, each with a picture (generated abstract art or one you set) and a folder. Inside a project, start a chat with **+**; it takes the team of the last one, and you can add extra folders to it. Everything you write goes to the lead, who answers, asks with clickable choices, or starts tasks: each task is a thread under its message, with the worker, its model and where it stands. Open a thread to follow it or reply; you never have to. A yellow dot marks what waits on you.
- **Direct chats.** A plain chat with one model inside a project, as in its own app: each new one takes the model of the last one, and you can change the model before the first message, pick **Local** or **Worktree**, add extra folders, set the effort and **Fast** where the CLI has a fast mode, or **Compact** the session.
- **Members.** The panel on the right lists you, the lead, up to eight workers and the reviewer. Click the ⇄ on a picture to pick that member's model. Each chat keeps its own team, and a new chat starts with the team of the last one.
- **Usage limits.** When a CLI reaches its usage limit partway through a turn or task, the chat waits and goes on by itself when the limit resets.
- **Changes land by themselves.** Workers that write work in their own git worktrees. Once the reviewer passes, a task's changes are applied to your folder's branch as one commit, with **View**, **Undo**, **Push**, and **Open PR**.
- **Skills.** Instructions any CLI can read, saved by the lead.
- **Board and automations.** The **Board** (`⌘⇧H`) shows every task across projects under **Needs you**, **Working**, **Scheduled**, and **Done**. Ask a lead something like "every Friday at 9, write the weekly update", and it runs on schedule.
- **Always on.** Closing the window keeps Umbratic running in the menu bar on macOS or the notification area on Windows, with system notifications when something needs you and **Launch at login** in **Settings › General**: made for a Mac or a mini PC that runs all day.
- **Your CLIs, managed.** Each CLI's page in **Settings › Coding agents** handles install, sign-in, updates, **Plugins**, **Connectors** (MCP servers), **Skills**, and **Browser access** (Playwright MCP) with the CLI's own commands. Footer rings show each CLI's usage limits.
- **Local-first, private, no telemetry.** Umbratic has no account and collects no telemetry. **Send feedback** sends only what you write, when you click **Send**, encrypted on your computer so only Umbratic's maintainer can read it ([`feedback/`](feedback/README.md)). Remote control from an iPhone, off until you turn it on, goes over your own Tailscale network, or through a relay of your own on Cloudflare or a server of yours ([`relay/`](relay/README.md)), and what it sends is encrypted end to end with AES-256-GCM, so nothing in between can read it. Everything is stored locally in one folder (`~/Library/Application Support/Umbratic` on macOS, `%APPDATA%\Umbratic` on Windows, `~/.local/share/umbratic` on Linux) in a WAL-mode SQLite database that is copied to `backups/` before every schema upgrade (a file that cannot be read is moved there too, and Umbratic starts afresh), with automatic disk-space reclamation. The app and its engine talk on your computer only, over a socket that opens to nobody without the secret key of that launch.

The Docs, at [umbratic.ai/docs](https://umbratic.ai/docs/), cover every part of it, page by page.

## Install

Download the latest release for macOS (Apple Silicon / Intel) or Windows (x64 / ARM64) from [Releases](https://github.com/Potirniche-Carmine/Umbratic/releases). Umbratic checks for updates automatically (when opened and every ten hours) and updates itself in-app.

On Linux (x86_64 / aarch64), made for Omarchy and Arch, install it with:

```sh
curl -fsSL https://umbratic.ai/install.sh | bash
```

**Settings › Updates & about** updates it, as does the same command again; `… | bash -s -- --uninstall` removes it. It needs WebKitGTK 4.1.

You need at least one of the five CLIs installed and signed in. Umbratic detects what is installed, installs missing CLIs using their official installers, handles sign-in, and notifies you of CLI updates:

| CLI | Install | Sign in |
|---|---|---|
| Claude Code | `curl -fsSL https://claude.ai/install.sh \| bash` | `claude auth login` |
| Codex | `curl -fsSL https://chatgpt.com/codex/install.sh \| sh` | `codex login` |
| Antigravity | `curl -fsSL https://antigravity.google/cli/install.sh \| bash` | run `agy` once |
| Grok Build | `curl -fsSL https://x.ai/cli/install.sh \| bash` | `grok login` |
| OpenCode | `curl -fsSL https://opencode.ai/v2/install \| bash` | `opencode auth login` |

## Build and test

Requires Rust (version in `rust-toolchain.toml`) and Node 20 or later; Xcode for macOS, Visual Studio for Windows, WebKitGTK 4.1 and GTK 3 development files for Linux.

```sh
npm install
npm run preview          # browser preview against the real Rust engine
npm test                 # typecheck, architecture checks, Rust, UI, native, and release tests
cargo bench -p umbratic-engine --bench user_experience   # database & engine communication benchmarks
```

On macOS:

```sh
bash scripts/bootstrap-macos.sh   # once
npm run macos                     # build and run
npm run install:macos             # build and install to /Applications
```

On Windows:

```powershell
powershell -ExecutionPolicy Bypass -File scripts/windows/bootstrap.ps1   # once (elevated)
npm run build:windows                                                    # build the app
npm run install:windows                                                  # build, install and launch
```

On Linux:

```sh
bash scripts/build-linux.sh   # dist/packages/Umbratic-linux-<arch>.tar.gz for this computer's CPU
```

### Releasing

Pushing a version tag on `main` builds, signs and notarizes Umbratic for macOS and Windows and builds it for Linux on GitHub, puts all ten files on the release and publishes it (one-time setup: the top of [`.github/workflows/release.yml`](.github/workflows/release.yml)).

```sh
npm run version:prepare -- 0.2.1   # then write docs/releases/0.2.1.md and CHANGELOG.md, commit, and push main
git tag v0.2.1
git push origin v0.2.1
```

The [Release run](https://github.com/Potirniche-Carmine/Umbratic/actions/workflows/release.yml) publishes the release on [Releases](https://github.com/Potirniche-Carmine/Umbratic/releases) when it finishes; a run that fails leaves a draft or nothing, never a release missing files. **Run workflow** on that page makes an unsigned trial build instead. `npm run release -- VERSION` on the Mac, the Windows PC and a Linux PC of each CPU type still releases without GitHub's runners.

### Logs

The engine writes warnings, errors and panics to `<data>/logs/engine.log` (two files of at most 2 MiB each) and sends nothing anywhere on its own. **Logs** in **Settings › Updates & about** copies them or opens the folder. For more detail when troubleshooting:

- CLI flags: `--verbose` (`-v`), `--log-level <off|error|warn|info|debug|trace>`, `--log-file <path>`
- Environment variables: `UMBRATIC_LOG=debug`, `UMBRATIC_LOG_FILE=<path>`, or `UMBRATIC_LOG_FILE=off` for no file

### Repository layout

- `crates/umbratic-engine` — Rust engine, SQLite storage, CLI orchestration, worktrees, and local MCP bridge
- `packages/app` — React Native interface shared across desktop hosts and browser preview
- `macos` and `native` — macOS desktop host and in-app updater
- `apps/windows` — Windows desktop host and in-app updater
- `apps/linux` — Linux desktop host; `scripts/install-linux.sh` installs it
- `apps/web` — dev-only browser preview

## Later

Syncing projects and chats between devices.

## License

[MIT](LICENSE)
