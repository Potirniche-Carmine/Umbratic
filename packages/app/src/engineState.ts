import {mergeTasks} from './boardColumns';
import {EMPTY_CHAT, mergeMessages, remember, type ChatLog} from './chatLog';
import {configureDraftImageStore, configureDraftSaver, flushDrafts, hydrateDraftImages, hydrateDrafts} from './drafts';
import {Engine, type EngineLink, type EngineStatus} from './engine';
import {ios, notify, onOnline, onReturn, onWillTerminate, onWindowBlur} from './host';
import {Keyed} from './keyed';
import {keepNotes, keepSpeeds, tellNote, tellSpeed, tellStream} from './notes';
import {createNotifier, formatNoticeTitle, noticeShown, type Notice} from './notify';
import {kept, Overlay, put} from './optimistic';
import {fallbackChat} from './projects';
import type {Automation, BrowserSession, Channel, ComputerSession, ContextUsage, Events, Extensions, Message, Methods, ProviderId, Snapshot, Task, UmbraticSkill} from './protocol';
import {StepLogs} from './stepLogs';
import {prefetchKeptPictures, readKeptPicturesWith, retryKeptPictures} from './Thumb';
import {saysUnreachable} from './unreachable';

const MOST_CHATS = 24;
export const PAGE = 120;
const ERROR_SHOWN_MS = 6000;
const PICTURES_AHEAD = 6;

/** What the person can change before the engine has answered. */
export type Said = {snapshot: Snapshot | null; automations: Automation[]};
export type Problem = 'error' | 'teamError' | 'settingsError';
/** The computer notices of this engine name; none for the phone's. */
export type NoticeSource = {computer?: string; name?: string};

export type View = Said & Record<Problem, string | null> & {
  status: EngineStatus;
  /** How often everything was asked for again: what is on screen from before may have gaps. */
  reloads: number;
  openId: string | null;
  /** The Board is on screen: no chat is open, so nothing is read by being looked at. */
  home: boolean;
  chats: ReadonlyMap<string, ChatLog>;
  /** Every channel's tasks the Board shows, and all of those opened. */
  tasksById: Record<string, Task[]>;
  skills: UmbraticSkill[];
  browsers: BrowserSession[];
  computers: ComputerSession[];
  extensionsByProvider: Partial<Record<ProviderId, Extensions>>;
};

/** How full each chat's context is, as its lead works. */
export const contexts = new Keyed<ContextUsage>();

export function wordsOf(cause: unknown): string {
  return cause instanceof Error ? cause.message : String(cause);
}

/** What a snapshot change does to all that was said. */
export function inSnapshot(change: (last: Snapshot) => Snapshot): (said: Said) => Said {
  return said => (said.snapshot ? {...said, snapshot: change(said.snapshot)} : said);
}

export const withChannel = (channel: Channel) => inSnapshot(last => ({...last, channels: put(last.channels, channel)}));

/** All this window knows of one engine: what it said, what the person did since, and which chat is open. */
export class EngineState {
  view: View;
  readonly said: Overlay<Said>;
  readonly logs: StepLogs;
  /** This engine is the one on screen. */
  active = true;
  noticeSource: NoticeSource = {};
  /** The live session of each kind being looked at. */
  readonly watching: Record<'browser' | 'computer', string | null> = {browser: null, computer: null};
  private readonly heard = new Set<() => void>();
  private readonly opening = new Map<string, symbol>();
  private focused = true;
  private loaded = false;

  /** `remote`: a link made elsewhere, for a phone or another computer. Whoever made it closes it. */
  constructor(readonly link: EngineLink, readonly remote: boolean, home: boolean) {
    this.logs = new StepLogs(link);
    this.said = new Overlay<Said>({snapshot: null, automations: []}, shown => this.update(shown));
    this.view = {
      ...this.said.shown, status: link.status, reloads: 0, openId: null, home, chats: new Map(), tasksById: {}, skills: [], browsers: [], computers: [],
      extensionsByProvider: {}, error: null, teamError: null, settingsError: null,
    };
  }

  readonly subscribe = (tell: () => void) => {
    this.heard.add(tell);
    return () => { this.heard.delete(tell); };
  };

  update(change: Partial<View>) {
    const next = kept(this.view, {...this.view, ...change});
    if (next === this.view) return;
    this.view = next;
    this.heard.forEach(tell => tell());
  }

  readonly call = <M extends keyof Methods>(method: M, params: Methods[M]['params']): Promise<Methods[M]['result']> => this.link.call(method, params);

  /** Asks for something whose answer nobody waits for; why it could not be done is shown. */
  readonly ask = <M extends keyof Methods>(method: M, params: Methods[M]['params']) => { this.call(method, params).catch(this.fail); };

  private quietly<M extends keyof Methods>(method: M, params: Methods[M]['params']) { this.call(method, params).catch(() => undefined); }

  readonly fail = (cause: unknown) => this.problem('error', wordsOf(cause));

  /** Shows what went wrong for a while. */
  problem(kind: Problem, words: string) {
    this.update({[kind]: words});
    setTimeout(() => { if (this.view[kind] === words) this.update({[kind]: null}); }, ERROR_SHOWN_MS);
  }

  channel(id: string | null): Channel | undefined { return this.view.snapshot?.channels.find(item => item.id === id); }

  // ---- Chats

  private setChat(id: string, change: Partial<ChatLog>) {
    const chats = new Map(this.view.chats);
    remember(chats, id, {...(chats.get(id) ?? EMPTY_CHAT), ...change}, MOST_CHATS);
    // A chat that is not on screen changes without a draw.
    if (id === this.view.openId) this.update({chats}); else this.view = {...this.view, chats};
  }

  readonly open = (id: string) => {
    this.update({openId: id, home: false});
    this.load(id);
  };

  /** Shows the Board, with no chat open. */
  readonly goHome = () => this.update({openId: null, home: true});

  /** Reads a chat: only what is new when it was read before, else its newest page. */
  private load(id: string, whole = false) {
    const ticket = Symbol(id);
    this.opening.set(id, ticket);
    const before = this.view.chats.get(id)?.messages ?? [];
    const last = before.at(-1)?.seq;
    const since = whole ? undefined : last;
    this.setChat(id, {loading: before.length ? null : 'chat'});
    this.call('channels.open', {id, includeLast: false, ...(since === undefined ? {limit: PAGE} : {afterSeq: since})}).then(opened => {
      if (this.opening.get(id) !== ticket) return;
      const now = this.view.chats.get(id)?.messages ?? [];
      // Read whole, only what arrived since it was asked for still counts.
      const known = since === undefined ? now.filter(message => last === undefined || message.seq > last) : now;
      const messages = mergeMessages(opened.messages, known);
      this.setChat(id, {
        messages, loading: null, activity: Object.fromEntries(opened.activity.map(item => [item.handle, item])),
        ...(since === undefined ? {hasMore: opened.hasMore} : null),
      });
      this.update({tasksById: {...this.view.tasksById, [id]: opened.tasks}});
      if (!this.active) return;
      prefetchKeptPictures(messages.flatMap(message => message.images ?? []).slice(-PICTURES_AHEAD));
      keepNotes(id, opened.activity);
      keepSpeeds(id, opened.activity);
    }, cause => {
      if (this.opening.get(id) !== ticket) return;
      this.setChat(id, {loading: null});
      if (id === this.view.openId) this.fail(cause);
    });
  }

  readonly loadEarlier = (id = this.view.openId) => {
    const chat = id ? this.view.chats.get(id) : undefined;
    const first = chat?.messages[0];
    if (!id || !chat?.hasMore || chat.loading || !first) return;
    this.setChat(id, {loading: 'earlier'});
    this.call('channels.earlier', {id, beforeSeq: first.seq, limit: PAGE}).then(earlier => {
      this.setChat(id, {messages: mergeMessages(this.view.chats.get(id)?.messages ?? [], earlier.messages), hasMore: earlier.hasMore, loading: null});
    }, cause => {
      this.setChat(id, {loading: null});
      this.fail(cause);
    });
  };

  addMessage(message: Message) {
    const id = message.channelId, chat = this.view.chats.get(id);
    if (this.active && id === this.view.openId) prefetchKeptPictures(message.images ?? []);
    if (chat) this.setChat(id, {messages: mergeMessages(chat.messages, [message])});
  }

  private readonly hearMessage = (message: Message) => {
    const id = message.channelId, reply = message.main && message.from !== 'user';
    if (this.active && reply) tellStream(id, message.from, '');
    this.addMessage(message);
    if (reply && this.active && this.focused && id === this.view.openId) this.quietly('channels.read', {id});
  };

  private readonly hearActivity = (item: Events['activity']) => {
    const {channelId: id, handle, working} = item;
    if (this.active) {
      tellNote(id, item);
      tellSpeed(id, item);
      if (!working) tellStream(id, handle, '');
    }
    const chat = this.view.chats.get(id);
    // Its words and speed are drawn where they are shown, not with the chat.
    if (chat && !(handle in chat.activity && chat.activity[handle].working === working)) this.setChat(id, {activity: {...chat.activity, [handle]: item}});
  };

  // ---- What the engine says

  readonly accept = (snapshot: Snapshot) => {
    const wasOpen = this.channel(this.view.openId);
    this.said.hear(said => ({...said, snapshot}));
    const {channels, current} = this.said.shown.snapshot ?? snapshot;
    const live = new Set(channels.map(item => item.id));
    if (!this.remote) {
      hydrateDrafts(snapshot.drafts, live);
      hydrateDraftImages(snapshot.draftImages ?? [], live);
    }
    if (this.active) contexts.clear(live);
    const chats = new Map([...this.view.chats].filter(([id]) => live.has(id)));
    this.update({
      chats: chats.size === this.view.chats.size ? this.view.chats : chats,
      tasksById: Object.fromEntries(Object.entries(this.view.tasksById).filter(([id]) => live.has(id))),
    });
    const {home, openId} = this.view;
    if (home || (openId && live.has(openId))) return;
    const next = fallbackChat(channels, current, wasOpen);
    if (next) this.open(next); else this.goHome();
  };

  readonly keepExtensions = (listed: Extensions) => {
    this.update({extensionsByProvider: {...this.view.extensionsByProvider, [listed.provider]: listed}});
    return listed;
  };

  readonly refresh = () => this.call('snapshot', {}).then(this.accept, this.fail);

  /** Everything on screen again: after a reconnect, and when the engine says this window missed events. */
  private readonly reload = async () => {
    const {openId} = this.view;
    this.logs.restart();
    if (this.remote) this.watchStream();
    for (const kind of ['browser', 'computer'] as const) if (this.watching[kind]) this.quietly(`${kind}.watch`, {id: this.watching[kind]});
    // What is on screen stays until it is read again; the rest is read whole when it is next opened.
    this.view = {...this.view, chats: new Map([...this.view.chats].filter(([id]) => id === openId))};
    if (this.loaded) this.update({reloads: this.view.reloads + 1});
    this.loaded = true;
    if (this.active) {
      contexts.clear();
      retryKeptPictures();
    }
    if (openId) this.load(openId, true);
    await Promise.all([this.loadSnapshot(1000), this.loadLists()]);
  };

  /** The first snapshot is asked for until it is here: without it there is nothing to show. */
  private async loadSnapshot(retryMs: number) {
    try {
      const snapshot = await this.call('snapshot', {fast: true});
      this.notices.seedChannels(snapshot.channels);
      this.accept(snapshot);
    } catch (cause) {
      this.fail(cause);
      setTimeout(() => { if (!this.view.snapshot && this.link.status === 'open') void this.loadSnapshot(Math.min(retryMs * 2, 5000)); }, retryMs);
    }
  }

  private async loadLists() {
    const sessions = !ios;
    try {
      const [board, automations, skills, browsers, computers] = await Promise.all([
        this.call('board', {}),
        this.call('automations.list', {}),
        this.call('skills.list', {}).catch(() => []),
        sessions ? this.call('browser.list', {}).catch(() => []) : [],
        sessions ? this.call('computer.list', {}).catch(() => []) : [],
      ]);
      this.notices.seedTasks(board.tasks);
      this.said.hear(said => ({...said, automations}));
      this.update({tasksById: mergeTasks(this.view.tasksById, board.tasks), skills, browsers, computers});
    } catch (cause) { this.fail(cause); }
  }

  /** A phone or another computer hears the words of the chat on screen alone. */
  watchStream() {
    this.quietly('streams.watch', {channelId: this.active ? this.view.openId : null, delta: true});
  }

  private readonly notices = createNotifier(
    notice => this.notify(notice),
    // Nothing is told about the chat the person is looking at.
    id => this.focused && this.active && id === this.view.openId,
  );

  private notify({kind, title, ...notice}: Notice) {
    const shown = noticeShown(kind);
    if (shown) notify({...notice, title: formatNoticeTitle(title, this.noticeSource.name), computer: this.noticeSource.computer, sound: shown.sound});
  }

  // ---- The link

  /** Pictures come from the engine on screen: another computer's are on its disk, not this one's. */
  showPictures(): () => void {
    const {link} = this;
    readKeptPicturesWith(
      (path, maxPx) => link.call('images.read', maxPx ? {path, maxPx} : {path}), !this.remote,
      link.mediaUrl ? (path, maxPx) => link.mediaUrl?.(path, maxPx) ?? null : null,
    );
    contexts.clear();
    return () => readKeptPicturesWith(null);
  }

  /** Listens until what this returns is called. */
  start(): () => void {
    const {link} = this;
    const offs = [
      link.onStatus(status => {
        this.update({status, ...(status === 'open' && saysUnreachable(this.view.error) ? {error: null} : null)});
        if (status === 'open') void this.reload();
      }),
      link.onBehind(() => void this.reload()),
      link.on('snapshot', next => { this.accept(next); next.channels.forEach(this.notices.channel); }),
      link.on('channel', channel => { this.said.hear(withChannel(channel)); this.notices.channel(channel); }),
      link.on('settings', settings => this.said.hear(inSnapshot(last => ({...last, settings})))),
      link.on('extensions', this.keepExtensions),
      link.on('automations', automations => this.said.hear(said => ({...said, automations}))),
      link.on('skills', skills => this.update({skills})),
      link.on('browsers', browsers => this.update({browsers})),
      link.on('computers', computers => this.update({computers})),
      link.on('stream', item => { if (this.active) tellStream(item.channelId, item.handle, item.text); }),
      link.on('context', ({channelId, context}) => { if (this.active) contexts.set(channelId, kept(contexts.get(channelId), context)); }),
      link.on('message', message => { this.hearMessage(message); this.notices.message(message); }),
      link.on('messageremoved', ({channelId, messageId}) => {
        const messages = this.view.chats.get(channelId)?.messages;
        if (messages) this.setChat(channelId, {messages: messages.filter(item => item.id !== messageId)});
      }),
      link.on('step', step => this.logs.hear(step)),
      link.on('activity', this.hearActivity),
      link.on('task', task => { this.update({tasksById: mergeTasks(this.view.tasksById, [task])}); this.notices.task(task); }),
      ...this.listenToWindow(),
    ];
    if (link.status === 'open') void this.reload();
    return () => {
      offs.forEach(off => off());
      if (!this.remote) link.close();
    };
  }

  /** The window comes and goes; this computer's engine also keeps its drafts. */
  private listenToWindow(): (() => void)[] {
    const {link, remote} = this;
    const local = link instanceof Engine ? link : null;
    const keepDrafts = () => { if (!remote) void flushDrafts(); };
    if (!remote) {
      configureDraftSaver((id, body) => link.call('channels.setDraft', {id, body}));
      configureDraftImageStore({save: (id, images) => link.call('channels.setDraftImages', {id, images}), load: id => link.call('channels.draftImages', {id})});
    }
    return [
      onWindowBlur(() => { this.focused = false; keepDrafts(); }),
      onReturn(() => {
        this.focused = true;
        local?.wake();
        const shown = this.active ? this.channel(this.view.openId) : undefined;
        if (shown?.unread) this.quietly('channels.read', {id: shown.id});
      }),
      onOnline(() => local?.wake()),
      onWillTerminate(keepDrafts),
      () => {
        if (remote) return;
        keepDrafts();
        configureDraftSaver(null);
        configureDraftImageStore(null);
      },
    ];
  }
}
