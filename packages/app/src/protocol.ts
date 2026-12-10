/**
 * The contract between the interface and the engine (`crates/umbratic-engine/src/model.rs` holds the same shapes).
 *
 * One WebSocket on this computer, `ws://127.0.0.1:<port>/ws`. The host starts the engine, reads its address and the
 * 256-bit key of this launch from the engine's first line, and hands both to the interface. Nothing readable crosses
 * the socket, and a program without the key can neither read it nor say anything on it (`link.ts`, `link.rs`):
 *
 * 1. The interface opens with    {"umbratic": 1, "salt": "<32 random bytes, hex>"}
 * 2. The engine answers          {"umbratic": 1, "salt": "<32 random bytes, hex>"}
 * 3. Both derive two keys with HKDF-SHA256 from the launch's key, salted with the interface's bytes followed by the
 *    engine's: "umbratic interface" names the key for what the interface sends, "umbratic engine" the engine's.
 * 4. Every later frame is text: the hex of AES-256-GCM output (ciphertext, then the 16-byte tag) under that
 *    direction's key, with the 12-byte nonce 0x00000000 followed by the frame's number in that direction, from 0,
 *    as 8 bytes, highest first. A frame that does not open ends the connection.
 *
 * Inside the frames, JSON written in ASCII (other characters as \uXXXX):
 *
 * The interface asks:   {"id": 7, "method": "send", "params": {...}}
 * The engine answers:   {"id": 7, "ok": true, "result": ...}   or   {"id": 7, "ok": false, "error": "What went wrong."}
 * The engine also says, to every window that has asked for something:   {"event": "snapshot" | "message" | "activity", "data": ...}
 * and {"event": "behind", "data": null} to a window that missed events: it asks for the snapshot and its chat again.
 */

export type ProviderId = 'claude' | 'codex' | 'antigravity' | 'grok';

/** Something a CLI can run. `efforts` are the reasoning efforts it takes, lowest first; empty when it has none to choose. */
export type Model = {id: string; label: string; efforts: string[]; contextWindow?: number};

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
  /** The product that is connected: "Claude Code", "Codex", "Antigravity", "Grok Build". */
  name: string;
  /** What an agent it runs is called in a chat: "Claude", "Codex", "Antigravity", "Grok". */
  agent: string;
  /** The command: "claude", "codex", "agy", "grok". */
  cli: string;
  installed: boolean;
  /** The installed version's number: "2.1.337". */
  version: string | null;
  /** A newer version than the installed one, when the last look for updates found one. */
  newer: string | null;
  signedIn: boolean;
  /** True once this CLI has ever been connected on this computer, so a disconnected CLI stays easy to spot and reconnect. */
  wasConnected: boolean;
  /** What it can run, its default first. Empty until it is installed. */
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

/** A place on a team, as the person chooses it. `model` and `effort` are "default" when left to the CLI. */
export type Seat = {provider: ProviderId; model: string; effort: string};

/** How fast an automatic team works: the reasoning effort of every seat. */
export type Speed = 'fast' | 'balanced' | 'thorough';

/**
 * A team the engine seats itself. A role is on the CLI chosen for it here while that one is signed in, and else on
 * the one the engine finds best for it; the model is the engine's choice either way.
 */
export type Auto = {lead: ProviderId | null; workers: ProviderId | null; reviewer: ProviderId | null; speed: Speed};

export type TeamMode = 'auto' | 'custom' | 'direct';

/**
 * What "workstreams.setTeam" takes. The seats are read only when the team is the person's own before and after: an
 * automatic team keeps the seats it had, and has them again once `auto` is null.
 */
export type TeamChoice = {lead: Seat; workers: Seat[]; reviewer: Seat | null; access: Access; auto: Auto | null; mode?: TeamMode | null};

export type Agent = Seat & {
  /** What follows the @: "lead", "worker-1", "worker-2", "reviewer". */
  handle: string;
  role: Role;
  /** The provider's `agent` name. */
  name: string;
};

/** Previously customized seats carried on an automatic team so switching back to Custom previews them at once. */
export type SavedSeats = {lead: Seat; workers: Seat[]; reviewer: Seat | null};

/**
 * The lead first, then the workers in order, then the reviewer when there is one. Only the person sees who sits where:
 * the agents are told each other's handles and nothing of the CLI, model or effort behind one.
 */
export type Team = {
  /** The seats as they work now. On an automatic team they are the engine's choice, with as many workers as
   * Settings allows, of whom the lead starts as many as a request needs. */
  agents: Agent[];
  access: Access;
  /** Set while the team is automatic. */
  auto: Auto | null;
  mode: TeamMode;
  /** Set while the team is automatic and this workstream has already used Custom: the seats Custom will restore. */
  saved?: SavedSeats | null;
};

/** A folder on disk the agents work in. */
export type Folder = {id: string; name: string; path: string};

/** Live context window usage of a workstream's lead CLI session. */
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

export type LandingMode = 'ask' | 'applyLocal' | 'applyAndPush';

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

/** A channel inside a folder: one chat with one team. */
export type Workstream = {
  id: string;
  folderId: string;
  name: string;
  team: Team;
  /** Team change queued while a run is active, shown in the picker and applied once the current turn ends. */
  pendingTeam?: Team | null;
  /** Its team is at work now. */
  working: boolean;
  /** Replies to the person that have not been looked at. */
  unread: number;
  /**
   * Why it waits on the person, read from the lead's latest reply to them and cleared when they write back:
   * `question` when the reply ends with a question and its choices, `stopped` when the run ended with an error.
   */
  waiting: 'question' | 'stopped' | null;
  /** When the lead last replied to the person, in milliseconds since 1970. */
  repliedAt: number | null;
  /** Live context usage of the lead's CLI session, kept in memory. */
  context?: ContextUsage | null;
  /** Pending or completed end-of-task landing card for branch changes. */
  landing?: Landing | null;
};

export type Theme = 'system' | 'light' | 'dark';

export type ReviewCadence = 'completion' | 'perWorker' | 'off';

/** Browser access through Playwright MCP: globally and for each CLI individually. */
export type BrowserSettings = {
  enabled: boolean;
  claude: boolean;
  codex: boolean;
  antigravity: boolean;
  grok: boolean;
};

/** What the person set in Settings. The engine keeps it with everything else. */
export type Settings = {
  theme: Theme;
  /** Enter sends and Shift+Enter starts a line; off, Enter starts a line and Mod+Enter sends. */
  sendWithEnter: boolean;
  /** How often the reviewer may send a worker's result back before the lead gets it unverified: 1 to 5. */
  reviewRounds: number;
  /** The most workers a team has, 1 to 8. Lowering it shortens every team with more workers to its first ones. */
  maxWorkers: number;
  /** The access the team of a new folder starts with. */
  access: Access;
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
  /** Saved width of the workstreams beside the folders, 200 to 400; null uses the default. */
  sidebarWidth: number | null;
  /** Show the lead's context ring in the chat's corner. */
  showContext: boolean;
  /** Prevent idle system sleep while Umbratic is open. */
  keepAwake: boolean;
  /** Browser access through Playwright MCP, globally and per CLI. */
  browser: BrowserSettings;
  /** Isolate workstreams and parallel workers in per-seat git worktrees. */
  worktrees: boolean;
  /** Relative paths or patterns of small local ignored files copied into fresh worktrees. */
  copyIgnored: string[];
  /** When the reviewer runs: once at completion, after each worker task, or off. */
  reviewCadence: ReviewCadence;
  /** How isolated workstream changes are landed when a run finishes. */
  landingMode: LandingMode;
  /** Unlocks custom teams, access controls, context ring, and workspace settings. */
  expert: boolean;
  /** Starts a fresh background CLI session when beginning an unrelated task in Team mode. */
  autoNewTopic: boolean;
  /** Also auto-resets background CLI sessions on unrelated tasks in Direct mode. */
  autoNewTopicDirect: boolean;
  /** On Direct, the first message after switching models carries a summary of the chat so far. */
  bringChatOnSwitch: boolean;
  /** What is written while the team works waits for the run's answer, instead of steering it. */
  queueMessages: boolean;
  /** The effort last chosen for a model on Direct, by `provider/model`: what `@` offers that model at. */
  efforts: Record<string, string>;
};

export type Snapshot = {
  providers: Provider[];
  folders: Folder[];
  workstreams: Workstream[];
  /** The workstream last opened, if it still exists. */
  current: string | null;
  settings: Settings;
  /** Saved unsent composer drafts keyed by workstream id (only non-empty drafts). */
  drafts: Record<string, string>;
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
 * - `report`: what a worker did (`to` is the reviewer when the team has one, otherwise whoever asked).
 * - `review`: the reviewer's verdict on a report (`to` is the worker, `verdict` is set).
 * - `error`: a turn that could not run or failed.
 */
export type MessageKind = 'message' | 'task' | 'report' | 'review' | 'error';

/** Who wrote a message, kept with it because a team can change later. */
export type Author = {name: string; role: Role; provider: ProviderId; model: string};

/** An image attached to a message being sent: a `data:` URL or `file://` URL. */
export type ImageAttachment = {
  uri: string;
  mediaType?: string;
};

/** An image stored with a message in Umbratic's data folder. */
export type MessageImage = {
  path: string;
  mediaType: string;
};

export type Message = {
  id: string;
  workstreamId: string;
  /** Everything one request set off shares a run: the person's message, the delegation under it, and the answer. */
  runId: string;
  /** Rises by one per message in a workstream. */
  seq: number;
  /** "user" or an agent's handle. */
  from: string;
  /** Agents' handles, or ["user"]. */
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
  /** Milliseconds since 1970. */
  at: number;
};

/** One thing an agent did in a turn, as its CLI said it: the detail behind its thread. */
export type Step = {
  id: number;
  workstreamId: string;
  runId: string;
  handle: string;
  /** The `seq` of the workstream's newest message when the turn this happened in began: the step comes after that message. */
  after: number;
  /** Something written on the way to the answer, a tool used, or what a command printed. */
  kind: 'text' | 'tool' | 'output';
  /** The words written, a few words on the tool ("Reading app.ts"), or what was printed. */
  body: string;
  /** The whole of what a tool was given, when the few words leave some out: the command, the path, the search. */
  detail: string | null;
  at: number;
};

/** What an agent is doing right now. Not kept: it is sent as it changes and with "workstreams.open". */
export type Activity = {
  workstreamId: string;
  handle: string;
  working: boolean;
  /** A few words: "Thinking", "Running npm test", "Editing src/app.ts". Empty when idle. */
  note: string;
  /** Who is at work, for an agent with no seat on the team: a subagent, which no message names until it reports. */
  author?: Author | null;
};

export type BrowseEntry = {name: string; path: string; folder: boolean};
export type Browse = {path: string; parent: string | null; entries: BrowseEntry[]};

/** One file read from a workspace folder for the in-app file viewer. */
export type FileView = {
  path: string;
  relativePath: string;
  name: string;
  content: string;
  lines: number;
  truncated: boolean;
  binary: boolean;
  size: number;
};

/** Every request: its params and its result. A change to what the snapshot holds is also sent as a `snapshot` event. */
export type Methods = {
  'snapshot': {params: {}; result: Snapshot};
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
  /** Changes the settings named and keeps the others. */
  'settings.set': {params: Partial<Settings>; result: Settings};
  /** Lists a directory, folders first. No path: the home directory. `files` also lists files. */
  'browse': {params: {path?: string; files?: boolean}; result: Browse};
  /** Reads a file inside one of the workspace folders for the in-app file viewer. */
  'files.read': {params: {folderId: string; path: string; workstreamId?: string}; result: FileView};
  /** Reads the markdown body of a single skill or command file on demand. */
  'skills.read': {params: {path: string}; result: string};
  /** Adds a folder on disk to the list, with a first workstream named "Default". `name` defaults to the folder's own. */
  'folders.add': {params: {path: string; name?: string}; result: Folder};
  'folders.rename': {params: {id: string; name: string}; result: null};
  /** Takes it off the list with its workstreams. Nothing on disk is touched. */
  'folders.remove': {params: {id: string}; result: null};
  /** The new workstream gets the team of the folder's newest workstream, or an automatic one. */
  'workstreams.create': {params: {folderId: string; name: string}; result: Workstream};
  'workstreams.rename': {params: {id: string; name: string}; result: null};
  'workstreams.remove': {params: {id: string}; result: null};
  'workstreams.setTeam': {params: {id: string; team: TeamChoice}; result: Workstream};
  /** Applies, pushes, or keeps separate a workstream's branch changes in plain English. */
  'workstreams.land': {params: {id: string; action: LandingAction}; result: Workstream};
  /** Saves or clears a workstream's unsent composer draft without broadcasting a snapshot. */
  'workstreams.setDraft': {params: {id: string; body: string}; result: null};
  /** Compacts the workstream lead's CLI session using its CLI's own compaction command. */
  'workstreams.compact': {params: {id: string}; result: ContextUsage};
  /** Clears saved CLI sessions for a workstream so the next message starts fresh at 0% context. */
  'workstreams.newSession': {params: {id: string}; result: ContextUsage};
  /** Its whole chat, oldest first, what its agents are doing, and optionally the `last` tool each of them used. Marks it
   * read, and makes it `current` unless `setCurrent` is false (e.g. a secondary split pane). */
  'workstreams.open': {params: {id: string; includeLast?: boolean; setCurrent?: boolean}; result: {messages: Message[]; activity: Activity[]; last: Step[]}};
  /** Everything one agent did in a run, oldest first. Optional `limit` and `beforeId` fetch the newest page cleanly. */
  'steps': {params: {workstreamId: string; runId: string; handle: string; limit?: number; beforeId?: number}; result: Step[]};
  /** Subscribes this window to live `step` events for the agent logs it has open, and to none of them with no targets. */
  'steps.watch': {params: {targets?: {workstreamId: string; runId: string; handle: string}[]}; result: null};
  /** Marks it read, for replies that arrive while it is on screen. */
  'workstreams.read': {params: {id: string}; result: null};
  /** The person writes in a workstream: to its lead, whoever the message names. */
  'send': {params: {workstreamId: string; body: string; images?: ImageAttachment[]}; result: Message};
  /** Reads a stored message image as a `data:` URL (for hosts that cannot load `file://` paths). */
  'images.read': {params: {path: string}; result: string};
  /** Stops the team's work in a workstream. */
  'stop': {params: {workstreamId: string}; result: null};
};

export type Events = {
  snapshot: Snapshot;
  /** Targeted update for a single workstream (team, name, or unread state) without re-sending the entire snapshot. */
  workstream: Workstream;
  /** Targeted update when settings change without altering automatic team seating. */
  settings: Settings;
  message: Message;
  activity: Activity;
  /** Live context window usage update for a workstream's lead session. */
  context: {workstreamId: string; context: ContextUsage};
  /** In any workstream; the interface keeps each agent's last tool, and those of the agent whose log is open. */
  step: Step;
  /** What a CLI lists now, asked behind its page. Not sent for a listing that a change has overtaken. */
  extensions: Extensions;
};

export type Request<M extends keyof Methods = keyof Methods> = {id: number; method: M; params: Methods[M]['params']};
export type Response = {id: number; ok: true; result: unknown} | {id: number; ok: false; error: string};
export type EngineEvent = {[E in keyof Events]: {event: E; data: Events[E]}}[keyof Events] | {event: 'behind'; data: null};
