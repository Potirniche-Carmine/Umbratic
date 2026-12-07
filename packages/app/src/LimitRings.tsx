import React, {memo, useEffect, useRef, useState, type RefObject} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import Svg, {Circle} from 'react-native-svg';
import {themed, useTheme} from './theme';
import {Hoverable} from './controls';
import {limitTitle, percent, resetLabel, shownLimit, usedAt} from './limits';
import {Popover, measure, type Rect} from './Menu';
import type {Provider, ProviderId, Team} from './protocol';
import {ProviderMark} from './ProviderMark';
import {teamProviders} from './team';

const CARD = 236;
/** From here on a limit is nearly used up, and its ring and bar say so in red. */
const NEARLY = 90;
const SIZE = 32;
const STROKE = 2.6;

/** The colour a CLI's mark and ring are drawn in: its maker's, or the window's ink for a mark that is black. */
function ink(provider: ProviderId, text: string): string {
  return provider === 'claude' ? '#D97757' : provider === 'antigravity' ? '#4285F4' : text;
}

/** One CLI's mark inside a ring that is as full as its limit is used. An empty ring when the CLI has not said.
 * Pointing at it shows the rest, and pressing it opens the CLI's page in Settings. */
const Ring = memo(function Ring({provider, now, onHover, onOpen}: {
  provider: Provider; now: number;
  onHover: (hovered: boolean, ref: RefObject<View | null>) => void; onOpen: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const ringRef = useRef<View>(null);
  const limit = shownLimit(provider.limits);
  const used = limit ? usedAt(limit, now) : 0;
  const colour = ink(provider.id, colors.text);
  const [size, stroke] = [SIZE, STROKE];
  const radius = (size - stroke) / 2;
  const around = 2 * Math.PI * radius;
  const label = limit ? `${provider.name}: ${percent(used)} of the ${limitTitle(limit).toLowerCase()} used` : `${provider.name}: usage limit not reported`;
  return <View ref={ringRef} collapsable={false}>
    <Hoverable press={0.94} accessibilityRole="button" accessibilityLabel={`${label}. Open its page`} onPress={onOpen}
      onHoverIn={() => onHover(true, ringRef)} onHoverOut={() => onHover(false, ringRef)} style={({hovered}) => [styles.ring, hovered && {backgroundColor: colors.fill}]}>
      <Svg width={size} height={size} style={StyleSheet.absoluteFill}>
        <Circle cx={size / 2} cy={size / 2} r={radius} stroke={colors.hairline} strokeWidth={stroke} fill="none" />
        {used > 0 && <Circle cx={size / 2} cy={size / 2} r={radius} stroke={used >= NEARLY ? colors.danger : colour} strokeWidth={stroke} fill="none"
          strokeLinecap="round" strokeDasharray={`${around * Math.min(1, used / 100)} ${around}`} transform={`rotate(-90 ${size / 2} ${size / 2})`} />}
      </Svg>
      <ProviderMark provider={provider.id} size={14} color={colour} />
    </Hoverable>
  </View>;
});

/** Every window of a CLI's limit: how much is used, as a number and a bar, and when it starts over. */
export function LimitBars({provider, now}: {provider: Provider; now: number}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <View style={styles.windows}>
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
  </View>;
}

/** The card over the rings: the CLI's name over its limits, or why there are none to show. */
function Details({provider, now}: {provider: Provider; now: number}) {
  const styles = useStyles();
  return <View style={styles.details}>
    <Text selectable={false} style={styles.name}>{provider.name}</Text>
    {provider.limits.length ? <LimitBars provider={provider} now={now} /> : <Text selectable={false} style={styles.none}>
      {provider.tellsLimits ? 'No usage limit reported.' : `${provider.name} shows its limits only in its own /usage.`}
    </Text>}
  </View>;
}

/**
 * At the foot of the workstreams: a ring for each CLI on the open workstream's team, as full as its five-hour limit
 * is used, or its weekly one when it has no five-hour limit. Resting the pointer on a ring shows every window of its
 * limit in a card over the rings, and has the engine ask the CLI again; a click opens the CLI's page in Settings.
 */
export const LimitRings = memo(function LimitRings({team, providers, onAsk, onOpen}: {
  team: Team; providers: Provider[]; onAsk: (id: ProviderId) => void; onOpen: (id: ProviderId) => void;
}) {
  const styles = useStyles();
  const over = useRef<ProviderId | null>(null);
  const [now, setNow] = useState(() => Date.now());
  const [shown, setShown] = useState<{id: ProviderId; anchor: Rect} | null>(null);
  useEffect(() => {
    const tick = setInterval(() => setNow(Date.now()), 30000);
    return () => clearInterval(tick);
  }, []);
  const active = teamProviders(team).map(id => providers.find(provider => provider.id === id)).filter((provider): provider is Provider => !!provider);
  if (!active.length) return null;
  const detailed = shown && active.find(provider => provider.id === shown.id);
  const show = (id: ProviderId, ref: RefObject<View | null>) => {
    setNow(Date.now());
    onAsk(id);
    // Measuring takes a moment: a pointer that has left the ring by then opens nothing.
    measure(ref).then(anchor => { if (over.current === id) setShown({id, anchor}); });
  };
  return <View style={styles.row}>
    {active.map(provider => <Ring key={provider.id} provider={provider} now={now} onOpen={() => { setShown(null); onOpen(provider.id); }}
      onHover={(hovered, ref) => {
        over.current = hovered ? provider.id : over.current === provider.id ? null : over.current;
        if (hovered) show(provider.id, ref); else setShown(current => (current?.id === provider.id ? null : current));
      }} />)}
    {shown && detailed && <Popover key={detailed.id} anchor={shown.anchor} width={CARD} above offset={10} label={`${detailed.name} usage limits`}
      passive onClose={() => setShown(null)}>
      <Details provider={detailed} now={now} />
    </Popover>}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  row: {flexDirection: 'row', alignItems: 'center', justifyContent: 'center', gap: 8},
  ring: {width: SIZE, height: SIZE, borderRadius: SIZE / 2, alignItems: 'center', justifyContent: 'center'},
  details: {paddingHorizontal: 14, paddingTop: 4, paddingBottom: 2, gap: 10},
  windows: {gap: 10},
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
