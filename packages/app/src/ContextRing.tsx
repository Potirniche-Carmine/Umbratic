import React, {memo, useEffect, useRef, useState} from 'react';
import {Animated, Easing, StyleSheet, Text, View} from 'react-native';
import Svg, {Circle} from 'react-native-svg';
import {cacheHitPercent, contextPercent, contextTone, formatTokens} from './context';
import {Button, Hoverable, Tip} from './controls';
import {Icon} from './Icon';
import {Popover, measure, type Rect} from './Menu';
import {NATIVE_DRIVER, Spin, useReducedMotion} from './motion';
import type {ContextUsage} from './protocol';
import {themed, useTheme} from './theme';

const CARD = 264;

export type ContextMetrics = {size: number; stroke: number; floating: boolean};

/** Matches `LimitRings`' size and floating/inline mode so the left and right composer indicators stay symmetrical. */
export function contextRingMetrics(
  availableWidth: number,
  leftMetrics: {size: number; stroke: number; floating: boolean; total: number} | null,
  composerWidth: number,
): ContextMetrics | null {
  if (leftMetrics) return {size: leftMetrics.size, stroke: leftMetrics.stroke, floating: leftMetrics.floating};
  if (availableWidth < 680) return null;
  for (const [minWidth, size, stroke] of [[1240, 36, 2.8], [1040, 32, 2.6], [840, 28, 2.4]] as const) {
    if (availableWidth < minWidth) continue;
    if (availableWidth >= composerWidth + 2 * (size + 24)) return {size, stroke, floating: true};
  }
  const size = availableWidth >= 820 ? 28 : 26;
  if (availableWidth - size - 56 >= 480) return {size, stroke: 2.3, floating: false};
  return null;
}

/**
 * Bottom-right radial context gauge for the lead agent's active CLI session. Updates live as turns run, and opens
 * a compact popover showing token usage, prompt-cache hit rate, Compact, and New session controls.
 */
export const ContextRing = memo(function ContextRing({
  context, leadName, modelLabel, working, metrics, onCompact, onNewSession, onOpenChange,
}: {
  context: ContextUsage;
  leadName: string;
  modelLabel?: string;
  working: boolean;
  metrics: ContextMetrics;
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

  const {size, stroke, floating} = metrics;
  const radius = (size - stroke) / 2;
  const around = 2 * Math.PI * radius;
  const arc = context.compacting ? around * 0.28 : around * Math.min(1, pct / 100);
  const fontSize = size >= 34 ? 10 : size >= 30 ? 9.5 : 8.5;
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

  return <View style={floating ? styles.floating : styles.inline}>
    <View ref={ringRef} collapsable={false}>
      <Tip text={tipText}>
        <Hoverable press={0.94} accessibilityRole="button" accessibilityLabel={tipText} accessibilityState={{expanded: !!anchor}}
          onPress={toggle}
          style={({hovered, pressed}) => [
            styles.ring,
            {width: size, height: size, borderRadius: size / 2},
            (hovered || anchor) && {backgroundColor: colors.fill},
            pressed && {opacity: 0.78},
          ]}>
          <Animated.View style={[StyleSheet.absoluteFill, {opacity: active ? pulse : 1}]}>
            <Svg width={size} height={size}>
              <Circle cx={size / 2} cy={size / 2} r={radius} stroke={colors.hairline} strokeWidth={stroke} fill="none" />
              {(arc > 0) && <Circle cx={size / 2} cy={size / 2} r={radius} stroke={context.compacting ? colors.secondary : ringColor}
                strokeWidth={stroke} fill="none" strokeLinecap="round"
                strokeDasharray={`${arc} ${around}`} transform={`rotate(-90 ${size / 2} ${size / 2})`} />}
            </Svg>
          </Animated.View>
          {context.compacting
            ? <Spin active><Icon name="refresh" size={Math.round(size * 0.38)} color={colors.secondary} stroke={2} /></Spin>
            : <Text selectable={false} numberOfLines={1} style={[styles.ringPct, {fontSize, color: context.used > 0 ? ringColor : colors.muted}]}>
              {`${pct}%`}
            </Text>}
        </Hoverable>
      </Tip>
    </View>
    {anchor && <Popover anchor={anchor} width={CARD} above offset={10} label="Lead context" onClose={() => setAnchor(null)}>
      <View style={styles.card}>
        <View style={styles.head}>
          <Text selectable={false} style={styles.title}>Lead context</Text>
          <Text selectable={false} numberOfLines={1} style={styles.agent}>{modelLabel ? `${leadName} · ${modelLabel}` : leadName}</Text>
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
  floating: {position: 'absolute', right: 18, bottom: 20, zIndex: 2},
  inline: {alignItems: 'center', justifyContent: 'center', marginBottom: 8, flexShrink: 0},
  ring: {alignItems: 'center', justifyContent: 'center'},
  ringPct: {fontWeight: '600', fontVariant: ['tabular-nums']},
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
  actionBtn: {flex: 1, height: 28, paddingHorizontal: 8},
}));
