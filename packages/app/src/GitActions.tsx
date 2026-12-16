import React, {memo, useEffect, useState} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import {Hoverable, Tip} from './controls';
import {gitActions, gitActionsReady} from './git';
import type {Channel, GitState} from './protocol';
import {themed, useTheme} from './theme';

/**
 * Commit and push, Create PR and Merge and push, at the left over the message box where they apply: a click sends
 * the model their words as the person's message. The branch is asked about as the chat opens and each time its model
 * stops; an answer for a chat no longer open is dropped.
 *
 * Placed like the queued-messages line at the right, over the box rather than in the chat's flow, so neither moves as
 * they come and go. The two never show together, so they cannot overlap however narrow the box: that line shows only
 * while the model works, these only while it does not.
 */
export const GitActions = memo(function GitActions({channel, load, onSend}: {
  channel: Channel; load: (channelId: string) => Promise<GitState | null>; onSend: (body: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const ready = gitActionsReady(channel);
  const [known, setKnown] = useState<{id: string; git: GitState | null} | null>(null);
  const {id, folder, worktree} = channel;
  useEffect(() => {
    setKnown(null);
    if (!ready) return;
    let open = true;
    load(id).then(git => { if (open) setKnown({id, git}); }, () => undefined);
    return () => { open = false; };
  }, [id, folder, worktree, ready, load]);
  const actions = known?.id === id ? gitActions(known.git, channel) : [];
  if (!actions.length) return null;
  return <View pointerEvents="box-none" style={styles.row}>
    {actions.map(action => <Tip key={action.label} text={action.tip}>
      <View style={styles.chip}>
        <Hoverable accessibilityRole="button" accessibilityLabel={action.label} onPress={() => onSend(action.message)}
          style={({hovered, pressed}) => [styles.press, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
          {({hovered}) => <Text selectable={false} numberOfLines={1} style={[styles.label, hovered && {color: colors.text}]}>{action.label}</Text>}
        </Hoverable>
      </View>
    </Tip>)}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  row: {position: 'absolute', left: 6, top: -32, flexDirection: 'row', alignItems: 'center', gap: 6},
  // Header chips' size and hairline, on the raised surface the queued line has: they sit over the chat's text.
  chip: {borderRadius: 7, backgroundColor: colors.raised, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  press: {height: 26, justifyContent: 'center', paddingHorizontal: 8, borderRadius: 7},
  label: {fontSize: 12.5, color: colors.secondary},
}));
