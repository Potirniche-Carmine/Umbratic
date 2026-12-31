import React, {memo, useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {ActivityIndicator, Animated, Image, StyleSheet, Text, View, type LayoutChangeEvent} from 'react-native';
import {ArtifactFileCache, CARD_GAP, cardGrid, newestFirst, pageOf, Previews, stale, type ArtifactItem} from './artifacts';
import {since} from './attention';
import {useNow} from './Chat';
import {Button, Hoverable, Segmented, Tip} from './controls';
import {FadingScroll} from './FadingScroll';
import {HEADER_HEIGHT} from './Header';
import {hoverProps, openLink} from './host';
import {Icon, type IconName} from './Icon';
import {Appear, EASE_OUT, NATIVE_DRIVER, SPRING, useReducedMotion, useSpring} from './motion';
import {measure, useViewport, type Rect} from './Portal';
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
  previewUrl?: (path: string, dark: boolean, version?: number | string) => string | null;
  claudeArtifactPreview: (url: string, version: string, dark: boolean) => Promise<string | null>;
  onArtifacts: (heard: (projectId: string) => void) => () => void;
};

type Shown = 'project' | 'claude';
/** What was on this page last, for each computer: it is there at once when the page is opened again. */
type Kept = {mine: Map<string, Artifact[]>; account: ClaudeArtifacts | null; shown: Shown; previews: Previews; files: ArtifactFileCache; width: number};
const KEPT = new WeakMap<ArtifactActions, Kept>();
function keptFor(actions: ArtifactActions): Kept {
  let kept = KEPT.get(actions);
  if (!kept) KEPT.set(actions, kept = {mine: new Map(), account: null, shown: 'project', previews: new Previews(), files: new ArtifactFileCache(), width: 0});
  return kept;
}
const messageOf = (cause: unknown) => (cause instanceof Error ? cause.message : String(cause));
const INITIAL_CARDS = 12;
const CARD_CHUNK = 12;
const artifactFileKey = (item: ArtifactItem) => (item.url ? `${item.url}@${item.version ?? ''}` : item.artifact ? `${item.artifact.path}@${item.artifact.updatedAt}` : item.key);

/** A project's artifacts, and with Claude Code connected those of the person's Claude account, the last changed first,
 * each with a picture of it. One opens in the file viewer; what is not a page opens on claude.ai. */
export const ArtifactsPage = memo(function ArtifactsPage({project, actions, claude, paused, onOpen, onNew, onDelete}: {
  project: Project; actions: ArtifactActions;
  /** Claude Code is connected, so the account's artifacts can be asked for. */
  claude: boolean;
  paused: boolean;
  onOpen: (file: FileView, link?: string, from?: Rect) => void;
  /** Starts a chat to make one. */
  onNew?: () => void;
  onDelete: (artifact: Artifact) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const viewport = useViewport();
  const now = useNow(!paused);
  const kept = keptFor(actions);
  const [width, setWidth] = useState(() => kept.width || Math.max(260, viewport.width - 360));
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
      if (active) setMine(list);
    }, cause => { if (active) { setMine([]); setError(messageOf(cause)); } });
    void load();
    const off = actions.onArtifacts(id => { if (id === project.id) void load(); });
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

  const openNow = (item: ArtifactItem, from: Rect) => {
    if (opening) return;
    if (item.url && !item.page) { openLink(item.url); return; }
    const fileKey = artifactFileKey(item);
    const cached = kept.files.get(fileKey);
    if (cached) {
      setError(null);
      onOpen(pageOf(cached, item.title), item.url, from);
      return;
    }
    const {url, version, artifact} = item;
    const read = url ? () => actions.readClaudeArtifact(url, version ?? '') : artifact ? () => actions.readArtifact(artifact.path) : null;
    if (!read) return;
    setOpening(item.key);
    setError(null);
    kept.files.load(fileKey, read).then(
      file => { if (alive.current) onOpen(pageOf(file, item.title), item.url, from); },
      cause => { if (alive.current) setError(messageOf(cause)); },
    ).finally(() => { if (alive.current) setOpening(null); });
  };

  // One function for as long as the page is there, so that opening one card draws only that card again.
  const latest = useRef(openNow);
  latest.current = openNow;
  const open = useCallback((item: ArtifactItem, from: Rect) => latest.current(item, from), []);

  const listed = shown === 'claude' ? account?.items : mine;
  const items = useMemo(() => newestFirst(listed ?? []), [listed]);
  const [shownCount, setShownCount] = useState(INITIAL_CARDS);
  useEffect(() => {
    if (items.length <= INITIAL_CARDS) {
      setShownCount(items.length || INITIAL_CARDS);
      return;
    }
    setShownCount(prev => Math.max(INITIAL_CARDS, Math.min(prev, items.length)));
    let frame = 0;
    const grow = () => {
      setShownCount(prev => {
        if (prev >= items.length) return prev;
        const next = Math.min(items.length, prev + CARD_CHUNK);
        if (next < items.length) frame = requestAnimationFrame(grow);
        return next;
      });
    };
    frame = requestAnimationFrame(grow);
    return () => cancelAnimationFrame(frame);
  }, [items.length, shown, project.id]);
  const visibleItems = items.length > shownCount ? items.slice(0, shownCount) : items;
  const grid = cardGrid(width);
  const onWidth = (event: LayoutChangeEvent) => {
    const measured = Math.floor(event.nativeEvent.layout.width);
    if (measured > 0) {
      kept.width = measured;
      setWidth(measured);
    }
  };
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
        {width ? visibleItems.map(item => <ArtifactCard key={item.key} item={item} width={grid.card} age={since(item.at, now)} opening={opening === item.key}
          previews={kept.previews} files={kept.files} actions={actions} onOpen={open} onDelete={onDelete} />) : null}
      </View>
    </FadingScroll>}
  </View>;
});

const failedPreviewUrls = new Set<string>();

/** The picture of an artifact, or undefined until it is known and null when it has none. */
function usePreview(item: ArtifactItem, previews: Previews, actions: ArtifactActions): {
  picture: string | null | undefined; late: boolean; onError?: () => void;
} {
  const {dark} = useTheme();
  const key = `${item.key} ${item.at} ${dark}`;
  const [loaded, setLoaded] = useState<{key: string; picture: string | null} | null>(null);
  const [failedUrl, setFailedUrl] = useState<string | null>(null);
  const {artifact, url, version, page} = item;
  const directUrl = page && !url && artifact ? (actions.previewUrl?.(artifact.path, dark, artifact.updatedAt) ?? null) : null;
  const directFailed = !!directUrl && (failedUrl === directUrl || failedPreviewUrls.has(directUrl));
  useEffect(() => {
    if (!page || (directUrl && !directFailed) || previews.get(key) !== undefined) return;
    if (directUrl && directFailed) return;
    const ask = url ? () => actions.claudeArtifactPreview(url, version ?? '', dark)
      : artifact ? () => actions.artifactPreview(artifact.path, dark) : null;
    if (!ask) return;
    let active = true;
    void previews.load(key, ask).then(picture => { if (active) setLoaded({key, picture}); });
    return () => { active = false; };
  }, [key, page, url, version, artifact, dark, previews, actions, directUrl, directFailed]);
  const onDirectError = () => {
    if (!directUrl) return;
    failedPreviewUrls.add(directUrl);
    setFailedUrl(directUrl);
  };
  if (!page) return {picture: null, late: false};
  if (directUrl) {
    return directFailed ? {picture: null, late: false} : {picture: directUrl, late: false, onError: onDirectError};
  }
  return loaded?.key === key ? {picture: loaded.picture, late: true} : {picture: previews.get(key), late: false};
}

const ArtifactCard = memo(function ArtifactCard({item, width, age, opening, previews, files, actions, onOpen, onDelete}: {
  item: ArtifactItem; width: number; age: string; opening: boolean; previews: Previews; files: ArtifactFileCache; actions: ArtifactActions;
  onOpen: (item: ArtifactItem, from: Rect) => void; onDelete: (artifact: Artifact) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const {picture, late, onError} = usePreview(item, previews, actions);
  const {artifact} = item;
  const card = useRef<View>(null);
  const still = useReducedMotion();
  const lift = useSpring(hovered && !still ? 1 : 0, SPRING.lift);
  const rise = lift.interpolate({inputRange: [0, 1], outputRange: [0, -4]});
  const onHover = (next: boolean) => {
    setHovered(next);
    if (next && !item.url && artifact) {
      files.prefetch(artifactFileKey(item), () => actions.readArtifact(artifact.path));
    }
  };
  const away = !item.page;
  return <View {...hoverProps(onHover)} style={{width}}>
    <Hoverable press={0.975} accessibilityRole="button" accessibilityLabel={away ? `Open ${item.title} on claude.ai` : `Open ${item.title}`}
      onPress={() => { void measure(card).then(from => onOpen(item, from)); }} style={() => null}>
      <Animated.View ref={card} collapsable={false} style={[styles.preview, hovered && styles.previewOver, {height: Math.round(width * 0.625), transform: [{translateY: rise}]}]}>
        <View style={styles.inside}>
          {picture ? <PreviewPicture uri={picture} fades={late} onError={onError} />
            : picture === null ? <View style={styles.cover}>
              <View style={styles.coverIcon}><Icon name={KIND_ICONS[item.kind ?? ''] ?? 'file'} size={20} color={colors.secondary} /></View>
              {away && item.kind ? <Text selectable={false} style={styles.coverKind}>{item.kind}</Text> : null}
            </View> : null}
          {opening ? <View style={styles.opening}><ActivityIndicator size="small" color={colors.text} /></View> : null}
        </View>
      </Animated.View>
      <View style={styles.caption}>
        {item.provider ? <ProviderMark provider={item.provider} size={14} /> : null}
        <Text selectable={false} numberOfLines={1} style={styles.name}>{item.title}</Text>
        <Text selectable={false} style={styles.age}>{age}</Text>
      </View>
    </Hoverable>
    {/* Beside the card rather than in it, so a press on it is not also a press on the card. */}
    {hovered && (artifact || away) ? <Animated.View pointerEvents={artifact ? 'box-none' : 'none'} style={[styles.corner, {transform: [{translateY: rise}]}]}>
      <Appear origin="100% 0%" from={0.8}>
        {artifact ? <Tip text="Delete"><Hoverable press={0.9} accessibilityRole="button" accessibilityLabel={`Delete ${item.title}`} onPress={() => onDelete(artifact)}
          style={({hovered: over}) => [styles.cornerButton, over && {borderColor: colors.faint}]}>
          {({hovered: over}) => <Icon name="trash" size={14} color={over ? colors.danger : colors.secondary} />}
        </Hoverable></Tip> : <View style={styles.cornerButton}><Icon name="external" size={14} color={colors.secondary} /></View>}
      </Appear>
    </Animated.View> : null}
  </View>;
});

/** What stands for an artifact that is no page, by what claude.ai calls it. */
const KIND_ICONS: Record<string, IconName> = {Design: 'shapes', Docs: 'notes'};

/** A picture that came after its card fades in; one that was kept is simply there. */
function PreviewPicture({uri, fades, onError}: {uri: string; fades: boolean; onError?: () => void}) {
  const styles = useStyles();
  const opacity = useRef(new Animated.Value(fades ? 0 : 1)).current;
  const show = () => { if (fades) Animated.timing(opacity, {toValue: 1, duration: 120, easing: EASE_OUT, useNativeDriver: NATIVE_DRIVER}).start(); };
  const handleError = () => { show(); onError?.(); };
  return <Animated.View style={[StyleSheet.absoluteFill, {opacity}]}>
    <Image accessible={false} source={{uri}} onLoad={show} onError={handleError} resizeMode="cover" style={styles.picture} />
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
  preview: {borderRadius: 12, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, backgroundColor: colors.panel,
    shadowColor: colors.shadow, shadowOpacity: 0, shadowRadius: 18, shadowOffset: {width: 0, height: 10}},
  previewOver: {borderColor: colors.faint, shadowOpacity: 0.14},
  // Its corners are cut here: a view that hides what is past its edge shows no shadow on a Mac.
  inside: {flex: 1, borderRadius: 11.5, overflow: 'hidden', alignItems: 'center', justifyContent: 'center'},
  cover: {alignItems: 'center', gap: 9},
  coverIcon: {width: 44, height: 44, borderRadius: 12, alignItems: 'center', justifyContent: 'center', backgroundColor: colors.raised,
    borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  coverKind: {fontSize: 12.5, color: colors.secondary},
  picture: {width: '100%', height: '100%'},
  opening: {...StyleSheet.absoluteFillObject, alignItems: 'center', justifyContent: 'center', backgroundColor: colors.backdrop},
  caption: {flexDirection: 'row', alignItems: 'center', gap: 7, paddingTop: 10, paddingHorizontal: 2},
  name: {flex: 1, minWidth: 0, fontSize: 13.5, fontWeight: '500', color: colors.text},
  age: {fontSize: 12, color: colors.muted, fontVariant: ['tabular-nums']},
  corner: {position: 'absolute', top: 8, right: 8},
  cornerButton: {width: 28, height: 28, borderRadius: 8, alignItems: 'center', justifyContent: 'center', backgroundColor: colors.raised,
    borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
}));
