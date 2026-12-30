import React, {memo, useEffect, useState} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import {Hoverable, Tip} from './controls';
import {gitActions, gitActionsReady, type GitAction} from './git';
import type {Channel, GitState} from './protocol';
import {themed, useTheme} from './theme';

/**
 * Commit and push, Create PR and Merge and push, at the left over the message box where they apply: a click sends
 * the model their words as the person's message, once: the buttons go as they are clicked, and come back when the
 * model has stopped. The branch is asked about as the chat opens and each time its model stops; an answer for a chat
 * no longer open is dropped.
 *
 * They sit at the left of the line the message box keeps over itself, with the queued-messages line at its right. The
 * two never show together, so they cannot crowd each other however narrow the box: that line shows only while the
 * model works, these only while it does not.
 */
export const GitActions = memo(function GitActions({channel, load, onSend}: {
  channel: Channel; load: (channelId: string) => Promise<GitState | null>; onSend: (body: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const {actions, take} = useGitActions(channel, load, onSend);
  if (!actions.length) return null;
  return <View style={styles.row}>
    {actions.map(action => <Tip key={action.label} text={action.tip}>
      <View style={styles.chip}>
        <Hoverable accessibilityRole="button" accessibilityLabel={action.label} hitSlop={{top: 1, bottom: 1, left: 0, right: 0}} onPress={() => take(action)}
          style={({hovered, pressed}) => [styles.press, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
          {({hovered}) => <Text selectable={false} numberOfLines={1} style={[styles.label, hovered && {color: colors.text}]}>{action.label}</Text>}
        </Hoverable>
      </View>
    </Tip>)}
  </View>;
});

/** The buttons that apply to a chat now, as the desktop's row and the phone's show them, and what a click does: the
 * buttons go, and the model is sent the action's words as the person's message. */
export function useGitActions(channel: Channel, load: (channelId: string) => Promise<GitState | null>, onSend: (body: string) => void): {
  actions: GitAction[]; take: (action: GitAction) => void;
} {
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
  return {actions, take: action => { setKnown(null); onSend(action.message); }};
}

const useStyles = themed(colors => StyleSheet.create({
  row: {flexDirection: 'row', alignItems: 'center', gap: 6, flexShrink: 1},
  // Header chips' size and hairline, on the raised surface the queued line has.
  chip: {borderRadius: 7, backgroundColor: colors.raised, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  press: {height: 26, justifyContent: 'center', paddingHorizontal: 8, borderRadius: 7},
  label: {fontSize: 12.5, color: colors.secondary},
}));
