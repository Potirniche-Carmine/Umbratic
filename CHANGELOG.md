# Changelog

## [0.1.0](docs/releases/0.1.0.md)

Umbratic is a new app from this version on: a team of coding agents in one chat. The earlier Umbratic does not update to it.

- Write to the team's orchestrator. It answers a small request itself and hands a larger one to its workers, who work at the same time. QA verifies each worker's result and sends it back until it passes, and the orchestrator answers you once everything is in.
- Every agent is Claude Code, Codex, Antigravity or Grok Build, running by itself with its own tools. Umbratic shows which of the four are on your Mac. **Install** puts one there with its maker's own installer, **Sign in** starts the sign-in of Claude Code, Codex or Grok Build, and **Update to …** appears beside one when its maker has a newer version. If one of these does not work, the row says why, and **Details** shows it in full with the command to run in a terminal instead. You need at least one.
- Add a folder from the folder's name in the title bar. Each folder has workstreams, listed under the workstream's name with a search box and **New workstream**. A dot marks a workstream whose team is working, and a number the answers you have not read.
- The pill in the message box, such as **Claude · 2 Workers · QA**, opens the team: the CLI, the model and the reasoning effort of the orchestrator, of each worker, and of QA, which you can switch off. **Add worker** gives the team another one, and the orchestrator decides how many of them a request needs. **Access** sets what the agents may do in the folder by themselves: **Read only**, **Auto** or **Full access**.
- The agents know each other only as the orchestrator, the workers and QA. Which CLI and model sits in a seat is yours to see and is never told to the team, so nobody can write for the reviewer they expect.
- Under an answer, **3 sub-agent threads · QA passed by Codex** opens what the team said to each other: every task, report and review.
- Type `@` in the message box to pick a teammate and write to them directly; their answer still goes through QA. **+** adds the path of a file or folder to your message.
- While a team works, every seat is listed under your message with what it is doing, and the send button stops it.
- <kbd>⌘</kbd><kbd>,</kbd> opens **Settings**: **Send with Enter**, how many rounds QA gets, the most workers a team can have, the access new teams start with, the four CLIs, a light or dark look, and the keyboard shortcuts, each of which you can change. <kbd>⌘</kbd><kbd>/</kbd> lists them: <kbd>⌘</kbd><kbd>N</kbd> starts a workstream, <kbd>⌘</kbd><kbd>K</kbd> switches between them and <kbd>⌘</kbd><kbd>.</kbd> stops the team.
- Umbratic looks for a new version of itself and of the CLIs when it opens, then every ten hours. **Update available** then appears in the title bar and opens **Settings › Updates**, where **Update** downloads the new version and **Restart to update** installs it.
- Umbratic has no account and collects nothing. Apart from looking for new versions, of itself on GitHub and of each CLI at its maker, only the CLIs use the internet, each talking to its own provider. Everything it keeps is in `~/Library/Application Support/Umbratic`, and what the app's two halves say to each other on your Mac is encrypted with AES-256.
