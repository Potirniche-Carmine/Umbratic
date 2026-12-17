# Umbratic

Umbratic runs a team of coding agent CLIs (Claude Code, Codex, Antigravity, Grok Build) in one chat: Rust engine (`crates/umbratic-engine`), React Native UI (`packages/app`), desktop hosts (`macos`, `native`, `apps/windows`), and dev-only browser preview (`apps/web`).

## Judgment calls (not enforced by `npm test`)

- **UI simplicity:** Keep the interface quiet — no extra captions, explanations, or sections.
- **Plain fixes:** Prefer the plain way; a fix that needs a second mechanism to correct the first is a sign to remove the first.
- **Submenus:** A menu that opens beside a row opens on hover and on click, stays open while the pointer travels toward it (safe triangle: `useSubmenuAim` in `packages/app/src/Menu.tsx`), lets a click on any row win over that wait, flips side when the window has no room, and applies a choice only when it is made in the submenu.
- **User-visible changelog:** In the same commit as any user-visible change (not refactors), update `CHANGELOG.md` and `docs/releases/<version>.md` in lockstep, written for a user and naming buttons and keys as shown on screen.
- **Dev/test database isolation:** Always use the dev/test data folder (`UMBRATIC_HOME`, defaulting to `~/Library/Application Support/Umbratic-Dev` on macOS and `%APPDATA%\Umbratic-Dev` on Windows) for all development and verification; never run dev builds, tests, or scripts against the live production database (`Umbratic`). Debug builds, `npm run macos`, `npm run windows`, `npm run preview`, and local `build/current/` builds point to `Umbratic-Dev` automatically (while installed `/Applications/Umbratic.app` and Windows installer builds keep using `Umbratic`).
- **Workflow:** Work on `feature/<name>` or `bugfix/<name>` branches, commit finished parts with checks passing, never tag/publish/release unless asked, state plainly what could not be built on this OS (`npm run build:macos` needs macOS), and ask user decisions as clickable prompts (recommended option first).
