import React, {useCallback, useEffect, useRef, useState} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import {mono} from './colors';
import {ProviderList, type ProviderActions} from './Connect';
import {Button, Hoverable, IconButton, Segmented, Switch} from './controls';
import {ConfirmDialog, Dialog, SingleLineInput} from './Dialog';
import {onReturn, openLink} from './host';
import {LimitBars} from './LimitRings';
import type {Connector, Extend, Extensions, Plugin, Provider, ProviderId} from './protocol';
import {themed, useTheme} from './theme';

type Tab = 'plugins' | 'connectors' | 'skills';
const TABS: {id: Tab; label: string}[] = [{id: 'plugins', label: 'Plugins'}, {id: 'connectors', label: 'Connectors'}, {id: 'skills', label: 'Skills'}];
/** How the page asks a CLI for what it has, and changes it. Both go to the CLI's own commands. */
export type ExtensionActions = {
  /** What the CLI last listed, at once when the engine has it. */
  load: (provider: ProviderId) => Promise<Extensions>;
  /** What a CLI lists now: the engine asks again behind every `load`. */
  listen: (heard: (listed: Extensions) => void) => () => void;
  /** The first `most` matches among everything the CLI's marketplaces offer, which can be thousands. */
  search: (provider: ProviderId, query: string, most: number) => Promise<Plugin[]>;
  change: (change: Extend) => Promise<Extensions>;
};

/** How many plugins a search shows, and how many **Show more** adds. */
const MORE = 40;

/** 3878 as 3,878. */
const counted = (count: number) => String(count).replace(/\B(?=(\d{3})+$)/g, ',');

const said = (cause: unknown) => (cause instanceof Error ? cause.message : String(cause));

/**
 * One CLI's page in Settings: how it stands, the account it is signed in with and its usage limits, then what it
 * has beyond its own tools. The account is what the CLI says of it, and signing out is the CLI's own. Plugins are
 * installed, switched and removed; connectors (its MCP servers) added, switched and removed; its skills are listed.
 * Every list is the CLI's own and every change its own command, one at a time: each rewrites the CLI's settings.
 * The plugins on offer are whatever the CLI's marketplaces say: the page starts with the first of them, shows more
 * when asked, and the search looks through them all.
 */
export function ProviderPage({provider, actions, extensions, onAskLimits, onError}: {
  provider: Provider; actions: ProviderActions; extensions: ExtensionActions;
  onAskLimits: (id: ProviderId) => void;
  /** Says beside the page's title why a change did not take, or takes that away. */
  onError: (error: string | null) => void;
}) {
  const styles = useStyles();
  const [tab, setTab] = useState<Tab>('plugins');
  const [listed, setListed] = useState<Extensions | null>(null);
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
  const [signingOut, setSigningOut] = useState(false);
  const [now, setNow] = useState(() => Date.now());
  /** The last thing asked of the CLI: an answer to anything asked before it is out of date. */
  const asked = useRef(0);
  const {id, installed, version} = provider;

  const load = useCallback(() => {
    if (!installed) { setListed(null); return; }
    const ticket = ++asked.current;
    extensions.load(id).then(
      result => { if (ticket === asked.current) { setListed(result); setFailed(null); } },
      cause => { if (ticket === asked.current) setFailed(said(cause)); },
    );
    // A new version of the CLI may list more.
  }, [extensions, id, installed, version]);
  // What was changed in a terminal shows when the person comes back.
  useEffect(() => { load(); return onReturn(load); }, [load]);
  useEffect(() => extensions.listen(next => { if (next.provider === id) { setListed(next); setFailed(null); } }), [extensions, id]);
  useEffect(() => {
    onAskLimits(id);
    const tick = setInterval(() => setNow(Date.now()), 30000);
    return () => clearInterval(tick);
  }, [onAskLimits, id]);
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
  const change = (key: string, request: Omit<Extend, 'provider'>): Promise<string | null> => {
    if (changing) return Promise.resolve(null);
    const ticket = ++asked.current;
    setChanging(key);
    onError(null);
    return extensions.change({provider: id, ...request}).then(
      result => { if (ticket === asked.current) setListed(result); setChanging(null); return null; },
      cause => { setChanging(null); return said(cause); },
    );
  };
  const act = (key: string, request: Omit<Extend, 'provider'>) => { change(key, request).then(onError); };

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
      onInstall={() => act(`install:${plugin.id}`, {kind: 'plugin', action: 'install', name: plugin.id})}
      onRemove={() => act(`remove:${plugin.id}`, {kind: 'plugin', action: 'remove', name: plugin.id})}
      onSwitch={on => act(`switch:${plugin.id}`, {kind: 'plugin', action: on ? 'enable' : 'disable', name: plugin.id})} />));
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
      onRemove={() => setRemoving(connector)}
      onSwitch={on => act(`switch:${connector.name}`, {kind: 'connector', action: on ? 'enable' : 'disable', name: connector.name})} />));
    if (!rows.length) rows.push(<Note key="none">No connectors yet.</Note>);
  } else {
    rows = listed.skills.map(skill => <View key={skill.name} style={styles.row}>
      <View style={styles.copy}>
        <Text numberOfLines={1} style={styles.name}>{skill.name}</Text>
        {skill.description ? <Text numberOfLines={2} style={styles.about}>{skill.description}</Text> : null}
      </View>
    </View>);
    if (!rows.length) rows.push(<Note key="none">No skills yet.</Note>);
  }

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
    {installed ? <>
      <View style={styles.bar}>
        <Segmented label={`What ${provider.name} has`} value={tab} options={TABS} onChange={setTab} style={styles.tabs} />
        {tool}
      </View>
      <View style={styles.list}>{rows}</View>
    </> : null}
    {adding && <AddConnector provider={provider.name} onClose={() => setAdding(false)}
      onAdd={(name, target) => change('add', {kind: 'connector', action: 'install', name, target})} />}
    {signingOut && <ConfirmDialog title={`Sign out of ${provider.name}?`} confirm="Sign out" onClose={() => setSigningOut(false)}
      body={`Agents on ${provider.agent} cannot work until you sign in again.`} onConfirm={() => actions.onSignOut(id)} />}
    {removing && <ConfirmDialog title={`Remove ${removing.name}?`} confirm="Remove" onClose={() => setRemoving(null)}
      body={`${provider.name} forgets where it is and what it signed in with.`}
      onConfirm={() => act(`remove:${removing.name}`, {kind: 'connector', action: 'remove', name: removing.name})} />}
  </>;
}

/** A line in place of rows: the CLI is being asked, has nothing, or could not say. */
function Note({children, danger}: {children: string; danger?: boolean}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <View style={styles.row}>
    <Text selectable={danger} accessibilityRole={danger ? 'alert' : undefined} style={[styles.note, danger && {color: colors.danger}]}>{children}</Text>
  </View>;
}

/**
 * Whose a plugin is: who its manifest says made it, or else the repository it comes from. Where the CLI gives an
 * address, a click opens it in the browser.
 */
function Whose({plugin}: {plugin: Plugin}) {
  const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const {author, link} = plugin;
  const whose = author ?? link?.replace(/^https:\/\/(www\.)?/, '').replace(/^github\.com\//, '');
  if (!whose) return null;
  if (!link?.startsWith('https://')) return <Text numberOfLines={1} style={styles.meta}>{whose}</Text>;
  return <Hoverable accessibilityRole="link" accessibilityLabel={`${whose}: open where the ${plugin.name} plugin comes from`} onPress={() => openLink(link)}
    onHoverIn={() => setHovered(true)} onHoverOut={() => setHovered(false)} style={() => styles.whose}>
    <Text numberOfLines={1} style={[styles.meta, hovered && styles.linked]}>{whose}</Text>
  </Hoverable>;
}

/** What is for sure shorter than the two lines a row gives it, however narrow the window. */
const TWO_LINES = 100;

/**
 * A plugin: its name, whose it is and the start of what it is for. A click on it shows all of that, and another
 * folds it again. Offered, it has Install; installed, its switch and Remove.
 */
function PluginRow({plugin, switches, changing, onInstall, onRemove, onSwitch}: {
  plugin: Plugin; switches: boolean; changing: string | null;
  onInstall: () => void; onRemove: () => void; onSwitch: (on: boolean) => void;
}) {
  const styles = useStyles();
  const {colors} = useTheme();
  const switching = changing === `switch:${plugin.id}`;
  const [open, setOpen] = useState(false);
  const [hovered, setHovered] = useState(false);
  const about = plugin.description;
  const more = !!about && (about.length > TWO_LINES || about.includes('\n'));
  return <View style={[styles.row, changing === `remove:${plugin.id}` && styles.leaving, hovered && more && {backgroundColor: colors.fill}]}>
    <Hoverable accessibilityRole="button" accessibilityLabel={`${plugin.name}: ${open ? 'show less of' : 'show all of'} what it is for`} accessibilityState={{expanded: open}}
      disabled={!more} onPress={() => setOpen(!open)} onHoverIn={() => setHovered(true)} onHoverOut={() => setHovered(false)} style={() => styles.copy}>
      <View style={styles.nameRow}>
        <Text numberOfLines={1} style={styles.name}>{plugin.name}</Text>
        <Whose plugin={plugin} />
      </View>
      {about ? <Text numberOfLines={open ? undefined : 2} style={styles.about}>{about}</Text> : null}
    </Hoverable>
    {plugin.installed ? <View style={styles.controls}>
      {/* The switch goes over at once and comes back if the CLI refuses. */}
      {switches ? <Switch label={`${plugin.name} plugin`} value={switching ? !plugin.enabled : plugin.enabled} onChange={onSwitch} /> : null}
      {plugin.removable ? <IconButton icon="trash" label={`Remove the ${plugin.name} plugin`} size={15} onPress={onRemove} /> : <View style={styles.noButton} />}
    </View> : <Button label={changing === `install:${plugin.id}` ? 'Installing…' : 'Install'} disabled={!!changing} style={styles.install} onPress={onInstall}
      accessibilityLabel={`Install the ${plugin.name} plugin`} />}
  </View>;
}

/** A connector: its name over where it is reached, what the CLI says of it, and its switch and Remove. */
function ConnectorRow({connector, switches, changing, onRemove, onSwitch}: {
  connector: Connector; switches: boolean; changing: string | null; onRemove: () => void; onSwitch: (on: boolean) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const switching = changing === `switch:${connector.name}`;
  const status = connector.status ?? (connector.enabled ? null : 'Off');
  const word = status?.toLowerCase() ?? '';
  const dot = word.startsWith('connected') ? colors.pass : word.startsWith('failed') || word.startsWith('blocked') ? colors.danger
    : word.startsWith('needs') || word.startsWith('pending') ? colors.working : colors.faint;
  return <View style={[styles.row, changing === `remove:${connector.name}` && styles.leaving]}>
    <View style={styles.copy}>
      <Text numberOfLines={1} style={styles.name}>{connector.name}</Text>
      {connector.target ? <Text numberOfLines={1} style={styles.target}>{connector.target}</Text> : null}
    </View>
    {status ? <View style={styles.status}>
      <View style={[styles.dot, {backgroundColor: dot}]} />
      <Text numberOfLines={1} style={styles.statusText}>{status}</Text>
    </View> : null}
    <View style={styles.controls}>
      {switches ? <Switch label={`${connector.name} connector`} value={switching ? !connector.enabled : connector.enabled} onChange={onSwitch} /> : null}
      {connector.removable ? <IconButton icon="trash" label={`Remove the ${connector.name} connector`} size={15} onPress={onRemove} /> : <View style={styles.noButton} />}
    </View>
  </View>;
}

/** Asks for a connector's name and where it is reached: an address, or the command that starts it. */
function AddConnector({provider, onAdd, onClose}: {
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
  return <Dialog title={`Add a connector to ${provider}`} onClose={onClose} style={styles.dialog} actions={<>
    <Button label="Cancel" onPress={onClose} />
    <Button label={adding ? 'Adding…' : 'Add'} primary disabled={!ready} onPress={add} />
  </>}>
    <SingleLineInput autoFocus value={name} onChangeText={setName} placeholder="Name" accessibilityLabel="The connector's name"
      autoCorrect={false} autoCapitalize="none" onSubmitEditing={add} />
    <SingleLineInput value={target} onChangeText={setTarget} placeholder="https://… or a command" accessibilityLabel="The connector's address, or the command that starts it"
      autoCorrect={false} autoCapitalize="none" onSubmitEditing={add} inputStyle={styles.typed} />
    {error ? <Text selectable accessibilityRole="alert" style={styles.refused}>{error}</Text> : null}
  </Dialog>;
}

const useStyles = themed(colors => StyleSheet.create({
  account: {marginTop: 12},
  who: {gap: 8},
  signedIn: {flexShrink: 1, fontSize: 14, lineHeight: 19, color: colors.text},
  plan: {flexShrink: 0, height: 20, borderRadius: 5, paddingHorizontal: 7, justifyContent: 'center', backgroundColor: colors.tag},
  planText: {fontSize: 12, fontWeight: '500', color: colors.tagText},
  spring: {flex: 1},
  usage: {paddingHorizontal: 16, paddingTop: 12, paddingBottom: 8},
  bar: {flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', gap: 12, height: 30, marginTop: 22, marginBottom: 10},
  tabs: {width: 300},
  search: {width: 220, height: 30},
  center: {justifyContent: 'center'},
  list: {borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, borderRadius: 12, overflow: 'hidden', backgroundColor: colors.raised},
  // The line under each row is drawn over the frame's own at the last one, where it does not show.
  row: {flexDirection: 'row', alignItems: 'center', gap: 14, minHeight: 52, paddingHorizontal: 16, paddingVertical: 10, marginBottom: -StyleSheet.hairlineWidth,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  // Being removed: the CLI is at it.
  leaving: {opacity: 0.45},
  copy: {flex: 1, minWidth: 0, gap: 2},
  nameRow: {flexDirection: 'row', alignItems: 'baseline', gap: 8},
  name: {flexShrink: 0, maxWidth: '100%', fontSize: 14, lineHeight: 19, fontWeight: '500', color: colors.text},
  meta: {flexShrink: 1, fontSize: 12.5, lineHeight: 19, color: colors.muted},
  whose: {flexShrink: 1, minWidth: 0},
  linked: {color: colors.text, textDecorationLine: 'underline'},
  about: {fontSize: 12.5, lineHeight: 17, color: colors.secondary},
  target: {fontFamily: mono, fontSize: 12, lineHeight: 17, color: colors.muted},
  note: {flex: 1, fontSize: 13.5, lineHeight: 19, color: colors.muted},
  controls: {flexDirection: 'row', alignItems: 'center', gap: 8},
  noButton: {width: 28},
  // Install and Installing… take each other's place.
  install: {minWidth: 92},
  named: {flex: 1, height: 32},
  status: {flexDirection: 'row', alignItems: 'center', gap: 6, flexShrink: 1, maxWidth: 220},
  dot: {width: 7, height: 7, borderRadius: 3.5},
  statusText: {flexShrink: 1, fontSize: 12.5, color: colors.secondary},
  dialog: {width: 440},
  typed: {fontFamily: mono, fontSize: 13},
  refused: {fontSize: 13, lineHeight: 18, color: colors.danger},
}));
