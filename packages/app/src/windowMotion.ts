import {useEffect, useLayoutEffect, useMemo, useRef, useState} from 'react';
import {Animated} from 'react-native';
import {DURATION, EASE_OUT, NATIVE_DRIVER, reducedMotion, useReducedMotion} from './motion';

const REDUCED_MS = 120;

/** Eases in the first screen of each computer switched to, from before it is painted, and again when a computer that
 * had nothing to show yet has. Launch, and a link that comes back, stay as they are. */
export function useArriving(envKey: string, ready: boolean) {
  const value = useRef(new Animated.Value(1)).current;
  const last = useRef({envKey, awaited: false});
  useLayoutEffect(() => {
    const switched = last.current.envKey !== envKey;
    const arrives = switched || (last.current.awaited && ready);
    if (arrives) last.current = {envKey, awaited: switched && !ready};
    if (!arrives || reducedMotion()) return;
    value.setValue(0);
    const ease = Animated.timing(value, {toValue: 1, duration: DURATION.environment, easing: EASE_OUT, useNativeDriver: NATIVE_DRIVER});
    ease.start();
    return () => { ease.stop(); value.setValue(1); };
  }, [envKey, ready, value]);
  return useMemo(() => ({
    screen: {opacity: value, transform: [{translateY: value.interpolate({inputRange: [0, 1], outputRange: [4, 0]})}]},
    lists: {opacity: value},
  }), [value]);
}

/** The style of what fades over the window while `open`; null once it is gone. */
export function useFade(open: boolean) {
  const reduce = useReducedMotion();
  const eased = open ? DURATION.settings : DURATION.exit;
  const duration = reduce ? REDUCED_MS : eased;
  const [present, setPresent] = useState(open);
  if (open && !present) setPresent(true);
  const progress = useRef(new Animated.Value(open ? 1 : 0)).current;
  useEffect(() => {
    const fade = Animated.timing(progress, {toValue: open ? 1 : 0, duration, easing: EASE_OUT, useNativeDriver: NATIVE_DRIVER});
    fade.start();
    // By the clock: a window out of sight may never say that an animation ended.
    const gone = open ? undefined : setTimeout(() => setPresent(false), 150);
    return () => { fade.stop(); clearTimeout(gone); };
  }, [open, duration, progress]);
  const style = useMemo(() => (reduce || !NATIVE_DRIVER ? {opacity: progress} : {
    opacity: progress,
    transform: [
      {scale: progress.interpolate({inputRange: [0, 1], outputRange: [0.988, 1]})},
      {translateY: progress.interpolate({inputRange: [0, 1], outputRange: [6, 0]})},
    ],
  }), [progress, reduce]);
  return present ? style : null;
}
