import React, {useState} from 'react';
import {StyleSheet, View} from 'react-native';
import {Button, IconButton} from './controls';
import {DialogSheet, SingleLineInput} from './Dialog';
import {folderName} from './dms';
import {FolderBrowser} from './FolderBrowser';
import {Portal} from './Portal';
import type {Browse} from './protocol';
import {themed} from './theme';

type NewChannelProps = {
  start?: string; browse: (path?: string, files?: boolean) => Promise<Browse>;
  onSubmit: (name: string, folder: string | null) => void; onClose: () => void;
};

function NewChannelBody({start, browse, onSubmit, onClose}: NewChannelProps) {
  const styles = useStyles();
  const [name, setName] = useState('');
  const [folder, setFolder] = useState<string | null>(null);
  const [browsing, setBrowsing] = useState(false);
  const trimmed = name.trim();
  const submit = () => { if (trimmed) { onClose(); onSubmit(trimmed, folder); } };
  return <>
    <DialogSheet title="New channel" onClose={onClose} actions={<>
      <Button label="Cancel" onPress={onClose} />
      <Button label="Create" primary disabled={!trimmed} onPress={submit} />
    </>}>
      <SingleLineInput autoFocus value={name} onChangeText={setName} placeholder="Name" accessibilityLabel="Name" onSubmitEditing={submit} />
      <View style={styles.folder}>
        <Button label={folder ? folderName(folder) : 'Choose folder…'} icon="folder" quiet accessibilityLabel={folder ? `Folder ${folder}. Change folder` : 'Choose folder'}
          onPress={() => setBrowsing(true)} style={styles.choose} />
        {folder ? <IconButton icon="close" label="No folder" size={13} onPress={() => setFolder(null)} /> : null}
      </View>
    </DialogSheet>
    {browsing ? <FolderBrowser start={folder ?? start} browse={browse} onChoose={path => { setFolder(path); setBrowsing(false); }}
      onClose={() => setBrowsing(false)} /> : null}
  </>;
}

/** Asks for a new channel's name and, if the person wants one, the folder it works in. */
export function NewChannelDialog(props: NewChannelProps) {
  return <Portal><NewChannelBody {...props} /></Portal>;
}

const useStyles = themed(() => StyleSheet.create({
  folder: {flexDirection: 'row', alignItems: 'center', gap: 4},
  choose: {flexShrink: 1, paddingHorizontal: 8, marginLeft: -8},
}));
