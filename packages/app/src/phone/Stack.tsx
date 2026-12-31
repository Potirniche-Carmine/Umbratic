import React, {createContext, useCallback, useContext, useLayoutEffect, useMemo, useRef, type ReactNode} from 'react';
import {Animated, Easing, PanResponder, StyleSheet, View, useWindowDimensions} from 'react-native';
import {useReducedMotion} from '../motion';
import {themed} from '../theme';

const BackContext = createContext<() => void>(() => {});
/** Goes back one screen, sliding the one on top away as iOS does. */
export const useBack = () => useContext(BackContext);
/** How far in from the left edge a swipe back may start. */
const EDGE = 24;

export function Stack({screens, onPop}: {screens: {key: string; node: ReactNode}[]; onPop: () => void}) {
  const styles = useStyles();
  const {width} = useWindowDimensions();
  const reduce = useReducedMotion();
  const x = useRef(new Animated.Value(0)).current;
  const count = screens.length;
  const before = useRef(count);
  const popping = useRef(false);

  useLayoutEffect(() => {
    if (count > before.current && !reduce) {
      x.setValue(width);
      Animated.timing(x, {toValue: 0, duration: 320, easing: Easing.out(Easing.cubic), useNativeDriver: true}).start();
    } else {
      x.setValue(0);
    }
    before.current = count;
    popping.current = false;
  }, [count, width, reduce, x]);

  const pop = useCallback((velocity = 0) => {
    if (count < 2 || popping.current) return;
    popping.current = true;
    if (reduce) {
      onPop();
      return;
    }
    Animated.timing(x, {toValue: width, duration: velocity > 1 ? 180 : 260, easing: Easing.out(Easing.cubic), useNativeDriver: true})
      .start(({finished}) => { if (finished) onPop(); else popping.current = false; });
  }, [count, reduce, onPop, width, x]);

  const pan = useMemo(() => PanResponder.create({
    onStartShouldSetPanResponder: () => false,
    onMoveShouldSetPanResponder: (_event, g) => g.dx > 6 && Math.abs(g.dx) > Math.abs(g.dy) * 1.5,
    onPanResponderMove: (_event, g) => x.setValue(Math.max(0, g.dx)),
    onPanResponderRelease: (_event, g) => {
      if (g.dx > width * 0.35 || g.vx > 0.5) pop(g.vx);
      else Animated.spring(x, {toValue: 0, useNativeDriver: true, bounciness: 0, speed: 18}).start();
    },
    onPanResponderTerminate: () => Animated.spring(x, {toValue: 0, useNativeDriver: true, bounciness: 0, speed: 18}).start(),
  }), [pop, width, x]);

  const top = screens.at(-1);
  const under = count > 1 ? screens.at(-2) : null;
  const underX = x.interpolate({inputRange: [0, width], outputRange: [-width * 0.3, 0], extrapolate: 'clamp'});
  const shade = x.interpolate({inputRange: [0, width], outputRange: [1, 0], extrapolate: 'clamp'});
  return <BackContext.Provider value={pop}>
    <View style={styles.root}>
      {under && <Animated.View key={under.key} style={[styles.screen, {transform: [{translateX: underX}]}]}
        importantForAccessibility="no-hide-descendants" accessibilityElementsHidden>
        {under.node}
        <Animated.View pointerEvents="none" style={[styles.shade, {opacity: shade}]} />
      </Animated.View>}
      {top && <Animated.View key={top.key} style={[styles.screen, styles.top, {transform: [{translateX: x}]}]}>
        {top.node}
        {under && <View style={styles.edge} {...pan.panHandlers} />}
      </Animated.View>}
    </View>
  </BackContext.Provider>;
}

const useStyles = themed(colors => StyleSheet.create({
  root: {flex: 1, backgroundColor: colors.bg, overflow: 'hidden'},
  screen: {...StyleSheet.absoluteFillObject, backgroundColor: colors.bg},
  top: {shadowColor: colors.shadow, shadowOpacity: 0.12, shadowRadius: 12, shadowOffset: {width: -2, height: 0}},
  shade: {...StyleSheet.absoluteFillObject, backgroundColor: colors.backdrop},
  edge: {position: 'absolute', left: 0, top: 0, bottom: 0, width: EDGE},
}));
