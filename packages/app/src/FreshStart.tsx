import React, {useState} from 'react';
import {ScrollView, StyleSheet, Text, View} from 'react-native';
import {Logo} from './Connect';
import {Button, Hoverable, IconButton} from './controls';
import {shortPath} from './folders';
import {noFocusRing} from './host';
import {Icon} from './Icon';
import {ProjectDialog, type ProjectDraft} from './ProjectDialog';
import {ProjectIcon} from './ProjectIcon';
import type {Browse, Project} from './protocol';
import {themed, useTheme} from './theme';

/**
 * Shown once on first launch of 0.5.1 over an earlier database:
 * 1. Disclaimer explaining that previous projects, chats, automations, skills, and environments will be cleared and
 *    replaced with a clean Default project (no folder).
 * 2. Project setup listing Default and letting the person add any projects they want before entering Umbratic.
 */
export function FreshStart({
  stage, projects, home, browse, readPicture, onReset, onCreateProject, onRemoveProject, onFinish,
}: {
  stage: 'disclaimer' | 'projects'; projects: Project[]; home?: string;
  browse?: (path?: string, files?: boolean) => Promise<Browse>;
  readPicture?: (path: string) => Promise<string | null>;
  onReset: () => Promise<void>; onCreateProject: (draft: ProjectDraft) => Promise<Project | null>;
  onRemoveProject?: (project: Project) => void; onFinish: (openProject?: Project) => void;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [adding, setAdding] = useState(false);

  const runReset = () => {
    if (busy) return;
    setBusy(true);
    setError(null);
    void onReset().then(
      () => setBusy(false),
      cause => {
        setBusy(false);
        setError(cause instanceof Error ? cause.message : String(cause));
      },
    );
  };

  if (stage === 'disclaimer') {
    return <View style={styles.screen}><View style={styles.card}>
      <View style={styles.head}>
        <Logo style={styles.logo} />
        <Text accessibilityRole="header" style={styles.title}>Fresh start for 0.5.1</Text>
        <Text style={styles.body}>
          Umbratic 0.5.1 cleans up its database for the updated projects and direct messages. Continuing clears your
          previous projects, chats, automations, skills, saved environments, settings, and backups, and starts with a
          Default project (no folder). This cannot be undone.
        </Text>
      </View>
      {error ? <Text accessibilityRole="alert" style={styles.error}>{error}</Text> : null}
      <View style={styles.actions}>
        <Button label={busy
        ? 'Cleaning up…'
        : 'Continue'} labels={['Continue',
        'Cleaning up…']}
        primary disabled={busy} onPress={runReset} />
      </View>
    </View></View>;
  }

  const preferred = projects.find(item => item.folder !== null) ?? projects[0];
  return <View style={styles.screen}>
    <View style={styles.card}>
      <View style={styles.setupHead}>
        <Text accessibilityRole="header" style={styles.setupTitle}>Set up your projects</Text>
        <Text style={styles.setupBody}>Default has no folder and is ready for anything. Add folders for projects you work in.</Text>
      </View>
      <ScrollView {...noFocusRing} style={styles.listScroll} keyboardShouldPersistTaps="handled">
        <View style={styles.group}>
          {projects.map(project => (
            <View key={project.id}>
              <View style={styles.projectRow}>
                <ProjectIcon project={project} size={32} radius={9} />
                <View style={styles.projectCopy}>
                  <Text selectable={false} numberOfLines={1} style={styles.projectName}>{project.name}</Text>
                  <Text selectable={false} numberOfLines={1} ellipsizeMode="middle" style={styles.projectPath}>
                    {project.folder
                    ? shortPath(project.folder,
                    home)
                    : 'No folder'}
                  </Text>
                </View>
                {onRemoveProject && projects.length > 1
                  ? <IconButton icon="close" label={`Remove ${project.name}`}
                  size={13} onPress={() => onRemoveProject(project)} style={styles.remove} />
                  : null}
              </View>
              <View style={styles.separator} />
            </View>
          ))}
          <Hoverable accessibilityRole="button" accessibilityLabel="New project" onPress={() => setAdding(true)}
            style={({hovered, pressed}) => [styles.addRow, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.78}]}>
            {({hovered}) => <>
              <View style={[styles.addBadge, hovered && {backgroundColor: colors.menuSelected}]}>
                <Icon name="plus"
                color={hovered
                ? colors.text
                : colors.secondary} size={14} stroke={2} />
              </View>
              <Text selectable={false} numberOfLines={1} style={[styles.addLabel, hovered && {color: colors.text}]}>New project…</Text>
              <Icon name="chevronRight" color={hovered ? colors.secondary : colors.faint} size={14} stroke={1.8} />
            </>}
          </Hoverable>
        </View>
      </ScrollView>
      <View style={styles.actions}><Button label="Get started" primary onPress={() => onFinish(preferred)} /></View>
    </View>
    {adding
      ? <ProjectDialog home={home} browse={browse} readPicture={readPicture} onClose={() => setAdding(false)}
      onSubmit={draft => { void onCreateProject(draft); }} />
      : null}
  </View>;
}

const useStyles = themed(colors => StyleSheet.create({
  screen: {flex: 1, alignItems: 'center', justifyContent: 'center', padding: 28, backgroundColor: colors.bg},
  card: {width: 440, maxWidth: '100%', maxHeight: '90%', backgroundColor: colors.raised, borderRadius: 18,
    padding: 24, gap: 18, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.menuBorder, shadowColor: colors.shadow,
    shadowOpacity: 0.16, shadowRadius: 30, shadowOffset: {width: 0,
    height: 12}},
  head: {alignItems: 'center', gap: 10}, logo: {width: 30, height: 38, marginBottom: 4},
  title: {fontSize: 19, fontWeight: '600', color: colors.text, letterSpacing: -0.3, textAlign: 'center'},
  body: {fontSize: 13.5, lineHeight: 20, color: colors.secondary, textAlign: 'center'},
  setupHead: {gap: 5}, setupTitle: {fontSize: 17, fontWeight: '600', color: colors.text, letterSpacing: -0.2}, setupBody: {fontSize: 13.5,
    lineHeight: 19, color: colors.secondary},
  listScroll: {maxHeight: 280}, group: {borderRadius: 12, backgroundColor: colors.panel, borderWidth: StyleSheet.hairlineWidth,
    borderColor: colors.hairline, overflow: 'hidden'},
  projectRow: {minHeight: 50, flexDirection: 'row', alignItems: 'center', gap: 11, paddingLeft: 10, paddingRight: 8, paddingVertical: 8},
  projectCopy: {flex: 1, minWidth: 0, gap: 1}, projectName: {fontSize: 14, fontWeight: '500', color: colors.text}, projectPath: {fontSize: 12,
    color: colors.muted},
  remove: {width: 26, height: 26, borderRadius: 7}, separator: {height: StyleSheet.hairlineWidth, backgroundColor: colors.hairline, marginLeft: 53},
  addRow: {height: 44, flexDirection: 'row', alignItems: 'center', gap: 11, paddingHorizontal: 10},
  addBadge: {width: 32, height: 32, borderRadius: 9, backgroundColor: colors.fill, alignItems: 'center', justifyContent: 'center'},
  addLabel: {flex: 1, fontSize: 13.5, fontWeight: '500', color: colors.secondary},
  error: {fontSize: 12.5, lineHeight: 18, color: colors.danger, textAlign: 'center'}, actions: {flexDirection: 'row', justifyContent: 'flex-end', gap: 8},
}));
