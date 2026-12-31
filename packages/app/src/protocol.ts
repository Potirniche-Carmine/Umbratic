import type {UpdateSnapshot} from './updateFlow';
/**
 * The contract between the interface and the engine (`crates/umbratic-engine/src/model.rs` holds the same shapes).
 *
 * One WebSocket on this computer, `ws://127.0.0.1:<port>/ws`. The host starts the engine, reads its address and the
 * 256-bit key of this launch from the engine's first line, and hands both to the interface. A program without the key
 * can neither open a conversation nor pass for the engine (`link.ts`, `link.rs`):
 *
 * 1. The interface opens with    {"umbratic": 2, "salt": "<32 random bytes, hex>"}
 * 2. The engine answers          {"umbratic": 2, "salt": "<32 random bytes, hex>", "proof": "<32 bytes, hex>"}
 * 3. The interface checks it and sends   {"proof": "<32 bytes, hex>"}
 *
 * A proof is HKDF-SHA256 of the launch's key, salted with the interface's bytes followed by the engine's, under the name
 * "umbratic engine" or "umbratic interface". The engine reads nothing more from a socket whose proof is wrong, and the
 * interface sends nothing more. Every later frame is JSON as text. The socket is open to this computer only, so the frames
 * are not sealed; what goes to a phone or another computer is (`remote/`).
 *
 * The interface asks:   {"id": 7, "method": "send", "params": {...}}
 * The engine answers:   {"id": 7, "ok": true, "result": ...}   or   {"id": 7, "ok": false, "error": "What went wrong."}
 * The engine also says, to every window that has asked for something:   {"event": "snapshot" | "message" | "activity", "data": ...}
 * and {"event": "behind", "data": null} to a window that missed events: it asks for the snapshot and its chat again.
 */

export type ProviderId = 'claude' | 'codex' | 'antigravity' | 'grok' | 'opencode';

/** Something a CLI can run. `efforts` are the reasoning efforts it takes, lowest first; empty when it has none to choose.
 * `fast`: it has a fast mode. `default`: the CLI says it is its default model; false for every model of a CLI that does
 * not say. */
/** `local`: a model that runs on this computer (`LocalModel`), listed among OpenCode's once it is downloaded. */
export type Model = {id: string; label: string; efforts: string[]; contextWindow?: number; fast: boolean; default: boolean; local?: boolean};

/** What serves the local models on this computer: Splash on a Mac with Apple silicon; on Windows Strata where the
 * graphics card is one Strata is built for, and llama.cpp on any other. */
export type LocalEngine = 'splash' | 'llamacpp' | 'strata';

/**
 * Where a local model stands. `absent`: not on this computer, or only part of it after a download that was stopped
 * (`done` says how much; downloading again goes on from it). `ready`: on this computer and listed among OpenCode's
 * models. `failed`: its last download failed, `error` says why.
 */
export type LocalState = 'absent' | 'downloading' | 'ready' | 'failed';

/** What a download is doing now: fetching the engine (once, for all models), the model's files, checking and
 * setting up what it fetched, or bringing a GGUF file the person chose into the models folder. */
export type LocalStep = 'engine' | 'model' | 'checking' | 'importing';

/** Whether this computer runs a model with its settings: `good` where it runs fast (a Mac's memory, or on Windows the
 * graphics card's, beside which a model's experts may wait in main memory); `slow` it runs slowly, if it loads, on
 * Windows with part of what every token goes through in main memory, on a Mac with Splash streaming what does not fit
 * from the disk; `none` too little memory. */
export type LocalFit = 'good' | 'slow' | 'none';

/** Whether this computer can run local models at all, and if not why, in words for the person. */
export type LocalSupport = {
  /** Null on a computer that has no engine: neither a Mac with Apple silicon nor Windows. */
  engine: LocalEngine | null;
  supported: boolean;
  /** "Local models need a Mac with Apple silicon.", "… macOS 26.4 or newer; this Mac has macOS 26.2.", or too little memory. */
  reason: string | null;
  /** This computer's memory, in bytes; 0 when it could not be told. */
  memory: number;
  /** What of it a model may take: on a Mac what Metal lets the graphics use (two thirds of up to 36 GB, three
   * quarters of more); on Windows the same share of main memory, which a model has beside the graphics card's. */
  room: number;
  /** The memory of the graphics card llama.cpp runs on, in bytes: as Windows says it until the engine is here to list
   * them, and 0 without one. */
  graphics: number;
};

/** One model this computer can run: the same few on every computer, each served by its engine. */
export type LocalModel = {
  /** "qwen4-35b-a3b". */
  id: string;
  /** "Qwen4 35B A3B". */
  name: string;
  /** Its id among OpenCode's models, which a seat or a direct message names: "umbratic/qwen4-35b-a3b". */
  model: string;
  /** What it downloads, in bytes: its files, and for Splash its draft model, but not the engine. For a model the
   * person brought, its files. */
  size: number;
  /** A file the person brought into the models folder, not one Umbratic offers. */
  imported: boolean;
  /** What its file says of it, beside its size: "Q4_K_M". */
  detail: string | null;
  /** The memory it needs with its settings, in bytes, and whether this computer has it. A download is refused when
   * it does not fit. */
  needs: number;
  fit: LocalFit;
  /** The context it is given, in tokens, the most it takes, and the lengths offered. */
  context: number;
  maxContext: number;
  contexts: number[];
  /** The bits each entry of its KV cache takes, and those its engine offers for it. */
  kv: number;
  kvs: number[];
  /** The most it writes in one answer. */
  output: number;
  state: LocalState;
  /** Bytes of `total` on this computer: while downloading, the engine's and the model's together. */
  done: number;
  total: number;
  /** What the download is doing now; null unless downloading. */
  step: LocalStep | null;
  /** Why its last download failed. */
  error: string | null;
  /** Its server is running: the model is in memory. One model is at a time. */
  loaded: boolean;
  /** A turn is using it now: it is not unloaded until that ends. */
  inUse: boolean;
  /** Whether this local model may spawn subagents in direct messages (`LocalModelSettings.subagents`). */
  subagents: boolean;
};

/** What an agent's CLI asks the person before it goes on: whether it may use a tool. Its turn waits for the answer. */
export type Asking = {
  /** Names the question to `channels.allow`. */
  id: string;
  /** Who asks, by name: "Claude Opus 5.5", "Worker 1". */
  agent: string;
  /** The tool, as its CLI names it: "Write", "Bash". */
  tool: string;
  /** What it would do with it, in a line: the file, the command. Empty when the CLI does not say. */
  detail: string;
  /** A question to the person rather than a tool to allow: answered with `answers` on `channels.allow`. */
  questions?: AskQuestion[];
  /** The app it would open, when that is what it asks. */
  app?: AskApp;
  /** Plain short name of what "Always allow" would cover, for a tooltip. Absent when Always is not offered. */
  always?: string;
};

export type ApprovalKind = 'app' | 'command' | 'file' | 'tool';

/** A kept "Always allow" rule, listed and removable in Settings. */
export type Approval = {
  id: string;
  kind: ApprovalKind;
  name: string;
  detail?: string;
  icon?: string;
  /** The project this rule is limited to, by name; absent for rules that hold everywhere (apps). */
  project?: string;
};

/** An app an agent asks to open, as this computer knows it. */
export type AskApp = {
  name: string;
  /** A picture as a `data:` URL, when it has one. */
  icon?: string;
  /** The command to show with it, when it is more than opening the app of that name. */
  command?: string;
};

/** One of the questions a CLI asks the person to choose an answer to (Claude Code's AskUserQuestion). */
export type AskQuestion = {question: string; header: string; options: AskOption[]; multiSelect: boolean};

/** One answer to choose for an `AskQuestion`. */
export type AskOption = {label: string; description: string};

/** The local models and whether this computer can run them. The `local` event sends it whenever it changes. */
export type LocalModels = {
  support: LocalSupport;
  /** The folder all of them are in: those Umbratic downloads, and the GGUF files the person brings. */
  folder: string;
  /** Whether the engine is on this computer already; until it is, the first download fetches it first. */
  engineReady: boolean;
  /** What the engine downloads, in bytes. */
  engineSize: number;
  /** The engine's release; null on a computer that has no engine. */
  engine: LocalEngineState | null;
  models: LocalModel[];
  dictation: DictationModel;
};

/** The model that takes dictation on this computer in place of the system's dictation, and where it stands. It is
 * here once the person turns it on, and gone when they turn it off. */
export type DictationModel = {
  /** Whether this computer runs it: llama.cpp, which it runs in, is published for it. */
  supported: boolean;
  /** What turning it on downloads, in bytes: its files, and llama.cpp when that is not here. */
  size: number;
  state: LocalState;
  /** Bytes on this computer, of `total`, while it downloads. */
  done: number;
  total: number;
  /** Why its last download failed. */
  error: string | null;
};

/** What a dictation heard so far, told as it goes and as it ends (the `dictation` event). */
export type Dictated = {
  /** Which dictation: the number `dictation.start` gave. */
  id: number;
  /** All of it, as the model writes it now: what was said last may still change. */
  text: string;
  /** True while the local dictation model server is starting up into memory before recording begins. */
  loading: boolean;
  /** It ended: it was stopped, another took its place, the microphone gave nothing, or it went on too long. */
  done: boolean;
  /** Why it ended, when something went wrong, in words for the person. */
  error: string | null;
};

/** Which dictation engine the desktop composer mic uses. */
export type DictationEngine = 'local' | 'system';

/** One microphone input device on the computer. */
export type DictationDevice = {id: string; name: string; default: boolean};

/** The release of the engine in use, and the newest its makers publish once they were asked. */
export type LocalEngineState = {
  /** The version in use: "1.9.0" of Splash, "b13361" of llama.cpp. */
  version: string;
  /** The version Umbratic comes with. */
  tested: string;
  /** The newest its makers publish, once they were asked. */
  latest: string | null;
  /** That one is later than the one in use. */
  newer: boolean;
  checking: boolean;
  /** It is being brought up to `latest`: `done` of `total` bytes are here. */
  updating: boolean;
  done: number;
  total: number;
  /** Why its makers could not be asked, or why it was not brought up to date. */
  error: string | null;
};

/** One window of a CLI's usage limit, as the CLI itself reports it. */
export type Limit = {
  /** How long the window is, in minutes: 300 for a five-hour limit, 10080 for a weekly one. */
  minutes: number;
  /** How much of it is used, in percent. It can pass 100. */
  used: number;
  /** When it starts over, in seconds since 1970, when the CLI says. */
  resetsAt: number | null;
  /** Optional model-scoped label, such as "Fable weekly limit". */
  label?: string | null;
};

/** The account a CLI is signed in with, in the CLI's own words. */
export type Account = {
  /** The e-mail it is signed in with, or what the CLI says in place of one: "grok.com", "API key". */
  name: string | null;
  /** The plan the account is on: "Max", "Plus", "SuperGrok". */
  plan: string | null;
};

/** One of the CLIs, as found on this computer. */
export type Provider = {
  id: ProviderId;
  /** The product that is connected: "Claude Code", "Codex", "Antigravity", "Grok Build", "OpenCode". */
  name: string;
  /** What an agent it runs is called in a chat: "Claude", "Codex", "Antigravity", "Grok", "OpenCode". */
  agent: string;
  /** The command: "claude", "codex", "agy", "grok", "opencode". */
  cli: string;
  installed: boolean;
  /** The installed version's number: "2.1.337". */
  version: string | null;
  /** A newer version than the installed one, when the last look for updates found one. */
  newer: string | null;
  /** Ready to run: signed in, or for OpenCode, listing any model. */
  signedIn: boolean;
  /** Ready to run on its maker's free hosted models alone: none of the person's own providers is connected in it, which they may still do. */
  freeOnly: boolean;
  /** True once this CLI has ever been connected on this computer, so a disconnected CLI stays easy to spot and reconnect. */
  wasConnected: boolean;
  /** What it can run, the one it marks `default` first. Empty until it is installed. */
  models: Model[];
  /** The maker's installer as a terminal command: what "providers.install" runs, shown when that did not work. */
  install: string;
  /** The command that signs in from a terminal, shown when the engine cannot start the sign-in itself. */
  signIn: string;
  /** True when "providers.signIn" can start the sign-in; false when the person has to run `signIn` in a terminal. */
  canSignIn: boolean;
  /** True when "providers.signOut" can sign it out; false for a CLI that signs out only inside its own interface. */
  canSignOut: boolean;
  /** Who it is signed in as, once the CLI has said. Asked for with the limits, and not kept. */
  account: Account | null;
  /** Where its maker lets the person see and change their plan, as an address a browser opens. */
  planLink: string | null;
  /** What the engine is doing with it now. While `signingIn` it waits for the person to finish in the browser. */
  busy: 'installing' | 'updating' | 'signingIn' | 'signingOut' | null;
  /** The page the CLI asked the person to open while `signingIn`, when it printed one. */
  link: string | null;
  /** True while `signingIn` when the CLI asks for an authentication code pasted from the browser. */
  needsCode: boolean;
  /** A verification code the CLI showed during sign-in for the person to confirm or enter in their browser. */
  signInCode: string | null;
  error: string | null;
  /** The account's usage limits, shortest window first, as the CLI last reported them. Empty until it has. */
  limits: Limit[];
  /** Whether the CLI reports its limits to other programs at all. */
  tellsLimits: boolean;
  /** The command that keeps it working until a condition is met, written first in a message: "/goal". Null for a CLI
   * with none that works the way Umbratic runs it. */
  goal: string | null;
  /** Until when it is at a usage limit, in milliseconds since 1970: a turn stopped at the limit. Null while it has room. */
  limitedUntil: number | null;
};

/** Something a CLI's plugin system has: installed on this computer, or offered by a marketplace the CLI knows. */
export type Plugin = {
  /** What the CLI's own commands take: "formatter@acme". */
  id: string;
  name: string;
  /** The marketplace it comes from, when the CLI says. */
  from: string | null;
  version: string | null;
  /** What it is for, in full: its row shows the start, and all of it when clicked. */
  description: string | null;
  /** Who its own manifest, or its marketplace's list, says made it. */
  author: string | null;
  /** Where to read more of it, as an address a browser opens: the repository it comes from, or its maker's page. */
  link: string | null;
  installed: boolean;
  /** Switched on. An installed plugin can be off. */
  enabled: boolean;
  /** The person installed it and can remove it. One that came with the CLI or with an account stays. */
  removable: boolean;
};

/** An MCP server a CLI is set up with: its connector to a tool or a service. */
export type Connector = {
  name: string;
  /** The address it is reached at, or the command that starts it. Never its headers or its environment. */
  target: string;
  /** What the CLI says of it: "Connected", "Needs authentication". Null when it does not say. */
  status: string | null;
  enabled: boolean;
  /** The person added it and can remove it. One that came with a plugin or an account goes with that. */
  removable: boolean;
};

/** A skill or slash command in one of the CLI's own folders or plugins: its name, summary, origin, and body. */
export type Skill = {
  name: string;
  description: string | null;
  author?: string | null;
  link?: string | null;
  path?: string | null;
  content?: string | null;
  from?: string | null;
  kind?: 'skill' | 'command';
};

export type UmbraticSkill = {name: string; description: string};
export type SkillText = {name: string; description: string; body: string};

/**
 * What a CLI has beyond its own tools, as the CLI itself lists it. Asked for at startup, every five hours, and on
 * manual refresh, and never written down: all of it lives in the CLI's own files.
 */
export type Extensions = {
  provider: ProviderId;
  /** The installed ones, then the first of the ones its marketplaces offer, in the CLI's own order. */
  plugins: Plugin[];
  /** How many plugins its marketplaces offer in all. `providers.plugins` gives the ones that are not in `plugins`. */
  offered: number;
  /** Why the plugins could not be listed, in the CLI's words. */
  pluginsError: string | null;
  connectors: Connector[];
  connectorsError: string | null;
  skills: Skill[];
  /** The CLI has a command that switches a plugin on and off, and one that does it for a connector. */
  switchesPlugins: boolean;
  switchesConnectors: boolean;
};

/**
 * One change to a CLI's plugins or connectors, made by the CLI's own command. `install` adds: a plugin from a
 * marketplace, or a connector under `name` at `target`, its address or the command that starts it.
 */
export type Extend = {
  provider: ProviderId;
  kind: 'plugin' | 'connector';
  action: 'install' | 'remove' | 'enable' | 'disable';
  name: string;
  target?: string;
};

export type Role = 'lead' | 'worker' | 'reviewer';

/** What a team's agents may do unattended in their folder: only read, each CLI's own auto mode, or everything. */
export type Access = 'read' | 'auto' | 'full';

/** A CLI on a model, as the person pins it. `model` and `effort` are "default" when left to the CLI. `fast` runs the
 * model's fast mode, where its CLI lists one. */
export type Seat = {provider: ProviderId; model: string; effort: string; fast: boolean};

/**
 * The one team every channel has, as the person set it: what "team.set" takes. A lead that is null was not
 * chosen yet and sits on the default model of the first signed-in CLI; a worker or a reviewer that is null sits where
 * the lead does. No seat ever moves by itself. With `review` off the team has no reviewer.
 */
export type TeamSetup = {lead: Seat | null; workers: (Seat | null)[]; reviewer: Seat | null; review: boolean; access: Access};

export type Agent = Seat & {
  /** What follows the @: "lead", "worker-1", "worker-2", "reviewer". */
  handle: string;
  role: Role;
  /** The provider's `agent` name. */
  name: string;
};

/**
 * The lead first, then the workers in order, then the reviewer when there is one. Only the person sees who sits where:
 * the agents are told each other's handles and nothing of the CLI, model or effort behind one.
 */
export type Team = {agents: Agent[]; access: Access};

/** Live context window usage of a channel's lead CLI session. */
export type ContextUsage = {
  /** Tokens currently filling the lead's context window (uncached + cache read + cache write input tokens). */
  used: number;
  /** Context window capacity in tokens, from the CLI or model catalog. */
  window: number;
  /** Input tokens served from the provider's prompt cache on the latest model call. */
  cached: number;
  /** True while the engine is compacting the lead's CLI session. */
  compacting: boolean;
  /** True when the lead currently has a saved CLI session that can be compacted or reset. */
  hasSession: boolean;
};

export type LandingStatus = 'ready' | 'appliedLocal' | 'appliedPushed' | 'keptSeparate' | 'branchPushed' | 'conflict' | 'pushBlocked';

export type LandingAction = 'apply' | 'applyAndPush' | 'push' | 'keep' | 'pushBranch' | 'resolveConflicts';

export type Landing = {
  status: LandingStatus;
  runId: string;
  branch: string;
  baseBranch: string;
  remoteLabel: string | null;
  filesChanged: number;
  insertions: number;
  deletions: number;
  error: string | null;
};

/** Where a channel task's changes are: on the folder's branch, taken off again, pushed with it, or held up. */
export type TaskLandingStatus = 'applied' | 'undone' | 'pushed' | 'blocked';

/** Where a finished writing task's changes went: one commit on the branch the person's folder is on. `commit` is null
 * in a folder that is not a git repository, where they are in the folder already, and while they are `blocked`. */
export type TaskLanding = {
  status: TaskLandingStatus;
  branch: string;
  commit: string | null;
  filesChanged: number;
  insertions: number;
  deletions: number;
  /** The paths it changed, at most 50. */
  files: string[];
  /** Where the folder's remote is: "github.com/owner/repo"; null with none. */
  remoteLabel: string | null;
  /** Its pull request, or the page to open one on. */
  prUrl: string | null;
  /** Why the last thing asked of it did not happen. */
  error: string | null;
};

/** A project, an icon down the left of the window: the folders its new chats work in, and all its chats. */
export type Project = {
  id: string;
  name: string;
  /** The folder its new chats work in. Null: each new chat works in a scratch folder of its own. */
  folder: string | null;
  /** Folders its new chats may read and change besides `folder`. */
  extraFolders: string[];
  /** What its generated picture is drawn from (`projectArt.ts`): another seed is another picture. */
  seed: string;
  /** The picture the person chose in place of the generated one: a file the engine keeps, read with `images.read`. */
  picture: string | null;
  /** What every agent in its chats keeps in mind, as Markdown. Only the person writes it. */
  notes: string;
  /** Milliseconds since 1970. */
  createdAt: number;
};

/** The two kinds of chat a project has: a `channel` is a chat with the lead of a team; a `dm`, a direct chat, is with one CLI on one model. */
export type ChannelKind = 'channel' | 'dm';

/** A chat of a project. */
export type Channel = {
  id: string;
  /** The project it is in. */
  projectId: string;
  kind: ChannelKind;
  name: string;
  /** The folder it works in. Null works in a scratch folder of its own in Umbratic's data folder. */
  folder: string | null;
  /** Folders its agents may read and change besides `folder`, which stays the one it works and commits in. Each CLI is
   * handed them as they are, with no worktree of their own. */
  extraFolders: string[];
  /** The model a DM chats with. Null on a channel. */
  model: Seat | null;
  /** This channel's team, as resolved now (lead, workers, optional reviewer, and access). Absent on a DM. */
  team?: Team;
  /** A DM works in a git worktree of its own instead of in the folder itself. A channel's team always does. */
  worktree: boolean;
  /** Its agents are at work now. */
  working: boolean;
  /** The ids of the person's messages that wait for the lead's next turn, oldest first: written while it worked, and not read as it went. */
  queued: string[];
  /** The ids of the person's messages written to the lead's CLI as it works that it has not read yet. */
  sent: string[];
  /** The ids of the person's messages written while the lead worked, in the run under way, that it has read. */
  read: string[];
  /** Whether Send now can hand what is queued to the lead at once: its CLI reads as it works, or its turn under way can end early and go on in the same session. */
  sendNow: boolean;
  /** Replies to the person that have not been looked at. */
  unread: number;
  /**
   * Why it waits on the person, read from the lead's latest reply to them and cleared when they write back:
   * `question` when the reply ends with a question and its choices, `stopped` when the run ended with an error,
   * `limit` when the usage limit that paused it has reset and `autoContinue` is off.
   */
  waiting: 'question' | 'stopped' | 'limit' | null;
  /** The line of the lead's reply that asks, while `waiting` is a question. */
  question: string | null;
  /** What an agent's CLI asks before it goes on, the oldest of what is asked: `channels.allow` answers it. */
  asking: Asking | null;
  /** When the lead last replied to the person, in milliseconds since 1970. */
  repliedAt: number | null;
  /** Live context usage of the lead's CLI session, kept in memory. */
  context?: ContextUsage | null;
  /** Pending or completed end-of-task landing card for branch changes. */
  landing?: Landing | null;
  /** Until when its lead is paused at a usage limit no CLI had room past, in milliseconds since 1970. */
  pausedUntil: number | null;
  /** The CLIs whose limits paused it. */
  pausedBy: ProviderId[];
  /** Whether any task in this channel is paused at a usage limit (display-only; does not set `working`). */
  tasksPaused?: boolean;
  /** Whether what a usage limit paused goes on by itself when the limit resets. Off, it waits for the person. */
  autoContinue: boolean;
  /** The message the person would likely send next, as the lead's latest reply suggests it, until either writes again. */
  suggestion?: string | null;
  /** Put away: kept with everything in it, but left off its project's list of chats, its dot and the Board. Writing in
   * it brings it back. */
  archived: boolean;
  /** When it was archived, while it is: it is deleted 30 days after. Absent from an engine older than 0.5.2. */
  archivedAt?: number | null;
  /** A DM chat an automation made for itself: a model's row opens it only while it is the chat last open with that model. */
  automation?: boolean;
  /** Milliseconds since 1970. */
  createdAt: number;
};

export type Theme = 'system' | 'light' | 'dark';
/** When the computer and its screen stay on: never, while agents on this computer work, or while Umbratic is open. */
export type KeepAwake = 'off' | 'working' | 'always';

/** A browser the Playwright MCP server drives. Chromium is Chrome's headless shell, which Umbratic downloads once the
 * person agrees; Google Chrome and Microsoft Edge are used when installed. */
export type Browser = 'chromium' | 'chrome' | 'edge';

/** Browser access through Playwright MCP: globally and for each CLI individually, and the browser they all use. */
export type BrowserSettings = {
  claude: boolean;
  codex: boolean;
  antigravity: boolean;
  grok: boolean;
  opencode: boolean;
  /** The browser the person chose. Null, or one no longer installed: Google Chrome if installed, else Microsoft
   * Edge, else Chromium. */
  chosen: Browser | null;
};

/** Something Umbratic downloads for itself: how far a download that runs has got, and why the last one failed. */
export type Download = {
  /** Percent done while it runs; null while none runs. */
  progress: number | null;
  /** Why the last one failed. Cleared when another starts. */
  error: string | null;
};

/** The browser agents use with Browser access, and Chromium's download. */
export type BrowserState = {
  /** The browser in effect: the one chosen when it is there, else Google Chrome, else Microsoft Edge, else Chromium. */
  current: Browser;
  /** Google Chrome and Microsoft Edge, those installed on this computer. */
  installed: Browser[];
  /** Chromium for this version of Umbratic is downloaded. */
  downloaded: boolean;
  download: Download;
  /** About how many megabytes Chromium's download is. */
  megabytes: number;
};

/** A live headless browser an agent currently has open through Playwright MCP. */
export type BrowserSession = {
  /** Unique id for this session, passed to `browser.watch`. */
  id: string;
  /** Channel or direct message whose agent opened the browser. */
  channelId: string;
  /** Handle of the agent using it (`lead`, `worker-1`, `subagent-1`, …). */
  handle: string;
  /** Page title of the active tab, when available. */
  title: string;
  /** URL of the active tab. */
  url: string;
  /** Milliseconds since 1970 when the browser was first seen open. */
  startedAt: number;
};

/** One live JPEG frame from a watched browser session, carried as a `data:image/jpeg;base64,…` URI. */
export type BrowserFrame = {
  id: string;
  uri: string;
  width: number;
  height: number;
  url: string;
  title: string;
};

/** Computer use in isolated background windows: per CLI. */
export type ComputerSettings = {
  claude: boolean;
  codex: boolean;
  antigravity: boolean;
  grok: boolean;
  opencode: boolean;
};

export type ComputerSession = {
  /** Unique id for this session, passed to `computer.watch`. */
  id: string;
  /** Channel or direct message whose agent opened or attached to this window. */
  channelId: string;
  /** Agent handle (`lead`, `worker-1`, `subagent-1`, …). */
  handle: string;
  /** Application name (e.g. `Umbratic`). */
  app: string;
  /** Current window title. */
  title: string;
  /** Window width in pixels. */
  width: number;
  /** Window height in pixels. */
  height: number;
  /** Epoch milliseconds when this session started. */
  startedAt: number;
  /** True when running isolated in the background without touching the user's desktop. */
  background: boolean;
};

export type ComputerFrame = {
  id: string;
  /** `data:image/jpeg;base64,…` live frame for the viewer. */
  uri: string;
  width: number;
  height: number;
  app: string;
  title: string;
};

/** Who makes a big job, such as a video of several scenes: the lead asks first, its workers do, or the lead alone. */
export type BigJobs = 'ask' | 'workers' | 'lead';

/** What the person set in Settings. The engine keeps it with everything else. */
export type Settings = {
  theme: Theme;
  /** Enter sends and Shift+Enter starts a line; off, Enter starts a line and Mod+Enter sends. */
  sendWithEnter: boolean;
  /** Look for a new version of Umbratic and of the CLIs without being asked: as it opens, then every five hours. */
  checkUpdates: boolean;
  /** The chords that differ from the shipped ones, by shortcut id. Null: the shortcut is off. */
  shortcuts: Record<string, string | null>;
  /** Display name for the person's messages and their face at the foot of the rail. Blank shows "You". */
  userName: string;
  /** Saved horizontal width of the composer prompt box; null uses the default. */
  composerWidth: number | null;
  /** Saved horizontal width of the right-hand team panel; null uses the default. */
  panelWidth: number | null;
  /** Saved width of the sidebar, 200 to 400; null uses the default. */
  sidebarWidth: number | null;
  /** When to keep the computer and its screen on. */
  keepAwake: KeepAwake;
  /** The message box offers the person's likely next message (`Channel.suggestion`) in grey. */
  suggestReplies: boolean;
  /** The Board shows the workers' tasks. Off, it shows only those that need the person. */
  boardWorkers: boolean;
  /** How far back the Board's Done goes, in hours: 12, 24 or 168. */
  boardHours: number;
  /** After how many hours without anything new a chat is archived by itself: 24, 48 or 72, or 0 for never. */
  autoArchiveHours: number;
  /** Browser access through Playwright MCP, globally and per CLI. */
  browser: BrowserSettings;
  /** Computer use in isolated background windows, per CLI. */
  computer: ComputerSettings;
  /** Relative paths or patterns of small local ignored files copied into fresh worktrees. */
  copyIgnored: string[];
  /** What is written while the team works waits for the run's answer, instead of steering it. */
  queueMessages: boolean;
  /** Who makes a big job in a chat with a team: Settings › Team. */
  bigJobs: BigJobs;
  /** The effort last chosen for a model in a DM, by `provider/model`: what a new chat with it starts at. */
  efforts: Record<string, string>;
  /** The chat last open in each project (keyed by project id) or with a model in a project (`projectId/provider/model`). */
  lastChats: Record<string, string>;
  /** The models the person keeps under Direct Messages in the sidebar. */
  dmModels: Seat[];
  /** Agents on local models may use the internet. Without it their sandbox (macOS only) lets them reach only their model and Umbratic's tools. */
  localInternet: boolean;
  /** How each local model runs, by its id: what is not set is its default. */
  localModels: Record<string, LocalModelSettings>;
  /** Which dictation engine the desktop composer mic uses. */
  dictationEngine: DictationEngine;
  /** Preferred microphone input device name for local dictation, or null for system default. */
  dictationDevice: string | null;
  /** Which system notifications this computer's window shows: set in Settings › Notifications. */
  notifications: NotificationSettings;
};

/** Which system notifications the desktop shows, and whether they play the system's sound. */
export type NotificationSettings = {questions: boolean; tasks: boolean; automations: boolean; sound: boolean};

/** How a local model runs, set in Settings › Local models. A change applies the next time it starts. */
export type LocalModelSettings = {
  /** The context it is given, in tokens: 64K when not set, or the model's own when that is less. */
  context?: number | null;
  /** The bits each entry of its KV cache takes, 4, 8 or 16: 8 when not set. */
  kv?: number | null;
  /** Whether this local model may spawn subagents in direct messages: allowed when not set. */
  subagents?: boolean | null;
};

/** How remote control stands (`docs/remote.md`); the `remote` event sends it whole at every change. */
export type Remote = {
  on: boolean;
  /** This computer's device key, for a relay's `OWNER`, and its code. Null while remote is off. */
  key: string | null;
  code: string | null;
  /** The relay it uses: Tailscale, where this computer is the relay, or a relay the person runs. Null until chosen. */
  relay: RemoteRelay | null;
  /** A pairing under way: the QR's modules by row, "1" dark, and the link it holds. */
  pairing: RemotePairing | null;
  phones: RemotePhone[];
  status: RemoteStatus;
  error: string | null;
};

/** For `tailscale`, `origin` is this computer's Tailscale address, `http://100.x.y.z:<port>`, and null while Tailscale
 * is not running here; for `address`, the relay's `https://` origin. */
export type RemoteRelay = {kind: RemoteRelayKind; origin: string | null};

export type RemoteRelayKind = 'tailscale' | 'address';

export type RemotePairing = {rows: string[]; link: string; phrase: string | null; expiresAt: number};

export type RemotePhone = {id: string; name: string; pairedAt: number; here: boolean; seenAt: number | null};

export type RemoteStatus = 'off' | 'connecting' | 'ready' | 'offline';

/** Another computer this one reaches through remote control, added by the person: the pairing as `remote/client.ts` keeps it (`StoredPairing`), and the name shown for it. */
/** Another computer: paired through remote control, or with `ssh` (`user@host`, and no pairing) a server over SSH, with
 * `clis`, the CLIs this computer has set up there once (`serverSetup` in `environments.ts`). */
export type Environment = {id: string; name: string; pairing: unknown; ssh?: string; identity?: string; clis?: ProviderId[]};

/** A question `ssh` asks while it reaches a server (`serverprompt`): something to type unseen, or whether to trust a
 * server seen for the first time. `again` when the same try asks it again: the last answer did not work. */
/** `canSave`: a password or passphrase this computer can keep in its store of passwords, when the person asks. */
export type ServerQuestion = {id: string; environment: string; name: string; prompt: string; kind: 'secret' | 'confirm'; again?: boolean; canSave?: boolean};

export type Snapshot = {
  providers: Provider[];
  /** The engine has looked for the CLIs since it started. Until then `providers` are those it found last time, and none on a first start. */
  looked: boolean;
  /** In the order the person put them, new ones last. */
  projects: Project[];
  /** Every project's chats, oldest first. */
  channels: Channel[];
  /** The team every channel has, each seat resolved to a CLI and a model. */
  team: Team;
  /** The channel last opened, if it still exists. */
  current: string | null;
  settings: Settings;
  /** The browser agents use with Browser access, and whether it is ready. */
  browser: BrowserState;
  /** Whether the dictation model (Cohere Transcribe) is on this computer and ready. Older computers omit it. */
  dictation?: boolean;
  /** Saved unsent composer drafts keyed by channel id (only non-empty drafts). */
  drafts: Record<string, string>;
  /** Ids of channels with at least one saved unsent composer image; `channels.draftImages` gives the images.
   * An older engine sends none. */
  draftImages?: string[];
  /** The data could not be read when the engine started: it was moved to `backups` and Umbratic started afresh. */
  recovered: boolean;
  /** True once on first launch of 0.5.1 over an earlier database with existing data, until `app.reset` finishes. */
  freshStart: boolean;
  /** The person's home directory, where the folder browser starts. */
  home: string;
  /** The one folder Umbratic keeps its data in. */
  data: string;
  /** The version of the engine, which is the app's. */
  version: string;
};

/**
 * - `message`: the main chat. From the person, or the lead's to the person: what it says as it hands work
 *   out, and its answer.
 * - `task`: work handed to an agent (`to` is that agent).
 * - `report`: what a worker did (`to` is whoever asked).
 * - `review`: the reviewer's verdict on the team's finished work (`to` is the lead, `verdict` is set).
 * - `error`: a turn that could not run or failed.
 */
/** `moved`: a quiet line in a task's thread, its work moved to another CLI at a usage limit; its body is
 * `{"from": ProviderId, "to": ProviderId, "until": number | null}` (`until` in milliseconds since 1970).
 * `skill`: a quiet line in the main chat, the lead saved one of Umbratic's skills; its body is the skill's name.
 * `automation`: an automation's run, in the main chat from `automation` to the lead; its body is
 * `{"id": string, "title": string, "prompt": string, "skills": string[]}`. */
export type MessageKind = 'message' | 'task' | 'report' | 'review' | 'error' | 'moved' | 'skill' | 'automation' | 'scheduled';

/** When an automation runs. Times of day are local to the computer, "09:00"; days are 'mon' … 'sun'; `every` is at
 * least 60 minutes. `until` draws a random moment in `[time, until]` (or `[at, until]`) for each run. */
export type Schedule =
  | {kind: 'once'; at: number; until?: number}
  | {kind: 'daily'; time: string; until?: string}
  | {kind: 'weekly'; days: string[]; time: string; until?: string}
  | {kind: 'every'; minutes: number};

/** Work a channel's lead (or a single model) is given on a schedule. The lead makes one when the person asks it in the chat. */
export type Automation = {
  id: string;
  channelId: string;
  title: string;
  /** What the lead (or the chosen model) is asked each time it runs. */
  prompt: string;
  schedule: Schedule;
  /** Umbratic's skills the lead gives the task it starts for it, or the chosen model reads. */
  skills: string[];
  /** The single model that runs this automation; null/undefined runs it through the channel's team. */
  model?: Seat | null;
  /** The DM channel id where this automation last ran; null/undefined when it last ran with the team or never ran. */
  lastChannelId?: string | null;
  /** When it runs next, in milliseconds since 1970. */
  nextRun: number;
  lastRun: number | null;
  paused: boolean;
  createdAt: number;
};

/** Who wrote a message, kept with it because a team can change later. */
/** `effort` is the reasoning effort the seat was pinned to; `speed` is the tokens a second a local model wrote at. */
export type Author = {name: string; role: Role; provider: ProviderId; model: string; effort?: string; speed?: number};

/** An image attached to a message being sent: a `data:` URL or `file://` URL. */
export type ImageAttachment = {
  uri: string;
  mediaType?: string;
};

/** An image stored with a message in Umbratic's data folder. */
export type MessageImage = {
  path: string;
  mediaType: string;
  /** The address a reply's Markdown shows it by. Absent on a picture the person attached. */
  source?: string;
  /** Intrinsic pixel width read from the image header when stored, so the box is sized before pixels load. */
  width?: number;
  /** Intrinsic pixel height read from the image header when stored. */
  height?: number;
  /** The kept video this is a still of, which `files.read` opens. `path` is empty when no still could be made. */
  video?: string;
};

export type Message = {
  id: string;
  channelId: string;
  /** Everything one request set off shares a run: the person's message, the delegation under it, and the answer. */
  runId: string;
  /** Rises by one per message in a channel. */
  seq: number;
  /** "user", an agent's handle, or "peer" for another chat's agent. */
  from: string;
  /** Agents' handles, or ["user"]. A message another chat's agent sent ("peer") is ["lead", that chat's id]. */
  to: string[];
  kind: MessageKind;
  /** Shown in the main chat. The rest is the sub-agent threads of its run. */
  main: boolean;
  body: string;
  /** Images attached to the message, kept in Umbratic's data folder. */
  images?: MessageImage[];
  verdict: 'pass' | 'fail' | null;
  /** Null when `from` is "user". */
  author: Author | null;
  /** The task whose thread it is in, or null for the main chat and what is around it. */
  thread: string | null;
  /** Milliseconds since 1970. */
  at: number;
};

/** Where a task of a channel stands. `working` lasts until the lead finishes it, after its worker reported; `waiting`
 * is a worker's question, a merge that hit conflicts, reviewer rework, or changes git would not apply; `failed` is a
 * worker's turn that failed; `paused` waits for a usage limit to reset and goes on by itself at `resumesAt`; `queued`
 * waits for a free worker seat; `reviewing` runs the reviewer in the background after freeing the worker seat. */
export type TaskStatus = 'working' | 'waiting' | 'done' | 'failed' | 'stopped' | 'paused' | 'queued' | 'reviewing';

/** Work a channel's lead handed to one worker seat, with the thread it is talked over in. */
export type Task = {
  /** Its number in the channel: "1", "2"… */
  id: string;
  channelId: string;
  /** The worker seat it is on: "worker-2". */
  handle: string;
  title: string;
  status: TaskStatus;
  /** It changes files, in a worktree of its own; else it only reads. */
  writes: boolean;
  /** What the lead asked of it: the prompt its worker was given, and what the reviewer checks it against. */
  request: string;
  /** The worker it runs on, and its model. */
  author: Author;
  /** How many messages its thread holds. */
  replies: number;
  /** The `seq` of the lead's message in the main chat it hangs under. */
  rootSeq: number;
  /** Where its changes went, once a writing task is done; null before, and for one that changed nothing. */
  landing: TaskLanding | null;
  /** When a paused task goes on by itself, in milliseconds since 1970. */
  resumesAt: number | null;
  /** Milliseconds since 1970. */
  createdAt: number;
  updatedAt: number;
};

/** One thing an agent did in a turn, as its CLI said it: the detail behind its thread. */
export type Step = {
  id: number;
  channelId: string;
  runId: string;
  handle: string;
  /** The `seq` of the channel's newest message when the turn this happened in began: the step comes after that message. */
  after: number;
  /** Something written on the way to the answer, a tool used, or what a command printed. */
  kind: 'text' | 'tool' | 'output';
  /** The words written, a few words on the tool ("Reading app.ts"), or what was printed. */
  body: string;
  /** The whole of what a tool was given, when the few words leave some out: the command, the path, the search. */
  detail: string | null;
  at: number;
  /** The id its CLI gave a tool call that started a sub-agent of the CLI's own or a command in the background, on the
   * step for that call. */
  call: string | null;
  /** On a step a CLI's own sub-agent did: the `call` that started it. */
  within: string | null;
  /** On a tool step: what kind of thing the tool did. Null on a step kept before steps said it. */
  act: StepAct | null;
  /** On a tool step: the pictures it looked at, as copies the engine keeps. Left out when there are none. */
  images?: MessageImage[];
};

/** What kind of thing a tool step did, for the line that sums up a stretch of them: "Read 9 files, ran 3 commands".
 * `agentDone` is the last step under the call that started a sub-agent of a CLI's own or a command in the background:
 * that sub-agent or command has ended. */
export type StepAct = 'read' | 'edit' | 'run' | 'search' | 'web' | 'agent' | 'agentDone' | 'taskAdded' | 'taskStarted' | 'taskCompleted' | 'other';

/** What an agent is doing right now. Not kept: it is sent as it changes and with "channels.open". */
export type Activity = {
  channelId: string;
  handle: string;
  working: boolean;
  /** A few words: "Thinking", "Writing", "Working", or what a turn that only waits for what it left in the background
   * waits for: "Waiting for: Watch the release". Empty when idle. */
  note: string;
  /** Who is at work, for an agent with no seat on the team: a subagent, which no message names until it reports. */
  author?: Author | null;
  /** Live tokens-per-second speed when running on a local model. */
  speed?: number;
};

export type BrowseEntry = {name: string; path: string; folder: boolean};
export type Browse = {path: string; parent: string | null; entries: BrowseEntry[]};

/** One file read from a channel's folder for the in-app file viewer. */
/** A file or folder in a channel's folder that `files.find` found, its path relative to the folder.
 * For an extra folder attached to the chat, `path` is absolute and `root` names that folder. */
export type FoundKind = 'file' | 'folder';
export type Found = {path: string; folder: boolean; root?: string};

/** What `channels.git` finds of the branch a chat's model works on, read with local git commands only. */
export type GitState = {
  /** The branch checked out where the model works: the chat's folder, or the chat's own worktree. */
  branch: string;
  /** The branch its work goes into: for a chat in a worktree of its own, the branch the person's folder is on (as its
   * landing card has it); otherwise the repository's default branch. Null when unknown or when it is `branch`. */
  base: string | null;
  /** There are changes not yet committed, untracked files included. */
  dirty: boolean;
  /** Commits on `branch` that no remote-tracking branch has: not yet pushed. 0 without a remote. */
  ahead: number;
  /** Commits on `branch` that `base` lacks. 0 without a base. */
  unmerged: number;
  /** The repository has a remote to push to. */
  remote: boolean;
};

/** A page, document or picture an agent kept for the person, in its project. */
export type Artifact = {id: string; projectId: string; channelId: string; title: string; path: string; provider: ProviderId | null; createdAt: number; updatedAt: number};
/** An artifact on the person's Claude account. `page` is a web page, which can be shown here. */
export type ClaudeArtifact = {title: string; url: string; updatedAt: string; page: boolean; kind: string};
/** The Claude account's artifacts as last listed; `at` is null when they never were. */
export type ClaudeArtifacts = {at: number | null; items: ClaudeArtifact[]};

export type FileView = {
  path: string;
  relativePath: string;
  name: string;
  content: string;
  lines: number;
  truncated: boolean;
  binary: boolean;
  size: number;
  /** How to show a file that is not text: a PDF, a picture or an Office file. */
  document?: DocumentView;
};

export type PageSize = {width: number; height: number};
export type DocumentSection = {title: string | null; blocks: DocumentBlock[]};
export type DocumentBlock = {kind: 'heading' | 'text' | 'item' | 'table' | 'image'; level?: number; text?: string; rows?: string[][]; url?: string};
/** `pdf` has pages, drawn one at a time by `files.page`; `image` has a `url`; a `video`'s bytes come from `files.part`; `slides`, `document` and `sheets` hold
 * the content read from the file; `none` says why in `message`. */
export type DocumentView = {
  kind: 'pdf' | 'image' | 'video' | 'slides' | 'document' | 'sheets' | 'none';
  pages?: PageSize[];
  pageTotal?: number;
  url?: string;
  sections?: DocumentSection[];
  cut?: boolean;
  message?: string;
};
export type PageImage = {url: string; width: number; height: number};
/** A piece of a video, in base64; empty past its end. */
export type FilePart = {data: string};

/** Every request: its params and its result. A change to what the snapshot holds is also sent as a `snapshot` event. */
export type FeedbackKind = 'bug' | 'idea' | 'feedback';

export type Methods = {
  /** With `fast`, returns immediately using cached CLI status while startup CLI detection finishes in the background. */
  'snapshot': {params: {fast?: boolean}; result: Snapshot};
  /** Looks for the CLIs again. With `updates`, also asks their makers for the newest versions. */
  'providers.refresh': {params: {updates?: boolean}; result: Snapshot};
  /** Runs the maker's installer. Progress arrives in snapshots (`busy`, then `installed` or `error`). */
  'providers.install': {params: {provider: ProviderId}; result: null};
  /** Runs the CLI's own update. Progress arrives in snapshots (`busy`, then `version` or `error`). */
  'providers.update': {params: {provider: ProviderId}; result: null};
  /** Starts the CLI's own sign-in. Progress arrives in snapshots (`busy`, `link`, `needsCode`, `signInCode`, `signedIn`, `error`). */
  'providers.signIn': {params: {provider: ProviderId}; result: null};
  /** Sends an authentication code from the browser to a CLI waiting for it during sign-in. */
  'providers.submitCode': {params: {provider: ProviderId; code: string}; result: null};
  /** Signs out with the CLI's own command. How it went arrives in snapshots (`busy`, then `signedIn` or `error`). */
  'providers.signOut': {params: {provider: ProviderId}; result: null};
  /** Asks the CLI for its account and its usage limits again, at most once a minute. What it says arrives in
   * snapshots (`account`, `limits`). */
  'providers.limits': {params: {provider: ProviderId}; result: null};
  /** Stops what the engine is doing with a CLI: an install, an update, a sign-in or a sign-out. */
  'providers.cancel': {params: {provider: ProviderId}; result: null};
  /** The local models and where each stands. The models folder is looked at again: a GGUF put there is listed. */
  'local.list': {params: {}; result: LocalModels};
  /** Brings a GGUF file into the models folder, with the other parts of a split one beside it: a clone on the same
   * APFS volume, else a copy that arrives as `local` events and `local.cancel` stops. Refused at once for a file that
   * is no model. */
  'local.import': {params: {path: string}; result: LocalModels};
  /** Downloads a model, and the engine first if it is not here yet; the only time local models use the network. How
   * it goes arrives as `local` events. Refused on a computer that cannot run it. Goes on from what an earlier
   * download left. */
  'local.download': {params: {id: string}; result: LocalModels};
  /** Stops a download. What it fetched stays, and the next download goes on from it. */
  'local.cancel': {params: {id: string}; result: LocalModels};
  /** Removes a model from this computer, stopping its download or its server; one brought, with its file. Refused
   * while a turn uses it. */
  'local.remove': {params: {id: string}; result: LocalModels};
  /** Stops the server of a model that is loaded (or, without `id`, the running inference engine), freeing its memory. */
  'local.unload': {params: {id?: string}; result: LocalModels};
  /** Asks the engine's makers for their newest release. What they say arrives as a `local` event. */
  'local.checkEngine': {params: {}; result: LocalModels};
  /** Brings the engine up to the newest release its makers publish: downloaded, checked against the SHA-256 they say
   * of it, and used from then on. How it goes arrives as `local` events. Refused while a model downloads. */
  'local.updateEngine': {params: {}; result: LocalModels};
  /** Goes back to the engine's version Umbratic comes with. Refused while a turn uses a local model. */
  'local.resetEngine': {params: {}; result: LocalModels};
  /** Turns dictation with a model on: fetches the model, and llama.cpp first where it is not here. How it goes
   * arrives as `local` events, in `dictation`. */
  'dictation.download': {params: {}; result: LocalModels};
  /** Turns dictation with the model off: its download, its server and a dictation that is going stop, and its files
   * leave this computer. */
  'dictation.remove': {params: {}; result: LocalModels};
  /** Opens the microphone and writes what it hears with the model, and gives the dictation's number. The words so
   * far arrive as `dictation` events with it. One dictation goes at a time: one that is going is ended first, which
   * a `dictation` event says. Refused when the model is not here, or there is no microphone. */
  'dictation.start': {params: {}; result: {id: number}};
  /** Closes the microphone of that dictation, and gives all that was said once the last of it is written. Empty
   * when it is not the one going. */
  'dictation.stop': {params: {id: number}; result: {text: string}};
  /** Lists microphone input devices on this computer for local dictation. */
  'dictation.devices': {params: {}; result: DictationDevice[]};
  /** Runs a shell command from a code block in a channel's folder; output and exit arrive as `shell` events. */
  'shell.run': {params: {channelId: string; command: string; lang?: string}; result: {id: string}};
  /** Writes text to the stdin of a running shell command. */
  'shell.write': {params: {id: string; text: string}; result: null};
  /** Stops a running shell command and its process group. */
  'shell.stop': {params: {id: string}; result: null};
  /** Transcribes a base64-encoded WAV recording using the local dictation model, cut where it is quiet into pieces
   * the model takes at once. A phone of an older Umbratic sends its recording whole this way. */
  'dictation.transcribe': {params: {audio: string}; result: {text: string}};
  /** The next piece of a phone's dictation, written by the local dictation model as it is said: `audio` is base64
   * 16-bit little-endian samples, one channel at 16 kHz; no `id` starts one; `end` is the last piece, answered once
   * all of it is written. Answered with the words so far, `done` once it is over. */
  'dictation.feed': {params: {id?: number | null; audio: string; end?: boolean}; result: Dictated};
  /**
   * The CLI's plugins, connectors and skills as it last listed them, at once: the engine asks every CLI as it starts
   * and every five hours. With `refresh` (a manual refresh), or if the CLI has listed nothing yet, the CLI is asked
   * again; otherwise the cached lists are returned immediately without starting a scan on every page open. For a
   * refresh it brings its marketplaces up to date, and a CLI whose marketplaces offer nothing because it knows none
   * yet is given its maker's own.
   */
  'providers.extensions': {params: {provider: ProviderId; refresh?: boolean}; result: Extensions};
  /**
   * The first `most` plugins that match what was typed, among all the CLI last listed: the installed ones, then the
   * best matches in the CLI's own order. With nothing typed they all match, which is how the page shows more of them.
   */
  'providers.plugins': {params: {provider: ProviderId; query: string; most: number}; result: Plugin[]};
  /** Makes one change with the CLI's own command, and answers with the lists as they are after it. */
  'providers.extend': {params: Extend; result: Extensions};
  /** Downloads Chromium for Browser access. Progress arrives in snapshots (`browser.download`, then
   * `browser.downloaded` or `browser.download.error`). */
  'browser.download': {params: {}; result: null};
  /** Changes the settings named and keeps the others. */
  'settings.set': {params: Partial<Settings>; result: Settings};
  /** Wipes old projects, chats, skills, environments, and backups, compacts SQLite, and starts fresh with Default. */
  'app.reset': {params: Record<string, never>; result: Project};
  /** Keeps the team for one channel (when `channelId` is given) or the global default team. A run at work goes on with the team it started with. */
  'team.set': {params: TeamSetup & {channelId?: string}; result: Team};
  /** Lists a directory, folders first. No path: the home directory. `files` also lists files. */
  'browse': {params: {path?: string; files?: boolean}; result: Browse};
  /** Reads a file in a channel's folder, or in its team's worktree once it has one, for the in-app file viewer. */
  'files.read': {params: {channelId: string; path: string}; result: FileView};
  /** Page `page`, from 0, of a PDF or of the PDF a document converts to, about `width` pixels wide. */
  'files.page': {params: {channelId: string; path: string; page: number; width: number}; result: PageImage};
  /** The piece of a video that starts at `offset`, for the file viewer to play. */
  'files.part': {params: {channelId: string; path: string; offset: number}; result: FilePart};
  /** The files and folders of a channel's folder (and extra folders) that `query` names best, at most `most`, best first.
   * When `kind` is given and `query` is empty, returns the most recent files or shallowest folders. */
  'files.find': {params: {channelId: string; query: string; most: number; kind?: FoundKind}; result: Found[]};
  /** The git branch a chat's model works on. Null without a folder of the person's, outside a repository, before a
   * chat in a worktree of its own has one, or on any error. */
  'channels.git': {params: {id: string}; result: GitState | null};
  /** Reads the markdown body of a single skill or command file of a CLI's own, on demand. */
  'skills.read': {params: {path: string}; result: string};
  'artifacts.list': {params: {projectId: string}; result: Artifact[]};
  'artifacts.read': {params: {path: string}; result: FileView};
  /** Pre-rendered preview thumbnail of an artifact as a data URL, or null when unavailable. */
  'artifacts.preview': {params: {path: string; dark: boolean}; result: string | null};
  'artifacts.remove': {params: {projectId: string; id: string}; result: null};
  /** The Claude account's artifacts as last listed, or asked anew through Claude Code, which takes some seconds. */
  'artifacts.claude': {params: {refresh: boolean}; result: ClaudeArtifacts};
  /** A page of the Claude account; `version` is its `updatedAt`: each is fetched once. */
  'artifacts.claudeRead': {params: {url: string; version: string}; result: FileView};
  /** Pre-rendered preview thumbnail of a Claude account page as a data URL, or null when unavailable. */
  'artifacts.claudePreview': {params: {url: string; version: string; dark: boolean}; result: string | null};
  'skills.list': {params: Record<string, never>; result: UmbraticSkill[]};
  'skills.get': {params: {name: string}; result: SkillText};
  'skills.save': {params: {name: string; description: string; body: string}; result: SkillText};
  'skills.remove': {params: {name: string}; result: boolean};
  /** What the Board shows: every channel's tasks that are not over, and those over in the last 7 days. The `task`
   * event keeps it current. */
  'board': {params: {}; result: {tasks: Task[]}};
  /** Every channel's automations. The `automations` event keeps them current. */
  'automations.list': {params: {}; result: Automation[]};
  /** Pauses, resumes or edits one. A new schedule, or one resumed, runs next from now. */
  'automations.set': {params: {id: string; paused?: boolean; schedule?: Schedule; prompt?: string; title?: string; model?: Seat | null}; result: Automation};
  'automations.remove': {params: {id: string}; result: null};
  /** Runs it now; its schedule stays as it is. */
  'automations.run': {params: {id: string}; result: null};
  /** A project on a folder of this computer, or on none. `extraFolders` are kept once each, and none that is `folder`.
   * Without `seed` the engine draws one. `picture` is the path of a picture file, which is copied. */
  'projects.create': {params: {name: string; folder?: string | null; extraFolders?: string[]; seed?: string; picture?: string | null}; result: Project};
  /** Changes what is named and keeps the rest. Its folders are for new chats: those it has keep theirs. `picture` is the
   * path of another picture file, or null for the generated one. */
  'projects.update': {params: {id: string; name?: string; folder?: string | null; extraFolders?: string[]; seed?: string; picture?: string | null; notes?: string}; result: Project};
  /** A picture file as a `data:` URL, to see it before the project keeps it. */
  'projects.readPicture': {params: {path: string}; result: string};
  /** Takes it off with all its chats, as `channels.remove` does each. Nothing in the person's folders is touched. */
  'projects.remove': {params: {id: string}; result: null};
  /** Puts the projects in this order; one not named goes after them, by age. */
  'projects.reorder': {params: {ids: string[]}; result: null};
  /** A new chat with a lead in a project, named "New chat" until its first message names it: on the project's folders,
   * with the team of the project's newest chat, or the default team in its first. One that is still empty is given again. */
  'channels.create': {params: {projectId: string}; result: Channel};
  'channels.rename': {params: {id: string; name: string}; result: null};
  /** Takes it off the list with its chat, its worktrees and its scratch folder. Nothing in the person's folder is touched. */
  'channels.remove': {params: {id: string}; result: null};
  /** Moves a chat to an absolute folder on this computer, or to a scratch folder with null; its agents start over
   * there. A direct chat keeps its `folder` once it has a message. `extraFolders` replace the ones it had, at any time
   * and without starting over; left out, it keeps them. */
  /** Whether what a usage limit pauses here goes on by itself; turned on, what is due goes on at once. */
  'channels.autoContinue': {params: {id: string; on: boolean}; result: null};
  /** What a usage limit paused here goes on now. */
  'channels.continue': {params: {id: string}; result: null};
  'channels.setFolder': {params: {id: string; folder: string | null; extraFolders?: string[]}; result: Channel};
  /** Applies, pushes, or keeps separate a channel's branch changes in plain English. */
  'channels.land': {params: {id: string; action: LandingAction}; result: Channel};
  /** Saves or clears a channel's unsent composer draft without broadcasting a snapshot. */
  'channels.setDraft': {params: {id: string; body: string}; result: null};
  /** Saves a channel's unsent composer images, each kept as a `data:` URL; an empty list clears them. No snapshot. */
  'channels.setDraftImages': {params: {id: string; images: ImageAttachment[]}; result: null};
  /** A channel's saved unsent composer images, as `data:` URLs. */
  'channels.draftImages': {params: {id: string}; result: ImageAttachment[]};
  /** Compacts the lead's CLI session using its CLI's own compaction command. */
  'channels.compact': {params: {id: string}; result: ContextUsage};
  /** Its chat, oldest first, with its tasks' threads, what its agents are doing, its tasks, and optionally the `last`
   * tool each of them used. With `limit`, returns at most that many newest messages and sets `hasMore` when earlier
   * ones remain (`channels.earlier` pages them). Marks it read, and makes it `current` unless `setCurrent` is false
   * (e.g. a secondary split pane). */
  'channels.open': {
    params: {id: string; includeLast?: boolean; setCurrent?: boolean; afterSeq?: number; limit?: number};
    result: {messages: Message[]; hasMore: boolean; activity: Activity[]; last: Step[]; tasks: Task[]};
  };
  /** Earlier messages of a channel before `beforeSeq`, oldest first, and whether older ones still remain. */
  'channels.earlier': {
    params: {id: string; beforeSeq: number; limit?: number};
    result: {messages: Message[]; hasMore: boolean};
  };
  /** Marks it read, for replies that arrive while it is on screen. */
  'channels.read': {params: {id: string}; result: null};
  /** A new direct chat in a project, on its folders, named "New chat" until its first message names it. Without a model:
   * with that of the project's newest direct chat, else of the newest one anywhere, else the first signed-in CLI's
   * default. One that is still empty is given again, on the model asked for. */
  'dms.create': {params: {projectId: string; provider?: ProviderId; model?: string; effort?: string; fast?: boolean}; result: Channel};
  /** Puts a direct chat on another model. Only before its first message. */
  'dms.setModel': {params: {id: string; provider: ProviderId; model: string; effort?: string; fast?: boolean}; result: Channel};
  /** Archives the chats named, of either kind: each is kept with everything in it, off the lists, the dots and the Board. */
  'dms.archive': {params: {ids: string[]}; result: null};
  /** Brings archived chats back. */
  'dms.unarchive': {params: {ids: string[]}; result: null};
  /** Works in the folder itself or in a worktree of its own. Only before the chat's first message. */
  'dms.setWorkspace': {params: {id: string; worktree: boolean}; result: Channel};
  /** Changes a DM's effort or fast mode; the chat goes on in the same session. */
  'dms.setEffort': {params: {id: string; effort?: string; fast?: boolean}; result: Channel};
  /** Everything one agent did in a run, oldest first. Optional `limit` and `beforeId` fetch the newest page cleanly. */
  'steps': {params: {channelId: string; runId: string; handle: string; limit?: number; beforeId?: number}; result: Step[]};
  /** Subscribes this window to live `step` events for the agent logs it has open, and to none of them with no targets. */
  'steps.watch': {params: {targets?: {channelId: string; runId: string; handle: string}[]}; result: null};
  /** Subscribes this connection to live `stream` events for one channel (or none when `channelId` is null),
   * optionally receiving UTF-16 incremental deltas when `delta` is true. Replays active streams of that channel whole. */
  'streams.watch': {params: {channelId: string | null; delta?: boolean}; result: null};
  /** Currently open headless browser sessions driven by running agents, oldest first. */
  'browser.list': {params: {}; result: BrowserSession[]};
  /** Subscribes this window to live `browserframe` events for one browser session, or stops watching when `id` is null.
   * Asked again with the same id once a frame is shown: the next one comes only then. */
  'browser.watch': {params: {id?: string | null}; result: null};
  /** Currently open background computer-use window sessions, oldest first. */
  'computer.list': {params: {}; result: ComputerSession[]};
  /** Subscribes this window to live `computerframe` events for one computer-use session, or stops watching when `id` is null.
   * Asked again with the same id once a frame is shown, as `browser.watch` is. */
  'computer.watch': {params: {id?: string | null}; result: null};
  /** The person writes in a channel: to its lead, whoever the message names. With `threadId`, in a task's thread: its
   * worker reads it, and the lead hears of it. `queue` decides for this one message what Queue messages decides
   * while the team works (true: it waits for the run's answer; false: it steers the run); absent, the setting does. */
  'send': {params: {channelId: string; body: string; images?: ImageAttachment[]; threadId?: string; queue?: boolean}; result: Message};
  /** The person's messages that wait for the lead's next turn go to it now. */
  'send.now': {params: {channelId: string}; result: null};
  /** Removes one queued user message before the lead reads it and returns its original body. */
  'send.cancel': {params: {channelId: string; messageId?: string}; result: string | null};
  /** The person's answer to what an agent's CLI asks (`Channel.asking`): it may use the tool, or it goes on without. */
  'channels.allow': {
    params: {
      channelId: string;
      id: string;
      allow: boolean;
      /** Keep an "Always allow" rule when allowed and offered on the question. Ignored from phones. */
      always?: boolean;
      /** For an Asking with questions: each question's text → the chosen label, labels joined with ", ", or the person's own words. */
      answers?: Record<string, string>;
    };
    result: null;
  };
  /** Kept "Always allow" rules, newest first. */
  'approvals.list': {params: {}; result: Approval[]};
  /** Removes a kept "Always allow" rule and answers with the remaining list, newest first. */
  'approvals.remove': {params: {id: string}; result: Approval[]};
  /** Reads a stored message image as a `data:` URL (for hosts that cannot load `file://` paths). When `maxPx` is given,
   * the engine may return a downscaled thumbnail fitting within `maxPx` on its longer side. */
  'images.read': {params: {path: string; maxPx?: number}; result: string};
  'tasks.apply': {params: {channelId: string; taskId: string}; result: Task};
  'tasks.undo': {params: {channelId: string; taskId: string}; result: Task};
  'tasks.push': {params: {channelId: string; taskId: string}; result: Task};
  'tasks.openPr': {params: {channelId: string; taskId: string}; result: Task};
  'tasks.diff': {params: {channelId: string; taskId: string}; result: string};
  /** Stops the agents' work in a channel: its lead and every task. With `taskId`, only that task, and the lead hears of it. */
  'stop': {params: {channelId: string; taskId?: string}; result: null};
  /** The logs folder, and the end of its logs with the home folder written `~`. For the window on this computer alone. */
  'logs.read': {params: {}; result: {path: string; text: string}};
  /** Keeps where this computer's updater stands, for a paired computer to see (`updatestate`). For the window on this
   * computer alone: the updater is its host's. */
  'updates.report': {params: {state: UpdateSnapshot | null}; result: {}};
  /** Where this computer's updater stands, as its window last said; null when no window has said. */
  'updates.get': {params: {}; result: UpdateSnapshot | null};
  /** Asks this computer's window to check, download, restart to update, or open the release (`updateasked`). Rejects
   * when no window has said it has an updater. */
  'updates.ask': {params: {do: UpdateStep}; result: {}};
  /** Seals a report on this computer and sends it to feedback.umbratic.ai (feedback/README.md). Rejects with a sentence to show. */
  'feedback.send': {params: {kind: FeedbackKind; message: string; logs: boolean}; result: null};
  /** Remote control, for the window on this computer alone: each answers with the whole state. */
  'remote.get': {params: {}; result: Remote};
  /** Turns remote on, or off: off closes every connection at once, and phones stay paired. */
  'remote.set': {params: {on: boolean}; result: Remote};
  /** Uses Tailscale: phones reach this computer on its Tailscale address, and it serves as the relay. */
  'remote.tailscale': {params: {}; result: Remote};
  /** Uses a relay the person deployed, kept once it answers this computer. */
  'remote.relay': {params: {origin: string}; result: Remote};
  /** Removes every phone, then forgets the relay, of either kind. */
  'remote.forget': {params: {}; result: Remote};
  /** Starts pairing a phone: `pairing` holds the QR and its link for at most a day, until a device takes it.
   * Asked again while it lasts, the same pairing is shown. */
  'remote.pair': {params: {}; result: Remote};
  /** Forgets a phone on this computer, then tells the relay. */
  'remote.revoke': {params: {id: string}; result: Remote};
  /** The other computers this one reaches, for the window on this computer alone: each answers with the whole list, in
   * the order they were added. */
  'environments.list': {params: {}; result: Environment[]};
  /** Its id is the pairing's `pairingId`; adding the same one again replaces it. With no name, the relay's host. With
   * `ssh` in place of a pairing, a server over SSH, with an id of its own and, with no name, its host. */
  'environments.add': {params: {name: string; pairing?: unknown; ssh?: string; identity?: string}; result: Environment[]};
  /** Rejects for an id that is not there, or a pairing with another `pairingId`. */
  'environments.update': {params: {id: string; name?: string; pairing?: unknown; clis?: ProviderId[]}; result: Environment[]};
  'environments.remove': {params: {id: string}; result: Environment[]};
  /** Resolves a Tailscale IPv4 or MagicDNS hostname to its `100.64.0.0/10` IPv4 (null if not found). */
  'environments.resolve': {params: {host: string}; result: {ip: string | null}};
  /** Sets up the server over SSH (installs and starts Umbratic there as needed) and opens a tunnel to its engine: how
   * the window reaches it, as it reaches this computer's engine. Answers at once while the tunnel is open. */
  'environments.connect': {params: {id: string}; result: {url: string; key: string; version?: string}};
  /** Re-runs setup for a server over SSH at this computer's version and opens a fresh tunnel to it. */
  'environments.serverUpdate': {params: {id: string}; result: {url: string; key: string; version?: string}};
  /** Closes the tunnel to a server over SSH; its engine and agents go on there. */
  'environments.disconnect': {params: {id: string}; result: {}};
  /** Answers a `serverprompt` question: what the person typed, `yes` to trust a server, or null for Cancel. */
  'environments.answer': {params: {id: string; answer: string | null; remember?: boolean}; result: {waiting: boolean}};
};

export type Events = {
  snapshot: Snapshot;
  /** Targeted update for a single channel (name, folder, workspace, model or unread state) without re-sending the
   * entire snapshot. */
  channel: Channel;
  /** Targeted update when settings change. */
  settings: Settings;
  message: Message;
  /** One queued user message was cancelled before the lead read it and removed from chat. */
  messageremoved: {channelId: string; messageId: string};
  activity: Activity;
  /** Live context window usage update for a channel's lead session. */
  context: {channelId: string; context: ContextUsage};
  /** In any channel; the interface keeps each agent's last tool, and those of the agent whose log is open. */
  step: Step;
  /** What a CLI lists now, asked behind its page. Not sent for a listing that a change has overtaken. */
  extensions: Extensions;
  /** A task as it is now: started, changed status, or a new message in its thread. To every window. */
  task: Task;
  /** Every automation as it is now, after one was made, changed, ran or removed. */
  automations: Automation[];
  skills: UmbraticSkill[];
  /** A project's artifacts changed. */
  artifacts: {projectId: string};
  /** Kept "Always allow" rules changed. */
  approvals: null;
  /** The local models, whenever one's state changes, and as a download goes, at most twice a second. */
  local: LocalModels;
  /** What the dictation that is going has written so far, as it grows; and with `done`, all of it as it ends. */
  dictation: Dictated;
  /** Currently open headless browser sessions whenever one opens, navigates or closes. */
  browsers: BrowserSession[];
  /** One live JPEG frame from the browser session this window is watching via `browser.watch`. */
  browserframe: BrowserFrame;
  /** Currently open background computer-use window sessions whenever one opens, updates or closes. */
  computers: ComputerSession[];
  /** One live JPEG frame from the computer-use window session this window is watching via `computer.watch`. */
  computerframe: ComputerFrame;
  /** Live output chunk or exit status from a command started via `shell.run`. */
  shell: ShellEvent;
  /** Ephemeral live streaming response text from an agent while it writes (empty string clears it). */
  stream: {channelId: string; handle: string; text: string};
  /** Remote control's whole state, whenever it changes. To the windows on this computer only. */
  remote: Remote;
  /** The other computers this one reaches, whenever the list changes. To the windows on this computer only. */
  environments: Environment[];
  /** A question `ssh` asks while it reaches a server, or that one is closed (unanswered in time). To this computer's
   * windows only. */
  serverprompt: ServerQuestion | {id: string; closed: true};
  /** Where this computer's updater stands, whenever its window says. */
  updatestate: UpdateSnapshot | null;
  /** A paired computer asked this computer's updater to take a step. To this computer's windows only. */
  updateasked: {do: UpdateStep};
};

/** A step of updating Umbratic, as Settings › Updates & about takes it. */
export type UpdateStep = 'check' | 'prepare' | 'restart' | 'open';

export type ShellEvent = {id: string; output?: string; exit?: number | null};

export type Request<M extends keyof Methods = keyof Methods> = {id: number; method: M; params: Methods[M]['params']};
export type Response = {id: number; ok: true; result: unknown} | {id: number; ok: false; error: string};
export type EngineEvent = {[E in keyof Events]: {event: E; data: Events[E]}}[keyof Events] | {event: 'behind'; data: null};
