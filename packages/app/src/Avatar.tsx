import React from 'react';
import {StyleSheet, Text, View} from 'react-native';
import Svg, {Circle, Path} from 'react-native-svg';
import {themed, useTheme} from './theme';
import type {ProviderId} from './protocol';
import {ProviderMark} from './ProviderMark';

/** First and last name initials, keeping non-Latin letters and combining marks. */
export function initialsForName(name: string): string {
  const parts = name.normalize('NFC').trim().split(/\s+/u).filter(part => /[\p{L}\p{N}]/u.test(part));
  const initial = (part: string) => part.toUpperCase().match(/[\p{L}\p{N}]\p{M}*/u)?.[0] ?? '';
  if (!parts.length) return '';
  return initial(parts[0]) + (parts.length > 1 ? initial(parts[parts.length - 1]) : '');
}

/** Each provider's circle, as in the design: Claude's peach with its dark spark, Codex's black with its white knot,
 * Antigravity's arch and Grok's ring on white. */
const faces: Record<ProviderId, {background: string; mark: string; border: boolean; scale: number}> = {
  claude: {background: '#E2AE96', mark: '#3A1C0E', border: false, scale: 0.66},
  codex: {background: '#000000', mark: '#ffffff', border: false, scale: 0.64},
  antigravity: {background: '#ffffff', mark: '#4285F4', border: true, scale: 0.62},
  grok: {background: '#ffffff', mark: '#000000', border: true, scale: 0.7},
};

/** Who wrote something: the person (`provider` absent, showing initials when named) or an agent of a provider. */
export function Avatar({provider, userName, size = 26}: {provider?: ProviderId | null; userName?: string; size?: number}) {
  const {colors} = useTheme(); const styles = useStyles();
  const box = {width: size, height: size, borderRadius: size / 2};
  if (!provider) {
    const initials = userName ? initialsForName(userName) : '';
    return <View style={[styles.circle, box, {backgroundColor: colors.user}]}>
      {initials
        ? <Text selectable={false} numberOfLines={1} style={[styles.initials, {fontSize: Math.max(9, Math.round(size * 0.42))}]}>{initials}</Text>
        : <Svg width={size * 0.62} height={size * 0.62} viewBox="0 0 24 24">
          <Circle cx={12} cy={8.5} r={4.5} fill="#ffffff" />
          <Path d="M3.5 22c0.8-5 4.4-7.5 8.5-7.5s7.7 2.5 8.5 7.5z" fill="#ffffff" />
        </Svg>}
    </View>;
  }
  const face = faces[provider];
  return <View style={[styles.circle, box, {backgroundColor: face.background}, face.border && styles.border]}>
    <ProviderMark provider={provider} size={size * face.scale} color={face.mark} />
  </View>;
}

/** Faces side by side, each a little over the one before it, as on the pills. A ring of the surface's colour keeps
 * them apart. */
export function AvatarStack({providers, size = 20, ring}: {providers: (ProviderId | null)[]; size?: number; ring?: string}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <View style={styles.stack}>
    {providers.map((provider, index) => <View key={index}
      style={[styles.ring, {borderRadius: size / 2 + 1.5, backgroundColor: ring ?? colors.bg}, index > 0 && {marginLeft: -size * 0.32}]}>
      <Avatar provider={provider} size={size} />
    </View>)}
  </View>;
}

const useStyles = themed(colors => StyleSheet.create({
  circle: {alignItems: 'center', justifyContent: 'center', overflow: 'hidden'},
  initials: {color: '#ffffff', fontWeight: '600', letterSpacing: 0.3, textAlign: 'center'},
  border: {borderWidth: StyleSheet.hairlineWidth, borderColor: colors.faceBorder},
  ring: {padding: 1.5},
  stack: {flexDirection: 'row', alignItems: 'center'},
}));
