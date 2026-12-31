import React, {memo, useEffect, useRef, useState} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import {cacheHitPercent, contextPercent, contextTone, formatTokens} from './context';
import {Button, Hoverable, ProgressRing, Tip} from './controls';
import {Icon} from './Icon';
import {Popover, measure, type Rect} from './Menu';
import {Spin} from './motion';
import type {ContextUsage} from './protocol';
import {themed, useTheme} from './theme';

const CARD = 264;
const BUTTON = 28;
const RING = 18;
const STROKE = 2;

function ringFill(context: ContextUsage, pct: number): number {
  if (context.compacting) return 0.28;
  return context.used > 0 ? Math.max(0.06, pct / 100) : 0;
}

function ringTip(context: ContextUsage, pct: number): string {
  if (context.compacting) return 'Compacting session…';
  return context.used > 0 ? `Context · ${pct}% (${formatTokens(context.used)} / ${formatTokens(context.window)})` : 'Context · Fresh session';
}

function ringTint(tone: 'normal' | 'warn' | 'danger', used: number, colors: ReturnType<typeof useTheme>['colors']): string {
  if (tone === 'danger') return colors.danger;
  if (tone === 'warn') return colors.fail;
  return used > 0 ? colors.text : colors.muted;
}

/** Compact radial gauge of a DM's CLI session in its header. Opens a card with token usage, cache hit rate, Compact, and New chat. */
export const ContextRing = memo(function ContextRing({context, working, onCompact, onNewChat, onOpenChange}: {
  context: ContextUsage; working: boolean; onCompact?: () => void; onNewChat: () => void; onOpenChange?: (open: boolean) => void;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const ringRef = useRef<View>(null);
  const [anchor, setAnchor] = useState<Rect | null>(null);
  useEffect(() => { onOpenChange?.(Boolean(anchor)); }, [anchor, onOpenChange]);
  useEffect(() => () => onOpenChange?.(false), [onOpenChange]);

  const pct = contextPercent(context.used, context.window);
  const cachePct = cacheHitPercent(context.used, context.cached);
  const ringColor = ringTint(contextTone(pct), context.used, colors);
  const canAct = context.hasSession && !working && !context.compacting;
  const tipText = ringTip(context, pct);
  const toggle = () => { if (anchor) setAnchor(null); else void measure(ringRef).then(setAnchor); };

  const button = <Hoverable accessibilityRole="button" accessibilityLabel={tipText} accessibilityState={{expanded: Boolean(anchor)}}
    hitSlop={6} onPress={toggle}
    style={({hovered, pressed}) => [styles.ring, (hovered || Boolean(anchor)) && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
    <View style={styles.gauge}>
      <ProgressRing size={RING} stroke={STROKE} fraction={ringFill(context, pct)}
        color={context.compacting ? colors.secondary : ringColor} trackColor={colors.inputBorder} />
    </View>
    {context.compacting ? <View style={styles.spinCenter}>
      <Spin active><Icon name="refresh" size={9.5} color={colors.secondary} stroke={2.2} /></Spin>
    </View> : null}
  </Hoverable>;

  return <View style={styles.inline}>
    <View ref={ringRef} collapsable={false}>{anchor ? button : <Tip text={tipText}>{button}</Tip>}</View>
    {anchor ? <Popover anchor={{...anchor, x: anchor.x + anchor.width - CARD}} width={CARD} offset={8} instant label="Context" onClose={() =>
      setAnchor(null)}>
      <View style={styles.card}>
        <Text selectable={false} style={styles.title}>Context</Text>
        <View style={styles.meter}>
          <View style={styles.meterHead}>
            <Text selectable={false} style={styles.tokens}>{`${formatTokens(context.used)} / ${formatTokens(context.window)} tokens`}</Text>
            <Text selectable={false} style={[styles.pct, {color: ringColor}]}>{`${pct}%`}</Text>
          </View>
          <View style={styles.bar}><View style={[styles.barFill, {width: `${pct}%`, backgroundColor: ringColor}]} /></View>
        </View>
        <View style={styles.cacheRow}>
          <Text selectable={false} style={styles.cacheLabel}>Prompt cache</Text>
          {cachePct !== null
            ? <Text selectable={false} style={[styles.cacheValue, {color: cachePct >= 50 ? colors.pass
              : colors.secondary}]}>{`${cachePct}% hit · ${formatTokens(context.cached)}`}</Text>
            : <Text selectable={false} style={styles.cacheMuted}>{context.hasSession ? 'Active session' : 'Fresh session'}</Text>}
        </View>
        <View style={styles.actions}>
          {onCompact ? <Button label={context.compacting ? 'Compacting…' : 'Compact'} icon="refresh" disabled={!canAct} onPress={onCompact}
            style={styles.actionBtn} /> : null}
          <Button label="New chat" icon="plus" quiet disabled={!canAct} onPress={() => {
            setAnchor(null);
            onNewChat();
          }} style={styles.actionBtn} />
        </View>
      </View>
    </Popover> : null}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  inline: {width: BUTTON, height: BUTTON, alignItems: 'center', justifyContent: 'center'},
  ring: {width: BUTTON, height: BUTTON, borderRadius: BUTTON / 2, alignItems: 'center', justifyContent: 'center'},
  gauge: {width: RING, height: RING, alignItems: 'center', justifyContent: 'center'},
  spinCenter: {position: 'absolute', alignItems: 'center', justifyContent: 'center'},
  // As wide as the message box under it.
  card: {paddingHorizontal: 14, paddingTop: 4, paddingBottom: 4, gap: 10},
  title: {fontSize: 13, fontWeight: '600', color: colors.text},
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
  // As wide as their words at least, so New chat stays on one line.
  actionBtn: {flexGrow: 1, flexShrink: 0, flexBasis: 'auto', height: 28, paddingHorizontal: 8},
}));
