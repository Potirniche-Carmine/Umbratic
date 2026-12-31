import React, {memo, useRef, type ComponentProps} from 'react';
import {StyleSheet, View} from 'react-native';
import {Chat} from './Chat';
import {web} from './host';
import {ShellRunnerContext, type ShellRunner} from './Markdown';
import {useTheme} from './theme';

type Shown = Omit<ComponentProps<typeof Chat>, 'channelId'> & {channelId: string; shell: ShellRunner | null};
/** How many chats stay drawn: the open one and those opened last before it. */
const MOST = 4;

const Kept = memo(function Kept({open, chat: {shell, ...chat}}: {open: boolean; chat: Shown}) {
  const {colors} = useTheme();
  return <View accessibilityElementsHidden={!open} style={[open ? styles.open : styles.away, {backgroundColor: colors.bg}]}>
    <ShellRunnerContext.Provider value={shell}><Chat {...chat} open={open} /></ShellRunnerContext.Provider>
  </View>;
});

/**
 * The open chat, over the ones opened last before it. Those stay drawn out of sight, as drawing a chat anew is most of
 * what switching to it takes, and are given nothing new until they open. `live` are the chats there are: one that is
 * gone is let go.
 */
export function KeptChats({live, ...chat}: Shown & {live: ReadonlySet<string>}) {
  const kept = useRef(new Map<string, Shown>()).current;
  kept.delete(chat.channelId);
  for (const id of kept.keys()) if (!live.has(id) || kept.size >= MOST) kept.delete(id);
  kept.set(chat.channelId, chat);
  // In one order whichever is open, so that none is moved in the window, which would lose where it is scrolled.
  return <View style={StyleSheet.absoluteFill}>
    {[...kept].sort(([a], [b]) => (a < b
    ? -1
    : 1)).map(([id, item]) => <Kept key={id}
    open={id === chat.channelId} chat={item} />)}
  </View>;
}

const cssApi = 'CSS' in globalThis ? (globalThis as {CSS?: {supports?: (name: string, value: string) => boolean}}).CSS : undefined;
// A browser that can keeps what is out of sight laid out and does not style it again; elsewhere it is taken out.
const contained = web && Boolean(cssApi?.supports?.('content-visibility', 'hidden'));

const styles = StyleSheet.create({
  open: {...StyleSheet.absoluteFillObject, zIndex: 1},
  away: {...StyleSheet.absoluteFillObject, zIndex: 0, ...(contained ? {contentVisibility: 'hidden'} : {display: 'none'})},
});
