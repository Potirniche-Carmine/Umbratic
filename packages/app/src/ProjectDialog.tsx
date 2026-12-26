import React, {useRef, useState} from 'react';
import {StyleSheet, View} from 'react-native';
import {Button, Hoverable} from './controls';
import {DialogSheet, SingleLineInput} from './Dialog';
import {FolderBrowser} from './FolderBrowser';
import {FolderList, type Browsing} from './FolderDialog';
import {channelFolders, splitFolders} from './folders';
import {Icon} from './Icon';
import {measure, MenuRow, Popover, type Rect} from './Menu';
import {Portal} from './Portal';
import {newSeed} from './projectArt';
import {ProjectIcon} from './ProjectIcon';
import {folderName} from './projects';
import type {Project} from './protocol';
import {themed, useTheme} from './theme';

export type ProjectDraft = {
  name: string;
  folder: string | null;
  extraFolders: string[];
  seed: string;
  picture: string | null;
};

type ProjectDialogProps = Partial<Browsing> & {
  /** Present when editing an existing project; absent when creating a new one. */
  project?: Project;
  /** A picture file as something to draw, or null when a project can't keep it. */
  readPicture?: (path: string) => Promise<string | null>;
  onSubmit: (draft: ProjectDraft) => void;
  onClose: () => void;
};

function ProjectDialogBody({project, home, browse, readPicture, onSubmit, onClose}: ProjectDialogProps) {
  const {colors} = useTheme(); const styles = useStyles();
  const editing = !!project;
  const [name, setName] = useState(project?.name ?? '');
  const [typed, setTyped] = useState(editing);
  const [folders, setFolders] = useState<string[]>(() => (project ? channelFolders(project) : []));
  const [seed, setSeed] = useState(() => project?.seed ?? newSeed());
  const [picture, setPicture] = useState<string | null>(project?.picture ?? null);
  /** What a newly chosen picture looks like: its file is not the project's until this is saved. */
  const [preview, setPreview] = useState<string | null>(null);
  const [menuAnchor, setMenuAnchor] = useState<Rect | null>(null);
  const [pickingPicture, setPickingPicture] = useState(false);
  const tileRef = useRef<View>(null);

  const trimmed = name.trim();
  const submit = () => {
    if (!trimmed) return;
    const {folder, extraFolders} = splitFolders(folders);
    onClose();
    onSubmit({name: trimmed, folder, extraFolders, seed, picture});
  };
  const onNameChange = (text: string) => {
    setName(text);
    setTyped(text.length > 0);
  };
  const onFoldersChange = (next: string[]) => {
    setFolders(next);
    if (!editing && !typed && next.length > 0) setName(folderName(next[0]));
  };

  const icon = <ProjectIcon project={{seed, picture: picture && (preview ?? picture), name: trimmed || 'Project'}} size={52} radius={15} />;

  return <DialogSheet title={editing ? 'Edit project' : 'New project'} onClose={onClose} style={styles.card} actions={<>
    <Button label="Cancel" onPress={onClose} />
    <Button label={editing ? 'Save' : 'Create'} primary disabled={!trimmed} onPress={submit} />
  </>}>
    <View style={styles.identity}>
      {browse ? <View ref={tileRef} collapsable={false}>
        <Hoverable press={0.95} accessibilityRole="button" accessibilityLabel="Project picture" accessibilityState={{expanded: !!menuAnchor}}
          onPress={() => { measure(tileRef).then(setMenuAnchor); }}
          style={({hovered, pressed}) => [styles.tile, hovered && {borderColor: colors.muted}, pressed && {opacity: 0.85}]}>
          {({hovered}) => <>
            {icon}
            {hovered || menuAnchor ? <View pointerEvents="none" style={styles.tileBadge}>
              <Icon name="pencil" color={colors.text} size={10} stroke={2} />
            </View> : null}
          </>}
        </Hoverable>
      </View> : <View style={styles.tile}>{icon}</View>}
      <View style={styles.nameField}>
        <SingleLineInput autoFocus value={name} onChangeText={onNameChange} placeholder="Project name" accessibilityLabel="Project name" onSubmitEditing={submit} />
      </View>
    </View>
    {browse ? <FolderList folders={folders} home={home} browse={browse} onChange={onFoldersChange} /> : null}
    {browse && menuAnchor ? <Popover anchor={menuAnchor} width={184} offset={6} label="Project picture" onClose={() => setMenuAnchor(null)} style={styles.menu}>
      <MenuRow label="Shuffle" icon="refresh" onPress={() => { setSeed(newSeed()); setPicture(null); setMenuAnchor(null); }} />
      {readPicture ? <MenuRow label="Choose picture…" icon="file" onPress={() => { setMenuAnchor(null); setPickingPicture(true); }} /> : null}
      {picture ? <MenuRow label="Use generated" icon="reset" onPress={() => { setPicture(null); setMenuAnchor(null); }} /> : null}
    </Popover> : null}
    {pickingPicture && browse && readPicture ? <FolderBrowser start={home} files browse={browse}
      onChoose={path => {
        setPickingPicture(false);
        void readPicture(path).then(shown => { if (shown) { setPicture(path); setPreview(shown); } });
      }} onClose={() => setPickingPicture(false)} /> : null}
  </DialogSheet>;
}

/** Creates a new project or edits an existing one: picture, name, and folders. */
export function ProjectDialog(props: ProjectDialogProps) {
  return <Portal><ProjectDialogBody {...props} /></Portal>;
}

const useStyles = themed(colors => StyleSheet.create({
  card: {width: 416},
  identity: {flexDirection: 'row', alignItems: 'center', gap: 14},
  tile: {width: 54, height: 54, borderRadius: 16, alignItems: 'center', justifyContent: 'center',
    borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, position: 'relative'},
  tileBadge: {position: 'absolute', right: -3, bottom: -3, width: 20, height: 20, borderRadius: 10,
    backgroundColor: colors.raised, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder,
    alignItems: 'center', justifyContent: 'center'},
  nameField: {flex: 1, minWidth: 0},
  menu: {paddingVertical: 6},
}));
