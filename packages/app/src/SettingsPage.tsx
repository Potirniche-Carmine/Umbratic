import React, {memo, useEffect, useRef, useState, type ReactNode} from 'react';
import {ScrollView, StyleSheet, Text, View, type ViewStyle} from 'react-native';
import {AUTO_ARCHIVE_CHOICES, autoArchiveCaption} from './archive';
import {Avatar} from './Avatar';
import {ProviderList, RefreshButton, type ProviderActions} from './Connect';
import {Button, CommandBox, Hoverable, IconButton, Segmented, Switch} from './controls';
import {ConfirmDialog, SingleLineInput} from './Dialog';
import {dmModels} from './dms';
import {DragList} from './DragList';
import {useEscape} from './escape';
import {canOpenFolder, copyText, desktop, getKeepAwakeLidClosed, getLaunchAtLogin, linux, macos, noFocusRing, onReturn, openFolder, setKeepAwakeLidClosed, setLaunchAtLogin} from './host';
import {Icon} from './Icon';
import {appleKeys} from './keys';
import {measure, type Rect} from './Menu';
import {ModelPicker} from './ModelPicker';
import type {Automation, BigJobs, BrowserSettings, BrowserState, DictationModel, Extensions, FileView, NotificationSettings, Provider, ProviderId, KeepAwake, Seat, Settings, Theme, UmbraticSkill} from './protocol';
import {agentModelName} from './team';
import {LocalModelsPage, type LocalActions} from './LocalModelsPage';
import {dictationRow} from './localModels';
import {ProviderPage, type ExtensionActions} from './ProviderPage';
import {RemoteSettings, type RemoteActions} from './RemoteSettings';
import {ApprovalsPage, type ApprovalActions} from './ApprovalsPage';
import {anyBrowser, anyComputer, browserRow, everyBrowser, everyComputer, formatCopyIgnored, findSettings, needsDownload, parseCopyIgnored, sectionLabel, SETTINGS_GROUPS, settingsSections, type SettingsSection} from './settings';
export type {SettingsSection};
import {anyChanged, binding, changed, chordKeys, chordsOf, referenceRows, SECTIONS, shortcuts, type Shortcut} from './shortcuts';
import {SkillsPage} from './SkillsPage';
import {themed, useTheme} from './theme';
import {RemoteUpdateSettings, ServerUpdateSettings, UpdateSettings, type RemoteUpdater, type ServerUpdater} from './UpdateSettings';

const THEMES: {id: Theme; label: string}[] = [{id: 'system', label: 'System'}, {id: 'light', label: 'Light'}, {id: 'dark', label: 'Dark'}];
const KEEP_AWAKE: {id: KeepAwake; label: string}[] = [{id: 'off', label: 'Off'}, {id: 'working', label: 'While working'}, {id: 'always', label: 'Always'}];
const AUTO_ARCHIVE = AUTO_ARCHIVE_CHOICES.map(item => ({id: item.hours, label: item.label}));
const KEEP_AWAKE_CAPTIONS: Record<KeepAwake, string> = {
  off: 'The computer sleeps as it is set to.',
  working: 'Keeps the computer and its screen on while its agents work.',
  always: 'Keeps the computer and its screen on while Umbratic is open.',
};
const BIG_JOBS: {id: BigJobs; label: string}[] = [{id: 'workers', label: 'Use workers'}, {id: 'ask', label: 'Ask me'}, {id: 'lead', label: 'Lead alone'}];
const BIG_JOBS_CAPTIONS: Record<BigJobs, string> = {
  ask: 'Before a video, a site or another big job, the lead asks if workers should build it. Applies to new chats.',
  workers: "The lead designs and workers build. Can save the lead's tokens, uses more overall. Applies to new chats.",
  lead: "The lead builds it all. Uses only its tokens, usually fewer overall. Applies to new chats.",
};
/** The kinds of system notification, each with its switch in Settings › Notifications. */
const NOTICES: {id: Exclude<keyof NotificationSettings, 'sound'>; label: string}[] = [
  {id: 'questions', label: 'Questions'}, {id: 'tasks', label: 'Tasks'}, {id: 'automations', label: 'Automations'},
];
/** Each browser's part of the Browser choice: room for the longest name, Microsoft Edge. */
const BROWSER_SEGMENT = 108;

/** A shortcut being recorded, and why the last chord pressed was refused, if it was. */
export type Recording = {id: string; refusal: string | null};
type SetSettings = (change: Partial<Settings>) => void;
type SwitchRow = {label: string; caption?: string; value: boolean; disabled?: boolean; onChange: (on: boolean) => void};

function SettingGroup({items}: {items: (SwitchRow | ReactNode | false | null | undefined)[]}) {
  const shown = items.filter(Boolean);
  if (!shown.length) return null;
  return <Group>
    {shown.map((item, index) => {
      if (typeof item === 'object' && item !== null && 'onChange' in item) {
        return <Row key={item.label} label={item.label} caption={item.caption} last={index === shown.length - 1}>
          <Switch label={item.label} value={item.value} disabled={item.disabled} onChange={item.onChange} />
        </Row>;
      }
      return <React.Fragment key={index}>{item}</React.Fragment>;
    })}
  </Group>;
}

function ChoiceRow<T extends string | number>({label, caption, lines, value, options, style, last, onChange}: {
  label: string; caption?: string; lines?: number; value: T; options: {id: T; label: string}[];
  style?: ViewStyle; last?: boolean; onChange: (value: T) => void;
}) {
  return <Row label={label} caption={caption} lines={lines} last={last}>
    <Segmented label={label} value={value} options={options} style={style} onChange={onChange} />
  </Row>;
}

function LogsRow({readLogs}: {readLogs: () => Promise<{path: string; text: string}>}) {
  const [copied, setCopied] = useState(false);
  useEffect(() => { if (!copied) return; const done = setTimeout(() => setCopied(false), 1500); return () => clearTimeout(done); }, [copied]);
  return <Row label="Logs" last>
    <Button label={copied ? 'Copied' : 'Copy'} icon={copied ? 'check' : 'copy'} onPress={() => { void readLogs().then(logs => { copyText(logs.text); setCopied(true); }, () => undefined); }} />
    {canOpenFolder ? <Button label="Open folder" icon="folder" onPress={() => { void readLogs().then(logs => openFolder(logs.path), () => undefined); }} /> : null}
  </Row>;
}

const said = (cause: unknown) => (cause instanceof Error ? cause.message : String(cause));

function useAutoClear(value: string | null, set: (next: null) => void, ms: number) {
  useEffect(() => {
    if (!value) return;
    const timer = setTimeout(() => set(null), ms);
    return () => clearTimeout(timer);
  }, [value, set, ms]);
}

function GeneralSection({settings, active, onSet, onEditProfile, onError}: {
  settings: Settings; active: boolean; onSet: SetSettings; onEditProfile?: () => void; onError: (error: string | null) => void;
}) {
  const styles = useStyles();
  const [lidAwake, setLidAwake] = useState(false);
  const [lidBusy, setLidBusy] = useState(false);
  /** Whether Umbratic opens at login, as the host says; null where it cannot. */
  const [loginLaunch, setLoginLaunch] = useState<boolean | null>(null);
  useEffect(() => {
    if (!active) return;
    let current = true;
    void getLaunchAtLogin().then(on => { if (current) setLoginLaunch(on); });
    if (!macos) return () => { current = false; };
    const sync = () => { void getKeepAwakeLidClosed().then(on => { if (current) setLidAwake(on); }); };
    sync();
    const off = onReturn(sync);
    return () => { current = false; off(); };
  }, [active]);
  useEffect(() => { if (settings.keepAwake === 'off') setLidAwake(false); }, [settings.keepAwake]);
  const displayName = settings.userName.trim();
  return <>
    <Group>
      <Row label="Your name" caption="Shown on your messages and at the foot of the sidebar.">
        <View style={styles.profileRow}>
          <Avatar userName={displayName} size={24} />
          <Text numberOfLines={1} style={styles.profileValue}>{displayName || 'You'}</Text>
          {onEditProfile ? <Button label={displayName ? 'Change' : 'Set name'} onPress={onEditProfile} /> : null}
        </View>
      </Row>
      <ChoiceRow label="Theme" value={settings.theme} options={THEMES} style={styles.theme} last onChange={theme => onSet({theme})} />
    </Group>
    <SettingGroup items={[
      loginLaunch !== null && {label: 'Launch at login', value: loginLaunch, onChange: next => {
        setLoginLaunch(next);
        onError(null);
        setLaunchAtLogin(next).then(setLoginLaunch, cause => {
          setLoginLaunch(!next);
          onError(said(cause));
        });
      }},
      (desktop || linux) && <ChoiceRow key="awake" label="Keep computer awake" caption={KEEP_AWAKE_CAPTIONS[settings.keepAwake]}
        value={settings.keepAwake} options={KEEP_AWAKE} style={styles.keepAwake} last={!macos || settings.keepAwake === 'off'}
        onChange={keepAwake => {
          onSet({keepAwake});
          if (keepAwake === 'off' && lidAwake) {
            setLidAwake(false);
            void setKeepAwakeLidClosed(false).catch(() => undefined);
          }
        }} />,
      macos && settings.keepAwake !== 'off' && {label: 'Also when lid is closed',
        caption: 'Asks for administrator permission for this session. Restores sleep automatically if Umbratic quits, crashes, or battery drops to 15%. Keep your Mac ventilated.',
        value: lidAwake, disabled: lidBusy, onChange: next => {
          if (lidBusy) return;
          setLidBusy(true);
          onError(null);
          setKeepAwakeLidClosed(next).then(
            on => { setLidAwake(on); setLidBusy(false); },
            cause => {
              setLidAwake(false);
              setLidBusy(false);
              onError(said(cause));
            },
          );
        }},
    ]} />
  </>;
}

function TeamSection({settings, onSet}: {settings: Settings; onSet: SetSettings}) {
  const styles = useStyles();
  const ignoredKey = formatCopyIgnored(settings.copyIgnored);
  const [ignoredText, setIgnoredText] = useState(ignoredKey);
  useEffect(() => { setIgnoredText(ignoredKey); }, [ignoredKey]);
  const commitIgnored = () => {
    const parsed = parseCopyIgnored(ignoredText);
    const same = parsed.length === settings.copyIgnored.length && parsed.every((item, i) => item === settings.copyIgnored[i]);
    if (!same) onSet({copyIgnored: parsed});
    else setIgnoredText(formatCopyIgnored(parsed));
  };
  return <>
    <Group><ChoiceRow label="Big jobs" caption={BIG_JOBS_CAPTIONS[settings.bigJobs]} lines={2} value={settings.bigJobs} options={BIG_JOBS} style={styles.bigJobs} last onChange={bigJobs => onSet({bigJobs})} /></Group>
    <Group>
      <Row label="Files to copy for workers" caption="Workers get their own copy of the project, without files git ignores. List the ones they need, separated by commas." last
        below={<View style={styles.data}>
          <SingleLineInput value={ignoredText} onChangeText={setIgnoredText} onBlur={commitIgnored} onSubmitEditing={commitIgnored}
            placeholder=".env, .env.local" autoCapitalize="none" autoCorrect={false} accessibilityLabel="Files to copy for workers" />
        </View>} />
    </Group>
  </>;
}



/**
 * Settings, over the whole window under the title bar: its pages at the left under a search, their rows at the right.
 * Every control saves at once; a change the engine refuses is taken back and the reason shown above the rows. In
 * Coding agents a CLI's row opens its page, which Escape or the section's name leaves again.
 */
export const SettingsPage = memo(function SettingsPage({section, onSection, provider, onProvider, settings, error, providerList, version, dataPath, readLogs, working, recording, onRecord, onSet, browser, onDownloadBrowser, providers, extensions, approvals, local, remote, awayName, manualProviderUpdate, awayUpdates, serverUpdates, extensionsByProvider, skills, automations, onOpenSkill, onRemoveSkill, onAskLimits, onOpenSkillFile, onEditProfile, active = true, onClose}: {
  section: SettingsSection; onSection: (section: SettingsSection) => void;
  /** The CLI whose page is open in Coding agents. */
  provider: ProviderId | null; onProvider: (id: ProviderId | null) => void;
  settings: Settings; error: string | null;
  providerList: Provider[]; version: string; dataPath: string; readLogs?: () => Promise<{path: string; text: string}>;
  /** A team is at work somewhere: a restart to update asks first. */
  working: boolean;
  recording: Recording | null; onRecord: (id: string | null) => void;
  onSet: (change: Partial<Settings>) => void;
  /** The browser agents use with Browser access, and Chromium's download, which `onDownloadBrowser` starts. */
  browser: BrowserState; onDownloadBrowser: () => void;
  /** What Coding agents does with the CLIs. Its refresh ends when the engine has looked. */
  providers: Omit<ProviderActions, 'onRefresh'> & {onRefresh: (updates?: boolean) => Promise<void>};
  extensions: ExtensionActions;
  /** What is always allowed, in Approvals. */
  approvals: ApprovalActions;
  /** The models that run on this computer, in Local models. */
  local?: LocalActions;
  /** Remote control of this computer from a phone. */
  remote?: RemoteActions;
  /** Name of the remote computer when viewing its Settings from another desktop window. */
  awayName?: string;
  /** True when the computer being viewed runs Linux and offers on-demand CLI updates. */
  manualProviderUpdate?: boolean;
  /** The remote computer's own updater, driven from here, when it has one. */
  awayUpdates?: RemoteUpdater;
  /** The SSH server's version and update action, when viewing a server over SSH. */
  serverUpdates?: ServerUpdater;
  extensionsByProvider?: Partial<Record<ProviderId, Extensions>>;
  skills?: UmbraticSkill[];
  automations?: Automation[];
  onOpenSkill?: (name: string) => void;
  onRemoveSkill?: (name: string) => Promise<unknown>;
  onAskLimits: (id: ProviderId) => void;
  onOpenSkillFile?: (file: FileView) => void;
  onEditProfile?: () => void;
  /** False while Settings is animating closed so Escape stops intercepting immediately. */
  active?: boolean;
  onClose: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const scrollRef = useRef<ScrollView>(null);
  useEscape(onClose, active);
  const [query, setQuery] = useState('');
  useEscape(() => setQuery(''), active && !!query);
  const opened = section === 'connections' ? providerList.find(item => item.id === provider) ?? null : null;
  useEscape(() => onProvider(null), active && !!opened);
  const pageKey = opened ? opened.id : section;
  useEffect(() => { scrollRef.current?.scrollTo({y: 0, animated: false}); }, [pageKey]);
  /** Why a change on a CLI's page did not take. */
  const [refused, setRefused] = useState<string | null>(null);
  /** Why a change on a page of switches did not take. */
  const [generalError, setGeneralError] = useState<string | null>(null);
  useAutoClear(refused, setRefused, 8000);
  useAutoClear(generalError, setGeneralError, 6000);
  /** Browser access asked for while Chromium has yet to be downloaded: it is kept once the person agrees. */
  const [downloading, setDownloading] = useState<BrowserSettings | null>(null);
  const setBrowser = (next: BrowserSettings) => {
    if (needsDownload(settings.browser, next, browser)) setDownloading(next);
    else onSet({browser: next});
  };
  const title = sectionLabel(section);
  const choose = (next: SettingsSection) => { onRecord(null); onProvider(null); setGeneralError(null); onSection(next); };

  const renderTools = () => {
    const installedList = providerList.filter(item => item.installed);
    const installed = installedList.map(item => item.id);
    const browserOn = anyBrowser(settings.browser, installed);
    const computerOn = anyComputer(settings.computer, installed);
    const pick = browserRow(browser);
    const perProvider = (prefix: string, values: Record<ProviderId, boolean>, onChange: (id: ProviderId, on: boolean) => void) => (
      <View style={styles.browserList}>
        {installedList.map((item, index) => (
          <View key={item.id} style={[styles.browserRow, index === installedList.length - 1 && styles.rowLast]}>
            <Avatar provider={item.id} size={18} />
            <Text selectable={false} numberOfLines={1} style={styles.browserName}>{item.name}</Text>
            <Switch label={`${prefix} for ${item.name}`} value={values[item.id]} onChange={on => onChange(item.id, on)} />
          </View>
        ))}
      </View>
    );
    return <>
      <Group>
        <Row label="Browser access" last={!browserOn} caption="Let coding agents browse web pages with Playwright."
          below={browserOn ? perProvider('Browser access', settings.browser, (id, on) => setBrowser({...settings.browser, [id]: on})) : undefined}>
          <Switch label="Browser access" value={browserOn} disabled={!installed.length} onChange={on => setBrowser({...settings.browser, ...everyBrowser(on, installed)})} />
        </Row>
        {browserOn ? <Row label="Browser" last below={browser.download.error
          ? <Text accessibilityRole="alert" style={[styles.caption, styles.captionDanger, styles.browserError]}>{browser.download.error}</Text> : undefined}>
          {/* At most four fifths of the row, so its label keeps its place; what does not fit on one line goes on a second. */}
          <View style={styles.browserPick}>
            {pick.download === 'offer'
              ? <Button label={`Download, ${browser.megabytes} MB`} onPress={onDownloadBrowser} accessibilityLabel={`Download Chromium, ${browser.megabytes} MB`} />
              : pick.download !== null ? <Text accessibilityLiveRegion="polite" style={styles.fetching}>{`Downloading… ${pick.download}%`}</Text> : null}
            {pick.only !== null ? <Text selectable={false} numberOfLines={1} style={styles.browserOnly}>{pick.only}</Text>
              : <Segmented label="Browser" value={pick.choices.find(item => item.id === settings.browser.chosen)?.id ?? browser.current} options={pick.choices} onChange={chosen => setBrowser({...settings.browser, chosen})}
                style={[styles.browsers, {width: pick.choices.length * BROWSER_SEGMENT + 4}]} />}
          </View>
        </Row> : null}
      </Group>
      <Group>
        <Row label="Computer use" last caption="Let coding agents control app windows in the background."
          below={computerOn ? perProvider('Computer use', settings.computer, (id, on) => onSet({computer: {...settings.computer, [id]: on}})) : undefined}>
          <Switch label="Computer use" value={computerOn} disabled={!installed.length} onChange={on => onSet({computer: {...settings.computer, ...everyComputer(on, installed)}})} />
        </Row>
      </Group>
    </>;
  };

  const renderBody = (): ReactNode => {
    switch (section) {
      case 'general':
        return <GeneralSection settings={settings} active={active} onSet={onSet} onEditProfile={onEditProfile} onError={setGeneralError} />;
      case 'chats':
        return <>
          <SettingGroup items={[
            {label: 'Send with Enter',
              caption: settings.sendWithEnter ? 'Enter sends · Shift+Enter starts a new line' : `Enter starts a new line · ${appleKeys() ? '⌘Enter' : 'Ctrl+Enter'} sends`,
              value: settings.sendWithEnter, onChange: sendWithEnter => onSet({sendWithEnter})},
            local && <DictationRow key="dictation" actions={local} onError={setGeneralError} />,
            {label: 'Suggest replies',
              caption: `Tab edits a suggestion · ${settings.sendWithEnter ? 'Enter' : appleKeys() ? '⌘Enter' : 'Ctrl+Enter'} sends it`,
              value: settings.suggestReplies, onChange: suggestReplies => onSet({suggestReplies})},
          ]} />
          <SettingGroup items={[
            {label: 'Queue messages while the team works', caption: 'What you send during a run waits for its answer instead of steering it.',
              value: settings.queueMessages, onChange: queueMessages => onSet({queueMessages})},
            <ChoiceRow key="archive" label="Archive chats after" caption={autoArchiveCaption(settings.autoArchiveHours)}
              value={settings.autoArchiveHours} options={AUTO_ARCHIVE} style={styles.autoArchive} last onChange={autoArchiveHours => onSet({autoArchiveHours})} />,
          ]} />
        </>;
      case 'notifications':
        return <SettingGroup items={[
          ...NOTICES.map(({id, label}) => ({
            label, value: settings.notifications[id],
            onChange: (on: boolean) => onSet({notifications: {...settings.notifications, [id]: on}}),
          })),
          {label: 'Notification sound', value: settings.notifications.sound,
            disabled: !NOTICES.some(({id}) => settings.notifications[id]),
            onChange: sound => onSet({notifications: {...settings.notifications, sound}})},
        ]} />;
      case 'team': return <TeamSection settings={settings} onSet={onSet} />;
      case 'tools': return renderTools();
      case 'approvals': return <ApprovalsPage actions={approvals} onError={setGeneralError} />;
      case 'dms': return <DirectMessages settings={settings} providers={providerList} onSet={onSet} />;
      case 'skills': return <SkillsPage skills={skills ?? []} automations={automations ?? []} onOpen={onOpenSkill ?? (() => undefined)} onRemove={onRemoveSkill} />;
      case 'connections':
        return opened
          ? <ProviderPage key={opened.id} provider={opened} computer={awayName} manualUpdate={manualProviderUpdate} cached={extensionsByProvider?.[opened.id]} actions={providers} extensions={extensions}
            browserEnabled={settings.browser[opened.id]} onToggleBrowser={on => setBrowser({...settings.browser, [opened.id]: on})}
            computerEnabled={settings.computer[opened.id]} onToggleComputer={on => onSet({computer: {...settings.computer, [opened.id]: on}})}
            onAskLimits={onAskLimits} onOpenFile={onOpenSkillFile} onError={setRefused} />
          : <>
            <Text style={styles.lead}>The coding agents Umbratic can run. Connect at least one; a team can mix them.</Text>
            <ProviderList providers={providerList} computer={awayName} manualUpdate={manualProviderUpdate} {...providers} onOpen={onProvider} />
            <View style={[styles.footer, styles.afterList]}>
              <RefreshButton onRefresh={() => providers.onRefresh(true)} accessibilityLabel="Refresh coding agents and their updates" style={styles.look} />
            </View>
          </>;
      case 'local':
        return local ? <LocalModelsPage actions={local} internet={settings.localInternet} onInternet={localInternet => onSet({localInternet})}
          chosen={settings.localModels} onChoose={localModels => onSet({localModels})} onError={setRefused} /> : null;
      case 'remote': return remote ? <RemoteSettings actions={remote} /> : null;
      case 'keyboard': return <Keyboard settings={settings} recording={recording} onRecord={onRecord} onSet={onSet} />;
      case 'updates': {
        const card = (node: ReactNode) => <Group><View style={styles.padded}>{node}</View></Group>;
        return awayName
          ? (serverUpdates ? card(<ServerUpdateSettings name={awayName} working={working} server={serverUpdates} />)
            : awayUpdates ? card(<RemoteUpdateSettings name={awayName} working={working} updater={awayUpdates} />) : null)
          : <>
            {card(<UpdateSettings version={version} working={working} />)}
            <SettingGroup items={[{label: 'Check for updates automatically',
              caption: linux
                ? 'Umbratic looks for new versions of the coding agents when it opens, then every ten hours.'
                : 'Umbratic looks for a new version of itself and of the coding agents when it opens, then every ten hours.',
              value: settings.checkUpdates, onChange: checkUpdates => onSet({checkUpdates})}]} />
            <Group>
              <Row label="Data" last={!readLogs}
                below={<View style={styles.data}><CommandBox command={dataPath} onCopy={() => copyText(dataPath)} label="the data folder's path" /></View>}>
                {canOpenFolder ? <Button label="Open folder" icon="folder" onPress={() => openFolder(dataPath)} /> : null}
              </Row>
              {readLogs ? <LogsRow readLogs={readLogs} /> : null}
            </Group>
          </>;
      }
    }
  };

  const visible = settingsSections({awayName, hasLocal: !!local, hasRemote: !!remote, hasUpdates: !!awayUpdates || !!serverUpdates, hasNotices: desktop || linux});
  const trimmedQuery = query.trim();
  const found = trimmedQuery ? findSettings(query, visible) : [];
  const navGroups = SETTINGS_GROUPS
    .map(group => ({...group, pages: group.pages.filter(page => visible.includes(page.id))}))
    .filter(group => group.pages.length > 0);
  const goTo = (next: SettingsSection) => { setQuery(''); choose(next); };
  const pageError = error ?? generalError ?? (opened || section === 'local' ? refused : null);
  return <View style={styles.page}>
    <View style={styles.nav}>
      <Hoverable accessibilityRole="button" accessibilityLabel="Close Settings" onPress={onClose}
        style={({hovered, pressed}) => [styles.back, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
        <Icon name="chevronLeft" color={colors.secondary} size={15} stroke={2} />
        <Text selectable={false} style={styles.backText}>Back</Text>
      </Hoverable>
      <Text selectable={false} numberOfLines={1} accessibilityRole="header" style={styles.navTitle}>{awayName ?? 'Settings'}</Text>
      <SingleLineInput value={query} onChangeText={setQuery} placeholder="Search" accessibilityLabel="Search settings" autoCapitalize="none" autoCorrect={false}
        onSubmitEditing={() => { if (found[0]) goTo(found[0].section); }} style={styles.search} />
      <ScrollView {...noFocusRing} style={styles.navList} contentContainerStyle={styles.navContent} keyboardShouldPersistTaps="handled">
        {trimmedQuery ? <>
          {found.map(item => {
            const page = sectionLabel(item.section);
            return <Hoverable key={`${item.section}/${item.label}`} accessibilityRole="button" accessibilityLabel={item.label === page ? page : `${item.label}, in ${page}`}
              onPress={() => goTo(item.section)} style={({hovered, pressed}) => [styles.foundRow, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.78}]}>
              <Text selectable={false} numberOfLines={1} style={styles.navText}>{item.label}</Text>
              {item.label === page ? null : <Text selectable={false} numberOfLines={1} style={styles.foundIn}>{page}</Text>}
            </Hoverable>;
          })}
          {!found.length ? <Text selectable={false} style={styles.foundNone}>No settings found.</Text> : null}
        </> : navGroups.map(group => (
          <View key={group.name ?? ''}>
            {group.name ? <Text selectable={false} style={styles.navGroup}>{group.name}</Text> : null}
            {group.pages.map(page => {
              const here = page.id === section;
              return <Hoverable key={page.id} accessibilityRole="tab" accessibilityLabel={page.label} accessibilityState={{selected: here}} onPress={() => choose(page.id)}
                style={({hovered, pressed}) => [styles.navRow, (here || hovered) && {backgroundColor: here ? colors.menuSelected : colors.fill}, pressed && {opacity: 0.78}]}>
                <Icon name={page.icon} size={16} color={here ? colors.text : colors.secondary} />
                <Text selectable={false} numberOfLines={1} style={styles.navText}>{page.label}</Text>
              </Hoverable>;
            })}
          </View>
        ))}
      </ScrollView>
    </View>
    <ScrollView ref={scrollRef} {...noFocusRing} style={styles.main} contentContainerStyle={styles.mainContent} keyboardShouldPersistTaps="handled">
      <View style={styles.column}>
        <View style={styles.head}>
          {opened ? <View style={styles.crumbs}>
            <Hoverable accessibilityRole="button" accessibilityLabel={`Back to ${title}`} onPress={() => onProvider(null)}
              style={({hovered, pressed}) => ((hovered || pressed) ? {opacity: 0.6} : null)}>
              <Text selectable={false} style={[styles.title, styles.crumb]}>{title}</Text>
            </Hoverable>
            <Icon name="chevronRight" color={colors.muted} size={18} stroke={2} />
            <Text accessibilityRole="header" numberOfLines={1} style={[styles.title, styles.here]}>{opened.name}</Text>
          </View> : <Text accessibilityRole="header" style={styles.title}>{title}</Text>}
          {pageError ? <Text accessibilityRole="alert" numberOfLines={2} style={styles.error}>{pageError}</Text> : null}
        </View>
        {renderBody()}
      </View>
    </ScrollView>
    {downloading ? <ConfirmDialog title="Download Chromium?" body={`Agents browse web pages in Chromium, a ${browser.megabytes} MB download.`} confirm="Download"
      onClose={() => setDownloading(null)} onConfirm={() => { onSet({browser: downloading}); onDownloadBrowser(); }} /> : null}
  </View>;
});

/** The models listed under Direct Messages in the sidebar: drag to reorder, × to remove, and Add for another. */
function DirectMessages({settings, providers, onSet}: {settings: Settings; providers: Provider[]; onSet: SetSettings}) {
  const styles = useStyles();
  const add = useRef<View>(null);
  const [anchor, setAnchor] = useState<Rect | null>(null);
  const listed = dmModels(settings.dmModels, providers);
  const keyOf = (seat: Seat) => `${seat.provider}/${seat.model}`;
  const name = (seat: Seat) => agentModelName({...seat, name: providers.find(item => item.id === seat.provider)?.agent ?? seat.provider}, providers);
  return <>
    <Group>
      <DragList keys={listed.map(keyOf)} lifted={styles.dmLifted}
        onReorder={keys => onSet({dmModels: keys.flatMap(key => listed.filter(seat => keyOf(seat) === key))})}>{index => {
          const seat = listed.at(index);
          if (!seat) return null;
          return <View style={[styles.row, styles.dmRow, index === listed.length - 1 && styles.rowLast]}>
            <Avatar provider={seat.provider} size={22} />
            <Text selectable={false} numberOfLines={1} style={styles.dmName}>{name(seat)}</Text>
            <IconButton icon="close" label={`Remove ${name(seat)}`} size={14} onPress={() => onSet({dmModels: listed.filter(item => keyOf(item) !== keyOf(seat))})} />
          </View>;
        }}</DragList>
      {!listed.length ? <View style={[styles.row, styles.rowLast]}><Text style={styles.caption}>No models yet.</Text></View> : null}
    </Group>
    <View style={styles.footer}>
      <View ref={add} collapsable={false}>
        <Button label="Add" icon="plus" onPress={() => { void measure(add).then(setAnchor); }} />
      </View>
    </View>
    {anchor ? <ModelPicker anchor={anchor} label="Add a model" providers={providers} value={null} onClose={() => setAnchor(null)}
      onPick={seat => {
        setAnchor(null);
        if (seat && !listed.some(item => keyOf(item) === keyOf(seat))) onSet({dmModels: [...listed, {...seat, effort: 'default', fast: false}]});
      }} /> : null}
  </>;
}

/** Rows in a rounded frame. */
export function Group({children}: {children: ReactNode}) {
  const styles = useStyles();
  return <View style={styles.group}>{children}</View>;
}

/** A setting: its name, a line on what it does, and its control at the right. A `danger` caption says what went wrong. */
export function Row({label, caption, lines, children, last, below, danger, icon}: {
  label: string; caption?: string; danger?: boolean;
  /** A mark before the name, such as a service's logo. */
  icon?: ReactNode;
  /** How many lines the caption's longest wording takes: its room is kept, so a shorter one moves nothing. */
  lines?: number;
  children?: ReactNode; last?: boolean; below?: ReactNode;
}) {
  const styles = useStyles();
  return <View style={[styles.row, last && styles.rowLast]}>
    <View style={styles.rowTop}>
      {icon ? <View style={styles.rowIcon}>{icon}</View> : null}
      <View style={styles.rowCopy}>
        <Text style={styles.label}>{label}</Text>
        {caption ? <Text accessibilityRole={danger ? 'alert' : undefined} style={[styles.caption, lines ? {minHeight: 17 * lines} : null, danger && styles.captionDanger]}>{caption}</Text> : null}
      </View>
      {children}
    </View>
    {below}
  </View>;
}

/** Chats › Dictate with Cohere Transcribe: on, the model that takes dictation is downloaded and the mic of the message
 * box writes with it; off, it leaves this computer. Not shown where the model does not run. */
function DictationRow({actions, onError}: {actions: LocalActions; onError: (why: string | null) => void}) {
  const [model, setModel] = useState<DictationModel | null>(null);
  useEffect(() => {
    let heard = false;
    const off = actions.listen(local => { heard = true; setModel(local.dictation); });
    actions.list().then(local => { if (!heard) setModel(local.dictation); }, () => undefined);
    return off;
  }, [actions]);
  if (!model?.supported) return null;
  const row = dictationRow(model);
  return <Row label="Dictate with Cohere Transcribe" caption={row.caption} danger={row.danger}>
    <Switch label="Dictate with Cohere Transcribe" value={row.on} onChange={on => {
      onError(null);
      actions.dictation(on).then(local => setModel(local.dictation), cause => onError(said(cause)));
    }} />
  </Row>;
}

/** A chord as keycaps. */
export function Keycaps({chord, faint}: {chord: string; faint?: boolean}) {
  const styles = useStyles();
  return <View style={styles.caps}>
    {chordKeys(chord, appleKeys()).map((key, index) => <View key={index} style={styles.cap}>
      <Text selectable={false} style={[styles.capText, faint && styles.capFaint]}>{key}</Text>
    </View>)}
  </View>;
}

/** One shortcut: its keycaps, pressed to record a new chord; a reset button once it differs from what shipped. */
function ShortcutRow({item, chord, isChanged, active, refusal, onRecord, onReset, last}: {
  item: Shortcut; chord: string | null; isChanged: boolean; active: boolean; refusal: string | null;
  onRecord: (id: string | null) => void; onReset: (id: string) => void; last: boolean;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const fixedChords = item.fixed ? chordsOf(item.id, {}) : null;
  const firstChord = fixedChords?.at(0);
  const lastChord = fixedChords?.at(8);
  const pressing = <Text selectable={false} numberOfLines={1} style={styles.press}>Press a chord…</Text>;
  const current = chord ? <Keycaps chord={chord} /> : <Text selectable={false} style={styles.off}>Off</Text>;
  const caps = firstChord && lastChord
    ? <View style={styles.capsRow}><Keycaps chord={firstChord} /><Text style={styles.through}>to</Text><Keycaps chord={lastChord} /></View>
    : <Hoverable accessibilityRole="button" accessibilityLabel={active ? `Press a chord for ${item.label}` : `Change the shortcut for ${item.label}`}
      accessibilityState={{selected: active}} onPress={() => onRecord(active ? null : item.id)}
      style={({hovered, pressed}) => [styles.record, hovered && {backgroundColor: colors.fill}, active && styles.recording, pressed && {opacity: 0.78}]}>
      {/* The keycaps and Press a chord… each keep room for the other, so the button keeps its width while it records. */}
      <View style={active ? styles.recordCenter : styles.recordEnd}>
        <View pointerEvents="none" accessibilityElementsHidden importantForAccessibility="no-hide-descendants" style={styles.recordWidth}>
          {active ? current : pressing}
        </View>
        {active ? pressing : current}
      </View>
    </Hoverable>;
  return <Row label={item.label} last={last}>
    <View style={styles.shortcutRight}>
      {/* Why a chord was refused, in the row itself: the rows under it stay where they are. */}
      {refusal ? <Text accessibilityRole="alert" numberOfLines={2} style={styles.refusal}>{refusal}</Text> : null}
      {isChanged && !active
        ? <IconButton icon="reset" label={`Reset ${item.label} to its shipped shortcut`} size={13} style={styles.reset}
          onPress={() => onReset(item.id)} />
        : <View style={styles.reset} />}
      {caps}
    </View>
  </Row>;
}

function Keyboard({settings, recording, onRecord, onSet}: {
  settings: Settings; recording: Recording | null; onRecord: (id: string | null) => void; onSet: SetSettings;
}) {
  const styles = useStyles();
  const overrides = settings.shortcuts;
  const onReset = (id: string) => {
    const next = {...overrides};
    delete next[id];
    onSet({shortcuts: next});
  };
  const reference = referenceRows(settings.sendWithEnter);
  return <>
    <Text style={styles.lead}>Click a shortcut, then press the chord you want. Escape stops.</Text>
    {SECTIONS.map(name => {
      const items = shortcuts.filter(item => item.section === name);
      return <View key={name}>
        <Text selectable={false} style={styles.groupTitle}>{name}</Text>
        <Group>
          {items.map((item, index) => {
            const active = recording?.id === item.id;
            return <ShortcutRow key={item.id} item={item} chord={binding(item.id, overrides)} isChanged={changed(item.id, overrides)}
              active={active} refusal={active ? recording.refusal : null}
              onRecord={onRecord} onReset={onReset} last={index === items.length - 1} />;
          })}
        </Group>
      </View>;
    })}
    <Text selectable={false} style={styles.groupTitle}>Writing</Text>
    <Group>
      {reference.map((row, index) => <Row key={row.label} label={row.label} last={index === reference.length - 1}>
        <View style={styles.shortcutRight}><View style={styles.reset} /><View style={styles.fixedCaps}><Keycaps chord={row.chord} faint /></View></View>
      </Row>)}
    </Group>
    <View style={styles.footer}>
      <Button label="Reset shortcuts" disabled={!anyChanged(settings.shortcuts)} onPress={() => { onRecord(null); onSet({shortcuts: {}}); }} />
    </View>
  </>;
}

const HAIR = StyleSheet.hairlineWidth;
const useStyles = themed(colors => StyleSheet.create({
  page: {flex: 1, flexDirection: 'row'},
  nav: {width: 220, paddingHorizontal: 10, paddingTop: 14, borderRightWidth: HAIR, borderColor: colors.hairline},
  back: {flexDirection: 'row', alignItems: 'center', gap: 4, alignSelf: 'flex-start', height: 28, paddingLeft: 4, paddingRight: 10, borderRadius: 7},
  backText: {fontSize: 13, color: colors.secondary},
  navTitle: {fontSize: 12, fontWeight: '500', letterSpacing: 0.6, color: colors.muted, marginLeft: 10, marginTop: 14, marginBottom: 8},
  search: {marginBottom: 10},
  navList: {flex: 1},
  navContent: {paddingBottom: 14},
  navGroup: {fontSize: 12, fontWeight: '500', letterSpacing: 0.4, color: colors.muted, marginLeft: 10, marginTop: 16, marginBottom: 6},
  navRow: {height: 32, borderRadius: 7, flexDirection: 'row', alignItems: 'center', gap: 10, paddingHorizontal: 10, marginBottom: 1},
  navText: {fontSize: 14, color: colors.text, flexShrink: 1},
  foundRow: {borderRadius: 7, paddingHorizontal: 10, paddingVertical: 6, gap: 1, marginBottom: 1},
  foundIn: {fontSize: 12, color: colors.muted},
  foundNone: {fontSize: 13, color: colors.muted, marginLeft: 10, marginTop: 6},
  main: {flex: 1},
  mainContent: {paddingHorizontal: 40, paddingTop: 28, paddingBottom: 48},
  column: {width: '100%', maxWidth: 640},
  head: {flexDirection: 'row', alignItems: 'center', gap: 16, height: 30, marginBottom: 18},
  title: {fontSize: 22, fontWeight: '600', color: colors.text},
  crumbs: {flexDirection: 'row', alignItems: 'center', gap: 6, flexShrink: 1, minWidth: 0},
  crumb: {color: colors.muted},
  here: {flexShrink: 1},
  error: {flex: 1, fontSize: 12.5, lineHeight: 15, color: colors.danger, textAlign: 'right'},
  lead: {fontSize: 13.5, lineHeight: 19, color: colors.secondary, marginBottom: 14},
  group: {borderWidth: HAIR, borderColor: colors.inputBorder, borderRadius: 12, marginBottom: 18, backgroundColor: colors.raised},
  groupTitle: {fontSize: 12, fontWeight: '500', letterSpacing: 0.4, color: colors.muted, marginLeft: 4, marginBottom: 7, marginTop: 4},
  padded: {paddingHorizontal: 16, paddingVertical: 12},
  row: {paddingHorizontal: 16, paddingVertical: 11, borderBottomWidth: HAIR, borderColor: colors.hairline},
  rowLast: {borderBottomWidth: 0},
  rowTop: {flexDirection: 'row', alignItems: 'center', gap: 16, minHeight: 30},
  rowCopy: {flex: 1, gap: 2},
  rowIcon: {width: 22, height: 22, alignItems: 'center', justifyContent: 'center', marginRight: -4},
  label: {fontSize: 14, color: colors.text},
  caption: {fontSize: 12.5, lineHeight: 17, color: colors.muted},
  captionDanger: {color: colors.danger},
  fetching: {fontSize: 13, color: colors.secondary, fontVariant: ['tabular-nums']},
  browserPick: {flexShrink: 1, maxWidth: '80%', flexDirection: 'row', flexWrap: 'wrap', justifyContent: 'flex-end', alignItems: 'center', gap: 8},
  browserOnly: {fontSize: 13, color: colors.secondary, flexShrink: 1},
  browserError: {marginTop: 4},
  // Its own width, as one with no width set stretches over all the room it is given; less only where the row has not that.
  browsers: {maxWidth: '100%', flexShrink: 1},
  theme: {width: 230},
  keepAwake: {width: 330},
  autoArchive: {width: 320},
  bigJobs: {width: 300},
  footer: {flexDirection: 'row', justifyContent: 'flex-end', marginTop: -4, marginBottom: 18},
  afterList: {marginTop: 12},
  look: {minWidth: 104},
  data: {marginTop: 10},
  profileRow: {flexDirection: 'row', alignItems: 'center', gap: 8, maxWidth: 260},
  profileValue: {fontSize: 13.5, color: colors.secondary, flexShrink: 1},
  dmRow: {flexDirection: 'row', alignItems: 'center', gap: 10, height: 48, paddingVertical: 0},
  dmName: {flex: 1, minWidth: 0, fontSize: 14, color: colors.text},
  dmLifted: {zIndex: 1, borderRadius: 10, backgroundColor: colors.raised, opacity: 0.95},
  browserList: {marginTop: 10, borderTopWidth: HAIR, borderColor: colors.hairline},
  browserRow: {flexDirection: 'row', alignItems: 'center', gap: 10, paddingVertical: 8, borderBottomWidth: HAIR, borderColor: colors.hairline},
  browserName: {flex: 1, fontSize: 13.5, color: colors.text},
  shortcutRight: {flexDirection: 'row', alignItems: 'center', gap: 6, flexShrink: 1, minWidth: 0},
  reset: {width: 24, height: 24},
  record: {minWidth: 128, height: 30, borderRadius: 8, paddingHorizontal: 6, alignItems: 'flex-end', justifyContent: 'center',
    borderWidth: HAIR, borderColor: 'transparent'},
  recording: {borderColor: colors.text, backgroundColor: colors.fill, alignItems: 'center'},
  recordEnd: {alignItems: 'flex-end'},
  recordCenter: {alignItems: 'center'},
  recordWidth: {height: 0, overflow: 'hidden', opacity: 0},
  press: {fontSize: 13, color: colors.text},
  off: {fontSize: 13, color: colors.muted, paddingRight: 4},
  fixedCaps: {minWidth: 128, paddingHorizontal: 6, alignItems: 'flex-end'},
  capsRow: {flexDirection: 'row', alignItems: 'center', gap: 6, paddingHorizontal: 6},
  through: {fontSize: 12.5, color: colors.muted},
  caps: {flexDirection: 'row', gap: 4},
  cap: {minWidth: 24, height: 24, paddingHorizontal: 6, borderRadius: 6, backgroundColor: colors.fill, alignItems: 'center', justifyContent: 'center',
    borderBottomWidth: 1, borderColor: colors.inputBorder},
  capText: {fontSize: 12.5, color: colors.text},
  capFaint: {color: colors.secondary},
  refusal: {flexShrink: 1, fontSize: 12, lineHeight: 15, color: colors.danger, textAlign: 'right', marginRight: 4},
}));
