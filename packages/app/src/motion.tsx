import React, {useEffect, useRef, type ReactNode} from 'react';
import {AccessibilityInfo, Animated, type StyleProp, type ViewStyle} from 'react-native';

// Whether the person asked their computer for less motion: asked once, and heard of when it changes.
let reduced = false;
try {
  AccessibilityInfo.isReduceMotionEnabled().then(value => { reduced = value; }, () => undefined);
  AccessibilityInfo.addEventListener('reduceMotionChanged', value => { reduced = value; });
} catch { /* A host that cannot say moves as usual. */ }

/** Whether movement is to be left out, and only fades kept. */
export function reducedMotion(): boolean {
  return reduced;
}

/**
 * Moves a value to `toValue` as a critically damped spring that settles in about `response` seconds: it never
 * overshoots, and a new target takes over from wherever the value is, at the speed it has.
 */
export function spring(value: Animated.Value, toValue: number, response = 0.3): Animated.CompositeAnimation {
  const stiffness = (2 * Math.PI / response) ** 2;
  return Animated.spring(value, {toValue, stiffness, damping: 2 * Math.sqrt(stiffness), mass: 1, useNativeDriver: false});
}

/** A value that follows `target` on that spring: a control's answer to the pointer. */
export function useSpring(target: number, response = 0.3): Animated.Value {
  const value = useRef(new Animated.Value(target)).current;
  useEffect(() => {
    if (reduced) { value.setValue(target); return; }
    const moving = spring(value, target, response);
    moving.start();
    return () => moving.stop();
  }, [value, target, response]);
  return value;
}

/**
 * What opens over the window, as it opens: it fades in while growing its last few percent out of `origin`, the
 * corner nearest what was pressed. With less motion asked for it only fades.
 */
export function Appear({origin, from = 0.96, style, children, ...rest}: {
  origin: string; from?: number; style?: StyleProp<ViewStyle>; children: ReactNode;
} & Omit<React.ComponentProps<typeof Animated.View>, 'style'>) {
  const shown = useRef(new Animated.Value(0)).current;
  useEffect(() => {
    const opening = reduced ? Animated.timing(shown, {toValue: 1, duration: 120, useNativeDriver: false}) : spring(shown, 1, 0.22);
    opening.start();
    return () => opening.stop();
  }, [shown]);
  const scale = reduced ? 1 : shown.interpolate({inputRange: [0, 1], outputRange: [from, 1]});
  // The opacity is there well before the size is: what opened can be read at once.
  const opacity = shown.interpolate({inputRange: [0, 0.6], outputRange: [0, 1], extrapolate: 'clamp'});
  return <Animated.View {...rest} style={[style, {opacity, transform: [{scale}], transformOrigin: origin}]}>{children}</Animated.View>;
}

/** Something new in a list, as it arrives: a short fade, rising a few points into its place. */
export function Arrive({fresh, children}: {fresh: boolean; children: ReactNode}) {
  const moves = useRef(fresh).current;
  const shown = useRef(new Animated.Value(moves ? 0 : 1)).current;
  useEffect(() => {
    if (!moves) return;
    const arriving = Animated.timing(shown, {toValue: 1, duration: 180, useNativeDriver: false});
    arriving.start();
    return () => arriving.stop();
  }, [moves, shown]);
  if (!moves) return <>{children}</>;
  const rise = reduced ? 0 : shown.interpolate({inputRange: [0, 1], outputRange: [5, 0]});
  return <Animated.View style={{opacity: shown, transform: [{translateY: rise}]}}>{children}</Animated.View>;
}
