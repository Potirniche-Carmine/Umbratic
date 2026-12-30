import React, {memo, useMemo, useRef, useState, type RefObject} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import {CircleDot} from './Avatar';
import {useNow} from './Chat';
import {brandColors} from './colors';
import {themed, useTheme} from './theme';
import {Hoverable, ProgressRing} from './controls';
import {limitTitle, percent, resetLabel, shownLimit, usedAt} from './limits';
import {Popover, measure, type Rect} from './Menu';
import type {Provider, ProviderId} from './protocol';
import {ProviderMark} from './ProviderMark';

const CARD = 236;
/** From here on a limit is nearly used up, and its ring and bar say so in red. */
const NEARLY = 90;
const SIZE = 32;
const STROKE = 2.6;
/** The rings beside the person at the foot of the sidebar. */
const SMALL = 28;
const SMALL_STROKE = 2.5;
const SMALL_MARK = 14;

/** The colour a CLI's mark and ring are drawn in: its maker's, or the window's ink for a mark that is black. */
function ink(provider: ProviderId, text: string): string {
  return provider === 'claude' ? brandColors.claude : provider === 'antigravity' ? brandColors.antigravityRing : text;
}

/** One CLI's mark inside a ring that is as full as its limit is used. An empty ring when the CLI has not said,
 * and a red dot when a previously connected CLI is disconnected. Pointing at it shows the rest, and pressing it opens
 * the CLI's page in Settings. */
const Ring = memo(function Ring({provider, now, small, onHover, onOpen}: {
  provider: Provider; now: number; small?: boolean;
  onHover: (hovered: boolean, ref: RefObject<View | null>) => void; onOpen: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const ringRef = useRef<View>(null);
  const disconnected = !provider.signedIn;
  const limit = disconnected ? null : shownLimit(provider.limits);
  const used = limit ? usedAt(limit, now) : 0;
  const colour = ink(provider.id, colors.text);
  const size = small ? SMALL : SIZE;
  const label = disconnected
    ? `${provider.name}: disconnected. Open its page to reconnect`
    : limit
      ? `${provider.name}: ${percent(used)} of the ${limitTitle(limit).toLowerCase()} used. Open its page`
      : `${provider.name}: usage limit not reported. Open its page`;
  return <View ref={ringRef} collapsable={false} style={styles.ringWrap}>
    <Hoverable accessibilityRole="button" accessibilityLabel={label} onPress={onOpen}
      onHoverIn={() => onHover(true, ringRef)} onHoverOut={() => onHover(false, ringRef)} style={({hovered}) => [styles.ring, {width: size, height: size, borderRadius: size / 2}, hovered && {backgroundColor: colors.fill}]}>
      <ProgressRing size={size} stroke={small ? SMALL_STROKE : STROKE} fraction={disconnected ? 0 : used / 100} color={used >= NEARLY ? colors.danger : colour} trackColor={colors.menuSelected} style={StyleSheet.absoluteFill} />
      <View style={disconnected ? styles.markDisconnected : undefined}>
        <ProviderMark provider={provider.id} size={small ? SMALL_MARK : 14} color={disconnected ? colors.muted : colour} />
      </View>
    </Hoverable>
    {disconnected ? <CircleDot size={11} color={colors.danger} ring={colors.panel} style={styles.disconnectedBadge} /> : null}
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
  const {colors} = useTheme(); const styles = useStyles();
  if (!provider.signedIn) {
    return <View style={styles.details}>
      <View style={styles.nameRow}>
        <Text selectable={false} style={styles.name}>{provider.name}</Text>
        <CircleDot size={7} color={colors.danger} />
      </View>
      <Text selectable={false} style={styles.none}>Disconnected. Click to reconnect.</Text>
    </View>;
  }
  return <View style={styles.details}>
    <Text selectable={false} style={styles.name}>{provider.name}</Text>
    {provider.limits.length ? <LimitBars provider={provider} now={now} /> : <Text selectable={false} style={styles.none}>
      No usage limit reported.
    </Text>}
  </View>;
}

/** Whether a CLI has a ring: connected now or before, and telling its limits (OpenCode, which tells none, has no ring). */
export function hasRing(provider: Provider): boolean {
  return provider.tellsLimits && (provider.signedIn || !!provider.wasConnected);
}

/**
 * At the foot of the sidebar: a ring for each connected CLI (plus any previously connected CLI that is now
 * disconnected, marked with a red dot so it is easy to reconnect). Resting the pointer on a ring shows every window
 * of its limit in a card over the rings, and has the engine ask the CLI again; a click opens the CLI's page in Settings.
 */
export const LimitRings = memo(function LimitRings({providers, small, onAsk, onOpen}: {
  providers: Provider[]; small?: boolean; onAsk: (id: ProviderId) => void; onOpen: (id: ProviderId) => void;
}) {
  const styles = useStyles();
  const over = useRef<ProviderId | null>(null);
  const [hoverNow, setHoverNow] = useState(0);
  const [shown, setShown] = useState<{id: ProviderId; anchor: Rect} | null>(null);
  const active = useMemo(() => providers.filter(hasRing), [providers]);
  const hasTimedLimits = useMemo(
    () => active.some(provider => provider.signedIn && provider.limits.some(limit => limit.resetsAt !== null)),
    [active],
  );
  const sharedNow = useNow(hasTimedLimits);
  const now = Math.max(sharedNow, hoverNow);
  if (!active.length) return null;
  const detailed = shown && active.find(provider => provider.id === shown.id);
  const show = (provider: Provider, ref: RefObject<View | null>) => {
    setHoverNow(Date.now());
    if (provider.signedIn) onAsk(provider.id);
    // Measuring takes a moment: a pointer that has left the ring by then opens nothing.
    measure(ref).then(anchor => { if (over.current === provider.id) setShown({id: provider.id, anchor}); });
  };
  return <View style={[styles.row, small && styles.rowSmall]}>
    {active.map(provider => <Ring key={provider.id} provider={provider} now={now} small={small} onOpen={() => { setShown(null); onOpen(provider.id); }}
      onHover={(hovered, ref) => {
        over.current = hovered ? provider.id : over.current === provider.id ? null : over.current;
        if (hovered) show(provider, ref); else setShown(current => (current?.id === provider.id ? null : current));
      }} />)}
    {shown && detailed && <Popover key={detailed.id} anchor={shown.anchor} width={CARD} above offset={10} label={`${detailed.name} usage limits`}
      passive onClose={() => setShown(null)}>
      <Details provider={detailed} now={now} />
    </Popover>}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  row: {flexDirection: 'row', alignItems: 'center', justifyContent: 'center', gap: 8, overflow: 'visible'},
  rowSmall: {gap: 6},
  ringWrap: {position: 'relative', overflow: 'visible'},
  ring: {width: SIZE, height: SIZE, borderRadius: SIZE / 2, alignItems: 'center', justifyContent: 'center'},
  markDisconnected: {opacity: 0.8},
  disconnectedBadge: {position: 'absolute', top: -2, right: -2, zIndex: 2},
  details: {paddingHorizontal: 14, paddingTop: 4, paddingBottom: 2, gap: 10},
  nameRow: {flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', gap: 8},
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
