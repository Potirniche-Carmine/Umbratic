import {useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore} from 'react';
import {mergeTasks} from './boardColumns';
import {patchById, removeByIds, reorderByIds, restoreById, restoreRemoved} from './optimistic';
import {configureDraftImageStore, configureDraftSaver, flushDrafts, hydrateDraftImages, hydrateDrafts, keepDraft} from './drafts';
import {Engine, type EngineLink, type EngineStatus} from './engine';
import {saysUnreachable} from './unreachable';
import {ios, notify, onOnline, onReturn, onWillTerminate, onWindowBlur, requestMicrophone} from './host';
import {createNotifier, formatNoticeTitle, noticeShown} from './notify';
import {keepNotes, keepSpeeds, tellNote, tellSpeed, tellStream} from './notes';
import {fallbackChat} from './projects';
import {prefetchKeptPictures, readKeptPicturesWith, retryKeptPictures} from './Thumb';
import type {Activity, Agent, Artifact, Automation, BrowserFrame, BrowserSession, Channel, ClaudeArtifacts, ComputerFrame, ComputerSession, ContextUsage, Dictated, DictationDevice, Environment, Extend, Extensions, FeedbackKind, FileView, ImageAttachment, Landing, LandingAction, LocalModels, Message, Methods, NotificationSettings, Project, Provider, ProviderId, Remote, Schedule, Seat, ServerQuestion, Settings, ShellEvent, Snapshot, Step, Task, Team, TeamSetup, Theme, UmbraticSkill, UpdateStep} from './protocol';
import type {UpdateSnapshot} from './updateFlow';
import {sameSeat, teamPreview} from './team';

/** Where the engine listens, the launch key, and the saved theme as the host read them from the engine's first line. */
export type EngineProps = {url: string; key: string; theme?: Theme};
/** A link made elsewhere: the phone's, through the relay. It may call only what the engine lists for a phone, and
 * whoever made it closes it. */
export type RemoteProps = {link: EngineLink};

/** What an engine that has not said otherwise is taken to hold. */
export const DEFAULT_SETTINGS: Settings = {
  theme: 'system', sendWithEnter: true, checkUpdates: true, shortcuts: {}, userName: '', composerWidth: null, panelWidth: null,
  sidebarWidth: null, keepAwake: 'off', suggestReplies: true, boardWorkers: true, boardHours: 24, autoArchiveHours: 48, browser: {claude: false, codex: false, antigravity: false, grok: false, opencode: false, chosen: null},
  computer: {claude: false, codex: false, antigravity: false, grok: false, opencode: false},
  copyIgnored: ['.env', '.env.local', '.env.development'], queueMessages: false, bigJobs: 'workers', efforts: {}, lastChats: {}, dmModels: [], localInternet: false, localModels: {},
  dictationEngine: 'local', dictationDevice: null, notifications: {questions: true, tasks: true, automations: true, sound: true},
};

const MAX_MESSAGE_CACHE = 24;
const MAX_OPEN_MESSAGE_STATE = 12;
const MAX_STEP_CACHE = 48;
const CHANNEL_MESSAGE_PAGE = 120;

export type CachedSteps = {steps: Step[]; hasMore: boolean};
export type StepWatchTarget = {runId: string; handle: string};

// External store for live context-window ticks so streaming token updates only re-render the header displaying that
// channel instead of re-rendering the entire root <App> tree on every tick.
const liveContextMap = new Map<string, ContextUsage>();
const liveContextListeners = new Map<string, Set<() => void>>();

function notifyLiveContext(channelId: string) {
  const set = liveContextListeners.get(channelId);
  if (set) for (const listener of set) listener();
}

function setLiveContext(channelId: string, context: ContextUsage) {
  if (sameContext(liveContextMap.get(channelId), context)) return;
  liveContextMap.set(channelId, context);
  notifyLiveContext(channelId);
}

function clearLiveContexts() {
  if (liveContextMap.size === 0) return;
  const ids = Array.from(liveContextMap.keys());
  liveContextMap.clear();
  for (let i = 0; i < ids.length; i++) notifyLiveContext(ids[i]);
}

function clearLiveContextsExcept(keep: Set<string>) {
  if (liveContextMap.size === 0) return;
  const gone: string[] = [];
  for (const id of liveContextMap.keys()) {
    if (!keep.has(id)) gone.push(id);
  }
  for (let i = 0; i < gone.length; i++) {
    liveContextMap.delete(gone[i]);
    notifyLiveContext(gone[i]);
  }
}

/** Subscribes to live context-window usage for one channel, falling back to `initial` from the snapshot. */
export function useLiveContext(channelId: string | null | undefined, initial: ContextUsage | null | undefined): ContextUsage | null {
  const subscribe = useCallback((listener: () => void) => {
    if (!channelId) return () => {};
    let set = liveContextListeners.get(channelId);
    if (!set) { set = new Set(); liveContextListeners.set(channelId, set); }
    set.add(listener);
    return () => {
      set.delete(listener);
      if (set.size === 0) liveContextListeners.delete(channelId);
    };
  }, [channelId]);
  const live = useSyncExternalStore(
    subscribe,
    () => (channelId ? liveContextMap.get(channelId) ?? null : null),
    () => null,
  );
  return live ?? initial ?? null;
}

function mergeMessages(base: Message[], extras: Message[]): Message[] {
  if (!extras.length) return base;
  if (!base.length) return extras;
  // Fast path: every extra message is strictly newer than the tail of base (common delta sync path).
  const lastSeq = base[base.length - 1].seq;
  let allNewer = true;
  let prevSeq = lastSeq;
  for (let i = 0; i < extras.length; i++) {
    if (extras[i].seq <= prevSeq) { allNewer = false; break; }
    prevSeq = extras[i].seq;
  }
  if (allNewer) return base.concat(extras);
  // Fast path: every extra message is strictly older than the head of base (channels.earlier pagination path).
  const firstSeq = base[0].seq;
  if (extras[extras.length - 1].seq < firstSeq) {
    let sorted = true;
    for (let i = 1; i < extras.length; i++) {
      if (extras[i].seq <= extras[i - 1].seq) { sorted = false; break; }
    }
    if (sorted) return extras.concat(base);
  }
  const byId = new Map<string, Message>();
  for (let i = 0; i < base.length; i++) byId.set(base[i].id, base[i]);
  let added = false;
  for (let i = 0; i < extras.length; i++) {
    const item = extras[i];
    if (!byId.has(item.id)) {
      byId.set(item.id, item);
      added = true;
    }
  }
  if (!added) return base;
  return Array.from(byId.values()).sort((a, b) => a.seq - b.seq);
}

function appendMessage(list: Message[], message: Message): Message[] {
  const len = list.length;
  if (len > 0) {
    const last = list[len - 1];
    if (last.id === message.id) return list;
    if (message.seq > last.seq) return [...list, message];
  }
  if (list.some(item => item.id === message.id)) return list;
  const last = list[len - 1];
  if (!last || message.seq >= last.seq) return [...list, message];
  return [...list, message].sort((a, b) => a.seq - b.seq);
}

function stepCacheKey(channelId: string, runId: string, handle: string): string {
  return `${channelId}:${runId}:${handle}`;
}

/** The chat to show when the one on screen is gone: another non-archived chat of its project first, else the engine's
 * non-archived `current`, else the first non-archived chat, else null. */
function fallback(snapshot: Snapshot, wasOpen?: Channel | null): string | null {
  return fallbackChat(snapshot.channels, snapshot.current, wasOpen);
}

function sameStrings(a: readonly string[] | undefined, b: readonly string[] | undefined): boolean {
  if (a === b) return true;
  if (!a || !b || a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (a[i] !== b[i]) return false;
  }
  return true;
}

function sameRecordStrings(a: Record<string, string>, b: Record<string, string>): boolean {
  if (a === b) return true;
  const ak = Object.keys(a), bk = Object.keys(b);
  if (ak.length !== bk.length) return false;
  for (let i = 0; i < ak.length; i++) {
    const key = ak[i];
    if (a[key] !== b[key]) return false;
  }
  return true;
}

function sameAgents(a: Agent[], b: Agent[]): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let index = 0; index < a.length; index++) {
    const left = a[index], right = b[index];
    if (left.handle !== right.handle || left.role !== right.role || left.name !== right.name || left.provider !== right.provider
      || left.model !== right.model || left.effort !== right.effort || left.fast !== right.fast) {
      return false;
    }
  }
  return true;
}

function sameTeam(a: Team, b: Team): boolean {
  return a === b || (a.access === b.access && sameAgents(a.agents, b.agents));
}

function sameContext(a: ContextUsage | null | undefined, b: ContextUsage | null | undefined): boolean {
  if (!a || !b) return !a && !b;
  return a.used === b.used && a.window === b.window && a.cached === b.cached && a.compacting === b.compacting && a.hasSession === b.hasSession;
}

function sameLanding(a: Landing | null | undefined, b: Landing | null | undefined): boolean {
  if (!a || !b) return !a && !b;
  return a.status === b.status
    && a.runId === b.runId
    && a.branch === b.branch
    && a.baseBranch === b.baseBranch
    && a.remoteLabel === b.remoteLabel
    && a.filesChanged === b.filesChanged
    && a.insertions === b.insertions
    && a.deletions === b.deletions
    && a.error === b.error;
}

function sameProject(a: Project, b: Project): boolean {
  return a.id === b.id
    && a.name === b.name
    && a.folder === b.folder
    && sameStrings(a.extraFolders, b.extraFolders)
    && a.seed === b.seed
    && a.picture === b.picture
    && a.notes === b.notes
    && a.createdAt === b.createdAt;
}

function sameChannel(a: Channel, b: Channel): boolean {
  return a.id === b.id
    && a.projectId === b.projectId
    && a.kind === b.kind
    && a.name === b.name
    && a.folder === b.folder
    && sameStrings(a.extraFolders, b.extraFolders)
    && sameSeat(a.model, b.model)
    && a.worktree === b.worktree
    && a.working === b.working
    && sameStrings(a.queued, b.queued)
    && sameStrings(a.sent, b.sent)
    && sameStrings(a.read, b.read)
    && a.sendNow === b.sendNow
    && a.unread === b.unread
    && a.waiting === b.waiting
    && a.question === b.question
    && a.asking?.id === b.asking?.id
    && a.repliedAt === b.repliedAt
    && a.createdAt === b.createdAt
    && a.pausedUntil === b.pausedUntil
    && a.tasksPaused === b.tasksPaused
    && a.autoContinue === b.autoContinue && a.suggestion === b.suggestion
    && a.archived === b.archived
    && a.archivedAt === b.archivedAt
    && sameStrings(a.pausedBy, b.pausedBy)
    && sameContext(a.context, b.context)
    && sameLanding(a.landing, b.landing)
    && ((!a.team && !b.team) || (!!a.team && !!b.team && sameTeam(a.team, b.team)));
}

function sameNotifications(a: NotificationSettings, b: NotificationSettings): boolean {
  return a === b || (a.questions === b.questions && a.tasks === b.tasks && a.automations === b.automations && a.sound === b.sound);
}

function sameSettings(a: Settings, b: Settings): boolean {
  if (a === b) return true;
  if (a.theme !== b.theme || a.sendWithEnter !== b.sendWithEnter || a.checkUpdates !== b.checkUpdates
    || a.userName !== b.userName || a.composerWidth !== b.composerWidth || a.panelWidth !== b.panelWidth
    || a.sidebarWidth !== b.sidebarWidth || a.keepAwake !== b.keepAwake || a.suggestReplies !== b.suggestReplies || a.boardWorkers !== b.boardWorkers || a.boardHours !== b.boardHours || a.autoArchiveHours !== b.autoArchiveHours || a.queueMessages !== b.queueMessages || a.bigJobs !== b.bigJobs
    || a.localInternet !== b.localInternet || a.dictationEngine !== b.dictationEngine || a.dictationDevice !== b.dictationDevice
    || !sameNotifications(a.notifications, b.notifications)) {
    return false;
  }
  if (a.copyIgnored.length !== b.copyIgnored.length || a.copyIgnored.some((item, i) => item !== b.copyIgnored[i])) {
    return false;
  }
  const ab = a.browser, bb = b.browser;
  if (ab.claude !== bb.claude || ab.codex !== bb.codex
    || ab.antigravity !== bb.antigravity || ab.grok !== bb.grok || ab.opencode !== bb.opencode || ab.chosen !== bb.chosen) {
    return false;
  }
  const ac = a.computer ?? DEFAULT_SETTINGS.computer, bc = b.computer ?? DEFAULT_SETTINGS.computer;
  if (ac.claude !== bc.claude || ac.codex !== bc.codex
    || ac.antigravity !== bc.antigravity || ac.grok !== bc.grok || ac.opencode !== bc.opencode) {
    return false;
  }
  const al = Object.keys(a.localModels), bl = Object.keys(b.localModels);
  if (al.length !== bl.length || al.some(key => a.localModels[key]?.context !== b.localModels[key]?.context
    || a.localModels[key]?.kv !== b.localModels[key]?.kv
    || a.localModels[key]?.subagents !== b.localModels[key]?.subagents)) return false;
  const ae = Object.keys(a.efforts), be = Object.keys(b.efforts);
  if (ae.length !== be.length || ae.some(key => a.efforts[key] !== b.efforts[key])) return false;
  // An older engine keeps none.
  const ar = a.lastChats ?? {}, br = b.lastChats ?? {};
  if (Object.keys(ar).length !== Object.keys(br).length || Object.keys(ar).some(key => ar[key] !== br[key])) return false;
  const ad = a.dmModels ?? [], bd = b.dmModels ?? [];
  if (ad.length !== bd.length || ad.some((item, index) => !sameSeat(item, bd[index]))) return false;
  const ak = Object.keys(a.shortcuts), bk = Object.keys(b.shortcuts);
  if (ak.length !== bk.length) return false;
  for (let i = 0; i < ak.length; i++) {
    const key = ak[i];
    if (a.shortcuts[key] !== b.shortcuts[key]) return false;
  }
  return true;
}

function sameMessageList(a: Message[], b: Message[]): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (a[i].id !== b[i].id || a[i].body !== b[i].body || a[i].verdict !== b[i].verdict) return false;
  }
  return true;
}

function sameTask(left: Task, right: Task): boolean {
  return left.id === right.id && left.status === right.status && left.updatedAt === right.updatedAt
    && left.replies === right.replies && left.resumesAt === right.resumesAt && left.rootSeq === right.rootSeq
    && left.title === right.title && left.landing?.status === right.landing?.status
    && left.landing?.filesChanged === right.landing?.filesChanged
    && left.landing?.error === right.landing?.error;
}

function sameTaskList(a: Task[] | undefined, b: Task[]): boolean {
  if (a === b) return true;
  if (!a || a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (!sameTask(a[i], b[i])) return false;
  }
  return true;
}

function sameSchedule(a: Schedule, b: Schedule): boolean {
  if (a === b) return true;
  if (a.kind !== b.kind) return false;
  if (a.kind === 'once' && b.kind === 'once') return a.at === b.at;
  if (a.kind === 'daily' && b.kind === 'daily') return a.time === b.time;
  if (a.kind === 'every' && b.kind === 'every') return a.minutes === b.minutes;
  if (a.kind === 'weekly' && b.kind === 'weekly') return a.time === b.time && sameStrings(a.days, b.days);
  return false;
}

function sameAutomations(a: Automation[], b: Automation[]): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    const left = a[i], right = b[i];
    if (left.id !== right.id || left.channelId !== right.channelId || left.title !== right.title
      || left.prompt !== right.prompt || left.nextRun !== right.nextRun || left.lastRun !== right.lastRun
      || left.paused !== right.paused || left.createdAt !== right.createdAt
      || !sameSchedule(left.schedule, right.schedule) || !sameStrings(left.skills, right.skills)
      || !sameSeat(left.model, right.model) || left.lastChannelId !== right.lastChannelId) {
      return false;
    }
  }
  return true;
}

function sameSkills(a: UmbraticSkill[], b: UmbraticSkill[]): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    if (a[i].name !== b[i].name || a[i].description !== b[i].description) return false;
  }
  return true;
}

function sameProviders(a: Provider[], b: Provider[]): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) {
    const left = a[i], right = b[i];
    if (left.id !== right.id || left.installed !== right.installed || left.signedIn !== right.signedIn
      || left.freeOnly !== right.freeOnly || left.wasConnected !== right.wasConnected || left.busy !== right.busy
      || left.version !== right.version || left.newer !== right.newer
      || left.limitedUntil !== right.limitedUntil || left.tellsLimits !== right.tellsLimits || left.goal !== right.goal
      || left.link !== right.link || left.needsCode !== right.needsCode
      || left.signInCode !== right.signInCode || left.error !== right.error
      || left.account?.name !== right.account?.name || left.account?.plan !== right.account?.plan
      || left.models.length !== right.models.length || left.limits.length !== right.limits.length) {
      return false;
    }
    for (let j = 0; j < left.models.length; j++) {
      const lm = left.models[j], rm = right.models[j];
      if (lm.id !== rm.id || lm.label !== rm.label || lm.fast !== rm.fast || lm.default !== rm.default
        || lm.contextWindow !== rm.contextWindow || lm.efforts.length !== rm.efforts.length) {
        return false;
      }
    }
    for (let j = 0; j < left.limits.length; j++) {
      const ll = left.limits[j], rl = right.limits[j];
      if (ll.minutes !== rl.minutes || ll.used !== rl.used || ll.resetsAt !== rl.resetsAt || ll.label !== rl.label) {
        return false;
      }
    }
  }
  return true;
}

function sameActivityMap(a: Record<string, Activity>, b: Record<string, Activity>): boolean {
  const ak = Object.keys(a), bk = Object.keys(b);
  if (ak.length !== bk.length) return false;
  for (let i = 0; i < ak.length; i++) {
    const key = ak[i];
    if (!b[key] || a[key].working !== b[key].working || a[key].channelId !== b[key].channelId) return false;
  }
  return true;
}

function sameBrowserState(a: Snapshot['browser'], b: Snapshot['browser']): boolean {
  return a === b || (
    a.current === b.current
    && a.downloaded === b.downloaded
    && a.megabytes === b.megabytes
    && a.download.progress === b.download.progress
    && a.download.error === b.download.error
    && sameStrings(a.installed, b.installed)
  );
}

export function stabilizeSnapshot(prev: Snapshot | null, next: Snapshot): Snapshot {
  if (!prev) return next;
  let sameProjects = prev.projects.length === next.projects.length;
  const projectById = new Map<string, Project>();
  for (const project of prev.projects) projectById.set(project.id, project);
  const projects = next.projects.map((project, index) => {
    const old = projectById.get(project.id);
    if (old && sameProject(old, project)) {
      if (prev.projects[index] !== old) sameProjects = false;
      return old;
    }
    sameProjects = false;
    return project;
  });
  let sameList = prev.channels.length === next.channels.length;
  const byId = new Map<string, Channel>();
  for (const channel of prev.channels) byId.set(channel.id, channel);
  const channels = next.channels.map((channel, index) => {
    const old = byId.get(channel.id);
    if (old && sameChannel(old, channel)) {
      if (prev.channels[index] !== old) sameList = false;
      return old;
    }
    sameList = false;
    return channel;
  });
  const settings = sameSettings(prev.settings, next.settings) ? prev.settings : next.settings;
  const team = sameTeam(prev.team, next.team) ? prev.team : next.team;
  const providers = sameProviders(prev.providers, next.providers) ? prev.providers : next.providers;
  const browser = sameBrowserState(prev.browser, next.browser) ? prev.browser : next.browser;
  const drafts = sameRecordStrings(prev.drafts, next.drafts) ? prev.drafts : next.drafts;
  const draftImages = sameStrings(prev.draftImages, next.draftImages) ? prev.draftImages : next.draftImages;
  if (
    sameProjects
    && sameList
    && settings === prev.settings
    && team === prev.team
    && providers === prev.providers
    && browser === prev.browser
    && drafts === prev.drafts
    && draftImages === prev.draftImages
    && prev.current === next.current
    && prev.looked === next.looked
    && prev.recovered === next.recovered
    && prev.dictation === next.dictation
    && prev.home === next.home
    && prev.data === next.data
    && prev.version === next.version
  ) {
    return prev;
  }
  return {...next, projects: sameProjects ? prev.projects : projects, channels: sameList ? prev.channels : channels, settings, team, providers, browser, drafts, draftImages};
}

const EMPTY_MESSAGES: Message[] = [];
const EMPTY_ACTIVITY: Record<string, Activity> = {};
const EMPTY_BROWSERS: BrowserSession[] = [];
const EMPTY_COMPUTERS: ComputerSession[] = [];
const EMPTY_SKILLS: UmbraticSkill[] = [];

/** The methods of remote control. */
type RemoteMethod = Extract<keyof Methods, `remote.${string}`>;

/** Optional identity for notifications produced by an engine: `computer` is echoed back on click/tap, and `name`
 * prefixes the notification title when this engine is a remote environment. */
export type NoticeSource = {computer?: string; name?: string};

/**
 * The engine as the interface sees it: the latest snapshot, the open channel's or DM's chat and live agent activity,
 * and every action the screens take. One instance, at the root.
 */
export function useEngine(props: EngineProps | RemoteProps | undefined, active = true, noticeSource?: NoticeSource) {
  const remote = props && 'link' in props ? props.link : null;
  const local = props && 'url' in props ? props : undefined;
  const activeRef = useRef(active);
  activeRef.current = active;
  const noticeSourceRef = useRef(noticeSource);
  noticeSourceRef.current = noticeSource;
  const engine = useMemo<EngineLink | null>(
    () => remote ?? (local ? new Engine(local.url, local.key) : null), [remote, local?.url, local?.key]);
  const [status, setStatus] = useState<EngineStatus>('connecting');
  /** How often everything was asked for again: what is on screen from before may have gaps. */
  const [reloads, setReloads] = useState(0);
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [openId, setOpenId] = useState<string | null>(null);
  /** The Board is on screen: no channel is open, so nothing is read by being looked at.
   * Background-warmed remote environments stay on Board until opened so preloading never marks remote chats read. */
  const [home, setHome] = useState(() => Boolean(remote && !active));
  const [messagesById, setMessagesById] = useState<Record<string, Message[]>>({});
  const messagesByIdRef = useRef<Record<string, Message[]>>({});
  messagesByIdRef.current = messagesById;
  const [hasMoreById, setHasMoreById] = useState<Record<string, boolean>>({});
  const [loadingEarlierById, setLoadingEarlierById] = useState<Record<string, boolean>>({});
  const [loadingById, setLoadingById] = useState<Record<string, boolean>>({});
  const [activityById, setActivityById] = useState<Record<string, Record<string, Activity>>>({});
  /** Every channel's tasks the Board shows, and all of those opened, kept current by `task` events. */
  const [tasksById, setTasksById] = useState<Record<string, Task[]>>({});
  /** Every channel's automations, kept current by `automations` events. */
  const [automations, setAutomations] = useState<Automation[]>([]);
  const [skills, setSkills] = useState<UmbraticSkill[]>(EMPTY_SKILLS);
  /** Live Playwright browser sessions currently open across all chats. */
  const [browsers, setBrowsers] = useState<BrowserSession[]>(EMPTY_BROWSERS);
  /** Live background computer-use window sessions currently open across all chats. */
  const [computers, setComputers] = useState<ComputerSession[]>(EMPTY_COMPUTERS);
  const [error, setError] = useState<string | null>(null);
  /** Settings changed on screen that the engine has not confirmed yet, each with the change that set it. */
  const [pending, setPending] = useState<{values: Partial<Settings>; tickets: Partial<Record<keyof Settings, number>>}>({values: {}, tickets: {}});
  /** The team as last chosen on screen while the engine has not kept it yet. */
  const [pendingTeam, setPendingTeam] = useState<{channelId?: string; setup: TeamSetup; ticket: number} | null>(null);
  const [settingsError, setSettingsError] = useState<string | null>(null);
  const [teamError, setTeamError] = useState<string | null>(null);
  /** Cached plugins, connectors, and skills per provider, kept warm from the engine's staggered background preload. */
  const [extensionsByProvider, setExtensionsByProvider] = useState<Partial<Record<ProviderId, Extensions>>>({});
  const extensionsRef = useRef<Partial<Record<ProviderId, Extensions>>>({});
  const settingTicket = useRef(0);
  const teamTicket = useRef(0);
  const optimisticTicket = useRef(0);
  const projectTickets = useRef(new Map<string, number>());
  const channelTickets = useRef(new Map<string, number>());
  const automationTickets = useRef(new Map<string, number>());
  const openRef = useRef<string | null>(null);
  const homeRef = useRef(Boolean(remote && !active));
  const snapshotRef = useRef<Snapshot | null>(null);
  const openTicketSeq = useRef(0);
  const openTicketByIdRef = useRef<Map<string, number>>(new Map());
  const hasLoadedOnceRef = useRef(false);
  /** Recently opened channels kept in memory for instant switching while `channels.open` delta-syncs in the background. */
  const messagesCacheRef = useRef<Map<string, Message[]>>(new Map());
  const hasMoreCacheRef = useRef<Map<string, boolean>>(new Map());
  const loadingEarlierRef = useRef<Set<string>>(new Set());
  /** Messages received over WebSocket while `channels.open` is in flight so the open response never drops live arrivals. */
  const inFlightByIdRef = useRef<Map<string, Message[]>>(new Map());
  /** Bounded LRU cache of fetched agent step pages, keyed by `channelId:runId:handle`. */
  const stepsCacheRef = useRef<Map<string, CachedSteps>>(new Map());
  /** Buffered incoming steps for cached logs, flushed periodically to avoid O(S^2) array cloning on live bursts. */
  const pendingStepsCacheRef = useRef<Map<string, Step[]>>(new Map());
  const pendingStepsTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  /** In-flight `steps` RPC promises keyed by request params so sibling views don't issue duplicate queries. */
  const inFlightStepsRef = useRef<Map<string, Promise<Step[]>>>(new Map());
  /** The agent logs on screen, whose live steps this socket hears: counted, as the chat and the panel can show one log at once, and re-applied across reconnects. */
  const watchedStepsRef = useRef<Map<string, {target: {channelId: string; runId: string; handle: string}; count: number}>>(new Map());
  const lastWatchedKeyRef = useRef<string | null>(null);
  const watchFlushScheduledRef = useRef(false);
  /** The browser session currently being streamed in this window, re-applied across reconnects. */
  const watchedBrowserRef = useRef<string | null>(null);
  /** The computer-use session currently being streamed in this window, re-applied across reconnects. */
  const watchedComputerRef = useRef<string | null>(null);

  const rememberMessages = useCallback((id: string, list: Message[]) => {
    const cache = messagesCacheRef.current;
    cache.delete(id);
    cache.set(id, list);
    if (cache.size > MAX_MESSAGE_CACHE) {
      const oldest = cache.keys().next().value;
      if (oldest !== undefined) {
        cache.delete(oldest);
        hasMoreCacheRef.current.delete(oldest);
      }
    }
  }, []);

  const pruneOpenMessages = useCallback((next: Record<string, Message[]>, keepId: string): Record<string, Message[]> => {
    const keys = Object.keys(next);
    if (keys.length <= MAX_OPEN_MESSAGE_STATE) return next;
    const recent = Array.from(messagesCacheRef.current.keys()).slice(-MAX_OPEN_MESSAGE_STATE);
    const keep = new Set<string>(recent);
    keep.add(keepId);
    if (openRef.current) keep.add(openRef.current);
    const out: Record<string, Message[]> = {};
    for (let i = 0; i < keys.length; i++) {
      const key = keys[i];
      if (keep.has(key)) out[key] = next[key];
    }
    return out;
  }, []);

  const flushPendingStepsCache = useCallback(() => {
    if (pendingStepsTimerRef.current !== null) {
      clearTimeout(pendingStepsTimerRef.current);
      pendingStepsTimerRef.current = null;
    }
    const pending = pendingStepsCacheRef.current;
    if (pending.size === 0) return;
    const cache = stepsCacheRef.current;
    for (const [key, queued] of pending) {
      const entry = cache.get(key);
      if (!entry || !queued.length) continue;
      const existing = entry.steps;
      let lastId = existing.length > 0 ? existing[existing.length - 1].id : -Infinity;
      const added: Step[] = [];
      let needsSort = false;
      for (let i = 0; i < queued.length; i++) {
        const step = queued[i];
        if (step.id > lastId) {
          added.push(step);
          lastId = step.id;
        } else if (!existing.some(item => item.id === step.id) && !added.some(item => item.id === step.id)) {
          added.push(step);
          needsSort = true;
        }
      }
      if (!added.length) continue;
      const merged = existing.concat(added);
      if (needsSort) merged.sort((a, b) => a.id - b.id);
      cache.set(key, {steps: merged, hasMore: entry.hasMore});
    }
    pending.clear();
  }, []);

  const cacheSteps = useCallback((runId: string, handle: string, steps: Step[], hasMore: boolean, channelId?: string) => {
    const id = channelId ?? openRef.current;
    if (!id) return;
    const key = stepCacheKey(id, runId, handle);
    pendingStepsCacheRef.current.delete(key);
    const cache = stepsCacheRef.current;
    cache.delete(key);
    cache.set(key, {steps, hasMore});
    if (cache.size > MAX_STEP_CACHE) {
      const oldest = cache.keys().next().value;
      if (oldest !== undefined) cache.delete(oldest);
    }
  }, []);

  const cachedSteps = useCallback((runId: string, handle: string, channelId?: string): CachedSteps | null => {
    flushPendingStepsCache();
    const id = channelId ?? openRef.current;
    if (!id) return null;
    const key = stepCacheKey(id, runId, handle);
    const hit = stepsCacheRef.current.get(key);
    if (!hit) return null;
    // Refresh LRU recency.
    stepsCacheRef.current.delete(key);
    stepsCacheRef.current.set(key, hit);
    return hit;
  }, [flushPendingStepsCache]);

  const fail = useCallback((cause: unknown) => setError(cause instanceof Error ? cause.message : String(cause)), []);
  useEffect(() => {
    if (!error) return;
    const timer = setTimeout(() => setError(null), 6000);
    return () => clearTimeout(timer);
  }, [error]);

  const call = useCallback(<M extends keyof Methods>(method: M, params: Methods[M]['params']): Promise<Methods[M]['result']> => {
    if (!engine) return Promise.reject(new Error('The Umbratic engine did not start.'));
    return engine.call(method, params);
  }, [engine]);

  const keepExtensions = useCallback((listed: Extensions) => {
    extensionsRef.current = {...extensionsRef.current, [listed.provider]: listed};
    setExtensionsByProvider(current => (current[listed.provider] === listed ? current : {...current, [listed.provider]: listed}));
  }, []);

  const loadChannel = useCallback((id: string) => {
    const ticket = ++openTicketSeq.current;
    openTicketByIdRef.current.set(id, ticket);
    inFlightByIdRef.current.set(id, []);
    const cached = messagesCacheRef.current.get(id);
    if (cached) {
      // Promote to MRU so recently visited channels are not evicted by older ones.
      messagesCacheRef.current.delete(id);
      messagesCacheRef.current.set(id, cached);
      setMessagesById(prev => (prev[id] === cached ? prev : pruneOpenMessages({...prev, [id]: cached}, id)));
      const cachedHasMore = hasMoreCacheRef.current.get(id) ?? false;
      setHasMoreById(prev => (prev[id] === cachedHasMore ? prev : {...prev, [id]: cachedHasMore}));
    } else {
      setMessagesById(prev => (prev[id] ? prev : pruneOpenMessages({...prev, [id]: EMPTY_MESSAGES}, id)));
    }
    const hasRendered = (messagesByIdRef.current[id]?.length ?? 0) > 0;
    const showLoading = !cached && !hasRendered;
    setLoadingById(prev => (prev[id] === showLoading ? prev : {...prev, [id]: showLoading}));
    const afterSeq = cached && cached.length > 0 ? cached[cached.length - 1].seq : undefined;
    call('channels.open', afterSeq !== undefined
      ? {id, includeLast: false, afterSeq}
      : {id, includeLast: false, limit: CHANNEL_MESSAGE_PAGE}).then(result => {
      if (openTicketByIdRef.current.get(id) !== ticket) return;
      const inFlight = inFlightByIdRef.current.get(id) ?? [];
      inFlightByIdRef.current.delete(id);
      if (id !== openRef.current) return;
      const base = afterSeq !== undefined && cached ? mergeMessages(cached, result.messages) : result.messages;
      const merged = mergeMessages(base, inFlight);
      if (afterSeq === undefined) {
        const more = !!result.hasMore;
        hasMoreCacheRef.current.set(id, more);
        setHasMoreById(prev => (prev[id] === more ? prev : {...prev, [id]: more}));
      }
      setMessagesById(prev => {
        const currentList = prev[id] ?? EMPTY_MESSAGES;
        if (sameMessageList(currentList, merged)) return prev;
        rememberMessages(id, merged);
        return pruneOpenMessages({...prev, [id]: merged}, id);
      });
      if (activeRef.current) {
        let prefetched = 0;
        for (let i = merged.length - 1; i >= 0 && prefetched < 6; i--) {
          const imgs = merged[i].images;
          if (imgs?.length) {
            prefetchKeptPictures(imgs);
            prefetched += imgs.length;
          }
        }
      }
      setTasksById(prev => {
        if (!prev[id] && !result.tasks.length) return prev;
        return sameTaskList(prev[id], result.tasks) ? prev : {...prev, [id]: result.tasks};
      });
      if (activeRef.current && result.activity.length) {
        keepNotes(id, result.activity);
        keepSpeeds(id, result.activity);
      }
      setActivityById(prev => {
        const currentAct = prev[id] ?? EMPTY_ACTIVITY;
        if (!result.activity.length) {
          return Object.keys(currentAct).length === 0 ? prev : {...prev, [id]: EMPTY_ACTIVITY};
        }
        const nextActivity = Object.fromEntries(result.activity.map(item => [item.handle, item]));
        if (sameActivityMap(currentAct, nextActivity)) return prev;
        return {...prev, [id]: nextActivity};
      });
      setLoadingById(prev => (!prev[id] ? prev : {...prev, [id]: false}));
    }, cause => {
      if (openTicketByIdRef.current.get(id) === ticket) {
        inFlightByIdRef.current.delete(id);
        setLoadingById(prev => (!prev[id] ? prev : {...prev, [id]: false}));
      }
      fail(cause);
    });
  }, [call, fail, rememberMessages, pruneOpenMessages]);

  const loadEarlierMessages = useCallback((channelId?: string) => {
    const id = channelId ?? openRef.current;
    if (!id || loadingEarlierRef.current.has(id) || !hasMoreCacheRef.current.get(id)) return;
    const current = messagesCacheRef.current.get(id);
    const beforeSeq = current?.[0]?.seq;
    if (beforeSeq === undefined) return;
    loadingEarlierRef.current.add(id);
    setLoadingEarlierById(prev => (prev[id] ? prev : {...prev, [id]: true}));
    call('channels.earlier', {id, beforeSeq, limit: CHANNEL_MESSAGE_PAGE}).then(result => {
      loadingEarlierRef.current.delete(id);
      setLoadingEarlierById(prev => (!prev[id] ? prev : {...prev, [id]: false}));
      const more = !!result.hasMore;
      hasMoreCacheRef.current.set(id, more);
      setHasMoreById(prev => (prev[id] === more ? prev : {...prev, [id]: more}));
      if (!result.messages.length) return;
      setMessagesById(prev => {
        const existing = prev[id] ?? messagesCacheRef.current.get(id) ?? EMPTY_MESSAGES;
        const merged = mergeMessages(existing, result.messages);
        if (merged === existing) return prev;
        rememberMessages(id, merged);
        return {...prev, [id]: merged};
      });
    }, cause => {
      loadingEarlierRef.current.delete(id);
      setLoadingEarlierById(prev => (!prev[id] ? prev : {...prev, [id]: false}));
      fail(cause);
    });
  }, [call, fail, rememberMessages]);

  const open = useCallback((id: string | null) => {
    if (id) { homeRef.current = false; setHome(false); }
    openRef.current = id;
    setOpenId(id);
    if (id) loadChannel(id);
  }, [loadChannel]);

  const goHome = useCallback(() => {
    homeRef.current = true;
    setHome(true);
    open(null);
  }, [open]);

  const accept = useCallback((incoming: Snapshot) => {
    const prev = snapshotRef.current;
    const next = stabilizeSnapshot(prev, incoming);
    if (next === prev) {
      if (homeRef.current) return;
      const current = openRef.current;
      if (current && next.channels.some(item => item.id === current)) return;
      const target = fallback(next);
      if (!target) { goHome(); return; }
      if (target !== current) open(target);
      return;
    }
    const liveIds = new Set(next.channels.map(item => item.id));
    if (!remote) {
      hydrateDrafts(next.drafts, liveIds);
      // An older engine sends no `draftImages`.
      hydrateDraftImages(next.draftImages ?? [], liveIds);
    }
    snapshotRef.current = next;
    setSnapshot(next);
    if (activeRef.current) clearLiveContextsExcept(liveIds);
    for (const cachedId of Array.from(messagesCacheRef.current.keys())) {
      if (!liveIds.has(cachedId)) {
        messagesCacheRef.current.delete(cachedId);
        hasMoreCacheRef.current.delete(cachedId);
        inFlightByIdRef.current.delete(cachedId);
      }
    }
    setMessagesById(prev => {
      if (Object.keys(prev).every(id => liveIds.has(id))) return prev;
      return Object.fromEntries(Object.entries(prev).filter(([id]) => liveIds.has(id)));
    });
    setHasMoreById(prev => {
      if (Object.keys(prev).every(id => liveIds.has(id))) return prev;
      return Object.fromEntries(Object.entries(prev).filter(([id]) => liveIds.has(id)));
    });
    setActivityById(prev => {
      if (Object.keys(prev).every(id => liveIds.has(id))) return prev;
      return Object.fromEntries(Object.entries(prev).filter(([id]) => liveIds.has(id)));
    });
    setTasksById(prev => {
      if (Object.keys(prev).every(id => liveIds.has(id))) return prev;
      return Object.fromEntries(Object.entries(prev).filter(([id]) => liveIds.has(id)));
    });
    if (homeRef.current) return;
    const current = openRef.current;
    if (current && liveIds.has(current)) return;
    const wasOpen = current ? prev?.channels.find(item => item.id === current) ?? null : null;
    const target = fallback(next, wasOpen);
    if (!target) { goHome(); return; }
    if (target !== current) open(target);
  }, [open, goHome]);

  /** One project as the engine says it is now: in its place in the list, or added at the end. */
  const acceptProject = useCallback((updated: Project) => {
    const current = snapshotRef.current;
    if (!current) return;
    const index = current.projects.findIndex(item => item.id === updated.id);
    if (index >= 0 && sameProject(current.projects[index], updated)) return;
    const projects = current.projects.slice();
    if (index >= 0) projects[index] = updated;
    else projects.push(updated);
    const next = {...current, projects};
    snapshotRef.current = next;
    setSnapshot(next);
  }, []);

  /** One channel as the engine says it is now: in its place in the list, or added at the end (a new DM). */
  const acceptChannel = useCallback((updated: Channel) => {
    const current = snapshotRef.current;
    if (!current) return;
    const index = current.channels.findIndex(item => item.id === updated.id);
    if (index >= 0 && sameChannel(current.channels[index], updated)) return;
    const channels = current.channels.slice();
    if (index >= 0) channels[index] = updated;
    else channels.push(updated);
    const next = {...current, channels};
    snapshotRef.current = next;
    setSnapshot(next);
  }, []);

  const acceptSettings = useCallback((nextSettings: Settings) => {
    const current = snapshotRef.current;
    if (!current || sameSettings(current.settings, nextSettings)) return;
    const next = {...current, settings: nextSettings};
    snapshotRef.current = next;
    setSnapshot(next);
  }, []);

  const acceptTeam = useCallback((team: Team, channelId?: string) => {
    const current = snapshotRef.current;
    if (!current) return;
    if (channelId) {
      let changed = false;
      const channels = current.channels.map(item => {
        if (item.id !== channelId) return item;
        if (item.team && sameTeam(item.team, team)) return item;
        changed = true;
        return {...item, team};
      });
      if (!changed) return;
      const next = {...current, channels};
      snapshotRef.current = next;
      setSnapshot(next);
      return;
    }
    if (sameTeam(current.team, team)) return;
    const next = {...current, team};
    snapshotRef.current = next;
    setSnapshot(next);
  }, []);

  useEffect(() => {
    if (!settingsError) return;
    const timer = setTimeout(() => setSettingsError(null), 6000);
    return () => clearTimeout(timer);
  }, [settingsError]);
  useEffect(() => {
    if (!teamError) return;
    const timer = setTimeout(() => setTeamError(null), 6000);
    return () => clearTimeout(timer);
  }, [teamError]);

  useEffect(() => {
    if (!engine || !active) return;
    // Another computer's pictures are on its disk, not this one's: they come through its engine.
    // Local web/Linux and SSH-tunneled engines serve images directly over authenticated loopback HTTP `/media`.
    readKeptPicturesWith(
      (path, maxPx) => engine.call('images.read', maxPx ? {path, maxPx} : {path}),
      engine !== remote,
      engine.mediaUrl ? (path, maxPx) => engine.mediaUrl!(path, maxPx) : null,
    );
    clearLiveContexts();
    return () => { readKeptPicturesWith(null); };
  }, [engine, active]);

  useEffect(() => {
    if (!engine) return;
    // A phone or remote environment keeps no drafts on this computer's local store and sees no browsers.
    const phone = engine === remote;
    if (!phone) {
      configureDraftSaver((id, body) => engine.call('channels.setDraft', {id, body}));
      configureDraftImageStore({
        save: (id, images) => engine.call('channels.setDraftImages', {id, images}),
        load: id => engine.call('channels.draftImages', {id}),
      });
    }
    const offQuit = phone ? () => undefined : onWillTerminate(() => flushDrafts());
    // Nothing is told about the channel the person is looking at.
    let focused = true;
    const notices = createNotifier(
      notice => {
        const shown = noticeShown(notice.kind);
        if (!shown) return;
        const source = noticeSourceRef.current;
        notify({
          title: formatNoticeTitle(notice.title, source?.name),
          body: notice.body,
          channelId: notice.channelId,
          taskId: notice.taskId,
          computer: source?.computer,
          sound: shown.sound,
        });
      },
      id => focused && activeRef.current && id === openRef.current,
    );
    const offBlur = onWindowBlur(() => { focused = false; if (!phone) void flushDrafts(); });
    const offReturn = onReturn(() => {
      focused = true;
      if (engine instanceof Engine) engine.wake();
      const id = openRef.current;
      if (id && activeRef.current) {
        const openChannel = snapshotRef.current?.channels.find(item => item.id === id);
        if (openChannel && openChannel.unread > 0) engine.call('channels.read', {id}).catch(() => undefined);
      }
    });
    const offOnline = engine instanceof Engine ? onOnline(() => engine.wake()) : () => undefined;
    extensionsRef.current = {};
    setExtensionsByProvider({});
    setPendingTeam(null);
    hasLoadedOnceRef.current = false;
    let alive = true;
    let snapshotRetryTimer: ReturnType<typeof setTimeout> | null = null;
    let snapshotRetryMs = 1000;
    const clearSnapshotRetry = () => {
      if (snapshotRetryTimer !== null) {
        clearTimeout(snapshotRetryTimer);
        snapshotRetryTimer = null;
      }
      snapshotRetryMs = 1000;
    };
    /** Everything on screen again: after a reconnect, and when the engine says this window missed events. */
    const reload = () => {
      clearSnapshotRetry();
      const shown = openRef.current;
      if (activeRef.current) clearLiveContexts();
      stepsCacheRef.current.clear();
      pendingStepsCacheRef.current.clear();
      if (pendingStepsTimerRef.current !== null) {
        clearTimeout(pendingStepsTimerRef.current);
        pendingStepsTimerRef.current = null;
      }
      inFlightStepsRef.current.clear();
      // Drop message cache on reconnect/behind resync so the next open fetches a full consistent view.
      messagesCacheRef.current.clear();
      hasMoreCacheRef.current.clear();
      inFlightByIdRef.current.clear();
      if (hasLoadedOnceRef.current) {
        setReloads(count => count + 1);
      }
      if (activeRef.current) retryKeptPictures();
      hasLoadedOnceRef.current = true;
      // Enable server-side step filtering immediately so unwatched runs send zero step traffic over the socket.
      const targets = Array.from(watchedStepsRef.current.values(), entry => entry.target);
      lastWatchedKeyRef.current = targets.map(t => stepCacheKey(t.channelId, t.runId, t.handle)).sort().join('\0');
      engine.call('steps.watch', {targets}).catch(() => undefined);
      if (watchedBrowserRef.current) {
        engine.call('browser.watch', {id: watchedBrowserRef.current}).catch(() => undefined);
      }
      if (watchedComputerRef.current) {
        engine.call('computer.watch', {id: watchedComputerRef.current}).catch(() => undefined);
      }
      const fetchSnapshot = () => {
        engine.call('snapshot', {fast: true}).then(result => {
          if (!alive) return;
          clearSnapshotRetry();
          notices.seedChannels(result.channels);
          accept(result);
          if (shown && shown === openRef.current) loadChannel(shown);
        }, cause => {
          if (!alive) return;
          fail(cause);
          // Never leave an environment stuck on "Connecting…" if the initial snapshot call failed transiently.
          if (!snapshotRef.current && engine.status === 'open') {
            const delay = snapshotRetryMs;
            snapshotRetryMs = Math.min(snapshotRetryMs * 2, 5000);
            snapshotRetryTimer = setTimeout(() => {
              snapshotRetryTimer = null;
              if (alive && !snapshotRef.current && engine.status === 'open') fetchSnapshot();
            }, delay);
          }
        });
      };
      fetchSnapshot();
      Promise.all([
        engine.call('board', {}),
        engine.call('automations.list', {}),
        engine.call('skills.list', {}).catch(() => EMPTY_SKILLS),
        ios ? Promise.resolve(EMPTY_BROWSERS) : engine.call('browser.list', {}).catch(() => EMPTY_BROWSERS),
        ios ? Promise.resolve(EMPTY_COMPUTERS) : engine.call('computer.list', {}).catch(() => EMPTY_COMPUTERS),
      ]).then(([board, autoList, skillList, liveBrowsers, liveComputers]) => {
        if (!alive) return;
        notices.seedTasks(board.tasks);
        setTasksById(prev => mergeTasks(prev, board.tasks));
        setAutomations(prev => (sameAutomations(prev, autoList) ? prev : autoList));
        setSkills(prev => (sameSkills(prev, skillList) ? prev : skillList));
        setBrowsers(prev => (prev.length === 0 && liveBrowsers.length === 0 ? prev : liveBrowsers));
        setComputers(prev => (prev.length === 0 && liveComputers.length === 0 ? prev : liveComputers));
      }, fail);
    };
    const offs = [
      engine.onStatus(next => {
        setStatus(next);
        if (next === 'open') { setError(said => (saysUnreachable(said) ? null : said)); reload(); }
      }),
      engine.onBehind(reload),
      engine.on('snapshot', next => {
        clearSnapshotRetry();
        accept(next);
      }),
      engine.on('channel', acceptChannel),
      engine.on('settings', acceptSettings),
      engine.on('extensions', keepExtensions),
      engine.on('automations', list => setAutomations(prev => (sameAutomations(prev, list) ? prev : list))),
      engine.on('skills', list => setSkills(prev => (sameSkills(prev, list) ? prev : list))),
      engine.on('browsers', list => setBrowsers(prev => (prev.length === 0 && list.length === 0 ? prev : list))),
      engine.on('computers', list => setComputers(prev => (prev.length === 0 && list.length === 0 ? prev : list))),
      engine.on('stream', item => { if (activeRef.current) tellStream(item.channelId, item.handle, item.text); }),
      engine.on('message', message => {
        const id = message.channelId;
        if (activeRef.current && message.main && message.from !== 'user') tellStream(id, message.from, '');
        const cached = messagesCacheRef.current.get(id);
        if (id !== openRef.current) {
          // Update background cached channel in place so background traffic does not evict recently visited chats.
          if (cached) {
            const next = appendMessage(cached, message);
            if (next !== cached) messagesCacheRef.current.set(id, next);
          }
          return;
        }
        if (cached) rememberMessages(id, appendMessage(cached, message));
        if (activeRef.current && message.images?.length) prefetchKeptPictures(message.images);
        const bucket = inFlightByIdRef.current.get(id);
        if (bucket) bucket.push(message);
        setMessagesById(prev => {
          const list = prev[id] ?? EMPTY_MESSAGES;
          const next = appendMessage(list, message);
          if (next === list) return prev;
          rememberMessages(id, next);
          return {...prev, [id]: next};
        });
        if (focused && activeRef.current && message.main && message.from !== 'user') engine.call('channels.read', {id}).catch(() => undefined);
      }),
      engine.on('messageremoved', ({channelId: id, messageId}) => {
        const cached = messagesCacheRef.current.get(id);
        if (cached) {
          const next = cached.filter(item => item.id !== messageId);
          if (next.length !== cached.length) {
            if (id === openRef.current) rememberMessages(id, next);
            else messagesCacheRef.current.set(id, next);
          }
        }
        const bucket = inFlightByIdRef.current.get(id);
        if (bucket) {
          const filtered = bucket.filter(item => item.id !== messageId);
          inFlightByIdRef.current.set(id, filtered);
        }
        setMessagesById(prev => {
          const list = prev[id];
          if (!list) return prev;
          const next = list.filter(item => item.id !== messageId);
          if (next.length === list.length) return prev;
          rememberMessages(id, next);
          return {...prev, [id]: next};
        });
      }),
      engine.on('step', step => {
        const key = stepCacheKey(step.channelId, step.runId, step.handle);
        if (!stepsCacheRef.current.has(key)) return;
        let bucket = pendingStepsCacheRef.current.get(key);
        if (!bucket) { bucket = []; pendingStepsCacheRef.current.set(key, bucket); }
        bucket.push(step);
        if (pendingStepsTimerRef.current === null) {
          pendingStepsTimerRef.current = setTimeout(flushPendingStepsCache, 60);
        }
      }),
      engine.on('activity', item => {
        const id = item.channelId;
        if (activeRef.current) {
          tellNote(id, item);
          tellSpeed(id, item);
          if (!item.working) tellStream(id, item.handle, '');
        }
        if (id !== openRef.current) return;
        setActivityById(prev => {
          const map = prev[id] ?? EMPTY_ACTIVITY;
          const existing = map[item.handle];
          if (existing && existing.working === item.working) return prev;
          return {...prev, [id]: {...map, [item.handle]: item}};
        });
      }),
      engine.on('task', task => {
        setTasksById(prev => {
          const list = prev[task.channelId];
          // A channel not opened yet keeps the tasks it is heard of: enough to know one waits on the person.
          if (!list) return {...prev, [task.channelId]: [task]};
          const index = list.findIndex(item => item.id === task.id);
          if (index >= 0 && sameTask(list[index], task)) return prev;
          const next = index >= 0 ? list.map(item => (item.id === task.id ? task : item)) : [...list, task];
          return {...prev, [task.channelId]: next};
        });
      }),
      engine.on('snapshot', next => { for (const item of next.channels) notices.channel(item); }),
      engine.on('channel', notices.channel),
      engine.on('task', notices.task),
      engine.on('message', notices.message),
      engine.on('context', ({channelId, context}) => {
        if (activeRef.current) setLiveContext(channelId, context);
      }),
    ];
    // Sync current status immediately: `Engine` / `RemoteEngine` connect during render and may already be `'open'`.
    setStatus(engine.status);
    if (engine.status === 'open') reload();
    return () => {
      alive = false;
      clearSnapshotRetry();
      offBlur();
      offReturn();
      offOnline();
      offQuit();
      if (!phone) {
        void flushDrafts();
        configureDraftSaver(null);
        configureDraftImageStore(null);
      }
      if (pendingStepsTimerRef.current !== null) {
        clearTimeout(pendingStepsTimerRef.current);
        pendingStepsTimerRef.current = null;
      }
      pendingStepsCacheRef.current.clear();
      lastWatchedKeyRef.current = null;
      watchFlushScheduledRef.current = false;
      offs.forEach(off => off());
      if (!phone) engine.close();
    };
  }, [engine, remote, accept, acceptChannel, acceptSettings, loadChannel, fail, keepExtensions, rememberMessages, flushPendingStepsCache]);

  /** Asks for the snapshot after a change, in case the engine's own push is still on its way. */
  const refresh = useCallback(() => call('snapshot', {}).then(accept, fail), [call, accept, fail]);

  /** A channel the engine answered with, on screen at once. */
  const openChannel = useCallback((channel: Channel) => {
    acceptChannel(channel);
    open(channel.id);
    return channel;
  }, [acceptChannel, open]);

  const effectiveSnapshot = useMemo<Snapshot | null>(() => {
    if (!snapshot || !pendingTeam) return snapshot;
    if (pendingTeam.channelId) {
      return {
        ...snapshot,
        channels: snapshot.channels.map(item => (item.id === pendingTeam.channelId
          ? {...item, team: teamPreview(pendingTeam.setup, item.team ?? snapshot.team, snapshot.providers)}
          : item)),
      };
    }
    return {...snapshot, team: teamPreview(pendingTeam.setup, snapshot.team, snapshot.providers)};
  }, [snapshot, pendingTeam]);

  const channel: Channel | null = effectiveSnapshot?.channels.find(item => item.id === openId) ?? null;

  const actions = useMemo(() => ({
    open,
    /** Shows the Board, with no channel open. */
    goHome,
    /** Marks a channel's replies read without opening it. */
    markRead(id: string) { call('channels.read', {id}).catch(fail); },
    /** Writes to the lead, or with `threadId` in a task's thread, to its worker. Says whether the engine took it. */
    send(body: string, images?: ImageAttachment[], channelId?: string, threadId?: string, queue?: boolean): Promise<boolean> {
      const id = channelId ?? openRef.current;
      if (!id) return Promise.resolve(false);
      return call('send', {channelId: id, body, ...(images?.length ? {images} : null), ...(threadId ? {threadId} : null),
        ...(queue !== undefined ? {queue} : null)}).then(message => {
        if (id !== openRef.current) return true;
        if (activeRef.current && message.images?.length) prefetchKeptPictures(message.images);
        const bucket = inFlightByIdRef.current.get(id);
        if (bucket) bucket.push(message);
        setMessagesById(prev => {
          const list = prev[id] ?? EMPTY_MESSAGES;
          const next = appendMessage(list, message);
          if (next === list) return prev;
          rememberMessages(id, next);
          return {...prev, [id]: next};
        });
        return true;
      }, cause => { fail(cause); return false; });
    },
    /** Answers what an agent's CLI asks before it uses a tool. */
    allow(channelId: string, id: string, allow: boolean, answers?: Record<string, string>) { call('channels.allow', {channelId, id, allow, ...(answers ? {answers} : {})}).catch(fail); },
    /** Hands the messages that wait for the lead's next turn to it now. */
    sendNow(channelId?: string) {
      const id = channelId ?? openRef.current;
      if (id) call('send.now', {channelId: id}).catch(fail);
    },
    /** Removes one queued user message before the lead reads it and resolves with its original body. */
    cancelQueued(channelId: string, messageId?: string): Promise<string | null> {
      return call('send.cancel', messageId ? {channelId, messageId} : {channelId}).catch(error => {
        fail(error);
        return null;
      });
    },
    /** Stops a channel's lead and every task, or with `taskId` only that task. */
    stop(channelId?: string, taskId?: string) {
      const id = channelId ?? openRef.current;
      if (!id) return;
      call('stop', taskId ? {channelId: id, taskId} : {channelId: id}).then(() => {
        if (taskId) return;
        if (id === openRef.current) {
          setActivityById(prev => (prev[id] && Object.keys(prev[id]).length ? {...prev, [id]: EMPTY_ACTIVITY} : prev));
        }
        refresh();
      }, fail);
    },
    /** Everything one agent did in a run of a channel, oldest first (optionally paginated from the tail). */
    loadSteps(runId: string, handle: string, options?: {limit?: number; beforeId?: number}, channelId?: string): Promise<Step[]> {
      const id = channelId ?? openRef.current;
      if (!id) return Promise.resolve([]);
      const reqKey = `${id}:${runId}:${handle}:${options?.limit ?? ''}:${options?.beforeId ?? ''}`;
      const existing = inFlightStepsRef.current.get(reqKey);
      if (existing) return existing;
      const promise = call('steps', {
        channelId: id,
        runId,
        handle,
        ...(options?.limit !== undefined ? {limit: options.limit} : null),
        ...(options?.beforeId !== undefined ? {beforeId: options.beforeId} : null),
      }).finally(() => {
        if (inFlightStepsRef.current.get(reqKey) === promise) inFlightStepsRef.current.delete(reqKey);
      });
      inFlightStepsRef.current.set(reqKey, promise);
      return promise;
    },
    cachedSteps,
    cacheSteps,
    /** Has the engine stream one agent log's live steps to this socket, until what it returns is called. */
    watchSteps(target: StepWatchTarget, channelId?: string): () => void {
      const id = channelId ?? openRef.current;
      if (!id) return () => undefined;
      const watched = watchedStepsRef.current;
      const key = stepCacheKey(id, target.runId, target.handle);
      const schedule = () => {
        if (!engine || watchFlushScheduledRef.current) return;
        watchFlushScheduledRef.current = true;
        queueMicrotask(() => {
          watchFlushScheduledRef.current = false;
          const targets = Array.from(watched.values(), entry => entry.target);
          const nextKey = targets.map(t => stepCacheKey(t.channelId, t.runId, t.handle)).sort().join('\0');
          if (nextKey === lastWatchedKeyRef.current) return;
          lastWatchedKeyRef.current = nextKey;
          engine.call('steps.watch', {targets}).catch(() => undefined);
        });
      };
      const entry = watched.get(key);
      if (entry) entry.count++;
      else {
        watched.set(key, {target: {channelId: id, runId: target.runId, handle: target.handle}, count: 1});
        schedule();
      }
      let watching = true;
      return () => {
        if (!watching) return;
        watching = false;
        const now = watched.get(key);
        if (!now || --now.count > 0) return;
        watched.delete(key);
        schedule();
      };
    },
    loadEarlierMessages,
    /** Calls `heard` with each thing an agent does from now on. Returns what stops it. */
    onStep(heard: (step: Step) => void): () => void { return engine ? engine.on('step', heard) : () => undefined; },
    onExtensions(heard: (listed: Extensions) => void): () => void { return engine ? engine.on('extensions', heard) : () => undefined; },
    /** Calls `heard` with remote control's state whenever it changes. Returns what stops it. */
    onRemote(heard: (remote: Remote) => void): () => void { return engine ? engine.on('remote', heard) : () => undefined; },
    /** Asks remote control something: every answer is its whole state. */
    remote<M extends RemoteMethod>(method: M, params: Methods[M]['params']): Promise<Remote> { return call(method, params); },
    /** Where this computer's updater stands, as its window said, and each change. Returns what stops it. */
    onUpdate(heard: (state: UpdateSnapshot | null) => void): () => void {
      if (!engine) return () => undefined;
      const off = engine.on('updatestate', heard);
      call('updates.get', {}).then(heard, () => heard(null));
      return off;
    },
    /** Asks the computer's window to take an update step. */
    askUpdate(step: UpdateStep): Promise<{}> { return call('updates.ask', {do: step}); },
    /** Tells the engine where this window's updater stands, for a paired computer. */
    reportUpdate(state: UpdateSnapshot | null) { call('updates.report', {state}).catch(() => undefined); },
    /** Calls `heard` with each update step a paired computer asks for. Returns what stops it. */
    onUpdateAsked(heard: (step: UpdateStep) => void): () => void { return engine ? engine.on('updateasked', asked => heard(asked.do)) : () => undefined; },
    /** The logs folder and the end of its logs, for Copy in Settings › Updates & about. */
    readLogs(): Promise<{path: string; text: string}> { return call('logs.read', {}); },
    /** Sends a report from Send feedback, sealed on this computer. */
    sendFeedback(kind: FeedbackKind, message: string, logs: boolean): Promise<null> { return call('feedback.send', {kind, message, logs}); },
    /** Calls `heard` with the local models whenever they change, and as a download goes. Returns what stops it. */
    onLocal(heard: (local: LocalModels) => void): () => void { return engine ? engine.on('local', heard) : () => undefined; },
    /** Calls `heard` with each channel the engine changes, and with undefined on full snapshots. Returns what stops it. */
    onChannels(heard: (channel?: Channel) => void): () => void {
      if (!engine) return () => undefined;
      const offs = [engine.on('channel', channel => heard(channel)), engine.on('snapshot', () => heard(undefined))];
      return () => offs.forEach(off => off());
    },
    async createProject(params: {name: string; folder?: string | null; extraFolders?: string[]; seed?: string; picture?: string | null}, open = true): Promise<Project | null> {
      try {
        const project = await call('projects.create', params);
        acceptProject(project);
        const chat = await call('channels.create', {projectId: project.id});
        if (open) openChannel(chat);
        return project;
      } catch (cause) { fail(cause); return null; }
    },
    async resetApp(): Promise<Project> {
      const project = await call('app.reset', {});
      await refresh();
      return project;
    },
    updateProject(id: string, change: {name?: string; folder?: string | null; extraFolders?: string[]; seed?: string; picture?: string | null}) {
      const ticket = ++optimisticTicket.current;
      const current = snapshotRef.current;
      let previous: Project | null = null;
      if (current) {
        const patched = patchById(current.projects, id, change);
        if (patched.prev) {
          previous = patched.prev;
          projectTickets.current.set(id, ticket);
          const next = {...current, projects: patched.next};
          snapshotRef.current = next;
          setSnapshot(next);
        }
      }
      call('projects.update', {id, ...change}).then(updated => {
        if (projectTickets.current.get(id) === ticket) projectTickets.current.delete(id);
        acceptProject(updated);
      }, cause => {
        if (previous) {
          const latest = snapshotRef.current;
          if (latest) {
            const restored = restoreById(latest.projects, previous, projectTickets.current.get(id), ticket);
            if (restored !== latest.projects) {
              const next = {...latest, projects: restored};
              snapshotRef.current = next;
              setSnapshot(next);
            }
          }
          if (projectTickets.current.get(id) === ticket) projectTickets.current.delete(id);
        }
        fail(cause);
      });
    },
    /** Keeps a project's notes; fails when the engine would not take them. */
    saveNotes(id: string, notes: string): Promise<void> {
      return call('projects.update', {id, notes}).then(acceptProject, cause => { fail(cause); throw cause; });
    },
    removeProject(id: string) {
      const current = snapshotRef.current;
      const removedProjects = current ? removeByIds(current.projects, [id]) : {next: [], removed: []};
      const removedChannels = current ? removeByIds(current.channels, current.channels.filter(item => item.projectId === id).map(item => item.id)) : {next: [], removed: []};
      if (current && removedProjects.removed.length) {
        const next = {...current, projects: removedProjects.next, channels: removedChannels.next};
        snapshotRef.current = next;
        setSnapshot(next);
      }
      call('projects.remove', {id}).then(refresh, cause => {
        const latest = snapshotRef.current;
        if (latest && removedProjects.removed.length) {
          const next = {
            ...latest,
            projects: restoreRemoved(latest.projects, removedProjects.removed),
            channels: restoreRemoved(latest.channels, removedChannels.removed),
          };
          snapshotRef.current = next;
          setSnapshot(next);
        }
        fail(cause);
        refresh();
      });
    },
    /** Puts the projects in this order, on screen at once, taken back if refused. */
    reorderProjects(ids: string[]) {
      const current = snapshotRef.current;
      const previousProjects = current ? current.projects : null;
      if (current) {
        const next = {...current, projects: reorderByIds(current.projects, ids)};
        snapshotRef.current = next;
        setSnapshot(next);
      }
      call('projects.reorder', {ids}).catch(cause => {
        const latest = snapshotRef.current;
        if (latest && previousProjects) {
          const next = {...latest, projects: previousProjects};
          snapshotRef.current = next;
          setSnapshot(next);
        }
        fail(cause);
        refresh();
      });
    },
    /** A new team chat in a project, opened at once. */
    newChat(projectId: string, draft?: string): Promise<void> {
      return call('channels.create', {projectId}).then(chat => {
        if (draft) keepDraft(chat.id, draft);
        openChannel(chat);
      }, fail);
    },
    /** A project's artifacts, and those of the Claude account: `refresh` asks claude.ai anew. */
    artifacts(projectId: string): Promise<Artifact[]> { return call('artifacts.list', {projectId}); },
    readArtifact(path: string): Promise<FileView> { return call('artifacts.read', {path}); },
    removeArtifact(projectId: string, id: string): Promise<null> { return call('artifacts.remove', {projectId, id}); },
    claudeArtifacts(refresh: boolean): Promise<ClaudeArtifacts> { return call('artifacts.claude', {refresh}); },
    readClaudeArtifact(url: string, version: string): Promise<FileView> { return call('artifacts.claudeRead', {url, version}); },
    artifactPreview(path: string, dark: boolean): Promise<string | null> { return call('artifacts.preview', {path, dark}); },
    claudeArtifactPreview(url: string, version: string, dark: boolean): Promise<string | null> { return call('artifacts.claudePreview', {url, version, dark}); },
    /** Calls `heard` with the project whose artifacts changed. Returns what stops it. */
    onArtifacts(heard: (projectId: string) => void): () => void {
      return engine ? engine.on('artifacts', changed => heard(changed.projectId)) : () => undefined;
    },
    /** A new direct chat in a project, optionally on `seat`, opened at once. */
    newDirectChat(projectId: string, seat?: Seat): Promise<void> {
      const params = seat ? {projectId, provider: seat.provider, model: seat.model, effort: seat.effort, fast: seat.fast} : {projectId};
      return call('dms.create', params).then(chat => { openChannel(chat); }, fail);
    },
    /** Puts a direct chat on another model before its first message. */
    setModel(id: string, seat: Seat) {
      const ticket = ++optimisticTicket.current;
      const current = snapshotRef.current;
      let previous: Channel | null = null;
      if (current) {
        const patched = patchById(current.channels, id, {model: seat});
        if (patched.prev) {
          previous = patched.prev;
          channelTickets.current.set(id, ticket);
          const next = {...current, channels: patched.next};
          snapshotRef.current = next;
          setSnapshot(next);
        }
      }
      call('dms.setModel', {id, provider: seat.provider, model: seat.model, effort: seat.effort, fast: seat.fast}).then(updated => {
        if (channelTickets.current.get(id) === ticket) channelTickets.current.delete(id);
        acceptChannel(updated);
      }, cause => {
        if (previous) {
          const latest = snapshotRef.current;
          if (latest) {
            const restored = restoreById(latest.channels, previous, channelTickets.current.get(id), ticket);
            if (restored !== latest.channels) {
              const next = {...latest, channels: restored};
              snapshotRef.current = next;
              setSnapshot(next);
            }
          }
          if (channelTickets.current.get(id) === ticket) channelTickets.current.delete(id);
        }
        fail(cause);
      });
    },
    renameChannel(id: string, name: string) {
      const ticket = ++optimisticTicket.current;
      const current = snapshotRef.current;
      let previous: Channel | null = null;
      if (current) {
        const patched = patchById(current.channels, id, {name});
        if (patched.prev) {
          previous = patched.prev;
          channelTickets.current.set(id, ticket);
          const next = {...current, channels: patched.next};
          snapshotRef.current = next;
          setSnapshot(next);
        }
      }
      call('channels.rename', {id, name}).then(() => {
        if (channelTickets.current.get(id) === ticket) channelTickets.current.delete(id);
      }, cause => {
        if (previous) {
          const latest = snapshotRef.current;
          if (latest) {
            const restored = restoreById(latest.channels, previous, channelTickets.current.get(id), ticket);
            if (restored !== latest.channels) {
              const next = {...latest, channels: restored};
              snapshotRef.current = next;
              setSnapshot(next);
            }
          }
          if (channelTickets.current.get(id) === ticket) channelTickets.current.delete(id);
        }
        fail(cause);
      });
    },
    /** Removes chats one after another, each with everything kept for it, then asks for the snapshot once. Says whether every removal went through. */
    removeChats(ids: string[]): Promise<boolean> {
      const current = snapshotRef.current;
      const {next: remaining, removed} = current ? removeByIds(current.channels, ids) : {next: [], removed: []};
      if (current && removed.length) {
        const next = {...current, channels: remaining};
        snapshotRef.current = next;
        setSnapshot(next);
      }
      return ids.reduce<Promise<unknown>>((before, id) => before.then(() => call('channels.remove', {id})), Promise.resolve())
        .then(() => refresh().then(() => true), cause => {
          const latest = snapshotRef.current;
          if (latest && removed.length) {
            const next = {...latest, channels: restoreRemoved(latest.channels, removed)};
            snapshotRef.current = next;
            setSnapshot(next);
          }
          fail(cause);
          return false;
        });
    },
    /** Archives chats, or with `archived` false brings them back. Says whether it went through. */
    archiveChats(ids: string[], archived: boolean): Promise<boolean> {
      const current = snapshotRef.current;
      const ticket = ++optimisticTicket.current;
      const prevs: Channel[] = [];
      if (current && ids.length) {
        const archivedAt = archived ? Date.now() : null;
        let channels = current.channels;
        for (const id of ids) {
          const patched = patchById(channels, id, {archived, archivedAt});
          if (patched.prev) {
            prevs.push(patched.prev);
            channelTickets.current.set(id, ticket);
            channels = patched.next;
          }
        }
        if (prevs.length) {
          const next = {...current, channels};
          snapshotRef.current = next;
          setSnapshot(next);
        }
      }
      return call(archived ? 'dms.archive' : 'dms.unarchive', {ids}).then(() => {
        for (const prev of prevs) if (channelTickets.current.get(prev.id) === ticket) channelTickets.current.delete(prev.id);
        return true;
      }, cause => {
        if (prevs.length) {
          const latest = snapshotRef.current;
          if (latest) {
            let channels = latest.channels;
            for (const prev of prevs) channels = restoreById(channels, prev, channelTickets.current.get(prev.id), ticket);
            if (channels !== latest.channels) {
              const next = {...latest, channels};
              snapshotRef.current = next;
              setSnapshot(next);
            }
          }
          for (const prev of prevs) if (channelTickets.current.get(prev.id) === ticket) channelTickets.current.delete(prev.id);
        }
        fail(cause);
        return false;
      });
    },
    /** Whether what a usage limit pauses in a chat goes on by itself. */
    setAutoContinue(id: string, on: boolean) {
      const ticket = ++optimisticTicket.current;
      const current = snapshotRef.current;
      let previous: Channel | null = null;
      if (current) {
        const patched = patchById(current.channels, id, {autoContinue: on});
        if (patched.prev) {
          previous = patched.prev;
          channelTickets.current.set(id, ticket);
          const next = {...current, channels: patched.next};
          snapshotRef.current = next;
          setSnapshot(next);
        }
      }
      call('channels.autoContinue', {id, on}).then(() => {
        if (channelTickets.current.get(id) === ticket) channelTickets.current.delete(id);
      }, cause => {
        if (previous) {
          const latest = snapshotRef.current;
          if (latest) {
            const restored = restoreById(latest.channels, previous, channelTickets.current.get(id), ticket);
            if (restored !== latest.channels) {
              const next = {...latest, channels: restored};
              snapshotRef.current = next;
              setSnapshot(next);
            }
          }
          if (channelTickets.current.get(id) === ticket) channelTickets.current.delete(id);
        }
        fail(cause);
      });
    },
    /** Has what a usage limit paused in a chat go on now. */
    continueChat(id: string) { call('channels.continue', {id}).catch(fail); },
    /** Moves a channel to a folder; with `extraFolders`, they replace the ones it had. */
    setFolder(id: string, folder: string | null, extraFolders?: string[]) {
      const ticket = ++optimisticTicket.current;
      const current = snapshotRef.current;
      let previous: Channel | null = null;
      if (current) {
        const patch: Partial<Channel> = extraFolders !== undefined ? {folder, extraFolders} : {folder};
        const patched = patchById(current.channels, id, patch);
        if (patched.prev) {
          previous = patched.prev;
          channelTickets.current.set(id, ticket);
          const next = {...current, channels: patched.next};
          snapshotRef.current = next;
          setSnapshot(next);
        }
      }
      call('channels.setFolder', {id, folder, extraFolders}).then(updated => {
        if (channelTickets.current.get(id) === ticket) channelTickets.current.delete(id);
        acceptChannel(updated);
      }, cause => {
        if (previous) {
          const latest = snapshotRef.current;
          if (latest) {
            const restored = restoreById(latest.channels, previous, channelTickets.current.get(id), ticket);
            if (restored !== latest.channels) {
              const next = {...latest, channels: restored};
              snapshotRef.current = next;
              setSnapshot(next);
            }
          }
          if (channelTickets.current.get(id) === ticket) channelTickets.current.delete(id);
        }
        fail(cause);
      });
    },
    /** Keeps the team for one channel (when `channelId` is given) or the global default, shown at once and taken back if refused. */
    setTeam(setup: TeamSetup, channelId?: string) {
      const ticket = ++teamTicket.current;
      setTeamError(null);
      setPendingTeam({channelId, setup, ticket});
      call('team.set', channelId ? {...setup, channelId} : setup).then(team => {
        if (teamTicket.current !== ticket) return;
        acceptTeam(team, channelId);
        setPendingTeam(null);
      }, cause => {
        if (teamTicket.current === ticket) setPendingTeam(null);
        setTeamError(cause instanceof Error ? cause.message : String(cause));
      });
    },
    compact(id: string) { call('channels.compact', {id}).catch(fail); },
    setWorkspace(id: string, worktree: boolean) {
      const ticket = ++optimisticTicket.current;
      const current = snapshotRef.current;
      let previous: Channel | null = null;
      if (current) {
        const patched = patchById(current.channels, id, {worktree});
        if (patched.prev) {
          previous = patched.prev;
          channelTickets.current.set(id, ticket);
          const next = {...current, channels: patched.next};
          snapshotRef.current = next;
          setSnapshot(next);
        }
      }
      call('dms.setWorkspace', {id, worktree}).then(updated => {
        if (channelTickets.current.get(id) === ticket) channelTickets.current.delete(id);
        acceptChannel(updated);
      }, cause => {
        if (previous) {
          const latest = snapshotRef.current;
          if (latest) {
            const restored = restoreById(latest.channels, previous, channelTickets.current.get(id), ticket);
            if (restored !== latest.channels) {
              const next = {...latest, channels: restored};
              snapshotRef.current = next;
              setSnapshot(next);
            }
          }
          if (channelTickets.current.get(id) === ticket) channelTickets.current.delete(id);
        }
        fail(cause);
      });
    },
    setEffort(id: string, change: {effort?: string; fast?: boolean}) {
      const ticket = ++optimisticTicket.current;
      const current = snapshotRef.current;
      let previous: Channel | null = null;
      if (current) {
        const existing = current.channels.find(item => item.id === id);
        if (existing?.model) {
          const nextModel: Seat = {
            ...existing.model,
            ...(change.effort !== undefined ? {effort: change.effort} : null),
            ...(change.fast !== undefined ? {fast: change.fast} : null),
          };
          const patched = patchById(current.channels, id, {model: nextModel});
          if (patched.prev) {
            previous = patched.prev;
            channelTickets.current.set(id, ticket);
            const next = {...current, channels: patched.next};
            snapshotRef.current = next;
            setSnapshot(next);
          }
        }
      }
      call('dms.setEffort', {id, ...change}).then(updated => {
        if (channelTickets.current.get(id) === ticket) channelTickets.current.delete(id);
        acceptChannel(updated);
      }, cause => {
        if (previous) {
          const latest = snapshotRef.current;
          if (latest) {
            const restored = restoreById(latest.channels, previous, channelTickets.current.get(id), ticket);
            if (restored !== latest.channels) {
              const next = {...latest, channels: restored};
              snapshotRef.current = next;
              setSnapshot(next);
            }
          }
          if (channelTickets.current.get(id) === ticket) channelTickets.current.delete(id);
        }
        fail(cause);
      });
    },
    land(id: string, action: LandingAction) {
      return call('channels.land', {id, action}).then(updated => { acceptChannel(updated); return updated; }, cause => { fail(cause); throw cause; });
    },
    /** Looks for the CLIs again; with `updates`, for their newest versions too. Ends when the engine has looked. */
    refreshProviders(updates?: boolean) { return call('providers.refresh', {updates}).then(accept, fail); },
    install(provider: ProviderId) { call('providers.install', {provider}).catch(fail); },
    /** Downloads Chromium for Browser access; how it goes arrives in snapshots. */
    downloadBrowser() { call('browser.download', {}).catch(fail); },
    update(provider: ProviderId) { call('providers.update', {provider}).catch(fail); },
    signIn(provider: ProviderId) { call('providers.signIn', {provider}).catch(fail); },
    signOut(provider: ProviderId) { call('providers.signOut', {provider}).catch(fail); },
    /** Sends an authentication code from the browser to a CLI waiting for one during sign-in. */
    submitCode(provider: ProviderId, code: string) { return call('providers.submitCode', {provider, code}).then(() => undefined, cause => { fail(cause); throw cause; }); },
    /** Has the engine ask a CLI for its account and its usage limits again. */
    askLimits(provider: ProviderId) { call('providers.limits', {provider}).catch(fail); },
    /** Stops an install, an update or a sign-in. */
    cancel(provider: ProviderId) { call('providers.cancel', {provider}).catch(fail); },
    /** The models that run on this computer, and whether it can run them. */
    localModels(): Promise<LocalModels> { return call('local.list', {}); },
    /** Downloads a local model (and the engine, the first time). How it goes arrives through `onLocal`. Whoever asks
     * says what went wrong: Local models in Settings. */
    downloadLocal(id: string): Promise<LocalModels> { return call('local.download', {id}); },
    /** Stops a local model's download; the next goes on from what it fetched. */
    cancelLocal(id: string): Promise<LocalModels> { return call('local.cancel', {id}); },
    /** Removes a local model from this computer. Refused while a turn uses it. */
    removeLocal(id: string): Promise<LocalModels> { return call('local.remove', {id}); },
    /** Unloads a local model from memory, or without `id` unloads the running inference engine. Refused while a turn uses it. */
    unloadLocal(id?: string): Promise<LocalModels> { return call('local.unload', id ? {id} : {}); },
    /** The same from a chat's header, which says in the window when it could not. */
    unloadLocalNow(id?: string) { call('local.unload', id ? {id} : {}).catch(fail); },
    /** Brings a GGUF file into the models folder. */
    importLocal(path: string): Promise<LocalModels> { return call('local.import', {path}); },
    /** Asks the makers of the local models' engine for their newest release. */
    checkLocalEngine(): Promise<LocalModels> { return call('local.checkEngine', {}); },
    /** Brings the local models' engine up to that release. */
    updateLocalEngine(): Promise<LocalModels> { return call('local.updateEngine', {}); },
    /** Goes back to the engine's version Umbratic comes with. */
    resetLocalEngine(): Promise<LocalModels> { return call('local.resetEngine', {}); },
    /** Turns dictation with the model on this computer on, which downloads it, or off, which removes it. How the
     * download goes arrives through `onLocal`. */
    setDictationModel(on: boolean): Promise<LocalModels> { return call(on ? 'dictation.download' : 'dictation.remove', {}); },
    /** Opens the microphone for the model to write what it hears, once the person lets Umbratic hear it, and gives
     * the dictation's number. Why it could not is said in the window. */
    startDictation(): Promise<number> {
      return requestMicrophone().then(allowed => {
        if (!allowed) throw new Error('Umbratic may not use the microphone. Allow it in System Settings \u203a Privacy & Security \u203a Microphone.');
        return call('dictation.start', {});
      }).then(started => started.id, cause => { fail(cause); throw cause; });
    },
    /** Closes the microphone of that dictation, and gives all that was said. */
    stopDictation(id: number): Promise<string> { return call('dictation.stop', {id}).then(said => said.text); },
    /** Lists microphone input devices available on this computer. */
    dictationDevices(): Promise<DictationDevice[]> { return call('dictation.devices', {}); },
    /** Starts a shell command from a code block in a channel's folder. */
    shellRun(channelId: string, command: string, lang?: string): Promise<{id: string}> {
      return call('shell.run', lang ? {channelId, command, lang} : {channelId, command});
    },
    /** Writes text to stdin of a running shell command. */
    shellWrite(id: string, text: string): Promise<null> { return call('shell.write', {id, text}); },
    /** Stops a running shell command and its process group. */
    shellStop(id: string): Promise<null> { return call('shell.stop', {id}); },
    /** Calls `heard` with output chunks and the final exit status from `shell.run`. Returns what stops it. */
    onShell(heard: (event: ShellEvent) => void): () => void {
      return engine ? engine.on('shell', heard) : () => undefined;
    },
    /** Sends the next piece of a phone's dictation to the paired computer's dictation model, and gives the words so far. */
    feedDictation(id: number | null, audio: string, end: boolean): Promise<Dictated> { return call('dictation.feed', {id, audio, end}); },
    /** Calls `heard` with what a dictation has written so far as it grows, and with all of it as it ends: why, when
     * something is wrong, is said in the window too. Returns what stops it. */
    onDictation(heard: (dictated: Dictated) => void): () => void {
      return engine ? engine.on('dictation', dictated => { if (dictated.error) fail(dictated.error); heard(dictated); }) : () => undefined;
    },
    /** Streams live frames for one open browser session until the returned function is called. */
    watchBrowser(id: string): () => void {
      watchedBrowserRef.current = id;
      engine?.call('browser.watch', {id}).catch(() => undefined);
      return () => {
        if (watchedBrowserRef.current !== id) return;
        watchedBrowserRef.current = null;
        engine?.call('browser.watch', {id: null}).catch(() => undefined);
      };
    },
    /** Says a frame of the watched session is shown, so the next one may come. */
    shownBrowserFrame(id: string) {
      if (watchedBrowserRef.current === id) engine?.call('browser.watch', {id}).catch(() => undefined);
    },
    /** Calls `heard` with each live JPEG frame from the watched browser session. Returns what stops it. */
    onBrowserFrame(heard: (frame: BrowserFrame) => void): () => void {
      return engine ? engine.on('browserframe', heard) : () => undefined;
    },
    /** Streams live frames for one open background computer-use session until the returned function is called. */
    watchComputer(id: string): () => void {
      watchedComputerRef.current = id;
      engine?.call('computer.watch', {id}).catch(() => undefined);
      return () => {
        if (watchedComputerRef.current !== id) return;
        watchedComputerRef.current = null;
        engine?.call('computer.watch', {id: null}).catch(() => undefined);
      };
    },
    /** Says a frame of the watched session is shown, so the next one may come. */
    shownComputerFrame(id: string) {
      if (watchedComputerRef.current === id) engine?.call('computer.watch', {id}).catch(() => undefined);
    },
    /** Calls `heard` with each live JPEG frame from the watched computer-use session. Returns what stops it. */
    onComputerFrame(heard: (frame: ComputerFrame) => void): () => void {
      return engine ? engine.on('computerframe', heard) : () => undefined;
    },
    /** A CLI's plugins, connectors and skills, asked of the CLI itself. Whoever asks says what went wrong. */
    extensions(provider: ProviderId, refresh?: boolean) {
      return call('providers.extensions', refresh === undefined ? {provider} : {provider, refresh}).then(listed => {
        keepExtensions(listed);
        return listed;
      });
    },
    /** The first `most` plugins that match what was typed, among everything the CLI's marketplaces offer. */
    plugins(provider: ProviderId, query: string, most: number) { return call('providers.plugins', {provider, query, most}); },
    /** One change to a CLI's plugins or connectors, made by its own command; the lists as they are after it. */
    extend(change: Extend) {
      return call('providers.extend', change).then(listed => {
        keepExtensions(listed);
        return listed;
      });
    },
    browse(path?: string, files?: boolean) { return call('browse', {path, files}); },
    /** A picture file as something to draw, before a project keeps it; null (with the reason shown) if it can't be one. */
    async readProjectPicture(path: string): Promise<string | null> {
      try { return await call('projects.readPicture', {path}); } catch (cause) { fail(cause); return null; }
    },
    /** Reads a file in a channel's folder for the in-app file viewer. */
    readFile(channelId: string, path: string) { return call('files.read', {channelId, path}); },
    /** One page of a PDF or a document, drawn for the file viewer. */
    readPage(channelId: string, path: string, page: number, width: number) { return call('files.page', {channelId, path, page, width}); },
    /** The files and folders of a channel's folder (and extra folders) that `query` names best, at most `most`, best first. */
    findFiles(channelId: string, query: string, most: number, kind?: 'file' | 'folder') {
      return call('files.find', kind ? {channelId, query, most, kind} : {channelId, query, most});
    },
    /** The git branch a chat's model works on, for the buttons over the message box; null where there is none. */
    gitState(channelId: string) { return call('channels.git', {id: channelId}); },
    /** Lands a held-up task's changes again, takes them off, pushes them or opens a pull request for them: the task as
     * it is after. What could not be done is in its landing's `error`, or the promise fails with why. */
    changeTask(channelId: string, taskId: string, action: 'apply' | 'undo' | 'push' | 'openPr') {
      return call(`tasks.${action}`, {channelId, taskId});
    },
    /** What a finished task changed, as a unified diff. */
    taskDiff(channelId: string, taskId: string) { return call('tasks.diff', {channelId, taskId}); },
    /** Reads the markdown body of a single skill or command of a CLI's own, on demand. */
    readSkill(path: string) { return call('skills.read', {path}); },
    getSkill(name: string) { return call('skills.get', {name}); },
    saveSkill(name: string, description: string, body: string) { return call('skills.save', {name, description, body}); },
    removeSkill(name: string) { return call('skills.remove', {name}); },
    /** Runs an automation now; its schedule stays as it is. */
    runAutomation(id: string) { call('automations.run', {id}).catch(fail); },
    /** Pauses, resumes or edits an automation. Shows the change at once and restores it if refused. */
    setAutomation(id: string, change: {paused?: boolean; schedule?: Schedule; prompt?: string; title?: string; model?: Seat | null}) {
      const ticket = ++optimisticTicket.current;
      automationTickets.current.set(id, ticket);
      let previous: Automation | null = null;
      setAutomations(prev => {
        const patched = patchById(prev, id, change);
        previous = patched.prev;
        return patched.prev ? patched.next : prev;
      });
      return call('automations.set', {id, ...change}).then(result => {
        if (automationTickets.current.get(id) === ticket) automationTickets.current.delete(id);
        return result;
      }, cause => {
        if (previous) {
          const prevItem = previous;
          setAutomations(list => restoreById(list, prevItem, automationTickets.current.get(id), ticket));
        }
        if (automationTickets.current.get(id) === ticket) automationTickets.current.delete(id);
        fail(cause);
        throw cause;
      });
    },
    removeAutomation(id: string) {
      let removed: {item: Automation; index: number}[] = [];
      setAutomations(prev => {
        const out = removeByIds(prev, [id]);
        removed = out.removed;
        return out.removed.length ? out.next : prev;
      });
      call('automations.remove', {id}).catch(cause => {
        if (removed.length) setAutomations(prev => restoreRemoved(prev, removed));
        fail(cause);
      });
    },
    dismissError() { setError(null); },
    dismissTeamError() { setTeamError(null); },
    /**
     * Shows the change at once and saves it. When the engine refuses, the change is taken back and the reason shown
     * beside the settings.
     */
    setSettings(change: Partial<Settings>) {
      const ticket = ++settingTicket.current;
      const keys = Object.keys(change) as (keyof Settings)[];
      setSettingsError(null);
      setPending(state => {
        const tickets = {...state.tickets};
        keys.forEach(key => { tickets[key] = ticket; });
        return {values: {...state.values, ...change}, tickets};
      });
      const settle = () => setPending(state => {
        let changed = false;
        const values = {...state.values}, tickets = {...state.tickets};
        keys.forEach(key => {
          if (tickets[key] === ticket) {
            delete values[key];
            delete tickets[key];
            changed = true;
          }
        });
        return changed ? {values, tickets} : state;
      });
      call('settings.set', change).then(nextSettings => {
        acceptSettings(nextSettings);
        settle();
      }, cause => {
        settle();
        setSettingsError(cause instanceof Error ? cause.message : String(cause));
      });
    },
  }), [engine, open, goHome, openChannel, call, fail, accept, acceptProject, acceptChannel, acceptSettings, acceptTeam, refresh, keepExtensions, rememberMessages, cachedSteps, cacheSteps, loadEarlierMessages]);

  const settings = useMemo<Settings>(() => ({
    ...DEFAULT_SETTINGS,
    ...snapshot?.settings,
    ...pending.values,
    browser: {...DEFAULT_SETTINGS.browser, ...snapshot?.settings?.browser, ...pending.values.browser},
    computer: {...DEFAULT_SETTINGS.computer, ...snapshot?.settings?.computer, ...pending.values.computer},
  }), [snapshot?.settings, pending.values]);

  // The same object until something in it changes: a warmed environment hands it up to the window, and a new one on
  // every render would make the window render again without end.
  const hasEngine = !!engine;
  return useMemo(() => ({
    engine: hasEngine,
    status,
    snapshot: effectiveSnapshot,
    home,
    channel,
    messagesById,
    hasMoreById,
    loadingEarlierById,
    loadingById,
    activityById,
    tasksById,
    automations,
    skills,
    browsers,
    computers,
    error,
    teamError,
    settings,
    settingsError,
    reloads,
    extensionsByProvider,
    actions,
  }), [hasEngine, status, effectiveSnapshot, home, channel, messagesById, hasMoreById, loadingEarlierById, loadingById, activityById,
    tasksById, automations, skills, browsers, computers, error, teamError, settings, settingsError, reloads, extensionsByProvider, actions]);
}

/**
 * The other computers this one keeps pairings for (Environments in the sidebar), over a connection of its own to this
 * computer's engine: it stays while the window shows another computer. Every answer is the whole list.
 */
export function useEnvironments(props: EngineProps | undefined) {
  const engine = useMemo(() => (props ? new Engine(props.url, props.key, {events: ['environments', 'serverprompt']}) : null), [props?.url, props?.key]);
  const [environments, setEnvironments] = useState<Environment[]>([]);
  /** What `ssh` asks while it reaches a server, first asked first. */
  const [questions, setQuestions] = useState<ServerQuestion[]>([]);
  useEffect(() => {
    if (!engine) return;
    const refresh = () => { engine.call('environments.list', {}).then(setEnvironments, () => undefined); };
    const offs = [
      engine.onStatus(next => { if (next === 'open') refresh(); }),
      engine.onBehind(refresh),
      engine.on('environments', setEnvironments),
      engine.on('serverprompt', asked => setQuestions(now => ('closed' in asked
        ? now.filter(item => item.id !== asked.id)
        : [...now.filter(item => item.id !== asked.id), asked]))),
    ];
    if (engine.status === 'open') refresh();
    return () => { offs.forEach(off => off()); engine.close(); };
  }, [engine]);
  const actions = useMemo(() => {
    const call = <M extends 'environments.add' | 'environments.update' | 'environments.remove'>(method: M, params: Methods[M]['params']) =>
      (engine ? engine.call(method, params) : Promise.reject(new Error('The engine is not reachable.'))).then(list => { setEnvironments(list); return list; });
    return {
      /** Keeps a pairing with another computer; one with the same id is replaced. */
      addEnvironment: (name: string, pairing: unknown) => call('environments.add', {name, pairing}),
      /** Keeps a server reached over SSH as `user@host`, signing in with the private key file given, if one is. */
      addServer: (name: string, ssh: string, identity: string) => call('environments.add', {name, ssh, ...(identity ? {identity} : {})}),
      /** Answers a question `ssh` asked: what was typed, `yes` to trust a server, or null for Cancel; `remember` keeps a
       * password or passphrase in this computer's store of passwords. */
      answerQuestion: (id: string, answer: string | null, remember = false) => {
        setQuestions(now => now.filter(item => item.id !== id));
        engine?.call('environments.answer', {id, answer, remember}).catch(() => undefined);
      },
      /** Lists a folder of this computer, for choosing a private key: this computer's whichever environment is open. */
      browse: (path?: string, files?: boolean) => (engine ? engine.call('browse', {path, files}) : Promise.reject(new Error('The engine is not reachable.'))),
      /** Sets up a server over SSH and opens the tunnel to it: its engine's address and key. */
      connectServer: (id: string) => (engine ? engine.call('environments.connect', {id}) : Promise.reject(new Error('The engine is not reachable.'))),
      /** Re-runs setup for a server over SSH at this computer's version and opens a fresh tunnel to it. */
      updateServer: (id: string) => (engine ? engine.call('environments.serverUpdate', {id}) : Promise.reject(new Error('The engine is not reachable.'))),
      /** Closes the tunnel to a server over SSH. */
      disconnectServer: (id: string) => { engine?.call('environments.disconnect', {id}).catch(() => undefined); },
      /** Renames an environment, keeps what its link changed of its pairing, or the CLIs set up on a server. */
      updateEnvironment: (id: string, change: {name?: string; pairing?: unknown; clis?: ProviderId[]}) => call('environments.update', {id, ...change}),
      /** Forgets an environment and its pairing. */
      removeEnvironment: (id: string) => call('environments.remove', {id}),
      /** Resolves a Tailscale IPv4 or MagicDNS hostname to its `100.64.0.0/10` IPv4 (null if not found). */
      resolveEnvironmentHost: (host: string) => (engine ? engine.call('environments.resolve', {host}).then(result => result.ip, () => null) : Promise.resolve<string | null>(null)),
    };
  }, [engine]);
  return {environments, questions, ...actions};
}

export type EnvironmentsApi = ReturnType<typeof useEnvironments>;

export type EngineApi = ReturnType<typeof useEngine>;
export type Actions = EngineApi['actions'];
