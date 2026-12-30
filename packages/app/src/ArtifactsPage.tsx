import React, {memo, useCallback, useEffect, useRef, useState} from 'react';
import {ActivityIndicator, StyleSheet, Text, View} from 'react-native';
import {newestFirst, pageOf, stale, type ArtifactItem} from './artifacts';
import {since} from './attention';
import {useNow} from './Chat';
import {Button, Hoverable, Segmented, Tip} from './controls';
import {FadingScroll} from './FadingScroll';
import {HEADER_HEIGHT} from './Header';
import {hoverProps, openLink} from './host';
import {Icon} from './Icon';
import type {Artifact, ClaudeArtifacts, FileView, Project} from './protocol';
import {ProviderMark} from './ProviderMark';
import {themed, useTheme} from './theme';

export type ArtifactActions = {
  artifacts: (projectId: string) => Promise<Artifact[]>;
  readArtifact: (path: string) => Promise<FileView>;
  removeArtifact: (projectId: string, id: string) => Promise<null>;
  claudeArtifacts: (refresh: boolean) => Promise<ClaudeArtifacts>;
  readClaudeArtifact: (url: string, version: string) => Promise<FileView>;
  onArtifacts: (heard: (projectId: string) => void) => () => void;
};

type Shown = 'project' | 'claude';
const messageOf = (cause: unknown) => (cause instanceof Error ? cause.message : String(cause));

/** A project's artifacts, and with Claude Code connected those of the person's Claude account, the last changed first.
 * One opens in the file viewer; what is not a page opens on claude.ai. */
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
  const [chosen, setChosen] = useState<Shown>('project');
  const shown = claude ? chosen : 'project';
  const [mine, setMine] = useState<Artifact[] | null>(null);
  const [account, setAccount] = useState<ClaudeArtifacts | null>(null);
  const [asking, setAsking] = useState(false);
  const [opening, setOpening] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const alive = useRef(true);
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);

  useEffect(() => {
    let active = true;
    const load = () => actions.artifacts(project.id).then(list => { if (active) setMine(list); }, cause => { if (active) { setMine([]); setError(messageOf(cause)); } });
    load();
    const off = actions.onArtifacts(id => { if (id === project.id) load(); });
    return () => { active = false; off(); };
  }, [actions, project.id]);

  const refresh = useCallback(() => {
    setAsking(true);
    setError(null);
    actions.claudeArtifacts(true).then(list => { if (alive.current) setAccount(list); }, cause => { if (alive.current) setError(messageOf(cause)); })
      .finally(() => { if (alive.current) setAsking(false); });
  }, [actions]);
  // What was listed last shows at once; claude.ai is asked again only when that is old.
  useEffect(() => {
    if (shown !== 'claude' || account) return;
    actions.claudeArtifacts(false).then(list => {
      if (!alive.current) return;
      setAccount(list);
      if (stale(list, Date.now())) refresh();
    }, cause => { if (alive.current) setError(messageOf(cause)); });
  }, [shown, account, actions, refresh]);

  const open = (item: ArtifactItem) => {
    if (opening) return;
    if (item.url && !item.page) { openLink(item.url); return; }
    setOpening(item.key);
    setError(null);
    (item.url ? actions.readClaudeArtifact(item.url, item.version!) : actions.readArtifact(item.artifact!.path)).then(
      file => { if (alive.current) onOpen(pageOf(file, item.title), item.url); },
      cause => { if (alive.current) setError(messageOf(cause)); },
    ).finally(() => { if (alive.current) setOpening(null); });
  };

  const items = newestFirst(shown === 'claude' ? account?.items ?? [] : mine ?? []);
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
          onChange={next => { setError(null); setChosen(next); }} style={styles.which} /> : null}
        {onNew ? <Button label="New" icon="plus" onPress={onNew} /> : null}
      </View>
    </View>
    {error ? <Text accessibilityRole="alert" onPress={() => setError(null)} style={[styles.column, styles.error]}>{error}</Text> : null}
    {!items.length ? <View style={[styles.column, styles.empty]}>
      {waiting ? <ActivityIndicator size="small" color={colors.muted} style={styles.spinner} /> : <Text selectable={false} style={styles.hint}>No artifacts yet</Text>}
    </View> : <FadingScroll surface={colors.bg} onward="page" label="Scroll down" contentContainerStyle={[styles.column, styles.list]}>
      {items.map(item => <ArtifactRow key={item.key} item={item} age={since(item.at, now)} opening={opening === item.key} onOpen={() => open(item)}
        onDelete={item.artifact ? () => onDelete(item.artifact!) : undefined} />)}
    </FadingScroll>}
  </View>;
});

function ArtifactRow({item, age, opening, onOpen, onDelete}: {item: ArtifactItem; age: string; opening: boolean; onOpen: () => void; onDelete?: () => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  return <View {...hoverProps(setHovered)}>
    <Hoverable accessibilityRole="button" accessibilityLabel={`Open ${item.title}`} onPress={onOpen}
      style={({pressed}) => [styles.row, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.78}]}>
      <View style={styles.icon}>
        {opening ? <ActivityIndicator size="small" color={colors.muted} /> : item.provider ? <ProviderMark provider={item.provider} size={16} />
          : <Icon name={item.page ? 'globe' : 'external'} size={16} color={colors.secondary} />}
      </View>
      <Text selectable={false} numberOfLines={1} style={styles.name}>{item.title}</Text>
      {hovered && onDelete ? null : <Text selectable={false} style={styles.age}>{age}</Text>}
    </Hoverable>
    {hovered && onDelete ? <View style={styles.actions}>
      <Tip text="Delete"><Hoverable accessibilityRole="button" accessibilityLabel={`Delete ${item.title}`} onPress={onDelete}
        style={({hovered: over}) => [styles.action, over && {backgroundColor: colors.fill}]}>
        {({hovered: over}) => <Icon name="trash" size={15} color={over ? colors.danger : colors.secondary} />}
      </Hoverable></Tip>
    </View> : null}
  </View>;
}

const useStyles = themed(colors => StyleSheet.create({
  page: {flex: 1, minWidth: 0, backgroundColor: colors.bg},
  header: {height: HEADER_HEIGHT, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingLeft: 20, paddingRight: 14,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  title: {fontSize: 15, fontWeight: '600', color: colors.text},
  tools: {flexDirection: 'row', alignItems: 'center', gap: 8},
  tool: {width: 28, height: 28, borderRadius: 7, alignItems: 'center', justifyContent: 'center'},
  which: {width: 150},
  column: {width: '100%', maxWidth: 800, alignSelf: 'center', paddingHorizontal: 28},
  list: {paddingTop: 12, paddingBottom: 40},
  empty: {flex: 1, paddingTop: 28},
  spinner: {alignSelf: 'flex-start'},
  hint: {fontSize: 14, color: colors.muted},
  error: {paddingTop: 14, fontSize: 13, color: colors.danger},
  row: {height: 36, flexDirection: 'row', alignItems: 'center', gap: 10, paddingHorizontal: 10, borderRadius: 8},
  icon: {width: 20, height: 20, alignItems: 'center', justifyContent: 'center'},
  name: {flex: 1, minWidth: 0, fontSize: 14, color: colors.text},
  age: {fontSize: 12, color: colors.muted, fontVariant: ['tabular-nums']},
  actions: {position: 'absolute', top: 0, bottom: 0, right: 6, flexDirection: 'row', alignItems: 'center'},
  action: {width: 26, height: 26, borderRadius: 6, alignItems: 'center', justifyContent: 'center'},
}));
