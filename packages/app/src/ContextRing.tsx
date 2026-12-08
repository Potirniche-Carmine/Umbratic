import React, {memo, useEffect, useRef, useState} from 'react';
import {Animated, Easing, StyleSheet, Text, View} from 'react-native';
import {cacheHitPercent, contextPercent, contextTone, formatTokens} from './context';
import {Button, Hoverable, ProgressRing, Tip} from './controls';
import {Icon} from './Icon';
import {Popover, measure, type Rect} from './Menu';
import {NATIVE_DRIVER, Spin, useReducedMotion} from './motion';
import type {ContextUsage} from './protocol';
import {themed, useTheme} from './theme';

const CARD = 264;
const BUTTON = 28;
const RING = 18;
const STROKE = 2;

/**
 * Compact radial gauge of the lead's CLI session placed inside the composer toolbar next to dictation when
 * Settings › General shows it. Opens a popover above with token usage, prompt-cache hit rate, Compact, and New session.
 */
export const ContextRing = memo(function ContextRing({
  context, leadName, working, onCompact, onNewSession, onOpenChange,
}: {
  context: ContextUsage;
  leadName: string;
  working: boolean;
  onCompact: () => void;
  onNewSession: () => void;
  onOpenChange?: (open: boolean) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const reduced = useReducedMotion();
  const ringRef = useRef<View>(null);
  const [anchor, setAnchor] = useState<Rect | null>(null);

  useEffect(() => { onOpenChange?.(!!anchor); }, [anchor, onOpenChange]);
  useEffect(() => () => onOpenChange?.(false), [onOpenChange]);

  const pct = contextPercent(context.used, context.window);
  const tone = contextTone(pct);
  const cachePct = cacheHitPercent(context.used, context.cached);
  const ringColor = tone === 'danger' ? colors.danger : tone === 'warn' ? colors.fail : context.used > 0 ? colors.text : colors.muted;

  // Subtle breathing opacity on the active progress ring while a turn or compaction is running.
  // Keep `pulse` permanently bound to the Animated.View so toggling `active` never detaches its native animated node.
  const pulse = useRef(new Animated.Value(1)).current;
  const active = (working || context.compacting) && !reduced;
  useEffect(() => {
    if (!active) { pulse.setValue(1); return; }
    const loop = Animated.loop(Animated.sequence([
      Animated.timing(pulse, {toValue: 0.45, duration: 750, easing: Easing.inOut(Easing.ease), useNativeDriver: NATIVE_DRIVER}),
      Animated.timing(pulse, {toValue: 1, duration: 750, easing: Easing.inOut(Easing.ease), useNativeDriver: NATIVE_DRIVER}),
    ]));
    loop.start();
    return () => loop.stop();
  }, [active, pulse]);

  const fillFraction = context.compacting ? 0.28 : context.used > 0 ? Math.max(0.06, pct / 100) : 0;
  const canAct = context.hasSession && !working && !context.compacting;

  const toggle = () => {
    if (anchor) { setAnchor(null); return; }
    measure(ringRef).then(setAnchor);
  };

  const tipText = context.compacting
    ? 'Compacting lead session…'
    : context.used > 0
      ? `Lead context · ${pct}% (${formatTokens(context.used)} / ${formatTokens(context.window)})`
      : 'Lead context · Fresh session';

  const button = <Hoverable accessibilityRole="button" accessibilityLabel={tipText} accessibilityState={{expanded: !!anchor}}
    hitSlop={6} onPress={toggle}
    style={({hovered, pressed}) => [
      styles.ring,
      (hovered || anchor) && {backgroundColor: colors.fill},
      pressed && {opacity: 0.72},
    ]}>
    <Animated.View style={[styles.gauge, {opacity: pulse}]}>
      <ProgressRing size={RING} stroke={STROKE} fraction={fillFraction}
        color={context.compacting ? colors.secondary : ringColor} trackColor={colors.inputBorder} />
    </Animated.View>
    {context.compacting && (
      <View style={styles.spinCenter}>
        <Spin active><Icon name="refresh" size={9.5} color={colors.secondary} stroke={2.2} /></Spin>
      </View>
    )}
  </Hoverable>;

  return <View style={styles.inline}>
    <View ref={ringRef} collapsable={false}>
      {anchor ? button : <Tip text={tipText}>{button}</Tip>}
    </View>
    {anchor && <Popover anchor={anchor} width={CARD} above offset={10} instant label="Lead context" onClose={() => setAnchor(null)}>
      <View style={styles.card}>
        <View style={styles.head}>
          <Text selectable={false} style={styles.title}>Lead context</Text>
          <Text selectable={false} numberOfLines={1} style={styles.agent}>{leadName}</Text>
        </View>
        <View style={styles.meter}>
          <View style={styles.meterHead}>
            <Text selectable={false} style={styles.tokens}>
              {`${formatTokens(context.used)} / ${formatTokens(context.window)} tokens`}
            </Text>
            <Text selectable={false} style={[styles.pct, {color: ringColor}]}>{`${pct}%`}</Text>
          </View>
          <View style={styles.bar}>
            <View style={[styles.barFill, {width: `${pct}%`, backgroundColor: ringColor}]} />
          </View>
        </View>
        <View style={styles.cacheRow}>
          <Text selectable={false} style={styles.cacheLabel}>Prompt cache</Text>
          {cachePct !== null
            ? <Text selectable={false} style={[styles.cacheValue, {color: cachePct >= 50 ? colors.pass : colors.secondary}]}>
              {`${cachePct}% hit · ${formatTokens(context.cached)}`}
            </Text>
            : <Text selectable={false} style={styles.cacheMuted}>
              {context.hasSession ? 'Active session' : 'Fresh session'}
            </Text>}
        </View>
        <View style={styles.actions}>
          <Button label={context.compacting ? 'Compacting…' : 'Compact'} icon="refresh" disabled={!canAct}
            onPress={onCompact} style={styles.actionBtn} />
          <Button label="New session" icon="reset" quiet disabled={!canAct}
            onPress={() => { setAnchor(null); onNewSession(); }} style={styles.actionBtn} />
        </View>
      </View>
    </Popover>}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  inline: {width: BUTTON, height: BUTTON, alignItems: 'center', justifyContent: 'center'},
  ring: {width: BUTTON, height: BUTTON, borderRadius: BUTTON / 2, alignItems: 'center', justifyContent: 'center'},
  gauge: {width: RING, height: RING, alignItems: 'center', justifyContent: 'center'},
  spinCenter: {position: 'absolute', alignItems: 'center', justifyContent: 'center'},
  card: {paddingHorizontal: 14, paddingTop: 4, paddingBottom: 4, gap: 10},
  head: {flexDirection: 'row', alignItems: 'baseline', justifyContent: 'space-between', gap: 8},
  title: {fontSize: 13, fontWeight: '600', color: colors.text, flexShrink: 0},
  agent: {fontSize: 11.5, color: colors.muted, flexShrink: 1, textAlign: 'right'},
  meter: {gap: 5},
  meterHead: {flexDirection: 'row', justifyContent: 'space-between', alignItems: 'baseline'},
  tokens: {fontSize: 12.5, color: colors.secondary, fontVariant: ['tabular-nums']},
  pct: {fontSize: 12.5, fontWeight: '600', fontVariant: ['tabular-nums']},
  bar: {height: 4, borderRadius: 2, backgroundColor: colors.menuSelected, overflow: 'hidden'},
  barFill: {height: 4, borderRadius: 2},
  cacheRow: {flexDirection: 'row', justifyContent: 'space-between', alignItems: 'baseline', gap: 8},
  cacheLabel: {fontSize: 12, color: colors.muted},
  cacheValue: {fontSize: 12, fontWeight: '500', fontVariant: ['tabular-nums']},
  cacheMuted: {fontSize: 12, color: colors.muted},
  actions: {flexDirection: 'row', alignItems: 'center', gap: 6, paddingTop: 2},
  // As wide as their words at least, so New session stays on one line.
  actionBtn: {flexGrow: 1, flexShrink: 0, flexBasis: 'auto', height: 28, paddingHorizontal: 8},
}));
