# Umbratic

Run a team of coding agents — Claude Code, Codex, Antigravity, and Grok Build — in one native desktop chat.

Write to a lead agent, or work directly with any model. In team mode, the lead splits larger work across parallel workers in isolated git worktrees, a reviewer verifies the combined changes, and the lead reports back with one-click landing back to your folder. Every agent is a coding CLI you already have signed in on your machine, running headlessly with its own tools.

## What Umbratic does

- **Folders, workstreams, and split view.** Add any project folder (`⌘O`) and open multiple workstreams (`⌘N`) inside it. Drag a workstream to the side or press `⌘\` for **Split view**. **Home** (`⌘⇧H`) collects every workstream waiting on your answer (yellow) or with an unread reply (blue), and **Search** (`⌘K`) jumps anywhere immediately.
- **Auto, Custom, and Direct modes.**
  - **Auto** sets up the team for you: pick which connected CLI leads, works, and reviews, plus **Speed** (**Fast**, **Balanced**, or **Thorough**).
  - **Custom** (via **Expert mode** in **Settings › General**) lets you pick the CLI, model, and reasoning effort for the lead, up to 8 workers, and an optional reviewer.
  - **Direct** puts a single agent straight into your project folder. Switch models mid-chat with `@`, pass `/context` when you want a summary carried into the new session, and let the active CLI spawn parallel cross-CLI subagents via Umbratic's built-in local MCP bridge (with `@subagent-1` steering while they run).
- **By role, not by name.** Team agents know each other only as `@lead`, `@worker-1`, and `@reviewer`. Which CLI and model sits in each seat stays private to you.
- **Isolated worktrees and safe landing.** Team and parallel worker runs execute in isolated copies of your repository so your working folder stays untouched. When a run finishes with changes, choose **Apply to your folder** (it updates the branch your folder is on), **Apply and upload**, or **Keep separate**, or tell the lead what to do in your own words under **Other**, without overwriting ignored local files like `.env` or `node_modules`.
- **Follow the work.** Every request forms a clean thread showing what the team started, review verdicts, and the final answer. Click any step or teammate in the **Team** panel to inspect tool calls, command output, and reviews. Clickable file links open in a built-in syntax-highlighted viewer; paste screenshots or images directly into the composer, steer mid-run, or press `⌘.` to stop.
- **Usage limits, context ring, and extensions.** Footer rings track each CLI's usage limits; the composer's context ring shows live token usage with **Compact** and **New session**. Each CLI's page in **Settings › Connections** manages its account, **Plugins**, **Connectors** (MCP servers), **Skills**, and **Browser access** (Playwright MCP) using the CLI's own commands.
- **Local-first, private, no telemetry.** Umbratic has no account and collects no telemetry. Everything is stored locally in one folder (`~/Library/Application Support/Umbratic` on macOS, `%APPDATA%\Umbratic` on Windows) in a WAL-mode SQLite database with automatic pre-migration backups (`backups/`) and automatic disk-space reclamation. Local app-to-engine WebSocket traffic is encrypted with AES-256-GCM.

## Install

Download the latest release for macOS (Apple Silicon / Intel) or Windows (x64 / ARM64) from [Releases](https://github.com/Potirniche-Carmine/umbratic-releases/releases). Umbratic checks for updates automatically (when opened and every ten hours) and updates itself in-app.

You need at least one of the four CLIs installed and signed in. Umbratic detects what is installed, installs missing CLIs using their official installers, handles sign-in, and notifies you of CLI updates:

| CLI | Install | Sign in |
|---|---|---|
| Claude Code | `curl -fsSL https://claude.ai/install.sh \| bash` | `claude auth login` |
| Codex | `curl -fsSL https://chatgpt.com/codex/install.sh \| sh` | `codex login` |
| Antigravity | `curl -fsSL https://antigravity.google/cli/install.sh \| bash` | run `agy` once |
| Grok Build | `curl -fsSL https://x.ai/cli/install.sh \| bash` | `grok login` |

## Build and test

Requires Rust (version in `rust-toolchain.toml`) and Node 20 or later; Xcode for macOS, Visual Studio for Windows.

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

### Diagnostic logging (opt-in)

The engine runs quietly by default (`error` level only, no log files written, no telemetry). To enable verbose diagnostics when troubleshooting:

- CLI flags: `--verbose` (`-v`), `--log-level <off|error|warn|info|debug|trace>`, `--log-file <path>`
- Environment variables: `UMBRATIC_LOG=debug`, `UMBRATIC_LOG_FILE=1` (writes size-capped rotating logs to `<data>/logs/engine.log`) or a custom path

### Repository layout

- `crates/umbratic-engine` — Rust engine, SQLite storage, CLI orchestration, worktrees, and local MCP bridge
- `packages/app` — React Native interface shared across desktop hosts and browser preview
- `macos` and `native` — macOS desktop host and in-app updater
- `apps/windows` — Windows desktop host and in-app updater
- `apps/web` — dev-only browser preview

## Later

Local models through llama.cpp, and syncing chats between devices with remote control of a team.

## License

[Proprietary software license](LICENSE). Official Umbratic application binaries are free for personal and commercial use. Third-party components keep their own licenses.
