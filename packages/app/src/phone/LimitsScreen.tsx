/** Usage limits on the iPhone: compact rings at the foot of Home, and a full screen with every CLI's windows. */
import React, {memo, useCallback, useEffect, useState} from 'react';
import {Pressable, ScrollView, StyleSheet, Text, View} from 'react-native';
import {CircleDot} from '../Avatar';
import {brandColors} from '../colors';
import {ProgressRing} from '../controls';
import {hasRing, LimitBars} from '../LimitRings';
import {limitTitle, percent, shownLimit, usedAt} from '../limits';
import type {Provider, ProviderId} from '../protocol';
import {ProviderMark} from '../ProviderMark';
import {themed, useTheme} from '../theme';
import {limitRingColor} from './teamHelpers';
import {Bar, GlyphButton} from './ui';

const RING_SIZE = 32;
const RING_STROKE = 2.6;
const RING_MARK = 14;

/** Compact row of usage limit rings at the foot of Home; hidden when no provider reports limits. */
export const HomeLimitRings = memo(function HomeLimitRings({providers, onOpen}: {
  providers: Provider[];
  onOpen: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [now, setNow] = useState(() => Date.now());
  const active = providers.filter(hasRing);
  const hasTimed = active.some(provider => provider.signedIn && provider.limits.some(limit => limit.resetsAt !== null));

  useEffect(() => {
    if (!hasTimed) return;
    const tick = setInterval(() => setNow(Date.now()), 30000);
    return () => clearInterval(tick);
  }, [hasTimed]);

  if (!active.length) return null;

  return <View style={styles.ringsWrap}>
    {active.map(provider => {
      const disconnected = !provider.signedIn;
      const limit = disconnected ? null : shownLimit(provider.limits);
      const used = limit ? usedAt(limit, now) : 0;
      const color = limitRingColor(provider.id, used, {danger: colors.danger, text: colors.text, claude: brandColors.claude, antigravityRing: brandColors.antigravityRing});
      const label = disconnected
        ? `${provider.name}: disconnected. View usage limits`
        : limit
          ? `${provider.name}: ${percent(used)} of the ${limitTitle(limit).toLowerCase()} used. View usage limits`
          : `${provider.name}: usage limit not reported. View usage limits`;
      return <Pressable key={provider.id} accessibilityRole="button" accessibilityLabel={label} onPress={onOpen}
        style={({pressed}) => [styles.ringItem, pressed && styles.pressed]}>
        <View style={styles.ringBox}>
          <ProgressRing size={RING_SIZE} stroke={RING_STROKE} fraction={disconnected ? 0 : used / 100}
            color={color} trackColor={colors.menuSelected} style={StyleSheet.absoluteFill} />
          <View style={disconnected ? styles.dim : undefined}>
            <ProviderMark provider={provider.id} size={RING_MARK} color={disconnected ? colors.muted : color} />
          </View>
          {disconnected ? <CircleDot size={10} color={colors.danger} ring={colors.bg} style={styles.badge} /> : null}
        </View>
        {limit ? <Text style={styles.ringPct}>{percent(used)}</Text> : null}
      </Pressable>;
    })}
  </View>;
});

/** Full usage limits screen: asks signed-in providers on mount and via Refresh, then shows every limit window. */
export const LimitsScreen = memo(function LimitsScreen({providers, onAskLimits}: {
  providers: Provider[];
  onAskLimits: (provider: ProviderId) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [now, setNow] = useState(() => Date.now());
  const active = providers.filter(hasRing);

  const refresh = useCallback(() => {
    setNow(Date.now());
    for (const provider of providers) {
      if (provider.signedIn && provider.tellsLimits) onAskLimits(provider.id);
    }
  }, [providers, onAskLimits]);

  useEffect(() => {
    refresh();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const hasTimed = active.some(provider => provider.signedIn && provider.limits.some(limit => limit.resetsAt !== null));
  useEffect(() => {
    if (!hasTimed) return;
    const tick = setInterval(() => setNow(Date.now()), 30000);
    return () => clearInterval(tick);
  }, [hasTimed]);

  return <View style={styles.screen}>
    <Bar back title="Usage limits" right={<GlyphButton name="refresh" label="Refresh usage limits" onPress={refresh} />} />
    <ScrollView contentContainerStyle={styles.list}>
      {!active.length ? <Text style={styles.empty}>No providers report usage limits.</Text> : null}
      {active.map(provider => {
        const disconnected = !provider.signedIn;
        return <View key={provider.id} style={styles.card}>
          <View style={styles.cardHead}>
            <View style={styles.cardTitle}>
              <ProviderMark provider={provider.id} size={18} color={disconnected ? colors.muted : limitRingColor(provider.id, 0, {danger: colors.danger, text: colors.text, claude: brandColors.claude, antigravityRing: brandColors.antigravityRing})} />
              <Text style={styles.name}>{provider.name}</Text>
            </View>
            <View style={styles.status}>
              <CircleDot size={7} color={disconnected ? colors.danger : colors.pass} />
              <Text style={styles.statusText}>{disconnected ? 'Disconnected' : 'Connected'}</Text>
            </View>
          </View>
          {disconnected ? <Text style={styles.none}>Disconnected.</Text>
            : provider.limits.length ? <LimitBars provider={provider} now={now} />
              : <Text style={styles.none}>No usage limit reported.</Text>}
        </View>;
      })}
    </ScrollView>
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  screen: {flex: 1, backgroundColor: colors.bg},
  list: {padding: 16, gap: 12, paddingBottom: 32},
  ringsWrap: {flexDirection: 'row', flexWrap: 'wrap', alignItems: 'center', justifyContent: 'center', gap: 16,
    marginTop: 24, paddingHorizontal: 16, paddingVertical: 12, borderTopWidth: StyleSheet.hairlineWidth, borderTopColor: colors.hairline},
  ringItem: {flexDirection: 'row', alignItems: 'center', gap: 6, paddingVertical: 4, paddingHorizontal: 6, borderRadius: 10},
  ringBox: {width: RING_SIZE, height: RING_SIZE, alignItems: 'center', justifyContent: 'center', position: 'relative'},
  ringPct: {fontSize: 13, fontWeight: '500', color: colors.secondary, fontVariant: ['tabular-nums']},
  badge: {position: 'absolute', top: -1, right: -1},
  dim: {opacity: 0.75},
  pressed: {opacity: 0.55},
  card: {borderRadius: 12, backgroundColor: colors.panel, padding: 16, gap: 12},
  cardHead: {flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', gap: 10},
  cardTitle: {flexDirection: 'row', alignItems: 'center', gap: 8, flexShrink: 1},
  name: {fontSize: 17, fontWeight: '600', color: colors.text},
  status: {flexDirection: 'row', alignItems: 'center', gap: 5},
  statusText: {fontSize: 13, color: colors.muted},
  none: {fontSize: 14, color: colors.muted},
  empty: {fontSize: 15, color: colors.muted, textAlign: 'center', paddingVertical: 32},
}));
