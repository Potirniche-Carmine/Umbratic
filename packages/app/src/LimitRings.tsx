import React, {useEffect, useRef, useState} from 'react';
import {Pressable, StyleSheet, Text, View, useWindowDimensions} from 'react-native';
import Svg, {Circle} from 'react-native-svg';
import {themed, useTheme} from './theme';
import {COMPOSER_WIDTH} from './Composer';
import {cursorStyle, hoverProps, noFocusRing, useHoverCursor} from './host';
import {limitTitle, percent, resetLabel, shownLimit, usedAt} from './limits';
import {Popover, measure, type Rect} from './Menu';
import type {Provider, ProviderId, Team} from './protocol';
import {ProviderMark} from './ProviderMark';
import {teamProviders} from './team';

const CARD = 236;
/** From here on a limit is nearly used up, and its ring and bar say so in red. */
const NEARLY = 90;

/** Scales ring size cleanly with the available chat-tray width and current composer width. `floating` means the
 * composer stays centered and the rings sit at the lower-left corner; otherwise they sit beside the composer when
 * there is room without compressing it. On narrow windows the rings hide so the composer stays roomy. */
export function ringMetrics(availableWidth: number, count: number, composerWidth = COMPOSER_WIDTH): {
  size: number; gap: number; stroke: number; icon: number; floating: boolean; total: number;
} | null {
  if (!count || availableWidth < 680) return null;
  for (const [minWidth, size, gap, stroke] of [[1240, 36, 9, 2.8], [1040, 32, 8, 2.6], [840, 28, 7, 2.4]] as const) {
    if (availableWidth < minWidth) continue;
    const total = count * size + (count - 1) * gap;
    if (availableWidth >= composerWidth + 2 * (total + 24)) {
      return {size, gap, stroke, icon: Math.round(size * 0.44), floating: true, total};
    }
  }
  const size = availableWidth >= 820 ? 28 : 26;
  const gap = 6;
  const stroke = 2.3;
  const total = count * size + (count - 1) * gap;
  if (availableWidth - total - 56 >= 480) {
    return {size, gap, stroke, icon: Math.round(size * 0.45), floating: false, total};
  }
  return null;
}

/** The colour a CLI's mark and ring are drawn in: its maker's, or the window's ink for a mark that is black. */
function ink(provider: ProviderId, text: string): string {
  return provider === 'claude' ? '#D97757' : provider === 'antigravity' ? '#4285F4' : text;
}

/** One CLI's mark inside a ring that is as full as its limit is used. An empty ring when the CLI has not said. */
function Ring({provider, now, open, size, stroke, icon, onHover, onPress}: {
  provider: Provider; now: number; open: boolean; size: number; stroke: number; icon: number;
  onHover: (hovered: boolean) => void; onPress: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  useHoverCursor('pointer', hovered);
  const limit = shownLimit(provider.limits);
  const used = limit ? usedAt(limit, now) : 0;
  const colour = ink(provider.id, colors.text);
  const radius = (size - stroke) / 2;
  const around = 2 * Math.PI * radius;
  const label = limit ? `${provider.name}: ${percent(used)} of the ${limitTitle(limit).toLowerCase()} used` : `${provider.name}: usage limit not reported`;
  return <View {...hoverProps(over => { setHovered(over); onHover(over); })}>
    <Pressable {...noFocusRing} accessibilityRole="button" accessibilityLabel={label} accessibilityState={{expanded: open}} hitSlop={4} onPress={onPress}
      style={({pressed}) => [styles.ring, cursorStyle('pointer'), {width: size, height: size, borderRadius: size / 2},
        (open || hovered) && {backgroundColor: colors.fill},
        hovered && !pressed && {transform: [{scale: 1.07}]},
        pressed && {opacity: 0.72, transform: [{scale: 0.94}]}]}>
      <Svg width={size} height={size} style={StyleSheet.absoluteFill}>
        <Circle cx={size / 2} cy={size / 2} r={radius} stroke={colors.hairline} strokeWidth={stroke} fill="none" />
        {used > 0 && <Circle cx={size / 2} cy={size / 2} r={radius} stroke={used >= NEARLY ? colors.danger : colour} strokeWidth={stroke} fill="none"
          strokeLinecap="round" strokeDasharray={`${around * Math.min(1, used / 100)} ${around}`} transform={`rotate(-90 ${size / 2} ${size / 2})`} />}
      </Svg>
      <ProviderMark provider={provider.id} size={icon} color={colour} />
    </Pressable>
  </View>;
}

/** Every window of a CLI's limit: how much is used, as a number and a bar, and when it starts over. */
function Details({provider, now}: {provider: Provider; now: number}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <View style={styles.details}>
    <Text selectable={false} style={styles.name}>{provider.name}</Text>
    {provider.limits.map((limit, index) => {
      const used = usedAt(limit, now);
      return <View key={`${limit.minutes}:${limit.label ?? index}`} style={styles.window}>
        <View style={styles.windowHead}>
          <Text selectable={false} style={styles.windowName}>{limitTitle(limit)}</Text>
          <Text selectable={false} style={styles.windowUsed}>{percent(used)} used</Text>
        </View>
        <View style={styles.bar}>
          <View style={[styles.barFill, {width: `${Math.min(100, used)}%`, backgroundColor: used >= NEARLY ? colors.danger : ink(provider.id, colors.text)}]} />
        </View>
        <Text selectable={false} style={styles.reset}>{resetLabel(limit, now) ?? ' '}</Text>
      </View>;
    })}
    {!provider.limits.length && <Text selectable={false} style={styles.none}>
      {provider.tellsLimits ? 'No usage limit reported.' : `${provider.name} shows its limits only in its own /usage.`}
    </Text>}
  </View>;
}

/**
 * At the composer tray's lower left: a ring for each CLI on the open workstream's team, as full as its five-hour limit
 * is used, or its weekly one when it has no five-hour limit. Resting the pointer on a ring shows every window of its
 * limit in a card over the rings, and has the engine ask the CLI again; a click keeps the card open. Scales with the
 * available tray width so it stays visible beside the composer without overlapping it.
 */
export function LimitRings({team, providers, availableWidth, composerWidth, onAsk}: {
  team: Team; providers: Provider[];
  /** Width of the composer footer tray; falls back to the window width. */
  availableWidth?: number; composerWidth?: number; onAsk: (id: ProviderId) => void;
}) {
  const screen = useWindowDimensions();
  const styles = useStyles();
  const row = useRef<View>(null);
  const over = useRef<ProviderId | null>(null);
  const [now, setNow] = useState(() => Date.now());
  const [shown, setShown] = useState<{id: ProviderId; anchor: Rect; kept: boolean} | null>(null);
  useEffect(() => {
    const tick = setInterval(() => setNow(Date.now()), 30000);
    return () => clearInterval(tick);
  }, []);
  const active = teamProviders(team).map(id => providers.find(provider => provider.id === id)).filter((provider): provider is Provider => !!provider);
  const metrics = ringMetrics(availableWidth ?? screen.width, active.length, composerWidth);
  if (!metrics) return null;
  const detailed = shown && active.find(provider => provider.id === shown.id);
  const show = (id: ProviderId, kept: boolean) => {
    setNow(Date.now());
    onAsk(id);
    // Measuring takes a moment: a pointer that has left the ring by then opens nothing.
    measure(row).then(anchor => setShown(current => ((current?.kept || over.current !== id) && !kept ? current : {id, anchor, kept})));
  };
  return <View ref={row} collapsable={false} style={[metrics.floating ? styles.floating : styles.inline, {gap: metrics.gap}]}>
    {active.map(provider => <Ring key={provider.id} provider={provider} now={now} open={shown?.id === provider.id}
      size={metrics.size} stroke={metrics.stroke} icon={metrics.icon}
      onHover={hovered => {
        over.current = hovered ? provider.id : over.current === provider.id ? null : over.current;
        if (hovered) show(provider.id, false); else setShown(current => (current && !current.kept && current.id === provider.id ? null : current));
      }}
      onPress={() => { if (shown?.kept && shown.id === provider.id) setShown(null); else show(provider.id, true); }} />)}
    {shown && detailed && <Popover key={detailed.id} anchor={shown.anchor} width={CARD} above offset={10} label={`${detailed.name} usage limits`}
      passive={!shown.kept} onClose={() => setShown(null)}>
      <Details provider={detailed} now={now} />
    </Popover>}
  </View>;
}

const useStyles = themed(colors => StyleSheet.create({
  floating: {position: 'absolute', left: 18, bottom: 20, flexDirection: 'row', zIndex: 2},
  inline: {flexDirection: 'row', alignItems: 'center', marginBottom: 8, flexShrink: 0},
  ring: {alignItems: 'center', justifyContent: 'center'},
  details: {paddingHorizontal: 14, paddingTop: 4, paddingBottom: 2, gap: 10},
  name: {fontSize: 13, fontWeight: '600', color: colors.text},
  window: {gap: 5},
  windowHead: {flexDirection: 'row', justifyContent: 'space-between', alignItems: 'baseline'},
  windowName: {fontSize: 12.5, color: colors.secondary},
  windowUsed: {fontSize: 12.5, color: colors.text, fontVariant: ['tabular-nums']},
  bar: {height: 4, borderRadius: 2, backgroundColor: colors.menuSelected, overflow: 'hidden'},
  barFill: {height: 4, borderRadius: 2},
  reset: {fontSize: 11.5, lineHeight: 14, color: colors.muted},
  none: {fontSize: 12.5, lineHeight: 17, color: colors.muted, paddingBottom: 6},
}));
