import React, {useEffect, useRef, useState} from 'react';
import {Pressable, StyleSheet, Text, View, useWindowDimensions} from 'react-native';
import Svg, {Circle} from 'react-native-svg';
import {themed, useTheme} from './theme';
import {COMPOSER_WIDTH} from './Composer';
import {hoverProps} from './host';
import {limitLabel, percent, resetLabel, shownLimit, usedAt} from './limits';
import {Popover, measure, type Rect} from './Menu';
import type {Provider, ProviderId, Team} from './protocol';
import {ProviderMark} from './ProviderMark';
import {teamProviders} from './team';

const RING = 30;
const GAP = 8;
const STROKE = 2.5;
const CARD = 236;
/** From here on a limit is nearly used up, and its ring and bar say so in red. */
const NEARLY = 90;

/** The colour a CLI's mark and ring are drawn in: its maker's, or the window's ink for a mark that is black. */
function ink(provider: ProviderId, text: string): string {
  return provider === 'claude' ? '#D97757' : provider === 'antigravity' ? '#4285F4' : text;
}

/** One CLI's mark inside a ring that is as full as its limit is used. An empty ring when the CLI has not said. */
function Ring({provider, now, open, onHover, onPress}: {
  provider: Provider; now: number; open: boolean; onHover: (hovered: boolean) => void; onPress: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const limit = shownLimit(provider.limits);
  const used = limit ? usedAt(limit, now) : 0;
  const colour = ink(provider.id, colors.text);
  const radius = (RING - STROKE) / 2;
  const around = 2 * Math.PI * radius;
  const label = limit ? `${provider.name}: ${percent(used)} of the ${limitLabel(limit.minutes).toLowerCase()} used` : `${provider.name}: usage limit not reported`;
  return <View {...hoverProps(onHover)}>
    <Pressable accessibilityRole="button" accessibilityLabel={label} accessibilityState={{expanded: open}} onPress={onPress}
      style={[styles.ring, open && {backgroundColor: colors.fill}]}>
      <Svg width={RING} height={RING} style={StyleSheet.absoluteFill}>
        <Circle cx={RING / 2} cy={RING / 2} r={radius} stroke={colors.hairline} strokeWidth={STROKE} fill="none" />
        {used > 0 && <Circle cx={RING / 2} cy={RING / 2} r={radius} stroke={used >= NEARLY ? colors.danger : colour} strokeWidth={STROKE} fill="none"
          strokeLinecap="round" strokeDasharray={`${around * Math.min(1, used / 100)} ${around}`} transform={`rotate(-90 ${RING / 2} ${RING / 2})`} />}
      </Svg>
      <ProviderMark provider={provider.id} size={13} color={colour} />
    </Pressable>
  </View>;
}

/** Every window of a CLI's limit: how much is used, as a number and a bar, and when it starts over. */
function Details({provider, now}: {provider: Provider; now: number}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <View style={styles.details}>
    <Text selectable={false} style={styles.name}>{provider.name}</Text>
    {provider.limits.map(limit => {
      const used = usedAt(limit, now);
      return <View key={limit.minutes} style={styles.window}>
        <View style={styles.windowHead}>
          <Text selectable={false} style={styles.windowName}>{limitLabel(limit.minutes)}</Text>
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
 * At the window's lower left: a ring for each CLI on the open workstream's team, as full as its five-hour limit is
 * used, or its weekly one when it has no five-hour limit. Resting the pointer on a ring shows every window of its
 * limit in a card over the rings, and has the engine ask the CLI again; a click keeps the card open. The card opens
 * in one place whichever ring it is for. All of it lies over the window's corner and moves nothing.
 */
export function LimitRings({team, providers, taken = 0, onAsk}: {
  team: Team; providers: Provider[];
  /** The width at the window's right that something else has: the threads card, while it is open. */
  taken?: number; onAsk: (id: ProviderId) => void;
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
  const width = active.length * RING + (active.length - 1) * GAP;
  // Beside the composer, never under it.
  if (!active.length || screen.width - taken < COMPOSER_WIDTH + 2 * (width + 40)) return null;
  const detailed = shown && active.find(provider => provider.id === shown.id);
  const show = (id: ProviderId, kept: boolean) => {
    setNow(Date.now());
    onAsk(id);
    // Measuring takes a moment: a pointer that has left the ring by then opens nothing.
    measure(row).then(anchor => setShown(current => ((current?.kept || over.current !== id) && !kept ? current : {id, anchor, kept})));
  };
  return <View ref={row} collapsable={false} style={styles.rings}>
    {active.map(provider => <Ring key={provider.id} provider={provider} now={now} open={shown?.id === provider.id}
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
  rings: {position: 'absolute', left: 18, bottom: 20, flexDirection: 'row', gap: GAP},
  ring: {width: RING, height: RING, borderRadius: RING / 2, alignItems: 'center', justifyContent: 'center'},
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
