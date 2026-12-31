import React, {memo, useEffect, useRef, useState} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import {changesParts, changesSummary, type ChangesAction, type ChangesPart} from './changes';
import {Hoverable} from './controls';
import {openLink} from './host';
import type {Task} from './protocol';
import {themed, useTheme} from './theme';

/** What the line under a finished task does: everything but View goes to the engine and comes back as the task. */
export type ChangesActions = {
  /** Absent for another computer's tasks, whose changes are only viewed from here. */
  act?: (taskId: string, action: Exclude<ChangesAction, 'view'>) => Promise<Task>;
  view: (taskId: string) => void;
};

function PartItem({part, busy, onRun}: {part: ChangesPart; busy: boolean; onRun: (action: ChangesAction) => void}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const {action} = part;
  return <View style={styles.group}>
    <Text selectable={false} style={styles.dot}>·</Text>
    {action ? <Hoverable accessibilityRole={action === 'openPr' ? 'link' : 'button'} accessibilityLabel={part.label}
      disabled={busy && action !== 'view'} onPress={() => onRun(action)} hitSlop={4}
      style={({pressed}) => [styles.part, pressed && {opacity: 0.6}]}>
      {({hovered}) => <Text selectable={false} numberOfLines={1}
        style={[styles.action, busy && action !== 'view' && {color: colors.faint}, hovered && styles.hovered]}>{part.label}</Text>}
    </Hoverable> : <Text selectable={false} numberOfLines={1} style={styles.done}>{part.label}</Text>}
  </View>;
}

/**
 * One quiet line for where a finished task's changes went: `Changed 4 files · +120 −8 · View · Undo · Push · Open PR`.
 * What could not be done reads under it, in place, unless it is `said` just above it already: quietly while the lead
 * clears the way for changes git would not take.
 */
export const ChangesLine = memo(function ChangesLine({task, actions, said}: {task: Task; actions: ChangesActions; said?: string}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState<string | null>(null);
  const mounted = useRef(true);
  useEffect(() => () => { mounted.current = false; }, []);
  const {landing} = task;
  useEffect(() => { setFailed(null); }, [landing?.status, landing?.prUrl]);
  if (!landing) return null;

  const run = (action: ChangesAction) => {
    if (action === 'view') {
      actions.view(task.id);
      return;
    }
    if (action === 'openPr' && landing.prUrl) {
      openLink(landing.prUrl);
      return;
    }
    if (busy || !actions.act) return;
    setBusy(true);
    setFailed(null);
    void actions.act(task.id, action).then(next => {
      if (action === 'openPr' && next.landing?.prUrl) openLink(next.landing.prUrl);
    }, cause => {
      if (mounted.current) setFailed(cause instanceof Error ? cause.message : String(cause));
    }).finally(() => { if (mounted.current) setBusy(false); });
  };
  const visible = changesParts(landing).filter(part => !part.action || part.action === 'view' || (part.action === 'openPr' && Boolean(landing.prUrl))
    || Boolean(actions.act));
  const error = failed ?? (landing.error === said ? null : landing.error);
  return <View style={styles.wrap}>
    <View style={styles.line}>
      <Text selectable={false} numberOfLines={1} style={styles.summary}>{changesSummary(landing)}</Text>
      {visible.map(part => <PartItem key={part.label} part={part} busy={busy} onRun={run} />)}
    </View>
    {error ? <Text accessibilityRole="alert" style={[styles.error, !failed && landing.status === 'blocked' && {color: colors.muted}]}>{error}</Text> : null}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  wrap: {gap: 3, minWidth: 0},
  line: {flexDirection: 'row', alignItems: 'center', flexWrap: 'wrap', columnGap: 6, minHeight: 20},
  summary: {fontSize: 12.5, lineHeight: 18, color: colors.muted, flexShrink: 1},
  // A part keeps the dot before it, so a line that wraps never ends on one.
  group: {flexDirection: 'row', alignItems: 'center', gap: 6},
  dot: {fontSize: 12.5, lineHeight: 18, color: colors.faint},
  part: {borderRadius: 4},
  action: {fontSize: 12.5, lineHeight: 18, fontWeight: '500', color: colors.link},
  hovered: {textDecorationLine: 'underline'},
  done: {fontSize: 12.5, lineHeight: 18, color: colors.muted},
  error: {fontSize: 12.5, lineHeight: 18, color: colors.danger},
}));
