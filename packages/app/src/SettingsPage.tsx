import React, {memo, useCallback, useEffect, useRef, useState, type ReactNode} from 'react';
import {ScrollView, StyleSheet, Text, View} from 'react-native';
import {Avatar} from './Avatar';
import {Logo, ProviderList, RefreshButton, type ProviderActions} from './Connect';
import {Button, CommandBox, Hoverable, IconButton, Segmented, Switch} from './controls';
import {SingleLineInput} from './Dialog';
import {useEscape} from './escape';
import {copyText, desktop, getKeepAwakeLidClosed, macos, noFocusRing, onReturn, openLink, setKeepAwakeLidClosed} from './host';
import {Icon} from './Icon';
import {appleKeys} from './keys';
import type {Extensions, FileView, Provider, ProviderId, Settings, Theme} from './protocol';
import {ProviderPage, type ExtensionActions} from './ProviderPage';
import {LANDING_MODES, REVIEW_CADENCES, formatCopyIgnored, parseCopyIgnored} from './settings';
import {anyChanged, binding, changed, chordKeys, chordsOf, referenceRows, SECTIONS, shortcuts, type Shortcut} from './shortcuts';
import {ACCESS, MOST_WORKERS} from './team';
import {themed, useTheme} from './theme';
import {UpdateSettings} from './UpdateSettings';

export type SettingsSection = 'general' | 'connections' | 'appearance' | 'keyboard' | 'updates' | 'about';

const SECTION_LABELS: {id: SettingsSection; label: string}[] = [
  {id: 'general', label: 'General'}, {id: 'connections', label: 'Connections'}, {id: 'appearance', label: 'Appearance'},
  {id: 'keyboard', label: 'Keyboard'}, {id: 'updates', label: 'Updates'}, {id: 'about', label: 'About'},
];

const THEMES: {id: Theme; label: string}[] = [{id: 'system', label: 'System'}, {id: 'light', label: 'Light'}, {id: 'dark', label: 'Dark'}];
const ROUNDS = [1, 2, 3, 4, 5].map(id => ({id, label: String(id)}));
const WORKERS = Array.from({length: MOST_WORKERS}, (_, index) => ({id: index + 1, label: String(index + 1)}));
const RELEASES = 'https://github.com/Potirniche-Carmine/umbratic-releases/releases';

/** A shortcut being recorded, and why the last chord pressed was refused, if it was. */
export type Recording = {id: string; refusal: string | null};

/**
 * Settings, over the whole window under the title bar: the sections at the left, their rows at the right. Every
 * control saves at once; a change the engine refuses is taken back and the reason shown above the rows. In
 * Connections a CLI's row opens its page, which Escape or the section's name leaves again.
 */
export const SettingsPage = memo(function SettingsPage({section, onSection, provider, onProvider, settings, error, providerList, version, dataPath, working, recording, onRecord, onSet, providers, extensions, extensionsByProvider, onAskLimits, onOpenSkillFile, onEditProfile, active = true, onClose}: {
  section: SettingsSection; onSection: (section: SettingsSection) => void;
  /** The CLI whose page is open in Connections. */
  provider: ProviderId | null; onProvider: (id: ProviderId | null) => void;
  settings: Settings; error: string | null;
  providerList: Provider[]; version: string; dataPath: string;
  /** A team is at work somewhere: a restart to update asks first. */
  working: boolean;
  recording: Recording | null; onRecord: (id: string | null) => void;
  onSet: (change: Partial<Settings>) => void;
  /** What Connections does with the CLIs. Its refresh ends when the engine has looked. */
  providers: Omit<ProviderActions, 'onRefresh'> & {onRefresh: (updates?: boolean) => Promise<void>};
  extensions: ExtensionActions;
  extensionsByProvider?: Partial<Record<ProviderId, Extensions>>;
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
  const opened = section === 'connections' ? providerList.find(item => item.id === provider) ?? null : null;
  useEscape(() => onProvider(null), active && !!opened);
  const pageKey = opened ? opened.id : section;
  useEffect(() => { scrollRef.current?.scrollTo({y: 0, animated: false}); }, [pageKey]);
  /** Why a change on a CLI's page did not take. */
  const [refused, setRefused] = useState<string | null>(null);
  const [generalError, setGeneralError] = useState<string | null>(null);
  const [lidAwake, setLidAwake] = useState(false);
  const [lidBusy, setLidBusy] = useState(false);
  const ignoredKey = formatCopyIgnored(settings.copyIgnored);
  const [ignoredText, setIgnoredText] = useState(ignoredKey);
  useEffect(() => { setIgnoredText(ignoredKey); }, [ignoredKey]);
  const commitIgnored = useCallback(() => {
    const parsed = parseCopyIgnored(ignoredText);
    const same = parsed.length === settings.copyIgnored.length
      && parsed.every((item, i) => item === settings.copyIgnored[i]);
    if (!same) onSet({copyIgnored: parsed});
    else setIgnoredText(formatCopyIgnored(parsed));
  }, [ignoredText, settings.copyIgnored, onSet]);
  useEffect(() => {
    if (!refused) return;
    const timer = setTimeout(() => setRefused(null), 8000);
    return () => clearTimeout(timer);
  }, [refused]);
  useEffect(() => {
    if (!generalError) return;
    const timer = setTimeout(() => setGeneralError(null), 6000);
    return () => clearTimeout(timer);
  }, [generalError]);
  useEffect(() => {
    if (!macos || !active || section !== 'general') return;
    let current = true;
    const sync = () => { getKeepAwakeLidClosed().then(on => { if (current) setLidAwake(on); }); };
    sync();
    const off = onReturn(sync);
    return () => { current = false; off(); };
  }, [active, section]);
  useEffect(() => {
    if (!settings.keepAwake) setLidAwake(false);
  }, [settings.keepAwake]);
  const title = SECTION_LABELS.find(item => item.id === section)!.label;
  const choose = (next: SettingsSection) => { onRecord(null); onProvider(null); onSection(next); };

  let body: ReactNode = null;
  if (section === 'general') {
    const access = ACCESS.find(item => item.id === settings.access) ?? ACCESS[1];
    const cadence = REVIEW_CADENCES.find(item => item.id === settings.reviewCadence) ?? REVIEW_CADENCES[0];
    const landingMode = LANDING_MODES.find(item => item.id === settings.landingMode) ?? LANDING_MODES[0];
    const displayName = settings.userName.trim();
    body = <>
      <Group>
        <Row label="Your name" caption="Shown on your messages and at the foot of the folders.">
          <View style={styles.profileRow}>
            <Avatar userName={displayName} size={24} />
            <Text numberOfLines={1} style={styles.profileValue}>{displayName || 'You'}</Text>
            {onEditProfile ? <Button label={displayName ? 'Change' : 'Set name'} onPress={onEditProfile} /> : null}
          </View>
        </Row>
        <Row label="Send with Enter" caption={settings.sendWithEnter ? 'Enter sends · Shift+Enter starts a new line' : `Enter starts a new line · ${appleKeys() ? '⌘Enter' : 'Ctrl+Enter'} sends`}>
          <Switch label="Send with Enter" value={settings.sendWithEnter} onChange={sendWithEnter => onSet({sendWithEnter})} />
        </Row>
        {desktop ? <Row label="Keep computer awake" caption="Prevents idle sleep while Umbratic is open.">
          <Switch label="Keep computer awake" value={settings.keepAwake} onChange={keepAwake => {
            onSet({keepAwake});
            if (!keepAwake && lidAwake) {
              setLidAwake(false);
              void setKeepAwakeLidClosed(false).catch(() => undefined);
            }
          }} />
        </Row> : null}
        {macos && settings.keepAwake ? <Row label="Also when lid is closed"
          caption="Asks for administrator permission for this session. Restores sleep automatically if Umbratic quits, crashes, or battery drops to 15%. Keep your Mac ventilated.">
          <Switch label="Also when lid is closed" value={lidAwake} disabled={lidBusy} onChange={next => {
            if (lidBusy) return;
            setLidBusy(true);
            setGeneralError(null);
            setKeepAwakeLidClosed(next).then(
              on => { setLidAwake(on); setLidBusy(false); },
              cause => {
                setLidAwake(false);
                setLidBusy(false);
                setGeneralError(cause instanceof Error ? cause.message : String(cause));
              },
            );
          }} />
        </Row> : null}
        <Row label="Browser access" caption="Let coding agents browse web pages with Playwright."
          below={settings.browser.enabled ? <View style={styles.browserList}>
            {providerList.map((item, index) => (
              <View key={item.id} style={[styles.browserRow, index === providerList.length - 1 && styles.rowLast]}>
                <Avatar provider={item.id} size={18} />
                <Text selectable={false} numberOfLines={1} style={styles.browserName}>{item.name}</Text>
                <Switch label={`Browser access for ${item.name}`} value={settings.browser[item.id]}
                  onChange={on => onSet({browser: {...settings.browser, [item.id]: on}})} />
              </View>
            ))}
          </View> : undefined}>
          <Switch label="Browser access" value={settings.browser.enabled} onChange={enabled => onSet({browser: {...settings.browser, enabled}})} />
        </Row>
        <Row label="Expert mode" caption="Unlocks custom teams, Direct mode, access controls, context ring, and workspace settings." last>
          <Switch label="Expert mode" value={settings.expert} onChange={expert => onSet({expert})} />
        </Row>
      </Group>
      {settings.expert ? <>
        <Text selectable={false} style={styles.groupTitle}>Expert</Text>
        <Group>
          <Row label="Show the lead’s context" caption="A compact ring next to the microphone, with Compact and New session.">
            <Switch label="Show the lead’s context" value={settings.showContext} onChange={showContext => onSet({showContext})} />
          </Row>
          <Row label="Fresh session on new topic" caption="Start a fresh team session automatically when you switch to an unrelated task.">
            <Switch label="Fresh session on new topic" value={settings.autoNewTopic} onChange={autoNewTopic => onSet({autoNewTopic})} />
          </Row>
          <Row label="Fresh session on new topic in Direct" caption="Also auto-reset Direct chats on an unrelated task (off by default).">
            <Switch label="Fresh session on new topic in Direct" value={settings.autoNewTopicDirect} onChange={autoNewTopicDirect => onSet({autoNewTopicDirect})} />
          </Row>
          <Row label="Bring the chat when switching models" caption="In Direct, send a summary of the chat with your first message to another model (off by default).">
            <Switch label="Bring the chat when switching models" value={settings.bringChatOnSwitch} onChange={bringChatOnSwitch => onSet({bringChatOnSwitch})} />
          </Row>
          <Row label="Most workers" caption="How many workers a team on Auto can have. The lead decides how many of them a request needs.">
            <Segmented label="Most workers" value={settings.maxWorkers} options={WORKERS} onChange={maxWorkers => onSet({maxWorkers})} style={styles.workers} />
          </Row>
          <Row label="Review cadence" caption={cadence.means} lines={2}>
            <Segmented label="Review cadence" value={settings.reviewCadence} options={REVIEW_CADENCES} onChange={reviewCadence => onSet({reviewCadence})} style={styles.cadence} />
          </Row>
          <Row label="Max review rounds" caption="How often the reviewer may send changes back before the lead finishes.">
            <Segmented label="Max review rounds" value={settings.reviewRounds} options={ROUNDS} onChange={reviewRounds => onSet({reviewRounds})} style={styles.rounds} />
          </Row>
          <Row label="New teams start with" caption={access.means} lines={2}>
            <Segmented label="New teams start with" value={settings.access} options={ACCESS} onChange={value => onSet({access: value})} style={styles.access} />
          </Row>
          <Row label="Isolate workstreams" caption="Run each workstream and parallel worker in its own git worktree.">
            <Switch label="Isolate workstreams" value={settings.worktrees} onChange={worktrees => onSet({worktrees})} />
          </Row>
          <Row label="When a task finishes" caption={landingMode.means} lines={2}>
            <Segmented label="When a task finishes" value={settings.landingMode} options={LANDING_MODES} onChange={landingMode => onSet({landingMode})} style={styles.landing} />
          </Row>
          <Row label="Local files to copy" caption="Relative paths copied into fresh workspaces, separated by commas." last
            below={<View style={styles.data}>
              <SingleLineInput value={ignoredText} onChangeText={setIgnoredText} onBlur={commitIgnored} onSubmitEditing={commitIgnored}
                placeholder=".env, .env.local" autoCapitalize="none" autoCorrect={false} accessibilityLabel="Local files to copy" />
            </View>} />
        </Group>
      </> : null}
    </>;
  } else if (opened) {
    const browserOn = settings.browser.enabled && settings.browser[opened.id];
    const toggleProviderBrowser = (next: boolean) => {
      if (settings.browser.enabled) {
        onSet({browser: {...settings.browser, [opened.id]: next}});
      } else if (next) {
        onSet({browser: {enabled: true, claude: false, codex: false, antigravity: false, grok: false, [opened.id]: true}});
      }
    };
    body = <ProviderPage key={opened.id} provider={opened} cached={extensionsByProvider?.[opened.id]} actions={providers} extensions={extensions}
      browserEnabled={browserOn} onToggleBrowser={toggleProviderBrowser}
      onAskLimits={onAskLimits} onOpenFile={onOpenSkillFile} onError={setRefused} />;
  } else if (section === 'connections') {
    body = <>
      <Text style={styles.lead}>The coding agents Umbratic can run. Connect at least one; a team can mix them.</Text>
      <ProviderList providers={providerList} {...providers} onOpen={onProvider} />
      <View style={[styles.footer, styles.afterList]}>
        <RefreshButton onRefresh={() => providers.onRefresh(true)} accessibilityLabel="Refresh coding agents and their updates" style={styles.look} />
      </View>
    </>;
  } else if (section === 'appearance') {
    body = <Group>
      <Row label="Theme" caption="System follows the appearance of your computer." last>
        <Segmented label="Theme" value={settings.theme} options={THEMES} onChange={theme => onSet({theme})} style={styles.theme} />
      </Row>
    </Group>;
  } else if (section === 'keyboard') {
    body = <Keyboard settings={settings} recording={recording} onRecord={onRecord} onSet={onSet} />;
  } else if (section === 'updates') {
    body = <>
      <Group><View style={styles.padded}><UpdateSettings version={version} working={working} /></View></Group>
      <Group>
        <Row label="Check for updates automatically" caption="Umbratic looks for a new version of itself and of the coding agents when it opens, then every five hours." last>
          <Switch label="Check for updates automatically" value={settings.checkUpdates} onChange={checkUpdates => onSet({checkUpdates})} />
        </Row>
      </Group>
    </>;
  } else {
    body = <>
      <View style={styles.about}>
        <Logo style={styles.logo} />
        <Text style={styles.appName}>Umbratic</Text>
        <Text selectable {...noFocusRing} style={styles.version}>Version {version}</Text>
      </View>
      <Group>
        <Row label="Data" caption="Everything Umbratic keeps (folders, workstreams, chats and settings) is in this one folder."
          below={<View style={styles.data}><CommandBox command={dataPath} onCopy={() => copyText(dataPath)} label="the data folder's path" /></View>} />
        <Row label="Releases" last>
          <Hoverable accessibilityRole="link" accessibilityLabel="Open Umbratic's releases on GitHub" onPress={() => openLink(RELEASES)}
            style={({hovered}) => [styles.link, hovered && {opacity: 0.7}]}>
            <Text style={styles.linkText}>github.com/Potirniche-Carmine/umbratic-releases</Text>
            <Icon name="external" color={colors.muted} size={13} />
          </Hoverable>
        </Row>
      </Group>
    </>;
  }

  return <View style={styles.page}>
    <View style={styles.nav}>
      <Hoverable accessibilityRole="button" accessibilityLabel="Close Settings" onPress={onClose}
        style={({hovered}) => [styles.back, hovered && {backgroundColor: colors.fill}]}>
        <Icon name="chevronLeft" color={colors.secondary} size={15} stroke={2} />
        <Text selectable={false} style={styles.backText}>Back</Text>
      </Hoverable>
      <Text selectable={false} accessibilityRole="header" style={styles.navTitle}>Settings</Text>
      {SECTION_LABELS.map(item => <Hoverable key={item.id} accessibilityRole="tab" accessibilityLabel={item.label} accessibilityState={{selected: item.id === section}}
        onPress={() => choose(item.id)}
        style={({hovered}) => [styles.navRow, (item.id === section || hovered) && {backgroundColor: item.id === section ? colors.menuSelected : colors.fill}]}>
        <Text selectable={false} style={[styles.navText, item.id === section && styles.navTextOn]}>{item.label}</Text>
      </Hoverable>)}
    </View>
    <ScrollView ref={scrollRef} {...noFocusRing} style={styles.main} contentContainerStyle={styles.mainContent} keyboardShouldPersistTaps="handled">
      <View style={styles.column}>
        <View style={styles.head}>
          {opened ? <View style={styles.crumbs}>
            <Hoverable accessibilityRole="button" accessibilityLabel="Back to Connections" onPress={() => onProvider(null)}
              style={({hovered}) => (hovered ? {opacity: 0.6} : null)}>
              <Text selectable={false} style={[styles.title, styles.crumb]}>{title}</Text>
            </Hoverable>
            <Icon name="chevronRight" color={colors.faint} size={18} stroke={2} />
            <Text accessibilityRole="header" numberOfLines={1} style={[styles.title, styles.here]}>{opened.name}</Text>
          </View> : <Text accessibilityRole="header" style={styles.title}>{title}</Text>}
          {!!(error ?? (section === 'general' && generalError) ?? (opened && refused)) && (
            <Text accessibilityRole="alert" numberOfLines={2} style={styles.error}>
              {error ?? (section === 'general' ? generalError : null) ?? refused}
            </Text>
          )}
        </View>
        {body}
      </View>
    </ScrollView>
  </View>;
});

/** Rows in a rounded frame. */
function Group({children}: {children: ReactNode}) {
  const styles = useStyles();
  return <View style={styles.group}>{children}</View>;
}

/** A setting: its name, a line on what it does, and its control at the right. */
function Row({label, caption, lines, children, last, below}: {
  label: string; caption?: string;
  /** How many lines the caption's longest wording takes: its room is kept, so a shorter one moves nothing. */
  lines?: number;
  children?: ReactNode; last?: boolean; below?: ReactNode;
}) {
  const styles = useStyles();
  return <View style={[styles.row, last && styles.rowLast]}>
    <View style={styles.rowTop}>
      <View style={styles.rowCopy}>
        <Text style={styles.label}>{label}</Text>
        {caption ? <Text style={[styles.caption, lines ? {minHeight: 17 * lines} : null]}>{caption}</Text> : null}
      </View>
      {children}
    </View>
    {below}
  </View>;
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
const ShortcutRow = memo(function ShortcutRow({item, chord, isChanged, active, refusal, onRecord, onReset, last}: {
  item: Shortcut; chord: string | null; isChanged: boolean; active: boolean; refusal: string | null;
  onRecord: (id: string | null) => void; onReset: (id: string) => void; last: boolean;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const fixedChords = item.fixed ? chordsOf(item.id, {}) : null;
  const caps = fixedChords
    ? <View style={styles.capsRow}><Keycaps chord={fixedChords[0]} /><Text style={styles.through}>to</Text><Keycaps chord={fixedChords[8]} /></View>
    : <Hoverable accessibilityRole="button" accessibilityLabel={active ? `Press a chord for ${item.label}` : `Change the shortcut for ${item.label}`}
      accessibilityState={{selected: active}} onPress={() => onRecord(active ? null : item.id)}
      style={({hovered}) => [styles.record, hovered && {backgroundColor: colors.fill}, active && styles.recording]}>
      {active ? <Text selectable={false} style={styles.press}>Press a chord…</Text>
        : chord ? <Keycaps chord={chord} /> : <Text selectable={false} style={styles.off}>Off</Text>}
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
});

function Keyboard({settings, recording, onRecord, onSet}: {
  settings: Settings; recording: Recording | null; onRecord: (id: string | null) => void; onSet: (change: Partial<Settings>) => void;
}) {
  const styles = useStyles();
  const overrides = settings.shortcuts;
  const overridesRef = useRef(overrides);
  overridesRef.current = overrides;
  const onReset = useCallback((id: string) => {
    const next = {...overridesRef.current};
    delete next[id];
    onSet({shortcuts: next});
  }, [onSet]);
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
              active={active} refusal={active ? recording!.refusal : null}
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

const useStyles = themed(colors => StyleSheet.create({
  page: {flex: 1, flexDirection: 'row'},
  nav: {width: 210, paddingHorizontal: 10, paddingTop: 14, borderRightWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  back: {flexDirection: 'row', alignItems: 'center', gap: 4, alignSelf: 'flex-start', height: 28, paddingLeft: 4, paddingRight: 10, borderRadius: 7},
  backText: {fontSize: 13, color: colors.secondary},
  navTitle: {fontSize: 12, fontWeight: '500', letterSpacing: 0.6, color: colors.muted, marginLeft: 10, marginTop: 18, marginBottom: 6},
  navRow: {height: 32, borderRadius: 7, justifyContent: 'center', paddingHorizontal: 10, marginBottom: 1},
  navText: {fontSize: 14, color: colors.text},
  navTextOn: {fontWeight: '500'},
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
  group: {borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, borderRadius: 12, marginBottom: 18, backgroundColor: colors.raised},
  groupTitle: {fontSize: 12, fontWeight: '500', letterSpacing: 0.4, color: colors.muted, marginLeft: 4, marginBottom: 7, marginTop: 4},
  padded: {paddingHorizontal: 16, paddingVertical: 12},
  row: {paddingHorizontal: 16, paddingVertical: 11, borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  rowLast: {borderBottomWidth: 0},
  rowTop: {flexDirection: 'row', alignItems: 'center', gap: 16, minHeight: 30},
  rowCopy: {flex: 1, gap: 2},
  label: {fontSize: 14, color: colors.text},
  caption: {fontSize: 12.5, lineHeight: 17, color: colors.muted},
  rounds: {width: 190},
  workers: {width: 290},
  access: {width: 290},
  cadence: {width: 290},
  landing: {width: 336},
  theme: {width: 230},
  footer: {flexDirection: 'row', justifyContent: 'flex-end', marginTop: -4, marginBottom: 18},
  afterList: {marginTop: 12},
  look: {minWidth: 104},
  about: {alignItems: 'center', paddingVertical: 10, marginBottom: 18},
  logo: {width: 32, height: 40},
  appName: {fontSize: 20, fontWeight: '600', color: colors.text, marginTop: 12},
  version: {fontSize: 13, color: colors.muted, marginTop: 3},
  data: {marginTop: 10},
  profileRow: {flexDirection: 'row', alignItems: 'center', gap: 8, maxWidth: 260},
  profileValue: {fontSize: 13.5, color: colors.secondary, flexShrink: 1},
  browserList: {marginTop: 10, borderTopWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  browserRow: {flexDirection: 'row', alignItems: 'center', gap: 10, paddingVertical: 8, borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  browserName: {flex: 1, fontSize: 13.5, color: colors.text},
  link: {flexDirection: 'row', alignItems: 'center', gap: 5},
  linkText: {fontSize: 14, color: colors.text},
  shortcutRight: {flexDirection: 'row', alignItems: 'center', gap: 6, flexShrink: 1, minWidth: 0},
  reset: {width: 24, height: 24},
  record: {minWidth: 128, height: 30, borderRadius: 8, paddingHorizontal: 6, alignItems: 'flex-end', justifyContent: 'center',
    borderWidth: StyleSheet.hairlineWidth, borderColor: 'transparent'},
  recording: {borderColor: colors.text, backgroundColor: colors.fill, alignItems: 'center'},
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
