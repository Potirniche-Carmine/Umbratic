import React, {memo, useCallback, useMemo, useRef, useState, useEffect, type RefObject} from 'react';
import {StyleSheet, Text, View, type ViewStyle} from 'react-native';
import {AskRow} from './AskRow';
import type {ChangesActions} from './ChangesLine';
import type {ChatLimit} from './Chat';
import type {ChatLog} from './chatLog';
import {Composer, type ComposerHandle} from './Composer';
import {DiffView} from './DiffView';
import {addedFolders} from './folders';
import {GitActions} from './GitActions';
import {ChannelHeader, DmHeader} from './Header';
import {web} from './host';
import {KeptChats} from './KeptChats';
import {loadedIn, type LoadedLocal} from './localModels';
import {appleKeys} from './keys';
import type {ShellRunner} from './Markdown';
import {Members} from './Members';
import {kept} from './optimistic';
import {PastChats} from './PastChats';
import type {Agent, Channel, Settings, Snapshot} from './protocol';
import {QuestionCard} from './QuestionCard';
import {RunningCard} from './RunningCard';
import type {Run} from './runs';
import {queuedMessagePreview} from './schedules';
import {withShortcut} from './shortcuts';
import {pausedLine, suggestedReply, taskThread} from './tasks';
import {TaskThread} from './TaskThread';
import {agentModelName, subagentsAtWork} from './team';
import {themed} from './theme';
import {DEFAULT_PANEL_WIDTH, ThreadsPanel, type PanelView} from './ThreadsPanel';
import type {Actions, EngineApi} from './useEngine';
import {directChat, type DirectChat, type Moves, type Now} from './windowMoves';
import type {ChangeUi} from './windowUi';
import type {StepsSource} from './Work';
import type {homeDictation} from './dictating';

const ROSTER: PanelView = {kind: 'roster'};

/** What `make` made for a chat, the same each time the chat is open until `deps` change: what is drawn from it stays. */
function usePerChat<T>(id: string, make: (id: string) => T, deps: React.DependencyList): T {
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const made = useMemo(() => new Map<string, T>(), deps);
  const known = made.get(id);
  if (known !== undefined) return known;
  const fresh = make(id);
  made.set(id, fresh);
  return fresh;
}

/** `value`, as the very same objects wherever it says what it said when last drawn. */
export function useKept<T>(value: T): T {
  const last = useRef(value);
  last.current = kept(last.current, value);
  return last.current;
}

/** Where the steps of one chat's agents come from. */
function stepsOf(actions: Actions, channelId: string): StepsSource {
  return {
    channelId,
    load: (runId, handle, options) => actions.loadSteps(runId, handle, options, channelId),
    listen: actions.onStep,
    cached: (runId, handle) => actions.cachedSteps(runId, handle, channelId),
    cache: (runId, handle, steps, hasMore) => actions.cacheSteps({runId, handle}, {steps, hasMore}, channelId),
    watch: target => actions.watchSteps(target, channelId),
  };
}

function limitOf(channel: Channel, line: string | null, {setAutoContinue, continueChat}: Actions, may: Now['may']): ChatLimit | null {
  return line === null ? null : {
    line, auto: channel.autoContinue, over: channel.waiting === 'limit',
    onAuto: may('channels.autoContinue', on => setAutoContinue(channel.id, on)),
    onContinue: may('channels.continue', () => continueChat(channel.id)),
  };
}

export type WorkspaceProps = {
  api: EngineApi; now: Now; moves: Moves; change: ChangeUi;
  snapshot: Snapshot; channel: Channel; chat: ChatLog; runs: Run[];
  composer: RefObject<ComposerHandle | null>;
  /** The model of this computer in memory. */
  loaded: LoadedLocal | null;
  dictation: ReturnType<typeof homeDictation>;
  /** Why nothing can be sent now. */
  disconnected: string | null;
  /** Something open over the window has the keys. */
  held: boolean;
  /** Another computer that takes messages but no files from here. */
  remote: boolean;
  feedback: React.ReactNode;
};

/** What the composer's buttons say. */
function useTips({sendWithEnter, shortcuts}: Settings, dmName: string | null) {
  return useMemo(() => {
    const mac = appleKeys();
    const enter = mac ? '↩' : 'Enter', mod = mac ? '⌘↩' : 'Ctrl+Enter', shift = mac ? '⇧⌘↩' : 'Ctrl+Shift+Enter';
    return {
      send: `Send (${sendWithEnter ? enter : mod})`,
      // Sends the other way than Queue messages while the team works.
      alternate: sendWithEnter ? mod : shift,
      stop: withShortcut(dmName ? `Stop ${dmName}` : 'Stop the team', 'run.stop', shortcuts, mac),
    };
  }, [sendWithEnter, shortcuts, dmName]);
}

/** Above the composer. What an agent asks takes the git buttons' place: those show only while nothing runs. */
function useAbove({api: {actions}, now: {can}, moves, channel, dictation, feedback}: WorkspaceProps) {
  const styles = useStyles();
  const {id} = channel;
  const {asking} = channel;
  return useMemo(() => {
    if (asking?.questions?.length) return <QuestionCard key={asking.id} asking={asking} questions={asking.questions} speech={dictation.speech}
      onAnswer={(asked, answers) => actions.allow({channelId: id, id: asked, allow: true, answers})}
      onDismiss={asked => actions.allow({channelId: id, id: asked, allow: false})} />;
    if (asking) return <AskRow key={asking.id} asking={asking} onAnswer={(asked, allow, always) => actions.allow({channelId: id, id: asked, allow, always})} />;
    return <>
      {can('channels.git') ? <GitActions channel={channel} load={actions.gitState} onSend={moves.send} /> : null}
      {feedback ? <><View style={styles.grow} />{feedback}</> : null}
    </>;
  }, [asking, dictation.speech, actions, id, can, channel, moves, feedback, styles.grow]);
}

function useFindFiles({id, folder, extraFolders}: Channel, {can}: Now, actions: Actions) {
  // `@` finds files in the chat's folder or any extra folders attached to it.
  const searchable = !!folder || extraFolders.length > 0;
  return useMemo(() => (searchable && can('files.find')
    ? (query: string, kind?: 'file' | 'folder') => actions.findFiles(id, query, 8, kind) : undefined), [searchable, can, id, actions]);
}

/** Over the foot of the chat, above the composer: it comes and goes without moving either. */
function ErrorRow({api: {actions, error, teamError}}: {api: EngineApi}) {
  const styles = useStyles();
  const said = error ?? teamError;
  return said ? <View style={styles.errorRow}><View style={styles.errorPlace} pointerEvents="box-none">
    <Text accessibilityRole="alert" style={styles.error} onPress={error ? actions.dismissError : actions.dismissTeamError}>{said}</Text>
  </View></View> : null;
}

/** The chat on screen: its header, messages and composer, and the panel beside it. */
export function Workspace(props: WorkspaceProps) {
  const {api, now, moves, snapshot, channel, chat, runs, composer, dictation, disconnected} = props;
  const {actions} = api;
  const {ui, can, may, settings, tasks, fresh, channels} = now;
  const {id} = channel;
  const {messages, activity} = chat;
  const {providers} = snapshot;
  const styles = useStyles();
  const dm = useMemo(() => directChat(channel), [channel]);
  const paused = !!ui.settings;
  const team = channel.team ?? snapshot.team;
  const agents = useKept(useMemo((): Agent[] => (dm
    ? [{...dm.model, handle: 'lead', role: 'lead', name: providers.find(item => item.id === dm.model.provider)?.agent ?? dm.model.provider}]
    : team.agents), [dm, providers, team]));
  const lead = agents.at(0);
  const dmName = dm && lead ? agentModelName(lead, providers) : null;

  // A new source each time the engine was asked for everything again: an open log asks for its steps again.
  const steps = usePerChat(id, chatId => stepsOf(actions, chatId), [actions, api.reloads]);
  const shell = usePerChat<ShellRunner | null>(id, channelId => (can('shell.run')
    ? {channelId, run: actions.shellRun, write: actions.shellWrite, stop: actions.shellStop, onShell: actions.onShell} : null), [can, actions]);
  const live = useMemo(() => new Set(channels.map(item => item.id)), [channels]);
  const browsers = useKept(api.browsers.filter(item => item.channelId === id));
  const computers = useKept(api.computers.filter(item => item.channelId === id));
  const pause = pausedLine(channel, providers, tasks);
  const limit = useMemo(() => limitOf(channel, pause, actions, may), [channel, pause, actions, may]);
  const loaded = useMemo(() => loadedIn(props.loaded, {direct: !!dm, agents, messages, tasks}), [props.loaded, dm, agents, messages, tasks]);
  const openFile = may('files.read', moves.openFile);

  const onSaveWidth = useCallback((composerWidth: number) => moves.setView({composerWidth}), [moves]);

  const above = useAbove(props);
  const queued = useKept(useMemo(() => (channel.queued.length
    ? channel.queued.map(item => queuedMessagePreview(item, messages.find(message => message.id === item))) : undefined), [channel.queued, messages]));
  const onEditQueued = useCallback((item: string) => {
    void moves.takeQueued(item).then(text => { if (text !== null) composer.current?.putDraft(text); });
  }, [moves, composer]);
  const atWork = useKept(useMemo(() => subagentsAtWork(activity, providers), [activity, providers]));
  const extraFolders = useMemo(() => addedFolders(channel, snapshot.projects.find(item => item.id === channel.projectId)), [channel, snapshot.projects]);
  const onFindFiles = useFindFiles(channel, now, actions);
  const leadExtensions = lead && api.extensionsByProvider[lead.provider];
  const leadProvider = lead?.provider, unlisted = !leadExtensions;
  const onEnsureLeadActions = useCallback(() => {
    if (leadProvider && unlisted) actions.extensions(leadProvider).catch(() => undefined);
  }, [leadProvider, unlisted, actions]);
  const {sendWithEnter, shortcuts} = settings;
  const tips = useTips(settings, dmName);

  const header = {
    panelOpen: ui.panelOpen, loaded, onUnload: actions.unloadLocalNow, onTogglePanel: moves.togglePanel,
    panelTip: withShortcut(`${ui.panelOpen ? 'Hide' : 'Show'} ${dm ? 'chats' : 'members'}`, 'threads.toggle', shortcuts, appleKeys()),
  };
  const sendNow = channel.sendNow ? moves.sendNow : undefined;
  return <>
    <View style={styles.chatColumn}>
      {dm ? <DmHeader {...header} channel={dm} fresh={fresh} providers={providers} working={dm.working}
        onPickModel={moves.pickModel} onWorkspace={may('dms.setWorkspace', moves.setWorkspace)}
        onEffort={may('dms.setEffort', moves.setEffort)} onCompact={may('channels.compact', moves.compact)}
        onNewChat={moves.sameModelChat} />
        : <ChannelHeader {...header} channel={channel} />}
      <View style={styles.chatArea}>
        <KeptChats live={live} shell={shell} channelId={id} working={channel.working} limit={limit} agents={agents} messages={messages} runs={runs} tasks={tasks}
          landing={channel.landing} providers={providers} activity={activity} userName={settings.userName} direct={!!dm} paused={paused}
          loading={chat.loading === 'chat'} hasMoreEarlier={chat.hasMore} loadingEarlier={chat.loading === 'earlier'} onLoadEarlier={moves.loadEarlier}
          steps={steps} onSend={moves.send} onLand={may('channels.land', moves.land)} onOpenThreads={moves.openThreads}
          onOpenAgent={moves.openAgent} onOpenTask={moves.openTask} onOpenFile={openFile} onOpenChat={moves.openChat}
          automations={api.automations} onOpenAutomation={may('automations.set', moves.openAutomation)}
          onOpenSkill={may('skills.get', moves.openSkill)}
          queued={channel.queued} sent={channel.sent} read={channel.read} onSendNow={sendNow} />
        <RunningCard channelId={id} direct={!!dm} working={channel.working} paused={paused} runId={runs.at(-1)?.id ?? null} activity={activity}
          tasks={tasks} agents={agents} providers={providers} steps={steps} browsers={browsers} computers={computers}
          onOpenBrowser={moves.openBrowser} onOpenComputer={moves.openComputer} onOpenAgent={moves.openAgent} onOpenTask={moves.openTask} />
      </View>
      <ErrorRow api={api} />
      <Composer ref={composer} channelId={id} working={channel.working || !!channel.pausedUntil} agentName={dmName ?? undefined}
        sendWithEnter={sendWithEnter} queueMessages={settings.queueMessages} autoFocus={!props.held && !paused}
        savedWidth={settings.composerWidth} onSaveWidth={onSaveWidth} tips={tips} mentions={atWork}
        leadActions={leadExtensions?.skills} onEnsureLeadActions={may('providers.extensions', onEnsureLeadActions)}
        connectors={leadExtensions?.connectors} goal={providers.find(item => item.id === lead?.provider)?.goal ?? null} onFindFiles={onFindFiles}
        access={snapshot.team.access} onAccess={moves.setAccess} onSend={moves.send} onStop={moves.stop} onHeld={moves.composerHeld}
        queuedItems={queued} onSendNow={sendNow} onEditQueued={onEditQueued} onCancelQueued={moves.cancelQueued}
        above={above} suggestion={suggestedReply(channel, settings.suggestReplies)} speech={dictation.speech} dictation={dictation.controls}
        onPickFile={moves.pickFile} extraFolders={extraFolders}
        onAddFolder={may('channels.setFolder', moves.addFolder)} onRemoveFolder={may('channels.setFolder', moves.removeFolder)}
        remote={props.remote} disconnected={disconnected} />
    </View>
    <Panel {...props} dm={dm} agents={agents} steps={steps} />
  </>;
}

/** Beside the chat: its members or a DM's past chats, and what was opened from them or the chat. */
function Panel({api, now, moves, change, snapshot, channel, chat, runs, disconnected, dm, agents, steps}: WorkspaceProps & {
  dm: DirectChat | null; agents: Agent[]; steps: StepsSource;
}) {
  const {actions} = api;
  const {ui, may, settings, tasks, channels} = now;
  const {id} = channel;
  const {messages, activity} = chat;
  const {providers} = snapshot;
  const paused = !!ui.settings;
  const team = channel.team ?? snapshot.team;
  const openFile = may('files.read', moves.openFile);
  const changes = useMemo((): ChangesActions => ({
    act: may<ChangesActions['act']>('tasks.apply', (taskId, action) => actions.changeTask(id, taskId, action)), view: moves.openDiff,
  }), [id, actions, moves, may]);

  const view = ui.panel?.chatId === id ? ui.panel.view : ROSTER;
  const task = !dm && (view.kind === 'task' || view.kind === 'diff') ? tasks.find(item => item.id === view.taskId) : undefined;
  const taskId = task?.id;
  const thread = useMemo(() => (taskId ? taskThread(messages, taskId) : []), [messages, taskId]);
  const showPanel = useCallback((next: PanelView) => change({panel: {chatId: id, view: next}}), [change, id]);
  const toRoster = useCallback(() => change({panel: null}), [change]);
  const toTask = useCallback(() => { if (taskId) moves.openTask(taskId); }, [moves, taskId]);
  const diff = task && view.kind === 'diff' ? <DiffView channelId={id} task={task} load={actions.taskDiff} onBack={toTask} onClose={moves.closePanel} /> : null;
  const side = diff ?? (task ? <TaskThread channelId={id} task={task} messages={thread} agents={agents} providers={providers} activity={activity} steps={steps}
        userName={settings.userName} paused={paused} changes={changes} onBack={toRoster} onClose={moves.closePanel} onStop={moves.stopTask}
        onReply={moves.reply} onOpenFile={openFile} disconnected={disconnected} /> : null);
  const onMenu = useMemo(() => moves.menuOf('chats'), [moves]);
  const home = dm
    ? <PastChats chat={dm} channels={channels} paused={paused} onOpen={moves.openChat} onNewChat={moves.sameModelChat} onClose={moves.closePanel}
        onRename={may('channels.rename', actions.renameChannel)} onArchive={may('dms.archive', moves.archiveDmChats)}
        onDelete={may('channels.remove', moves.deleteDmChats)} onMenu={onMenu} />
    : <Members channelId={id} team={team} userName={settings.userName} providers={providers} latestRun={runs.at(-1) ?? null} activity={activity}
        working={channel.working} paused={paused} onSelectAgent={moves.openAgent} onSetTeam={may('team.set', moves.setChatTeam)}
        onClose={moves.closePanel} />;
  const [width, setWidth] = useState(settings.panelWidth ?? DEFAULT_PANEL_WIDTH);
  useEffect(() => { if (settings.panelWidth !== null) setWidth(settings.panelWidth); }, [settings.panelWidth]);
  const onResizeEnd = useCallback((panelWidth: number) => moves.setView({panelWidth}), [moves]);
  return <ThreadsPanel open={ui.panelOpen} channelId={id} paused={paused} view={view} width={width} runs={runs} agents={agents}
    direct={!!dm} home={home} side={side} providers={providers} activity={activity} working={channel.working} steps={steps}
    onView={showPanel} onResize={setWidth} onResizeEnd={onResizeEnd} onOpenFile={openFile} />;
}

/** Holds the last chat drawn under the Board and the pages, neither taken out nor drawn again while they show. */
export const Underneath = memo(function Underneath({active, children}: {active: boolean; children: React.ReactNode}) {
  const styles = useStyles();
  return <View accessibilityElementsHidden={!active} pointerEvents={active ? 'auto' : 'none'} style={[styles.workspace, !active && styles.away]}>
    {children}
  </View>;
}, (last, next) => last.active === next.active && !next.active);

// A browser that can keeps what is out of sight laid out and does not style it again; elsewhere it is taken out.
const contained = web && !!(globalThis as {CSS?: {supports(name: string, value: string): boolean}}).CSS?.supports('content-visibility', 'hidden');

// Not among React Native's styles, though its web renderer passes it on.
const HIDDEN: ViewStyle & {contentVisibility: 'hidden'} = {contentVisibility: 'hidden'};

const useStyles = themed(colors => StyleSheet.create({
  grow: {flex: 1},
  workspace: {flex: 1, flexDirection: 'row', minWidth: 0},
  away: {...StyleSheet.absoluteFillObject, zIndex: 0, ...(contained ? HIDDEN : {display: 'none'})},
  chatColumn: {flex: 1, minWidth: 0, backgroundColor: colors.bg},
  chatArea: {flex: 1, minWidth: 0},
  errorRow: {height: 0, zIndex: 1},
  errorPlace: {position: 'absolute', left: 16, right: 16, bottom: 8, alignItems: 'center'},
  error: {fontSize: 12.5, color: colors.danger, backgroundColor: colors.dangerTint, borderRadius: 8, paddingHorizontal: 10, paddingVertical: 5, overflow: 'hidden'},
}));
