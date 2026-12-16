import React, {memo, useCallback, useEffect, useRef, useState} from 'react';
import {ScrollView, StyleSheet, Text, View} from 'react-native';
import {CircleDot} from './Avatar';
import {mono} from './colors';
import {ProviderList, RefreshButton, type ProviderActions} from './Connect';
import {Button, Hoverable, IconButton, Segmented, Switch} from './controls';
import {ConfirmDialog, DialogSheet, SingleLineInput} from './Dialog';
import {macos, noFocusRing, openLink} from './host';
import {LimitBars} from './LimitRings';
import {asksFirst, deleteConfirm, downloadConfirm, localRow, sizeLabel} from './localModels';
import {Markdown} from './Markdown';
import {Portal} from './Portal';
import type {Connector, Extend, Extensions, FileView, LocalModel, LocalModels, Plugin, Provider, ProviderId, Skill} from './protocol';
import {themed, useTheme} from './theme';

type Tab = 'plugins' | 'connectors' | 'skills';
const TABS: {id: Tab; label: string}[] = [{id: 'plugins', label: 'Plugins'}, {id: 'connectors', label: 'Connectors'}, {id: 'skills', label: 'Skills'}];
/** How the page asks a CLI for what it has, and changes it. Both go to the CLI's own commands. */
export type ExtensionActions = {
  /** What the CLI last listed, at once when the engine has it; pass `refresh` to ask the CLI again. */
  load: (provider: ProviderId, refresh?: boolean) => Promise<Extensions>;
  /** What a CLI lists now: the engine pushes updated lists behind a refresh or startup preload. */
  listen: (heard: (listed: Extensions) => void) => () => void;
  /** The first `most` matches among everything the CLI's marketplaces offer, which can be thousands. */
  search: (provider: ProviderId, query: string, most: number) => Promise<Plugin[]>;
  change: (change: Extend) => Promise<Extensions>;
  /** Loads a skill or command's full markdown body on demand when inspected. */
  readSkill?: (path: string) => Promise<string>;
};

/** How OpenCode's page lists, downloads and deletes the models that run on this computer. */
export type LocalActions = {
  list: () => Promise<LocalModels>;
  /** Where the models stand whenever that changes, and as a download goes. Returns what stops it. */
  listen: (heard: (local: LocalModels) => void) => () => void;
  download: (id: string) => Promise<LocalModels>;
  cancel: (id: string) => Promise<LocalModels>;
  remove: (id: string) => Promise<LocalModels>;
};

/** How many plugins a search shows, and how many **Show more** adds. */
const MORE = 30;
/** Rows painted on the first frame when opening a provider page or tab; remaining rows follow on the next animation frame. */
const FIRST_FRAME_ROWS = 16;

/** 3878 as 3,878. */
const counted = (count: number) => String(count).replace(/\B(?=(\d{3})+$)/g, ',');

const said = (cause: unknown) => (cause instanceof Error ? cause.message : String(cause));

function pluginWhose(plugin: Plugin): string | null {
  return plugin.author ?? plugin.link?.replace(/^https:\/\/(www\.)?/, '').replace(/^github\.com\//, '') ?? null;
}

function skillWhose(skill: Skill): string | null {
  if (skill.author && skill.from && skill.author !== skill.from) return `${skill.author} · ${skill.from}`;
  return skill.author ?? skill.from ?? null;
}

function skillFileView(skill: Skill, loadedContent?: string | null): FileView {
  const path = skill.path!;
  const content = loadedContent || skill.content || skill.description || '';
  const name = path.split(/[/\\]/).pop() || path;
  const lines = content ? content.split('\n').length : 0;
  const size = typeof TextEncoder !== 'undefined' ? new TextEncoder().encode(content).length : content.length;
  return {path, relativePath: path, name, content, lines, truncated: false, binary: false, size};
}

/**
 * One CLI's page in Settings: how it stands, the account it is signed in with and its usage limits, then what it
 * has beyond its own tools. The account is what the CLI says of it, and signing out is the CLI's own. Plugins are
 * installed, switched and removed; connectors (its MCP servers) added, switched and removed; its skills are listed.
 * Every list is the CLI's own and every change its own command, one at a time: each rewrites the CLI's settings.
 * The plugins on offer are whatever the CLI's marketplaces say: the page starts with the first of them, shows more
 * when asked, and the search looks through them all.
 */
export const ProviderPage = memo(function ProviderPage({provider, cached, actions, extensions, local, localInternet, onLocalInternet, browserEnabled, onToggleBrowser, onAskLimits, onOpenFile, onError}: {
  provider: Provider;
  cached?: Extensions | null;
  actions: ProviderActions;
  extensions: ExtensionActions;
  /** The models that run on this computer, which OpenCode's page lists. */
  local?: LocalActions;
  /** Whether agents on those models may use the internet: only a Mac's sandbox keeps them off it. */
  localInternet?: boolean;
  onLocalInternet?: (on: boolean) => void;
  browserEnabled?: boolean;
  onToggleBrowser?: (enabled: boolean) => void;
  onAskLimits: (id: ProviderId) => void;
  onOpenFile?: (file: FileView) => void;
  /** Says beside the page's title why a change did not take, or takes that away. */
  onError: (error: string | null) => void;
}) {
  const styles = useStyles();
  const {id, installed} = provider;
  const [tab, setTab] = useState<Tab>('plugins');
  const [listed, setListed] = useState<Extensions | null>(() => (installed ? cached ?? null : null));
  const [failed, setFailed] = useState<string | null>(null);
  /** The change being made, as `install:`, `remove:` or `switch:` and what it is made to. The others wait for it. */
  const [changing, setChanging] = useState<string | null>(null);
  const [query, setQuery] = useState('');
  /** How many plugins **Show more** has added to the ones the page started with, or to what a search shows. */
  const [more, setMore] = useState(0);
  /** What the engine found for `query`, once it has looked, and how many it was asked for. */
  const [found, setFound] = useState<{query: string; most: number; plugins: Plugin[]} | null>(null);
  const [named, setNamed] = useState('');
  const [adding, setAdding] = useState(false);
  const [removing, setRemoving] = useState<Connector | null>(null);
  const [selectedPlugin, setSelectedPlugin] = useState<Plugin | null>(null);
  const [selectedSkill, setSelectedSkill] = useState<Skill | null>(null);
  const [signingOut, setSigningOut] = useState(false);
  const [now, setNow] = useState(() => Date.now());
  const [expanded, setExpanded] = useState(false);
  /** The last thing asked of the CLI: an answer to anything asked before it is out of date. */
  const asked = useRef(0);
  const cachedRef = useRef(cached);
  cachedRef.current = cached;
  const listedRef = useRef(listed);
  listedRef.current = listed;
  const changingRef = useRef(changing);
  changingRef.current = changing;

  useEffect(() => {
    setExpanded(false);
    const frame = requestAnimationFrame(() => setExpanded(true));
    return () => cancelAnimationFrame(frame);
  }, [id, tab]);

  useEffect(() => {
    if (!installed) { setListed(null); return; }
    if (cached) { setListed(cached); setFailed(null); }
  }, [installed, cached]);

  const load = useCallback((refresh = false) => {
    if (!installed) { setListed(null); return Promise.resolve(); }
    const ticket = ++asked.current;
    if (refresh) onError(null);
    return extensions.load(id, refresh ? true : undefined).then(
      result => { if (ticket === asked.current) { setListed(result); setFailed(null); } },
      cause => {
        if (ticket !== asked.current) return;
        const message = said(cause);
        if (listedRef.current) onError(message);
        else setFailed(message);
      },
    );
  }, [extensions, id, installed, onError]);

  useEffect(() => {
    if (installed && (!cachedRef.current || cachedRef.current.pluginsError)) void load(false);
  }, [installed, load]);

  useEffect(() => extensions.listen(next => { if (next.provider === id) { setListed(next); setFailed(null); } }), [extensions, id]);

  const needsLimits = provider.signedIn && provider.tellsLimits && !provider.limits.length;
  useEffect(() => {
    if (needsLimits) onAskLimits(id);
  }, [needsLimits, onAskLimits, id]);

  const hasLimitReset = provider.signedIn && provider.limits.some(limit => limit.resetsAt !== null);
  useEffect(() => {
    if (!hasLimitReset) return;
    const tick = setInterval(() => setNow(Date.now()), 30000);
    return () => clearInterval(tick);
  }, [hasLimitReset]);

  useEffect(() => () => onError(null), [onError]);

  // The page's own list is the engine's first answer. A search, and more than that list, is asked for once the
  // typing pauses, and again when the lists change under it.
  const wanted = query.trim().toLowerCase();
  const most = listed && (wanted || more) ? (wanted ? MORE : listed.plugins.length) + more : 0;
  useEffect(() => {
    if (!most) { setFound(null); return; }
    let current = true;
    const timer = setTimeout(() => {
      extensions.search(id, wanted, most).then(plugins => { if (current) setFound({query: wanted, most, plugins}); }, () => undefined);
    }, 160);
    return () => { current = false; clearTimeout(timer); };
  }, [extensions, id, wanted, most, listed]);

  /** Makes one change. Answers with why it did not take, or null. */
  const change = useCallback((key: string, request: Omit<Extend, 'provider'>): Promise<string | null> => {
    if (changingRef.current) return Promise.resolve(null);
    const ticket = ++asked.current;
    changingRef.current = key;
    setChanging(key);
    onError(null);
    return extensions.change({provider: id, ...request}).then(
      result => {
        if (ticket === asked.current) setListed(result);
        changingRef.current = null;
        setChanging(null);
        return null;
      },
      cause => {
        changingRef.current = null;
        setChanging(null);
        return said(cause);
      },
    );
  }, [extensions, id, onError]);

  const act = useCallback((key: string, request: Omit<Extend, 'provider'>) => {
    void change(key, request).then(onError);
  }, [change, onError]);

  const onInstallPlugin = useCallback((pluginId: string) => {
    act(`install:${pluginId}`, {kind: 'plugin', action: 'install', name: pluginId});
  }, [act]);

  const onRemovePlugin = useCallback((pluginId: string) => {
    act(`remove:${pluginId}`, {kind: 'plugin', action: 'remove', name: pluginId});
  }, [act]);

  const onSwitchPlugin = useCallback((pluginId: string, on: boolean) => {
    act(`switch:${pluginId}`, {kind: 'plugin', action: on ? 'enable' : 'disable', name: pluginId});
  }, [act]);

  const onSwitchConnector = useCallback((name: string, on: boolean) => {
    act(`switch:${name}`, {kind: 'connector', action: on ? 'enable' : 'disable', name});
  }, [act]);

  const refresh = useCallback(() => {
    onAskLimits(id);
    return load(true);
  }, [onAskLimits, id, load]);

  const closePlugin = useCallback(() => setSelectedPlugin(null), []);
  const closeSkill = useCallback(() => setSelectedSkill(null), []);
  const closeAdding = useCallback(() => setAdding(false), []);
  const addConnector = useCallback((name: string, target: string) => {
    return change('add', {kind: 'connector', action: 'install', name, target});
  }, [change]);

  let rows: React.ReactNode[] = [];
  let tool: React.ReactNode = null;
  if (!listed) {
    rows = [<Note key="note" danger={!!failed}>{failed ?? `Asking ${provider.name}…`}</Note>];
  } else if (tab === 'plugins') {
    const looked = most && found?.query === wanted ? found : null;
    // Until the engine has looked through everything, what is on the page that matches.
    const shown = !most ? listed.plugins : looked ? looked.plugins
      : listed.plugins.filter(plugin => [plugin.name, plugin.from, plugin.description].some(text => text?.toLowerCase().includes(wanted)));
    const held = listed.plugins.filter(plugin => plugin.installed).length;
    // There is more when the engine gave as many as it was asked for.
    const further = most ? !!looked && looked.plugins.length >= looked.most : listed.plugins.length < held + listed.offered;
    if (listed.plugins.length > 8) {
      tool = <SingleLineInput value={query} onChangeText={text => { setQuery(text); setMore(0); }} placeholder={`Search ${counted(held + listed.offered)} plugins`}
        accessibilityLabel={`Search ${provider.name}'s plugins`} autoCorrect={false} autoCapitalize="none" style={styles.search} />;
    }
    if (listed.pluginsError) rows.push(<Note key="error" danger>{`${provider.name} could not list its plugins: ${listed.pluginsError}`}</Note>);
    rows.push(...shown.map(plugin => <PluginRow key={plugin.id} plugin={plugin} switches={listed.switchesPlugins} changing={changing}
      onSelect={setSelectedPlugin} onInstall={onInstallPlugin} onRemove={onRemovePlugin} onSwitch={onSwitchPlugin} />));
    if (further) rows.push(<View key="more" style={[styles.row, styles.center]}><Button label="Show more" quiet onPress={() => setMore(more + MORE)} /></View>);
    if (wanted && !shown.length && looked) rows.push(<Note key="none">{`No plugin matches “${query.trim()}”.`}</Note>);
    if (!wanted && !listed.offered) {
      // Nothing to pick from: this CLI does not say what its marketplaces offer, so a plugin is asked for by name.
      const name = named.trim();
      const install = () => { if (name) change('named', {kind: 'plugin', action: 'install', name}).then(error => { onError(error); if (!error) setNamed(''); }); };
      rows.push(<View key="named" style={styles.row}>
        <SingleLineInput value={named} onChangeText={setNamed} placeholder="A plugin's name" accessibilityLabel={`The name of a plugin to install in ${provider.name}`}
          autoCorrect={false} autoCapitalize="none" onSubmitEditing={install} style={styles.named} />
        <Button label={changing === 'named' ? 'Installing…' : 'Install'} disabled={!name || !!changing} style={styles.install} onPress={install} />
      </View>);
    }
  } else if (tab === 'connectors') {
    tool = <Button label="Add connector…" icon="plus" disabled={!!changing} onPress={() => setAdding(true)} />;
    if (listed.connectorsError) rows.push(<Note key="error" danger>{`${provider.name} could not list its connectors: ${listed.connectorsError}`}</Note>);
    rows.push(...listed.connectors.map(connector => <ConnectorRow key={connector.name} connector={connector} switches={listed.switchesConnectors} changing={changing}
      onRemove={setRemoving} onSwitch={onSwitchConnector} />));
    if (!rows.length) rows.push(<Note key="none">No connectors yet.</Note>);
  } else {
    rows = listed.skills.map((skill, index) => (
      <SkillRow key={`${skill.kind ?? 'skill'}:${skill.name}:${skill.path ?? index}`} skill={skill} onSelect={setSelectedSkill} />
    ));
    if (!rows.length) rows.push(<Note key="none">No skills yet.</Note>);
  }

  const visibleRows = !expanded && rows.length > FIRST_FRAME_ROWS ? rows.slice(0, FIRST_FRAME_ROWS) : rows;

  const activePlugin = selectedPlugin
    ? (listed?.plugins.find(plugin => plugin.id === selectedPlugin.id)
      ?? found?.plugins.find(plugin => plugin.id === selectedPlugin.id)
      ?? selectedPlugin)
    : null;

  // The row of the account: who is signed in, and what can be done about it here.
  const row = !!provider.account || !!provider.planLink || provider.canSignOut;
  return <>
    <ProviderList providers={[provider]} {...actions} />
    {provider.signedIn && (row || provider.limits.length) ? <View style={[styles.list, styles.account]}>
      {row ? <View style={[styles.row, styles.who]}>
        <Text selectable numberOfLines={1} style={styles.signedIn}>{provider.account?.name ?? 'Signed in'}</Text>
        {provider.account?.plan ? <View style={styles.plan}><Text selectable={false} numberOfLines={1} style={styles.planText}>{provider.account.plan}</Text></View> : null}
        <View style={styles.spring} />
        {provider.planLink ? <Button label="Manage plan" icon="external" quiet onPress={() => openLink(provider.planLink!)}
          accessibilityLabel={`Manage your ${provider.name} plan in the browser`} /> : null}
        {provider.canSignOut ? <Button label="Sign out" disabled={!!provider.busy} onPress={() => setSigningOut(true)} accessibilityLabel={`Sign out of ${provider.name}`} /> : null}
      </View> : null}
      {provider.limits.length ? <View style={styles.usage}><LimitBars provider={provider} now={now} /></View> : null}
    </View> : null}
    {installed && onToggleBrowser ? <View style={[styles.list, styles.account]}>
      <View style={styles.row}>
        <View style={styles.copy}>
          <Text style={styles.name}>Browser access</Text>
          <Text style={styles.about}>Browse web pages with Playwright.</Text>
        </View>
        <Switch label={`Browser access for ${provider.name}`} value={!!browserEnabled} onChange={onToggleBrowser} />
      </View>
    </View> : null}
    {installed && provider.id === 'opencode' && local ? <LocalSection actions={local} internet={!!localInternet} onInternet={onLocalInternet} onError={onError} /> : null}
    {/* OpenCode keeps its plugins, connectors and skills in its own config, which Umbratic does not change. */}
    {installed && provider.id !== 'opencode' ? <>
      <View style={styles.bar}>
        <Segmented label={`What ${provider.name} has`} value={tab} options={TABS} onChange={setTab} style={styles.tabs} />
        <View style={styles.barTools}>
          {tool}
          <RefreshButton onRefresh={refresh} disabled={!!changing} accessibilityLabel={`Refresh ${provider.name}'s plugins, connectors, skills and limits`} />
        </View>
      </View>
      <View style={styles.list}>{visibleRows}</View>
    </> : null}
    {adding && <AddConnector provider={provider.name} onClose={closeAdding} onAdd={addConnector} />}
    {activePlugin && <PluginDetailDialog plugin={activePlugin} switches={!!listed?.switchesPlugins} changing={changing}
      onInstall={onInstallPlugin} onRemove={onRemovePlugin} onSwitch={onSwitchPlugin} onClose={closePlugin} />}
    {selectedSkill && <SkillDetailDialog skill={selectedSkill} onReadSkill={extensions.readSkill} onOpenFile={onOpenFile} onClose={closeSkill} />}
    {signingOut && <ConfirmDialog title={`Sign out of ${provider.name}?`} confirm="Sign out" onClose={() => setSigningOut(false)}
      body={`Agents on ${provider.agent} cannot work until you sign in again.`} onConfirm={() => actions.onSignOut(id)} />}
    {removing && <ConfirmDialog title={`Remove ${removing.name}?`} confirm="Remove" onClose={() => setRemoving(null)}
      body={`${provider.name} forgets where it is and what it signed in with.`}
      onConfirm={() => act(`remove:${removing.name}`, {kind: 'connector', action: 'remove', name: removing.name})} />}
  </>;
});

/**
 * The models that run on this computer, under their own heading: each with its size and, at the right, Download (or
 * Resume, for a download that was stopped), how far its download is with Cancel, or Delete once it is here. The list
 * is asked for as the page opens and follows the engine while it is open.
 */
function LocalSection({actions, internet, onInternet, onError}: {
  actions: LocalActions; internet: boolean; onInternet?: (on: boolean) => void; onError: (error: string | null) => void;
}) {
  const styles = useStyles();
  const [local, setLocal] = useState<LocalModels | null>(null);
  const [asking, setAsking] = useState<{model: LocalModel; kind: 'download' | 'delete'} | null>(null);
  /** The model a call is out for: its buttons wait for the answer. */
  const [busy, setBusy] = useState<string | null>(null);
  useEffect(() => {
    let heard = false;
    const off = actions.listen(next => { heard = true; setLocal(next); });
    actions.list().then(listed => { if (!heard) setLocal(listed); }, cause => onError(said(cause)));
    return off;
  }, [actions, onError]);
  const run = (id: string, call: (id: string) => Promise<LocalModels>) => {
    setBusy(id);
    onError(null);
    call(id).then(next => { setBusy(null); setLocal(next); }, cause => { setBusy(null); onError(said(cause)); });
  };
  const download = (model: LocalModel) => {
    if (asksFirst(model)) setAsking({model, kind: 'download'});
    else run(model.id, actions.download);
  };
  if (!local) return null;
  const asked = asking ? (asking.kind === 'download' ? downloadConfirm(asking.model, local) : deleteConfirm(asking.model)) : null;
  return <>
    <Text accessibilityRole="header" style={styles.heading}>Local models</Text>
    <View style={styles.list}>
      {local.support.supported
        ? local.models.map(model => <LocalRow key={model.id} model={model} busy={busy === model.id} onDownload={download}
          onCancel={item => run(item.id, actions.cancel)} onDelete={item => setAsking({model: item, kind: 'delete'})} />)
        : <Note>{local.support.reason ?? 'This computer cannot run local models.'}</Note>}
    </View>
    {/* Only a Mac has the sandbox that keeps agents on local models off the internet. */}
    {macos && local.support.supported && onInternet ? <View style={[styles.list, styles.account]}>
      <View style={styles.row}>
        <View style={styles.copy}>
          <Text style={styles.name}>Internet access</Text>
          <Text style={styles.about}>Let agents on local models use the internet.</Text>
        </View>
        <Switch label="Internet access for agents on local models" value={internet} onChange={onInternet} />
      </View>
    </View> : null}
    {asking && asked ? <ConfirmDialog title={asked.title} body={asked.body} confirm={asking.kind === 'download' ? 'Download' : 'Delete'}
      onClose={() => setAsking(null)} onConfirm={() => run(asking.model.id, asking.kind === 'download' ? actions.download : actions.remove)} /> : null}
  </>;
}

/** One local model: its name and size, the line under them when there is one, and what can be done with it. */
const LocalRow = memo(function LocalRow({model, busy, onDownload, onCancel, onDelete}: {
  model: LocalModel; busy: boolean;
  onDownload: (model: LocalModel) => void; onCancel: (model: LocalModel) => void; onDelete: (model: LocalModel) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const {status, reason, danger, action} = localRow(model);
  return <View style={[styles.row, busy && action === 'delete' && styles.leaving]}>
    <View style={styles.copy}>
      <View style={styles.nameRow}>
        <Text numberOfLines={1} style={styles.name}>{model.name}</Text>
        <Text numberOfLines={1} style={styles.meta}>{sizeLabel(model.size)}</Text>
      </View>
      {reason ? <Text selectable={danger} accessibilityRole={danger ? 'alert' : undefined} style={[styles.about, danger && {color: colors.danger}]}>{reason}</Text> : null}
    </View>
    {status ? <Text accessibilityLiveRegion="polite" numberOfLines={1} style={styles.fetching}>{status}</Text> : null}
    {action === 'cancel' ? <Button label="Cancel" disabled={busy} onPress={() => onCancel(model)} accessibilityLabel={`Cancel downloading ${model.name}`} />
      : action === 'delete' ? <IconButton icon="trash" label={`Delete ${model.name}`} size={15} disabled={busy} onPress={() => onDelete(model)} />
      : action ? <Button label={action === 'resume' ? 'Resume' : 'Download'} disabled={busy} style={styles.install} onPress={() => onDownload(model)}
        accessibilityLabel={`${action === 'resume' ? 'Resume downloading' : 'Download'} ${model.name}, ${sizeLabel(model.size)}`} />
      : null}
  </View>;
});

/** A line in place of rows: the CLI is being asked, has nothing, or could not say. */
function Note({children, danger}: {children: string; danger?: boolean}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <View style={styles.row}>
    <Text selectable={danger} accessibilityRole={danger ? 'alert' : undefined} style={[styles.note, danger && {color: colors.danger}]}>{children}</Text>
  </View>;
}

/**
 * A plugin: its name, non-clickable author/source metadata, and the start of what it is for. Clicking anywhere on the
 * row opens `PluginDetailDialog`. Offered, it has Install; installed, its switch and Remove.
 */
const PluginRow = memo(function PluginRow({plugin, switches, changing, onSelect, onInstall, onRemove, onSwitch}: {
  plugin: Plugin; switches: boolean; changing: string | null;
  onSelect: (plugin: Plugin) => void;
  onInstall: (id: string) => void;
  onRemove: (id: string) => void;
  onSwitch: (id: string, on: boolean) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const switching = changing === `switch:${plugin.id}`;
  const whose = pluginWhose(plugin);
  return <Hoverable accessibilityRole="button" accessibilityLabel={`${plugin.name}, view plugin details`}
    onPress={() => onSelect(plugin)}
    style={({hovered}) => [styles.row, styles.rowClickable, changing === `remove:${plugin.id}` && styles.leaving, hovered && {backgroundColor: colors.fill}]}>
    <View style={styles.copy}>
      <View style={styles.nameRow}>
        <Text numberOfLines={1} style={styles.name}>{plugin.name}</Text>
        {whose ? <Text numberOfLines={1} style={styles.meta}>{whose}</Text> : null}
      </View>
      {plugin.description ? <Text numberOfLines={2} style={styles.about}>{plugin.description}</Text> : null}
    </View>
    {plugin.installed ? <View style={styles.controls}>
      {/* The switch goes over at once and comes back if the CLI refuses. */}
      {switches ? <Switch label={`${plugin.name} plugin`} value={switching ? !plugin.enabled : plugin.enabled} onChange={on => onSwitch(plugin.id, on)} /> : null}
      {plugin.removable ? <IconButton icon="trash" label={`Remove the ${plugin.name} plugin`} size={15} onPress={() => onRemove(plugin.id)} /> : <View style={styles.noButton} />}
    </View> : <Button label={changing === `install:${plugin.id}` ? 'Installing…' : 'Install'} disabled={!!changing} style={styles.install}
      onPress={() => onInstall(plugin.id)} accessibilityLabel={`Install the ${plugin.name} plugin`} />}
  </Hoverable>;
});

/** A connector: its name over where it is reached, what the CLI says of it, and its switch and Remove. */
const ConnectorRow = memo(function ConnectorRow({connector, switches, changing, onRemove, onSwitch}: {
  connector: Connector; switches: boolean; changing: string | null;
  onRemove: (connector: Connector) => void;
  onSwitch: (name: string, on: boolean) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const switching = changing === `switch:${connector.name}`;
  const status = connector.status ?? (connector.enabled ? null : 'Off');
  const word = status?.toLowerCase() ?? '';
  const dot = word.startsWith('connected') ? colors.pass : word.startsWith('failed') || word.startsWith('blocked') ? colors.danger
    : word.startsWith('needs') || word.startsWith('pending') ? colors.waiting : colors.faint;
  return <View style={[styles.row, changing === `remove:${connector.name}` && styles.leaving]}>
    <View style={styles.copy}>
      <Text numberOfLines={1} style={styles.name}>{connector.name}</Text>
      {connector.target ? <Text numberOfLines={1} style={styles.target}>{connector.target}</Text> : null}
    </View>
    {status ? <View style={styles.status}>
      <CircleDot size={7} color={dot} />
      <Text numberOfLines={1} style={styles.statusText}>{status}</Text>
    </View> : null}
    <View style={styles.controls}>
      {switches ? <Switch label={`${connector.name} connector`} value={switching ? !connector.enabled : connector.enabled} onChange={on => onSwitch(connector.name, on)} /> : null}
      {connector.removable ? <IconButton icon="trash" label={`Remove the ${connector.name} connector`} size={15} onPress={() => onRemove(connector)} /> : <View style={styles.noButton} />}
    </View>
  </View>;
});

/** A skill or slash command: clickable row opening `SkillDetailDialog`, with plain muted author/source text. */
const SkillRow = memo(function SkillRow({skill, onSelect}: {skill: Skill; onSelect: (skill: Skill) => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const whose = skillWhose(skill);
  return <Hoverable accessibilityRole="button" accessibilityLabel={`${skill.name}, view ${skill.kind === 'command' ? 'command' : 'skill'} details`}
    onPress={() => onSelect(skill)}
    style={({hovered, pressed}) => [styles.row, styles.rowClickable, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.78}]}>
    <View style={styles.copy}>
      <View style={styles.nameRow}>
        <Text numberOfLines={1} style={styles.name}>{skill.name}</Text>
        {skill.kind === 'command' ? <View style={styles.badge}><Text selectable={false} style={styles.badgeText}>Command</Text></View> : null}
        {whose ? <Text numberOfLines={1} style={styles.meta}>{whose}</Text> : null}
      </View>
      {skill.description ? <Text numberOfLines={2} style={styles.about}>{skill.description}</Text> : null}
    </View>
  </Hoverable>;
});

function PluginDetailDialogBody({plugin, switches, changing, onInstall, onRemove, onSwitch, onClose}: {
  plugin: Plugin; switches: boolean; changing: string | null;
  onInstall: (id: string) => void; onRemove: (id: string) => void; onSwitch: (id: string, on: boolean) => void;
  onClose: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const link = plugin.link?.startsWith('https://') ? plugin.link : null;
  const linkLabel = link ? (link.includes('github.com') ? 'Open on GitHub' : 'Open source') : null;
  const actions = <>
    {link && linkLabel ? <Button label={linkLabel} icon="external" quiet onPress={() => openLink(link)} style={styles.footerLink} /> : null}
    {link ? <View style={styles.spring} /> : null}
    {plugin.installed ? <>
      {plugin.removable ? <Button label={changing === `remove:${plugin.id}` ? 'Removing…' : 'Remove'} danger disabled={!!changing}
        onPress={() => { onClose(); onRemove(plugin.id); }} /> : null}
      {switches ? <Button label={changing === `switch:${plugin.id}` ? (plugin.enabled ? 'Disabling…' : 'Enabling…') : (plugin.enabled ? 'Disable' : 'Enable')}
        disabled={!!changing} onPress={() => onSwitch(plugin.id, !plugin.enabled)} /> : null}
      <Button label="Close" primary onPress={onClose} />
    </> : <>
      <Button label="Close" onPress={onClose} />
      <Button label={changing === `install:${plugin.id}` ? 'Installing…' : 'Install'} primary disabled={!!changing} onPress={() => onInstall(plugin.id)} />
    </>}
  </>;
  return <DialogSheet title={plugin.name} onClose={onClose} style={styles.pluginDialog} actions={actions}>
    <View style={styles.metaRow}>
      {plugin.installed
        ? <View style={styles.badge}>
          <CircleDot size={6} color={plugin.enabled ? colors.pass : colors.faint} />
          <Text selectable={false} style={styles.badgeText}>{plugin.enabled ? 'Enabled' : 'Disabled'}</Text>
        </View>
        : <View style={styles.badge}><Text selectable={false} style={styles.badgeText}>Available</Text></View>}
      {plugin.from ? <View style={styles.badge}><Text selectable={false} style={styles.badgeText}>{plugin.from}</Text></View> : null}
      {plugin.version ? <Text selectable {...noFocusRing} style={styles.detailMeta}>{`v${plugin.version.replace(/^v/i, '')}`}</Text> : null}
      {plugin.author ? <Text selectable {...noFocusRing} style={styles.detailMeta}>{`by ${plugin.author}`}</Text> : null}
    </View>
    <ScrollView {...noFocusRing} style={styles.pluginScroll} contentContainerStyle={styles.detailScrollContent}>
      {plugin.description
        ? <Text selectable {...noFocusRing} style={styles.detailBody}>{plugin.description}</Text>
        : <Text style={styles.detailEmpty}>No description provided.</Text>}
    </ScrollView>
  </DialogSheet>;
}

function PluginDetailDialog(props: Parameters<typeof PluginDetailDialogBody>[0]) {
  return <Portal><PluginDetailDialogBody {...props} /></Portal>;
}

function SkillDetailDialogBody({skill, onReadSkill, onOpenFile, onClose}: {
  skill: Skill; onReadSkill?: (path: string) => Promise<string>; onOpenFile?: (file: FileView) => void; onClose: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [content, setContent] = useState<string | null>(skill.content ?? null);
  const [loading, setLoading] = useState(() => !skill.content && !!skill.path && !!onReadSkill);
  useEffect(() => {
    if (skill.content) { setContent(skill.content); setLoading(false); return; }
    if (!skill.path || !onReadSkill) { setContent(null); setLoading(false); return; }
    let current = true;
    setLoading(true);
    onReadSkill(skill.path).then(
      text => { if (current) { setContent(text || null); setLoading(false); } },
      () => { if (current) setLoading(false); },
    );
    return () => { current = false; };
  }, [skill.content, skill.path, onReadSkill]);
  const link = skill.link?.startsWith('https://') ? skill.link : null;
  const linkLabel = link ? (link.includes('github.com') ? 'Open on GitHub' : 'Open link') : null;
  const canOpenFile = !!(skill.path && (content || skill.description) && onOpenFile);
  const actions = <>
    {link && linkLabel ? <Button label={linkLabel} icon="external" quiet onPress={() => openLink(link)} style={styles.footerLink} /> : null}
    {link ? <View style={styles.spring} /> : null}
    {canOpenFile ? <Button label="Open file" icon="bookOpen" onPress={() => { onClose(); onOpenFile!(skillFileView(skill, content)); }} /> : null}
    <Button label="Close" primary onPress={onClose} />
  </>;
  return <DialogSheet title={skill.name} onClose={onClose} style={styles.skillDialog} actions={actions}>
    <View style={styles.metaRow}>
      <View style={styles.badge}><Text selectable={false} style={styles.badgeText}>{skill.kind === 'command' ? 'Command' : 'Skill'}</Text></View>
      {skill.from ? <View style={styles.badge}><Text selectable={false} style={styles.badgeText}>{skill.from}</Text></View> : null}
      {skill.author ? <Text selectable {...noFocusRing} style={styles.detailMeta}>{`by ${skill.author}`}</Text> : null}
    </View>
    {skill.path ? <Text selectable {...noFocusRing} style={styles.detailPath}>{skill.path}</Text> : null}
    <ScrollView {...noFocusRing} style={styles.skillScroll} contentContainerStyle={styles.detailScrollContent}>
      {skill.description ? <Text selectable {...noFocusRing} style={styles.detailLead}>{skill.description}</Text> : null}
      {loading && !content ? <Text style={styles.detailEmpty}>Loading…</Text> : null}
      {content ? <Markdown body={content} surface={colors.raised} /> : null}
      {!loading && !skill.description && !content ? <Text style={styles.detailEmpty}>No details available.</Text> : null}
    </ScrollView>
  </DialogSheet>;
}

function SkillDetailDialog(props: Parameters<typeof SkillDetailDialogBody>[0]) {
  return <Portal><SkillDetailDialogBody {...props} /></Portal>;
}

function AddConnectorBody({provider, onAdd, onClose}: {
  provider: string; onAdd: (name: string, target: string) => Promise<string | null>; onClose: () => void;
}) {
  const styles = useStyles();
  const [name, setName] = useState('');
  const [target, setTarget] = useState('');
  const [adding, setAdding] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const ready = !!name.trim() && !!target.trim() && !adding;
  const add = () => {
    if (!ready) return;
    setAdding(true);
    setError(null);
    onAdd(name.trim(), target.trim()).then(refused => { setAdding(false); if (refused) setError(refused); else onClose(); });
  };
  return <DialogSheet title={`Add a connector to ${provider}`} onClose={onClose} style={styles.dialog} actions={<>
    <Button label="Cancel" onPress={onClose} />
    <Button label={adding ? 'Adding…' : 'Add'} primary disabled={!ready} onPress={add} />
  </>}>
    <SingleLineInput autoFocus value={name} onChangeText={setName} placeholder="Name" accessibilityLabel="The connector's name"
      autoCorrect={false} autoCapitalize="none" onSubmitEditing={add} />
    <SingleLineInput value={target} onChangeText={setTarget} placeholder="https://… or a command" accessibilityLabel="The connector's address, or the command that starts it"
      autoCorrect={false} autoCapitalize="none" onSubmitEditing={add} inputStyle={styles.typed} />
    {error ? <Text selectable accessibilityRole="alert" style={styles.refused}>{error}</Text> : null}
  </DialogSheet>;
}

/** Asks for a connector's name and where it is reached: an address, or the command that starts it. */
function AddConnector(props: {provider: string; onAdd: (name: string, target: string) => Promise<string | null>; onClose: () => void}) {
  return <Portal><AddConnectorBody {...props} /></Portal>;
}

const useStyles = themed(colors => StyleSheet.create({
  account: {marginTop: 12},
  who: {gap: 8},
  signedIn: {flexShrink: 1, fontSize: 14, lineHeight: 19, color: colors.text},
  plan: {flexShrink: 0, height: 20, borderRadius: 5, paddingHorizontal: 7, justifyContent: 'center', backgroundColor: colors.tag},
  planText: {fontSize: 12, fontWeight: '500', color: colors.tagText},
  spring: {flex: 1},
  usage: {paddingHorizontal: 16, paddingTop: 12, paddingBottom: 8},
  heading: {fontSize: 12, fontWeight: '500', letterSpacing: 0.4, color: colors.muted, marginLeft: 4, marginTop: 22, marginBottom: 7},
  fetching: {flexShrink: 0, fontSize: 13, color: colors.secondary, fontVariant: ['tabular-nums']},
  bar: {flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', gap: 12, height: 30, marginTop: 22, marginBottom: 10},
  tabs: {width: 286, flexShrink: 0},
  barTools: {flexDirection: 'row', alignItems: 'center', justifyContent: 'flex-end', gap: 8, flex: 1, minWidth: 0},
  search: {width: 206, minWidth: 120, flexShrink: 1, height: 30},
  center: {justifyContent: 'center'},
  list: {borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, borderRadius: 12, overflow: 'hidden', backgroundColor: colors.raised},
  // The line under each row is drawn over the frame's own at the last one, where it does not show.
  row: {flexDirection: 'row', alignItems: 'center', gap: 14, minHeight: 52, paddingHorizontal: 16, paddingVertical: 10, marginBottom: -StyleSheet.hairlineWidth,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  rowClickable: {borderRadius: 0},
  // Being removed: the CLI is at it.
  leaving: {opacity: 0.45},
  copy: {flex: 1, minWidth: 0, gap: 2},
  nameRow: {flexDirection: 'row', alignItems: 'center', gap: 8},
  name: {flexShrink: 0, maxWidth: '100%', fontSize: 14, lineHeight: 19, fontWeight: '500', color: colors.text},
  meta: {flexShrink: 1, fontSize: 12.5, lineHeight: 19, color: colors.muted},
  about: {fontSize: 12.5, lineHeight: 17, color: colors.secondary},
  target: {fontFamily: mono, fontSize: 12, lineHeight: 17, color: colors.muted},
  note: {flex: 1, fontSize: 13.5, lineHeight: 19, color: colors.muted},
  controls: {flexDirection: 'row', alignItems: 'center', gap: 8},
  noButton: {width: 28},
  // Install and Installing… take each other's place.
  install: {minWidth: 92},
  named: {flex: 1, height: 32},
  status: {flexDirection: 'row', alignItems: 'center', gap: 6, flexShrink: 1, maxWidth: 220},
  statusText: {flexShrink: 1, fontSize: 12.5, color: colors.secondary},
  badge: {flexDirection: 'row', alignItems: 'center', gap: 5, height: 20, borderRadius: 5, paddingHorizontal: 7, backgroundColor: colors.tag},
  badgeText: {fontSize: 11.5, fontWeight: '500', color: colors.tagText},
  metaRow: {flexDirection: 'row', flexWrap: 'wrap', alignItems: 'center', gap: 6},
  detailMeta: {fontSize: 12.5, lineHeight: 18, color: colors.muted},
  detailPath: {fontFamily: mono, fontSize: 11.5, lineHeight: 16, color: colors.muted},
  pluginDialog: {width: 480, maxWidth: '100%'},
  skillDialog: {width: 560, maxWidth: '100%'},
  pluginScroll: {maxHeight: 280},
  skillScroll: {maxHeight: 380},
  detailScrollContent: {gap: 10},
  detailLead: {fontSize: 13.5, lineHeight: 19, color: colors.secondary},
  detailBody: {fontSize: 13.5, lineHeight: 20, color: colors.text},
  detailEmpty: {fontSize: 13.5, lineHeight: 19, color: colors.muted},
  footerLink: {paddingHorizontal: 8},
  dialog: {width: 440},
  typed: {fontFamily: mono, fontSize: 13},
  refused: {fontSize: 13, lineHeight: 18, color: colors.danger},
}));
