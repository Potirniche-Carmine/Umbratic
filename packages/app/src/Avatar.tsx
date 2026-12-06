import React from 'react';
import {StyleSheet, Text, View, type StyleProp, type ViewStyle} from 'react-native';
import Svg, {Circle, Path} from 'react-native-svg';
import {useTheme} from './theme';
import type {ProviderId} from './protocol';
import {ProviderMark} from './ProviderMark';

/** First and last name initials, keeping non-Latin letters and combining marks. */
export function initialsForName(name: string): string {
  const parts = name.normalize('NFC').trim().split(/\s+/u).filter(part => /[\p{L}\p{N}]/u.test(part));
  const initial = (part: string) => part.toUpperCase().match(/[\p{L}\p{N}]\p{M}*/u)?.[0] ?? '';
  if (!parts.length) return '';
  return initial(parts[0]) + (parts.length > 1 ? initial(parts[parts.length - 1]) : '');
}

/**
 * A crisp antialiased vector circle drawn via Direct2D/CoreGraphics SVG instead of rounded View borders, which alias
 * and stair-step at small diameters on Windows XAML Islands.
 */
export function CircleFill({size, fill, stroke, strokeWidth = 1, style}: {
  size: number; fill: string; stroke?: string; strokeWidth?: number; style?: StyleProp<ViewStyle>;
}) {
  const half = size / 2;
  const inset = stroke ? strokeWidth / 2 + 0.25 : 0.35;
  const r = Math.max(0.5, half - inset);
  return <View pointerEvents="none" style={[{width: size, height: size}, style]}>
    <Svg width={size} height={size} viewBox={`0 0 ${size} ${size}`}>
      <Circle cx={half} cy={half} r={r} fill={fill} stroke={stroke} strokeWidth={stroke ? strokeWidth : 0} />
    </Svg>
  </View>;
}

/** A crisp antialiased vector status dot, optionally set inside a cutout ring of the underlying surface colour. */
export function CircleDot({size, color, ring, ringWidth = 2, stroke, strokeWidth = 1.5, style}: {
  size: number; color: string; ring?: string; ringWidth?: number; stroke?: string; strokeWidth?: number; style?: StyleProp<ViewStyle>;
}) {
  const half = size / 2;
  const outerR = Math.max(0.5, half - 0.35);
  const innerR = Math.max(0.5, half - (ring ? ringWidth : stroke ? strokeWidth / 2 : 0) - 0.35);
  return <View pointerEvents="none" style={[{width: size, height: size}, style]}>
    <Svg width={size} height={size} viewBox={`0 0 ${size} ${size}`}>
      {ring ? <Circle cx={half} cy={half} r={outerR} fill={ring} /> : null}
      <Circle cx={half} cy={half} r={innerR} fill={color} stroke={stroke} strokeWidth={stroke ? strokeWidth : 0} />
    </Svg>
  </View>;
}

/** Snaps an inner icon diameter to the same integer parity as its circular frame so margins are exact whole DIPs. */
function snapMarkSize(frame: number, scale: number): number {
  const target = frame * scale;
  const rounded = Math.round(target);
  const parity = Math.round(frame) % 2;
  if (rounded % 2 === parity) return rounded;
  return rounded < target ? rounded + 1 : Math.max(2, rounded - 1);
}

/** Each provider's circle using its official brand badge colors and mark. */
const faces: Record<ProviderId, {background: string; mark?: string; border: boolean; scale: number}> = {
  claude: {background: '#D97757', mark: '#ffffff', border: false, scale: 0.64},
  codex: {background: '#ffffff', border: true, scale: 0.72},
  antigravity: {background: '#ffffff', border: true, scale: 0.62},
  grok: {background: '#000000', mark: '#ffffff', border: true, scale: 0.66},
};

/** Who wrote something: the person (`provider` absent, showing initials when named) or an agent of a provider. */
export function Avatar({provider, userName, size = 26}: {provider?: ProviderId | null; userName?: string; size?: number}) {
  const {colors} = useTheme();
  if (!provider) {
    const initials = userName ? initialsForName(userName) : '';
    if (!initials) {
      // Drawn as one unified SVG so the circle and optically centred silhouette share exact vector coordinates.
      return <View style={[styles.circle, {width: size, height: size}]}>
        <Svg width={size} height={size} viewBox="0 0 24 24">
          <Circle cx={12} cy={12} r={11.55} fill={colors.user} />
          <Circle cx={12} cy={8.65} r={2.95} fill="#ffffff" />
          <Path d="M6.4 17.35C7.05 14.55 9.2 13 12 13C14.8 13 16.95 14.55 17.6 17.35C17.68 17.7 17.42 18 17.06 18H6.94C6.58 18 6.32 17.7 6.4 17.35Z" fill="#ffffff" />
        </Svg>
      </View>;
    }
    const fontSize = Math.max(9, Math.round(size * 0.42));
    return <View style={[styles.circle, {width: size, height: size}]}>
      <CircleFill size={size} fill={colors.user} style={StyleSheet.absoluteFill} />
      <Text selectable={false} numberOfLines={1} style={[styles.initials, {fontSize, lineHeight: Math.round(fontSize * 1.15)}]}>{initials}</Text>
    </View>;
  }
  const face = faces[provider];
  const markSize = snapMarkSize(size, face.scale);
  return <View style={[styles.circle, {width: size, height: size}]}>
    <CircleFill size={size} fill={face.background} stroke={face.border ? colors.faceBorder : undefined} strokeWidth={1} style={StyleSheet.absoluteFill} />
    <ProviderMark provider={provider} size={markSize} color={face.mark} />
  </View>;
}

/** Faces side by side, each a little over the one before it, as on the pills. A crisp vector ring of the surface's
 * colour keeps them apart. */
export function AvatarStack({providers, size = 20, ring}: {providers: (ProviderId | null)[]; size?: number; ring?: string}) {
  const {colors} = useTheme();
  const ringSize = size + 4;
  const overlap = Math.round(size * 0.34);
  return <View style={styles.stack}>
    {providers.map((provider, index) => <View key={index}
      style={[styles.ringSlot, {width: ringSize, height: ringSize}, index > 0 && {marginLeft: -overlap}]}>
      <CircleFill size={ringSize} fill={ring ?? colors.bg} style={StyleSheet.absoluteFill} />
      <Avatar provider={provider} size={size} />
    </View>)}
  </View>;
}

const styles = StyleSheet.create({
  circle: {alignItems: 'center', justifyContent: 'center'},
  initials: {color: '#ffffff', fontWeight: '600', letterSpacing: 0.3, textAlign: 'center', includeFontPadding: false},
  ringSlot: {alignItems: 'center', justifyContent: 'center'},
  stack: {flexDirection: 'row', alignItems: 'center'},
});
