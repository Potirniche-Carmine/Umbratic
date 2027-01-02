import React, {memo, useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {ActivityIndicator, Animated, Image, StyleSheet, Text, View, type LayoutChangeEvent} from 'react-native';
import {ArtifactFileCache, CARD_GAP, cardGrid, Previews, versionOf} from './artifacts';
import {since} from './attention';
import {useNow} from './Chat';
import {Button, Hoverable, Tip} from './controls';
import {isVideo} from './documents';
import {FadingScroll} from './FadingScroll';
import {FileViewer, type FileViewerProps} from './FileViewer';
import {HEADER_HEIGHT} from './Header';
import {hoverProps} from './host';
import {Icon} from './Icon';
import {Appear, EASE_OUT, NATIVE_DRIVER, SPRING, useReducedMotion, useSpring} from './motion';
import {measure, useViewport, type Rect} from './Portal';
import type {Artifact, FileView, Project} from './protocol';
import {ProviderMark} from './ProviderMark';
import {themed, useTheme} from './theme';
import {PlayMark} from './Thumb';

export type ArtifactActions = {
  artifacts: (projectId: string) => Promise<Artifact[]>;
  readArtifact: (path: string) => Promise<FileView>;
  removeArtifact: (projectId: string, id: string) => Promise<null>;
  artifactPreview: (path: string, dark: boolean) => Promise<string | null>;
  previewUrl?: (path: string, dark: boolean, version?: number | string) => string | null;
  onArtifacts: (heard: (projectId: string) => void) => () => void;
};

/** What was on this page last, for each computer: it is there at once when the page is opened again. */
type Kept = {mine: Map<string, Artifact[]>; previews: Previews; files: ArtifactFileCache; width: number};
const KEPT = new WeakMap<ArtifactActions, Kept>();
function keptFor(actions: ArtifactActions): Kept {
  let kept = KEPT.get(actions);
  if (!kept) KEPT.set(actions, kept = {mine: new Map(), previews: new Previews(), files: new ArtifactFileCache(), width: 0});
  return kept;
}
const messageOf = (cause: unknown) => (cause instanceof Error ? cause.message : String(cause));
const INITIAL_CARDS = 12;
const CARD_CHUNK = 12;

/** A project's artifacts, the last changed first, as they are kept and changed; null until they are known. */
export function useArtifacts(projectId: string, actions: ArtifactActions): {items: Artifact[] | null; error: string | null; dismiss: () => void} {
  const kept = keptFor(actions);
  const [items, setItems] = useState<Artifact[] | null>(kept.mine.get(projectId) ?? null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let active = true;
    const load = () => actions.artifacts(projectId).then(list => {
      kept.mine.set(projectId, list);
      if (active) { setItems(list); setError(null); }
    }, cause => { if (active) { setItems(known => known ?? []); setError(messageOf(cause)); } });
    void load();
    const off = actions.onArtifacts(id => { if (id === projectId) void load(); });
    return () => { active = false; off(); };
  }, [actions, kept, projectId]);
  return {items, error, dismiss: () => setError(null)};
}

/** An artifact's file: the one kept from before, if any, and what reads it. */
export function useArtifactFile(artifact: Artifact, actions: ArtifactActions): {known: FileView | undefined; load: () => Promise<FileView>} {
  const {files} = keptFor(actions);
  const key = versionOf(artifact), {path} = artifact;
  const known = useMemo(() => files.get(key), [files, key]);
  const load = useCallback(() => files.load(key, () => actions.readArtifact(path)), [files, key, actions, path]);
  return {known, load};
}

/** An artifact in the file viewer, which opens at once and reads it there. */
export function ArtifactViewer({artifact, actions, ...viewer}: Omit<FileViewerProps, 'channelId' | 'reference' | 'load' | 'directFile' | 'title'> & {
  artifact: Artifact; actions: ArtifactActions;
}) {
  const {known, load} = useArtifactFile(artifact, actions);
  return <FileViewer {...viewer} channelId="" reference={artifact.path} title={artifact.title} load={load} directFile={known} />;
}

const NO_ARTIFACTS: Artifact[] = [];

/** A project's artifacts, each with a picture of it. One opens in the file viewer. */
export const ArtifactsPage = memo(function ArtifactsPage({project, actions, paused, onOpen, onNew, onDelete}: {
  project: Project; actions: ArtifactActions;
  paused: boolean;
  onOpen: (artifact: Artifact, from: Rect) => void;
  /** Starts a chat to make one. */
  onNew?: () => void;
  onDelete: (artifact: Artifact) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const viewport = useViewport();
  const now = useNow(!paused);
  const kept = keptFor(actions);
  const [width, setWidth] = useState(() => kept.width || Math.max(260, viewport.width - 360));
  const {items: mine, error, dismiss} = useArtifacts(project.id, actions);
  const items = mine ?? NO_ARTIFACTS;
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
  }, [items.length, project.id]);
  const visibleItems = items.length > shownCount ? items.slice(0, shownCount) : items;
  const grid = cardGrid(width);
  const onWidth = (event: LayoutChangeEvent) => {
    const measured = Math.floor(event.nativeEvent.layout.width);
    if (measured > 0) {
      kept.width = measured;
      setWidth(measured);
    }
  };
  return <View style={styles.page}>
    <View style={styles.header}>
      <Text selectable={false} accessibilityRole="header" numberOfLines={1} style={styles.title}>Artifacts</Text>
      <View style={styles.tools}>
        {onNew ? <Button label="New" icon="plus" onPress={onNew} /> : null}
      </View>
    </View>
    {error ? <Text accessibilityRole="alert" onPress={dismiss} style={styles.error}>{error}</Text> : null}
    {!items.length ? <View style={styles.empty}>
      {!mine ? <ActivityIndicator size="small" color={colors.muted} /> : <Text selectable={false} style={styles.hint}>No artifacts yet</Text>}
    </View> : <FadingScroll surface={colors.bg} onward="page" label="Scroll down" contentContainerStyle={styles.scrolled}>
      <View onLayout={onWidth} style={styles.grid}>
        {width ? visibleItems.map(item => <ArtifactCard key={item.id} artifact={item} width={grid.card} age={since(item.updatedAt, now)}
          actions={actions} onOpen={onOpen} onDelete={onDelete} />) : null}
      </View>
    </FadingScroll>}
  </View>;
});

const failedPreviewUrls = new Set<string>();

/** The picture of an artifact, or undefined until it is known and null when it has none. */
function usePreview(artifact: Artifact, actions: ArtifactActions): {picture: string | null | undefined; late: boolean; onError?: () => void} {
  const {dark} = useTheme();
  const {previews} = keptFor(actions);
  const {path, updatedAt} = artifact;
  const key = `${versionOf(artifact)} ${dark}`;
  const [loaded, setLoaded] = useState<{key: string; picture: string | null} | null>(null);
  const [failedUrl, setFailedUrl] = useState<string | null>(null);
  const directUrl = actions.previewUrl?.(path, dark, updatedAt) ?? null;
  useEffect(() => {
    if (directUrl || previews.get(key) !== undefined) return;
    let active = true;
    void previews.load(key, () => actions.artifactPreview(path, dark)).then(picture => { if (active) setLoaded({key, picture}); });
    return () => { active = false; };
  }, [key, path, dark, previews, actions, directUrl]);
  if (directUrl) {
    if (failedUrl === directUrl || failedPreviewUrls.has(directUrl)) return {picture: null, late: false};
    return {picture: directUrl, late: false, onError: () => { failedPreviewUrls.add(directUrl); setFailedUrl(directUrl); }};
  }
  return loaded?.key === key ? {picture: loaded.picture, late: true} : {picture: previews.get(key), late: false};
}

/** What a card shows of an artifact: its picture, with a play mark on a video's, or a file's sign. */
export function ArtifactPicture({artifact, actions}: {artifact: Artifact; actions: ArtifactActions}) {
  const {colors} = useTheme(); const styles = useStyles();
  const {picture, late, onError} = usePreview(artifact, actions);
  const video = isVideo(artifact.path);
  return <View style={styles.inside}>
    {picture ? <PreviewPicture uri={picture} fades={late} onError={onError} />
      : picture === null && !video ? <View style={styles.coverIcon}><Icon name="file" size={20} color={colors.secondary} /></View> : null}
    {video ? <PlayMark /> : null}
  </View>;
}

const ArtifactCard = memo(function ArtifactCard({artifact, width, age, actions, onOpen, onDelete}: {
  artifact: Artifact; width: number; age: string; actions: ArtifactActions;
  onOpen: (artifact: Artifact, from: Rect) => void; onDelete: (artifact: Artifact) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const card = useRef<View>(null);
  const still = useReducedMotion();
  const lift = useSpring(hovered && !still ? 1 : 0, SPRING.lift);
  const rise = lift.interpolate({inputRange: [0, 1], outputRange: [0, -4]});
  const onHover = (next: boolean) => {
    setHovered(next);
    if (next) keptFor(actions).files.prefetch(versionOf(artifact), () => actions.readArtifact(artifact.path));
  };
  return <View {...hoverProps(onHover)} style={{width}}>
    <Hoverable press={0.975} accessibilityRole="button" accessibilityLabel={`Open ${artifact.title}`}
      onPress={() => { void measure(card).then(from => onOpen(artifact, from)); }} style={() => null}>
      <Animated.View ref={card} collapsable={false} style={[styles.preview, hovered && styles.previewOver, {height: Math.round(width * 0.625), transform: [{translateY: rise}]}]}>
        <ArtifactPicture artifact={artifact} actions={actions} />
      </Animated.View>
      <View style={styles.caption}>
        {artifact.provider ? <ProviderMark provider={artifact.provider} size={14} /> : null}
        <Text selectable={false} numberOfLines={1} style={styles.name}>{artifact.title}</Text>
        <Text selectable={false} style={styles.age}>{age}</Text>
      </View>
    </Hoverable>
    {/* Beside the card rather than in it, so a press on it is not also a press on the card. */}
    {hovered ? <Animated.View pointerEvents="box-none" style={[styles.corner, {transform: [{translateY: rise}]}]}>
      <Appear origin="100% 0%" from={0.8}>
        <Tip text="Delete"><Hoverable press={0.9} accessibilityRole="button" accessibilityLabel={`Delete ${artifact.title}`} onPress={() => onDelete(artifact)}
          style={({hovered: over}) => [styles.cornerButton, over && {borderColor: colors.faint}]}>
          {({hovered: over}) => <Icon name="trash" size={14} color={over ? colors.danger : colors.secondary} />}
        </Hoverable></Tip>
      </Appear>
    </Animated.View> : null}
  </View>;
});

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
  coverIcon: {width: 44, height: 44, borderRadius: 12, alignItems: 'center', justifyContent: 'center', backgroundColor: colors.raised,
    borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  picture: {width: '100%', height: '100%'},
  caption: {flexDirection: 'row', alignItems: 'center', gap: 7, paddingTop: 10, paddingHorizontal: 2},
  name: {flex: 1, minWidth: 0, fontSize: 13.5, fontWeight: '500', color: colors.text},
  age: {fontSize: 12, color: colors.muted, fontVariant: ['tabular-nums']},
  corner: {position: 'absolute', top: 8, right: 8},
  cornerButton: {width: 28, height: 28, borderRadius: 8, alignItems: 'center', justifyContent: 'center', backgroundColor: colors.raised,
    borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
}));
