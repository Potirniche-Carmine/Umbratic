import React, {useEffect, useRef} from 'react';
import {Animated, Easing, ScrollView, StyleSheet, Text, View} from 'react-native';
import {Avatar} from './Avatar';
import {NameLine} from './Chat';
import type {Colors} from './colors';
import {themed, useTheme} from './theme';
import {IconButton} from './controls';
import {useEscape} from './escape';
import {Markdown} from './Markdown';
import type {Agent} from './protocol';
import {caption, subAgents, thread, type Run} from './runs';
import {roleLabel} from './team';

const WIDTH = 420;

const tones = (colors: Colors) => ({plain: colors.muted, pass: colors.pass, fail: colors.fail, error: colors.danger});

/** The delegation behind one answer: a section per sub-agent with everything it was handed, said and told, in order.
 * Slides over the right side of the window; Escape or the close button puts it away. */
export function ThreadsPanel({run, agents, onClose}: {run: Run; agents: Agent[]; onClose: () => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  useEscape(onClose);
  const slide = useRef(new Animated.Value(WIDTH)).current;
  useEffect(() => {
    Animated.timing(slide, {toValue: 0, duration: 180, easing: Easing.out(Easing.cubic), useNativeDriver: false}).start();
  }, [slide]);
  return <Animated.View accessibilityLabel="Sub-agent threads" style={[styles.panel, {transform: [{translateX: slide}]}]}>
    <View style={styles.top}>
      <Text style={styles.title}>Sub-agent threads</Text>
      <IconButton icon="close" label="Close sub-agent threads" onPress={onClose} />
    </View>
    <ScrollView style={styles.scroll} contentContainerStyle={styles.content}>
      {subAgents(run).map(handle => {
        const written = run.messages.find(message => message.from === handle)?.author;
        const agent = agents.find(item => item.handle === handle);
        return <View key={handle} style={styles.section}>
          <View style={styles.who}>
            <Avatar provider={written?.provider ?? agent?.provider ?? null} size={22} />
            <NameLine name={written?.name ?? agent?.name ?? roleLabel(handle)} tag={roleLabel(handle)} />
          </View>
          {thread(run, handle).map(message => {
            const label = caption(message);
            return <View key={message.id} style={styles.entry}>
              <Text selectable={false} style={[styles.caption, {color: tones(colors)[label.tone]}]}>{label.text}</Text>
              <Markdown body={message.body} style={[styles.body, message.kind === 'error' && {color: colors.danger}]} />
            </View>;
          })}
        </View>;
      })}
    </ScrollView>
  </Animated.View>;
}

const useStyles = themed(colors => StyleSheet.create({
  panel: {position: 'absolute', top: 0, right: 0, bottom: 0, width: WIDTH, maxWidth: '100%', backgroundColor: colors.raised,
    borderLeftWidth: StyleSheet.hairlineWidth, borderLeftColor: colors.hairline,
    shadowColor: colors.shadow, shadowOpacity: 0.06, shadowRadius: 16, shadowOffset: {width: -4, height: 0}},
  top: {height: 48, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingLeft: 20, paddingRight: 10},
  title: {fontSize: 15, fontWeight: '600', color: colors.text},
  scroll: {flex: 1},
  content: {paddingHorizontal: 20, paddingBottom: 24, gap: 22},
  section: {gap: 10},
  who: {flexDirection: 'row', alignItems: 'center', gap: 8},
  entry: {paddingLeft: 30, gap: 2},
  caption: {fontSize: 12, fontWeight: '500'},
  body: {fontSize: 14, lineHeight: 21},
}));
