import React, {memo} from 'react';
import {StyleSheet, Text, View, type StyleProp, type ViewStyle} from 'react-native';
import Svg, {Circle, Path} from 'react-native-svg';
import {brandColors} from './colors';
import {web} from './host';
import {useTheme} from './theme';
import type {ProviderId} from './protocol';
import {ProviderMark} from './ProviderMark';

/** First and last name initials, keeping non-Latin letters and combining marks. */
export function initialsForName(name: string): string {
  const parts = name.normalize('NFC').trim().split(/\s+/u).filter(part => /[\p{L}\p{N}]/u.test(part));
  const initial = (part: string) => part.toUpperCase().match(/[\p{L}\p{N}]\p{M}*/u)?.[0] ?? '';
  const [first] = parts;
  if (!first) return '';
  return initial(first) + (parts.length > 1 ? initial(parts[parts.length - 1] ?? '') : '');
}

/**
 * A crisp antialiased circle: drawn via Direct2D/CoreGraphics SVG on desktop hosts (avoiding rounded-border aliasing on
 * Windows XAML Islands) and native hardware-antialiased borderRadius on web.
 */
export const CircleFill = memo(function CircleFill({size, fill, stroke, strokeWidth = 1, style, contentStyle, children}: {
  size: number; fill: string; stroke?: string; strokeWidth?: number;
  style?: StyleProp<ViewStyle>; contentStyle?: StyleProp<ViewStyle>; children?: React.ReactNode;
}) {
  const half = size / 2;
  if (web) {
    const circleStyle: ViewStyle = stroke
      ? {width: size, height: size, borderRadius: half, backgroundColor: fill, borderWidth: strokeWidth, borderColor: stroke}
      : {width: size, height: size, borderRadius: half, backgroundColor: fill};
    return <View pointerEvents="none" style={[styles.circle, circleStyle, style, contentStyle]}>{children}</View>;
  }
  const inset = stroke ? strokeWidth / 2 + 0.25 : 0.35;
  const r = Math.max(0.5, half - inset);
  const draw = fill !== 'transparent' || !!stroke;
  if (!children) {
    return <View pointerEvents="none" style={[styles.circle, {width: size, height: size}, style]}>
      {draw ? <Svg width={size} height={size} viewBox={`0 0 ${size} ${size}`}>
        <Circle cx={half} cy={half} r={r} fill={fill} stroke={stroke} strokeWidth={stroke ? strokeWidth : 0} />
      </Svg> : null}
    </View>;
  }
  return <View pointerEvents="none" style={[styles.circle, {width: size, height: size}, style]}>
    {draw ? <View style={[StyleSheet.absoluteFill, styles.circleBg]}>
      <Svg width={size} height={size} viewBox={`0 0 ${size} ${size}`}>
        <Circle cx={half} cy={half} r={r} fill={fill} stroke={stroke} strokeWidth={stroke ? strokeWidth : 0} />
      </Svg>
    </View> : null}
    <View style={[styles.circleFg, contentStyle]}>{children}</View>
  </View>;
});

/** A crisp antialiased status dot, optionally set inside a cutout ring of the underlying surface colour. */
export const CircleDot = memo(function CircleDot({size, color, ring, ringWidth = 2, stroke, strokeWidth = 1.5, style}: {
  size: number; color: string; ring?: string; ringWidth?: number; stroke?: string; strokeWidth?: number; style?: StyleProp<ViewStyle>;
}) {
  if (web) {
    const dotStyle: ViewStyle = ring
      ? {width: size, height: size, borderRadius: size / 2, backgroundColor: color, borderWidth: ringWidth, borderColor: ring}
      : stroke
        ? {width: size, height: size, borderRadius: size / 2, backgroundColor: color, borderWidth: strokeWidth, borderColor: stroke}
        : {width: size, height: size, borderRadius: size / 2, backgroundColor: color};
    return <View pointerEvents="none" style={[dotStyle, style]} />;
  }
  const half = size / 2;
  const outerR = Math.max(0.5, half - 0.35);
  const innerR = Math.max(0.5, half - (ring ? ringWidth : stroke ? strokeWidth / 2 : 0) - 0.35);
  return <View pointerEvents="none" style={[{width: size, height: size}, style]}>
    <Svg width={size} height={size} viewBox={`0 0 ${size} ${size}`}>
      {ring ? <Circle cx={half} cy={half} r={outerR} fill={ring} /> : null}
      <Circle cx={half} cy={half} r={innerR} fill={color} stroke={stroke} strokeWidth={stroke ? strokeWidth : 0} />
    </Svg>
  </View>;
});

/** Snaps an inner icon diameter to the same integer parity as its circular frame so margins are exact whole DIPs. */
function snapMarkSize(frame: number, scale: number): number {
  const target = frame * scale;
  const rounded = Math.round(target);
  const parity = Math.round(frame) % 2;
  if (rounded % 2 === parity) return rounded;
  return rounded < target ? rounded + 1 : Math.max(2, rounded - 1);
}

/** Each provider's circle using its official brand badge colors and mark (`ProviderMark`'s `badge` colours where no
 * `mark` is given). */
const faces: Record<ProviderId, {background: string; mark?: string; border: boolean; scale: number}> = {
  claude: {background: brandColors.claude, mark: brandColors.onBrand, border: false, scale: 0.64},
  codex: {background: brandColors.badgeLight, border: true, scale: 0.68},
  antigravity: {background: brandColors.badgeLight, border: true, scale: 0.62},
  grok: {background: brandColors.badgeDark, mark: brandColors.onBrand, border: true, scale: 0.66},
  opencode: {background: brandColors.opencode, border: true, scale: 0.54},
};

const AVATAR_CACHE = new Map<string, React.ReactElement>();
const MAX_AVATAR_CACHE = 128;

function cacheAvatar(key: string, el: React.ReactElement): React.ReactElement {
  if (AVATAR_CACHE.size >= MAX_AVATAR_CACHE) {
    const oldest = AVATAR_CACHE.keys().next().value;
    if (oldest !== undefined) AVATAR_CACHE.delete(oldest);
  }
  AVATAR_CACHE.set(key, el);
  return el;
}

/** Who wrote something: the person (`provider` absent, showing initials when named) or an agent of a provider. */
export const Avatar = memo(function Avatar({provider, userName, size = 26}: {provider?: ProviderId | null; userName?: string; size?: number}) {
  const {colors} = useTheme();
  if (!provider) {
    const initials = userName ? initialsForName(userName) : '';
    const key = `u:${initials}:${size}:${colors.user}:${colors.onUser}`;
    const hit = AVATAR_CACHE.get(key);
    if (hit) return hit;
    if (!initials) {
      return cacheAvatar(key, <CircleFill size={size} fill={colors.user}>
        <Svg width={size} height={size} viewBox="0 0 24 24">
          <Circle cx={12} cy={8.65} r={2.95} fill={colors.onUser} />
          <Path d="M6.4 17.35C7.05 14.55 9.2 13 12 13C14.8 13 16.95 14.55 17.6 17.35C17.68 17.7 17.42 18 17.06 18H6.94C6.58 18 6.32 17.7 6.4 17.35Z" fill={colors.onUser} />
        </Svg>
      </CircleFill>);
    }
    const fontSize = Math.max(9, Math.round(size * 0.42));
    return cacheAvatar(key, <CircleFill size={size} fill={colors.user}>
      <Text selectable={false} numberOfLines={1} style={[styles.initials, {color: colors.onUser, fontSize, lineHeight: Math.round(fontSize * 1.15)}]}>{initials}</Text>
    </CircleFill>);
  }
  const face = faces[provider];
  const key = `p:${provider}:${size}:${face.border ? colors.faceBorder : ''}`;
  const hit = AVATAR_CACHE.get(key);
  if (hit) return hit;
  const markSize = snapMarkSize(size, face.scale);
  return cacheAvatar(key, <CircleFill size={size} fill={face.background} stroke={face.border ? colors.faceBorder : undefined} strokeWidth={1}>
    <ProviderMark provider={provider} size={markSize} color={face.mark} badge />
  </CircleFill>);
});

/** Faces side by side, each a little over the one before it, as on the pills. A crisp vector ring of the surface's
 * colour keeps them apart. */
export const AvatarStack = memo(function AvatarStack({providers, size = 20, ring}: {providers: (ProviderId | null)[]; size?: number; ring?: string}) {
  const {colors} = useTheme();
  const ringSize = size + 4;
  const overlap = Math.round(size * 0.34);
  return <View style={styles.stack}>
    {providers.map((provider, index) => <CircleFill key={index} size={ringSize} fill={ring ?? colors.bg}
      style={index > 0 ? {marginLeft: -overlap} : undefined}>
      <Avatar provider={provider} size={size} />
    </CircleFill>)}
  </View>;
});

const styles = StyleSheet.create({
  // `zIndex: 0` gives each circle its own local stacking context on web so overlapping circles (AvatarStack) paint in sibling order.
  circle: {alignItems: 'center', justifyContent: 'center', zIndex: 0},
  circleBg: {zIndex: 0},
  circleFg: {position: 'relative', zIndex: 1, alignItems: 'center', justifyContent: 'center'},
  initials: {fontWeight: '600', letterSpacing: 0.3, textAlign: 'center', includeFontPadding: false},
  stack: {flexDirection: 'row', alignItems: 'center'},
});
