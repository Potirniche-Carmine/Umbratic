import React, {useEffect, useRef, useSyncExternalStore, type ReactNode} from 'react';
import {AccessibilityInfo, Animated, Easing, type StyleProp, type ViewStyle} from 'react-native';
import {macos} from './host';

// Native driver is used on macOS only: web has no native driver, and React Native Windows (Paper) applies static
// `UIElement.TransformMatrix` on top of Composition `Translation`/`Scale`, which doubles animated transforms when
// views mount with a non-zero offset or re-render.
export const NATIVE_DRIVER = macos;
export const EASE_OUT = Easing.bezier(0.23, 1, 0.32, 1);
export const EASE_IN_OUT = Easing.bezier(0.77, 0, 0.175, 1);
export const DURATION = {press: 80, tip: 100, menu: 110, modal: 140, exit: 90, settings: 0, environment: 160} as const;
export const SPRING = {pressIn: 0.08, pressOut: 0.16, segment: 0.16, toggle: 0.16, popover: 0.13, modal: 0.16, swap: 0.28, lift: 0.26} as const;

// Whether the person asked their computer for less motion: asked once, and heard of when it changes.
let reduced = false;
const motionListeners = new Set<() => void>();
const notifyReduced = (value: boolean) => {
  if (reduced === value) return;
  reduced = value;
  motionListeners.forEach(listener => listener());
};
try {
  AccessibilityInfo.isReduceMotionEnabled().then(notifyReduced, () => undefined);
  AccessibilityInfo.addEventListener('reduceMotionChanged', notifyReduced);
} catch { /* A host that cannot say moves as usual. */ }

const subscribeReduced = (listener: () => void) => {
  motionListeners.add(listener);
  return () => { motionListeners.delete(listener); };
};
const getReduced = () => reduced;

/** Whether movement is to be left out, and only fades kept. */
export function reducedMotion(): boolean {
  return reduced;
}

/** Subscribes to the system's Reduce Motion preference so animated components react live. */
export function useReducedMotion(): boolean {
  return useSyncExternalStore(subscribeReduced, getReduced, getReduced);
}

/**
 * Moves a value to `toValue` as a critically damped spring that settles in about `response` seconds: it never
 * overshoots, and a new target takes over from wherever the value is, at the speed it has.
 */
export function spring(value: Animated.Value, toValue: number, response = 0.24, native = NATIVE_DRIVER): Animated.CompositeAnimation {
  const stiffness = (2 * Math.PI / response) ** 2;
  return Animated.spring(value, {toValue, stiffness, damping: 2 * Math.sqrt(stiffness), mass: 1, useNativeDriver: native});
}

/** A value that follows `target` on that spring: a control's answer to the pointer. Skips running a no-op spring on mount. */
export function useSpring(target: number, response = 0.24, native = NATIVE_DRIVER): Animated.Value {
  const reduce = useReducedMotion();
  const value = useRef(new Animated.Value(target)).current;
  const lastTarget = useRef(target);
  useEffect(() => {
    if (lastTarget.current === target) return;
    lastTarget.current = target;
    if (reduce) { value.setValue(target); return; }
    const moving = spring(value, target, response, native);
    moving.start();
    return () => moving.stop();
  }, [value, target, response, native, reduce]);
  return value;
}

/**
 * What opens over the window, as it opens: it fades in while growing its last few percent out of `origin`, the
 * corner nearest what was pressed, and optionally sliding `offsetY` points into place. With less motion asked for
 * it only fades; with `instant` it settles immediately at rest.
 */
export function Appear({origin, from = 0.96, offsetY = 0, response = SPRING.popover, instant, exiting, style, children, ...rest}: {
  origin: string; from?: number; offsetY?: number; response?: number; instant?: boolean; exiting?: boolean;
  style?: StyleProp<ViewStyle>; children: ReactNode;
} & Omit<React.ComponentProps<typeof Animated.View>, 'style'>) {
  const reduce = useReducedMotion();
  const shown = useRef(new Animated.Value(instant && !exiting ? 1 : 0)).current;
  useEffect(() => {
    if (exiting) {
      const closing = Animated.timing(shown, {
        toValue: 0,
        duration: DURATION.exit,
        easing: EASE_OUT,
        useNativeDriver: NATIVE_DRIVER,
      });
      closing.start();
      return () => closing.stop();
    }
    if (instant) {
      shown.setValue(1);
      return;
    }
    const opening = reduce
      ? Animated.timing(shown, {toValue: 1, duration: DURATION.menu, easing: EASE_OUT, useNativeDriver: NATIVE_DRIVER})
      : spring(shown, 1, response, NATIVE_DRIVER);
    opening.start();
    return () => opening.stop();
  }, [shown, instant, exiting, reduce, response]);
  if (instant && exiting === undefined) {
    return <Animated.View {...rest} style={[style, {transformOrigin: origin}]}>{children}</Animated.View>;
  }
  const scale = !reduce && from !== 1 ? shown.interpolate({inputRange: [0, 1], outputRange: [from, 1]}) : null;
  const translateY = !reduce && offsetY !== 0 ? shown.interpolate({inputRange: [0, 1], outputRange: [offsetY, 0]}) : null;
  const transform = [
    ...(scale ? [{scale}] : []),
    ...(translateY ? [{translateY}] : []),
  ];
  // The opacity is there well before the size is: what opened can be read at once.
  const opacity = shown.interpolate({inputRange: [0, 0.6], outputRange: [0, 1], extrapolate: 'clamp'});
  return <Animated.View {...rest} pointerEvents={exiting ? 'none' : rest.pointerEvents} style={[style, {opacity, ...(transform.length ? {transform} : null), transformOrigin: origin}]}>{children}</Animated.View>;
}

function ArriveAnimated({fills, children}: {fills?: boolean; children: ReactNode}) {
  const reduce = useReducedMotion();
  const shown = useRef(new Animated.Value(0)).current;
  useEffect(() => {
    // Drive arrival in JS so a ScrollView child can never be stranded at native opacity 0 if a native driver batch drops.
    const arriving = Animated.timing(shown, {toValue: 1, duration: DURATION.menu, easing: EASE_OUT, useNativeDriver: false});
    arriving.start(({finished}) => { if (!finished) shown.setValue(1); });
    return () => arriving.stop();
  }, [shown]);
  const rise = reduce ? 0 : shown.interpolate({inputRange: [0, 1], outputRange: [3, 0]});
  return <Animated.View style={[fills && {flex: 1, minHeight: 0}, reduce ? {opacity: shown} : {opacity: shown, transform: [{translateY: rise}]}]}>{children}</Animated.View>;
}

/** Something new in a list, or a page that takes another's place (`fills`), as it arrives: a short fade, rising a few points into its place. */
export function Arrive({fresh, fills, children}: {fresh: boolean; fills?: boolean; children: ReactNode}) {
  const moves = useRef(fresh).current;
  return moves ? <ArriveAnimated fills={fills}>{children}</ArriveAnimated> : <>{children}</>;
}

/** Opacity-only fade for modal backdrops: enters in 110ms and exits in 80ms on the compositor. */
export function FadeBackdrop({exiting, style, children, ...rest}: {
  exiting?: boolean; style?: StyleProp<ViewStyle>; children: ReactNode;
} & Omit<React.ComponentProps<typeof Animated.View>, 'style'>) {
  const opacity = useRef(new Animated.Value(0)).current;
  useEffect(() => {
    const fade = Animated.timing(opacity, {
      toValue: exiting ? 0 : 1,
      duration: exiting ? 80 : 110,
      easing: EASE_OUT,
      useNativeDriver: NATIVE_DRIVER,
    });
    fade.start();
    return () => fade.stop();
  }, [opacity, exiting]);
  return <Animated.View {...rest} pointerEvents={exiting ? 'none' : rest.pointerEvents} style={[style, {opacity}]}>{children}</Animated.View>;
}

/** Continuous 360° compositor rotation while `active`, settling cleanly to rest when stopped. */
export function Spin({active, children, style}: {active: boolean; children: ReactNode; style?: StyleProp<ViewStyle>}) {
  const reduce = useReducedMotion();
  const turn = useRef(new Animated.Value(0)).current;
  const startedAt = useRef<number | null>(null);
  useEffect(() => {
    if (reduce) {
      startedAt.current = null;
      turn.setValue(0);
      return;
    }
    if (active) {
      startedAt.current = Date.now();
      turn.setValue(0);
      const loop = Animated.loop(
        Animated.timing(turn, {toValue: 1, duration: 850, easing: Easing.linear, useNativeDriver: NATIVE_DRIVER}),
      );
      loop.start();
      return () => loop.stop();
    }
    if (startedAt.current === null) {
      turn.setValue(0);
      return;
    }
    const progress = ((Date.now() - startedAt.current) % 850) / 850;
    startedAt.current = null;
    if (progress <= 0.03 || progress >= 0.97) {
      turn.setValue(0);
      return;
    }
    const settle = Animated.timing(turn, {
      toValue: 1,
      duration: Math.max(80, Math.round((1 - progress) * 850)),
      easing: EASE_OUT,
      useNativeDriver: NATIVE_DRIVER,
    });
    settle.start(({finished}) => {
      if (finished) turn.setValue(0);
    });
    return () => settle.stop();
  }, [active, reduce, turn]);
  const rotate = reduce ? '0deg' : turn.interpolate({inputRange: [0, 1], outputRange: ['0deg', '360deg']});
  return <Animated.View style={[style, !reduce && {transform: [{rotate}]}]}>{children}</Animated.View>;
}
