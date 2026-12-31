# Umbratic

Umbratic runs a team of coding agent CLIs (Claude Code, Codex, Antigravity, Grok Build) in one chat: Rust engine (`crates/umbratic-engine`), React Native UI (`packages/app`), desktop hosts (`macos`, `native`, `apps/windows`), and dev-only browser preview (`apps/web`).

## Code shape (`npm run lint`)

- **One way through:** One dispatcher, one comparer, one cache, one table per concept. A second copy of a list, a shape or a branch is deleted, not kept in step.
- **States are unions:** What can only be true together lives in one variant (TypeScript union with a `kind`/`state` tag, Rust `enum` with data), never as nullable fields and booleans side by side. A `switch`/`match` over one names every variant, with no `default`/`_`.
- **Parse at the edge:** JSON, CLI output and database rows become typed values where they enter; past that no `Value`, `any`, `as` or string-matched kinds, and no check for what the type already rules out.
- **Data before branches:** What differs per CLI, platform or kind is a row in a table, not an `if` at each use.
- **No speculative code:** No helper with one caller that only renames it, no option nobody passes, no fast path without a benchmark in the repository that needs it, no wrapper around the standard library.
- **Whole over split:** A function or file is split when a part is used twice or stands on its own, never to be shorter. Pieces that pass each other callbacks were one function.
- **Frozen shapes:** The wire (`protocol.ts`, `remote/`), the database schema and the files on disk are read by other versions: simplify the code behind them, not the shapes.
- **Comments say why:** A CLI's quirk, a platform's, a race, what a number is in: that stays with the code when it moves or is rewritten. What the code says itself needs no comment.
- **Never silence a rule:** No disable comments and no `#[allow]`; `#[expect(..., reason = "...")]` only for what the platform forces.

## Judgment calls (not enforced by `npm test`)

- **UI simplicity:** Keep the interface quiet — no extra captions, explanations, or sections.
- **Plain fixes:** Prefer the plain way; a fix that needs a second mechanism to correct the first is a sign to remove the first.
- **Submenus:** A menu that opens beside a row opens on hover and on click, stays open while the pointer travels toward it (safe triangle: `useSubmenuAim` in `packages/app/src/Menu.tsx`), lets a click on any row win over that wait, flips side when the window has no room, and applies a choice only when it is made in the submenu.
- **User-visible changelog:** In the same commit as any user-visible change (not refactors), update `CHANGELOG.md` and `docs/releases/<version>.md` in lockstep, written for a user and naming buttons and keys as shown on screen.
- **Dev/test database isolation:** Always use the dev/test data folder (`UMBRATIC_HOME`, defaulting to `~/Library/Application Support/Umbratic-Dev` on macOS and `%APPDATA%\Umbratic-Dev` on Windows) for all development and verification; never run dev builds, tests, or scripts against the live production database (`Umbratic`). Debug builds, `npm run macos`, `npm run windows`, `npm run preview`, and local `build/current/` builds point to `Umbratic-Dev` automatically (while installed `/Applications/Umbratic.app` and Windows installer builds keep using `Umbratic`).
- **Workflow:** Work on `feature/<name>` or `bugfix/<name>` branches, commit finished parts with checks passing, never tag/publish/release unless asked, state plainly what could not be built on this OS (`npm run build:macos` needs macOS), and ask user decisions as clickable prompts (recommended option first).
