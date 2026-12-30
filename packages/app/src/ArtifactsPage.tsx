import React, {memo, useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {ActivityIndicator, Animated, Image, StyleSheet, Text, View, type LayoutChangeEvent} from 'react-native';
import {CARD_GAP, cardGrid, newestFirst, pageOf, Previews, sameList, stale, type ArtifactItem} from './artifacts';
import {since} from './attention';
import {useNow} from './Chat';
import {Button, Hoverable, Segmented, Tip} from './controls';
import {FadingScroll} from './FadingScroll';
import {HEADER_HEIGHT} from './Header';
import {hoverProps, openLink} from './host';
import {Icon} from './Icon';
import {EASE_OUT, NATIVE_DRIVER} from './motion';
import type {Artifact, ClaudeArtifacts, FileView, Project} from './protocol';
import {ProviderMark} from './ProviderMark';
import {themed, useTheme} from './theme';

export type ArtifactActions = {
  artifacts: (projectId: string) => Promise<Artifact[]>;
  readArtifact: (path: string) => Promise<FileView>;
  removeArtifact: (projectId: string, id: string) => Promise<null>;
  claudeArtifacts: (refresh: boolean) => Promise<ClaudeArtifacts>;
  readClaudeArtifact: (url: string, version: string) => Promise<FileView>;
  artifactPreview: (path: string, dark: boolean) => Promise<string | null>;
  claudeArtifactPreview: (url: string, version: string, dark: boolean) => Promise<string | null>;
  onArtifacts: (heard: (projectId: string) => void) => () => void;
};

type Shown = 'project' | 'claude';
/** What was on this page last, for each computer: it is there at once when the page is opened again. */
type Kept = {mine: Map<string, Artifact[]>; account: ClaudeArtifacts | null; shown: Shown; previews: Previews};
const KEPT = new WeakMap<ArtifactActions, Kept>();
function keptFor(actions: ArtifactActions): Kept {
  let kept = KEPT.get(actions);
  if (!kept) KEPT.set(actions, kept = {mine: new Map(), account: null, shown: 'project', previews: new Previews()});
  return kept;
}
const messageOf = (cause: unknown) => (cause instanceof Error ? cause.message : String(cause));

/** A project's artifacts, and with Claude Code connected those of the person's Claude account, the last changed first,
 * each with a picture of it. One opens in the file viewer; what is not a page opens on claude.ai. */
export const ArtifactsPage = memo(function ArtifactsPage({project, actions, claude, paused, onOpen, onNew, onDelete}: {
  project: Project; actions: ArtifactActions;
  /** Claude Code is connected, so the account's artifacts can be asked for. */
  claude: boolean;
  paused: boolean;
  onOpen: (file: FileView, link?: string) => void;
  /** Starts a chat to make one. */
  onNew?: () => void;
  onDelete: (artifact: Artifact) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const now = useNow(!paused);
  const kept = keptFor(actions);
  const [width, setWidth] = useState(0);
  const [chosen, setChosen] = useState<Shown>(kept.shown);
  const shown = claude ? chosen : 'project';
  const [mine, setMine] = useState<Artifact[] | null>(kept.mine.get(project.id) ?? null);
  const [account, setAccount] = useState<ClaudeArtifacts | null>(kept.account);
  const [asking, setAsking] = useState(false);
  const [opening, setOpening] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const alive = useRef(true);
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);

  useEffect(() => {
    let active = true;
    const load = () => actions.artifacts(project.id).then(list => {
      kept.mine.set(project.id, list);
      if (active) setMine(last => (sameList(last, list) ? last : list));
    }, cause => { if (active) { setMine([]); setError(messageOf(cause)); } });
    load();
    const off = actions.onArtifacts(id => { if (id === project.id) load(); });
    return () => { active = false; off(); };
  }, [actions, kept, project.id]);

  const refresh = useCallback(() => {
    setAsking(true);
    setError(null);
    actions.claudeArtifacts(true).then(list => { kept.account = list; if (alive.current) setAccount(list); }, cause => { if (alive.current) setError(messageOf(cause)); })
      .finally(() => { if (alive.current) setAsking(false); });
  }, [actions, kept]);
  // What was listed last shows at once; claude.ai is asked again only when that is old.
  useEffect(() => {
    if (shown !== 'claude') return;
    (kept.account ? Promise.resolve(kept.account) : actions.claudeArtifacts(false)).then(list => {
      kept.account = list;
      if (!alive.current) return;
      setAccount(list);
      if (stale(list, Date.now())) refresh();
    }, cause => { if (alive.current) setError(messageOf(cause)); });
  }, [shown, actions, kept, refresh]);

  const openNow = (item: ArtifactItem) => {
    if (opening) return;
    if (item.url && !item.page) { openLink(item.url); return; }
    setOpening(item.key);
    setError(null);
    (item.url ? actions.readClaudeArtifact(item.url, item.version!) : actions.readArtifact(item.artifact!.path)).then(
      file => { if (alive.current) onOpen(pageOf(file, item.title), item.url); },
      cause => { if (alive.current) setError(messageOf(cause)); },
    ).finally(() => { if (alive.current) setOpening(null); });
  };

  // One function for as long as the page is there, so that opening one card draws only that card again.
  const latest = useRef(openNow);
  latest.current = openNow;
  const open = useCallback((item: ArtifactItem) => latest.current(item), []);

  const listed = shown === 'claude' ? account?.items : mine;
  const items = useMemo(() => newestFirst(listed ?? []), [listed]);
  const grid = cardGrid(width);
  const onWidth = (event: LayoutChangeEvent) => setWidth(Math.floor(event.nativeEvent.layout.width));
  const waiting = shown === 'claude' ? !account || (asking && !items.length) : !mine;
  return <View style={styles.page}>
    <View style={styles.header}>
      <Text selectable={false} accessibilityRole="header" numberOfLines={1} style={styles.title}>Artifacts</Text>
      <View style={styles.tools}>
        {shown === 'claude' ? <Tip text="Refresh"><Hoverable accessibilityRole="button" accessibilityLabel="Refresh" disabled={asking} onPress={refresh}
          style={({hovered}) => [styles.tool, hovered && {backgroundColor: colors.fill}]}>
          {asking ? <ActivityIndicator size="small" color={colors.muted} /> : <Icon name="refresh" size={15} color={colors.secondary} />}
        </Hoverable></Tip> : null}
        {claude ? <Segmented label="Artifacts of" value={shown} options={[{id: 'project', label: 'Project'}, {id: 'claude', label: 'Claude'}]}
          onChange={next => { setError(null); kept.shown = next; setChosen(next); }} style={styles.which} /> : null}
        {onNew ? <Button label="New" icon="plus" onPress={onNew} /> : null}
      </View>
    </View>
    {error ? <Text accessibilityRole="alert" onPress={() => setError(null)} style={styles.error}>{error}</Text> : null}
    {!items.length ? <View style={styles.empty}>
      {waiting ? <ActivityIndicator size="small" color={colors.muted} /> : <Text selectable={false} style={styles.hint}>No artifacts yet</Text>}
    </View> : <FadingScroll surface={colors.bg} onward="page" label="Scroll down" contentContainerStyle={styles.scrolled}>
      <View onLayout={onWidth} style={styles.grid}>
        {width ? items.map(item => <ArtifactCard key={item.key} item={item} width={grid.card} age={since(item.at, now)} opening={opening === item.key}
          previews={kept.previews} actions={actions} onOpen={open} onDelete={onDelete} />) : null}
      </View>
    </FadingScroll>}
  </View>;
});

/** The picture of an artifact, or undefined until it is known and null when it has none. */
function usePreview(item: ArtifactItem, previews: Previews, actions: ArtifactActions): {picture: string | null | undefined; late: boolean} {
  const {dark} = useTheme();
  const key = `${item.key} ${item.at} ${dark}`;
  const [loaded, setLoaded] = useState<{key: string; picture: string | null} | null>(null);
  const {artifact, url, version, page} = item;
  useEffect(() => {
    if (!page || previews.get(key) !== undefined) return;
    let active = true;
    void previews.load(key, () => (url ? actions.claudeArtifactPreview(url, version!, dark) : actions.artifactPreview(artifact!.path, dark)))
      .then(picture => { if (active) setLoaded({key, picture}); });
    return () => { active = false; };
  }, [key, page, url, version, artifact, dark, previews, actions]);
  if (!page) return {picture: null, late: false};
  return loaded?.key === key ? {picture: loaded.picture, late: true} : {picture: previews.get(key), late: false};
}

const ArtifactCard = memo(function ArtifactCard({item, width, age, opening, previews, actions, onOpen, onDelete}: {
  item: ArtifactItem; width: number; age: string; opening: boolean; previews: Previews; actions: ArtifactActions;
  onOpen: (item: ArtifactItem) => void; onDelete: (artifact: Artifact) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const {picture, late} = usePreview(item, previews, actions);
  const {artifact} = item;
  return <View {...hoverProps(setHovered)} style={{width}}>
    <Hoverable press={0.985} accessibilityRole="button" accessibilityLabel={`Open ${item.title}`} onPress={() => onOpen(item)} style={() => null}>
      <View style={[styles.preview, {height: Math.round(width * 0.625)}, hovered && {borderColor: colors.faint}]}>
        {picture ? <PreviewPicture uri={picture} fades={late} />
          : picture === null ? <Icon name={item.page ? 'file' : 'external'} size={22} color={colors.faint} /> : null}
        {opening ? <View style={styles.opening}><ActivityIndicator size="small" color={colors.text} /></View> : null}
      </View>
      <View style={styles.caption}>
        {item.provider ? <ProviderMark provider={item.provider} size={14} /> : null}
        <Text selectable={false} numberOfLines={1} style={styles.name}>{item.title}</Text>
        <Text selectable={false} style={styles.age}>{age}</Text>
      </View>
    </Hoverable>
    {hovered && artifact ? <View style={styles.remove}>
      <Tip text="Delete"><Hoverable press={0.92} accessibilityRole="button" accessibilityLabel={`Delete ${item.title}`} onPress={() => onDelete(artifact)}
        style={({hovered: over}) => [styles.removeButton, over && {borderColor: colors.faint}]}>
        {({hovered: over}) => <Icon name="trash" size={14} color={over ? colors.danger : colors.secondary} />}
      </Hoverable></Tip>
    </View> : null}
  </View>;
});

/** A picture that came after its card fades in; one that was kept is simply there. */
function PreviewPicture({uri, fades}: {uri: string; fades: boolean}) {
  const styles = useStyles();
  const opacity = useRef(new Animated.Value(fades ? 0 : 1)).current;
  const show = () => { if (fades) Animated.timing(opacity, {toValue: 1, duration: 120, easing: EASE_OUT, useNativeDriver: NATIVE_DRIVER}).start(); };
  return <Animated.View style={[StyleSheet.absoluteFill, {opacity}]}>
    <Image accessible={false} source={{uri}} onLoad={show} onError={show} resizeMode="cover" style={styles.picture} />
  </Animated.View>;
}

const useStyles = themed(colors => StyleSheet.create({
  page: {flex: 1, minWidth: 0, backgroundColor: colors.bg},
  header: {height: HEADER_HEIGHT, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingLeft: 20, paddingRight: 14,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  title: {fontSize: 15, fontWeight: '600', color: colors.text},
  tools: {flexDirection: 'row', alignItems: 'center', gap: 8},
  tool: {width: 28, height: 28, borderRadius: 7, alignItems: 'center', justifyContent: 'center'},
  which: {width: 150},
  scrolled: {paddingHorizontal: 28, paddingTop: 24, paddingBottom: 48},
  // Centred by a view of its own: the Mac leaves a scroll view's content at the left whatever it asks.
  grid: {width: '100%', maxWidth: 1080, alignSelf: 'center', flexDirection: 'row', flexWrap: 'wrap', columnGap: CARD_GAP, rowGap: 24},
  empty: {flex: 1, alignItems: 'center', justifyContent: 'center', paddingBottom: HEADER_HEIGHT},
  hint: {fontSize: 14, color: colors.muted},
  error: {paddingTop: 14, paddingHorizontal: 28, fontSize: 13, color: colors.danger, textAlign: 'center'},
  preview: {borderRadius: 10, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, backgroundColor: colors.panel, overflow: 'hidden',
    alignItems: 'center', justifyContent: 'center'},
  picture: {width: '100%', height: '100%'},
  opening: {...StyleSheet.absoluteFillObject, alignItems: 'center', justifyContent: 'center', backgroundColor: colors.backdrop},
  caption: {flexDirection: 'row', alignItems: 'center', gap: 7, paddingTop: 9, paddingHorizontal: 2},
  name: {flex: 1, minWidth: 0, fontSize: 13.5, fontWeight: '500', color: colors.text},
  age: {fontSize: 12, color: colors.muted, fontVariant: ['tabular-nums']},
  remove: {position: 'absolute', top: 8, right: 8},
  removeButton: {width: 28, height: 28, borderRadius: 7, alignItems: 'center', justifyContent: 'center', backgroundColor: colors.raised,
    borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
}));
