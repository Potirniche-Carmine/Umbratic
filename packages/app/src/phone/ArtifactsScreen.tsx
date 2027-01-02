/** A project's Artifacts on the phone: a picture of each, and one of them whole. */
import React, {memo, useCallback, useEffect, useMemo, useState} from 'react';
import {ActivityIndicator, Pressable, ScrollView, StyleSheet, Text, useWindowDimensions, View} from 'react-native';
import {ArtifactPicture, useArtifactFile, useArtifacts, type ArtifactActions} from '../ArtifactsPage';
import {CARD_GAP, cardGrid} from '../artifacts';
import {since} from '../attention';
import {useNow} from '../Chat';
import {parseDelimited, previewKind} from '../documents';
import {FileContent, HtmlPreview} from '../DocumentViews';
import {ProviderMark} from '../ProviderMark';
import type {Artifact, FileView, PageImage, Project} from '../protocol';
import {themed, useTheme} from '../theme';
import {BAR, Bar} from './ui';

const PAD = 16;
const CARD_LEAST = 150;

export const ArtifactsScreen = memo(function ArtifactsScreen({project, actions, onOpen}: {
  project: Project; actions: ArtifactActions; onOpen: (artifact: Artifact) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const now = useNow();
  const {width} = useWindowDimensions();
  const {items, error} = useArtifacts(project.id, actions);
  const {card} = cardGrid(width - 2 * PAD, CARD_LEAST);
  return <View style={styles.screen}>
    <Bar back title="Artifacts" subtitle={project.name} />
    {error || !items?.length ? <View style={styles.center}>
      {error ? <Text accessibilityRole="alert" style={styles.hint}>{error}</Text>
        : items ? <Text style={styles.hint}>No artifacts yet</Text> : <ActivityIndicator color={colors.muted} />}
    </View> : <ScrollView contentContainerStyle={styles.grid}>
      {items.map(artifact => <Pressable key={artifact.id} accessibilityRole="button" accessibilityLabel={`Open ${artifact.title}`} onPress={() => onOpen(artifact)}
        style={({pressed}) => [{width: card}, pressed && styles.pressed]}>
        <View style={[styles.picture, {height: Math.round(card * 0.625)}]}><ArtifactPicture artifact={artifact} actions={actions} /></View>
        <View style={styles.caption}>
          {artifact.provider ? <ProviderMark provider={artifact.provider} size={14} /> : null}
          <Text numberOfLines={1} style={styles.name}>{artifact.title}</Text>
          <Text style={styles.age}>{since(artifact.updatedAt, now)}</Text>
        </View>
      </Pressable>)}
    </ScrollView>}
  </View>;
});

export function ArtifactScreen({artifact, actions}: {
  artifact: Artifact;
  actions: ArtifactActions & {
    readPage: (channelId: string, path: string, page: number, width: number) => Promise<PageImage>;
    readPart: (channelId: string, path: string, offset: number) => Promise<string>;
  };
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const {width, height} = useWindowDimensions();
  const {known, load} = useArtifactFile(artifact, actions);
  const [read, setRead] = useState<{file: FileView} | {error: string} | null>(known ? {file: known} : null);
  useEffect(() => {
    let active = true;
    load().then(file => { if (active) setRead({file}); }, cause => { if (active) setRead({error: cause instanceof Error ? cause.message : String(cause)}); });
    return () => { active = false; };
  }, [load]);
  const {path} = artifact;
  const drawPage = useCallback((page: number, pixels: number) => actions.readPage('', path, page, pixels), [actions, path]);
  const readPart = useCallback((offset: number) => actions.readPart('', path, offset), [actions, path]);
  const file = read && 'file' in read ? read.file : null;
  const preview = file && !file.document ? previewKind(file.name) : null;
  const table = useMemo(() => (file && (preview === 'csv' || preview === 'tsv') ? parseDelimited(file.content, preview) : null), [file, preview]);
  return <View style={styles.screen}>
    <Bar back title={artifact.title} />
    {!read ? <View style={styles.center}><ActivityIndicator color={colors.muted} /></View>
      : !file ? <View style={styles.center}><Text accessibilityRole="alert" style={styles.hint}>{'error' in read ? read.error : ''}</Text></View>
      : preview === 'html' || preview === 'svg' ? <HtmlPreview html={file.content} title={artifact.title} />
      : <FileContent file={file} preview={preview} table={table} size={{width, height: height - BAR}} drawPage={drawPage} readPart={readPart} />}
  </View>;
}

const useStyles = themed(colors => StyleSheet.create({
  screen: {flex: 1, backgroundColor: colors.bg},
  center: {flex: 1, alignItems: 'center', justifyContent: 'center', padding: PAD},
  hint: {fontSize: 16, color: colors.muted, textAlign: 'center'},
  grid: {flexDirection: 'row', flexWrap: 'wrap', columnGap: CARD_GAP, rowGap: 22, padding: PAD, paddingBottom: 32},
  picture: {borderRadius: 12, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, backgroundColor: colors.panel},
  pressed: {opacity: 0.6},
  caption: {flexDirection: 'row', alignItems: 'center', gap: 6, paddingTop: 8},
  name: {flex: 1, minWidth: 0, fontSize: 14, fontWeight: '500', color: colors.text},
  age: {fontSize: 12, color: colors.muted},
}));
