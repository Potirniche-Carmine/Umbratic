# Changelog

## [0.1.0](docs/releases/0.1.0.md)

Umbratic is a new app from this version on: a team of coding agents in one chat. The earlier Umbratic does not update to it.

- Write to the team's orchestrator. It answers a small request itself and hands a larger one to its workers, who work at the same time. QA verifies each worker's result and sends it back until it passes, and the orchestrator answers you once everything is in.
- Every agent is Claude Code, Codex or Antigravity, running by itself with its own tools. Umbratic shows which of the three are installed and signed in, and **Sign in** starts the sign-in of Claude Code or Codex for you. You need at least one.
- Add a folder from the folder's name in the title bar. Each folder has workstreams, listed under the workstream's name with a search box and **New workstream**. A dot marks a workstream whose team is working, and a number the answers you have not read.
- The pill in the message box, such as **Claude · 2 Workers · QA**, opens the team: the CLI and model of the orchestrator, of one to six workers, and of QA, which you can switch off. **Access** sets what the agents may do in the folder by themselves: **Read only**, **Auto** or **Full access**.
- Under an answer, **3 sub-agent threads · QA passed by Codex** opens what the team said to each other: every task, report and review.
- Type `@` in the message box to pick a teammate and write to them directly; their answer still goes through QA. **+** adds the path of a file or folder to your message.
- While a team works, the send button stops it.
- <kbd>⌘</kbd><kbd>,</kbd> opens **Settings**: **Send with Enter**, how many rounds QA gets, the access new teams start with, the three CLIs, a light or dark look, and the keyboard shortcuts, each of which you can change. <kbd>⌘</kbd><kbd>/</kbd> lists them: <kbd>⌘</kbd><kbd>N</kbd> starts a workstream, <kbd>⌘</kbd><kbd>K</kbd> switches between them and <kbd>⌘</kbd><kbd>.</kbd> stops the team.
- Umbratic looks for a new version by itself. **Update available** then appears in the title bar and opens **Settings › Updates**, where **Update** downloads the new version and **Restart to update** installs it.
- Umbratic has no account and collects nothing. Apart from its own check for a new version on GitHub, only the CLIs use the internet, each talking to its own provider. Everything it keeps is in `~/Library/Application Support/Umbratic`, and what the app's two halves say to each other on your Mac is encrypted with AES-256.
