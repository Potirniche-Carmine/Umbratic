import React, {useCallback, useEffect, useId, useMemo, useRef, useState, type ReactNode} from 'react';
import {Animated, Pressable, ScrollView, StyleSheet, View, type LayoutChangeEvent, type NativeScrollEvent, type NativeSyntheticEvent, type StyleProp, type ViewStyle} from 'react-native';
import Svg, {Defs, LinearGradient, Rect, Stop} from 'react-native-svg';
import {CircleFill} from './Avatar';
import {noFocusRing, noteScrolling} from './host';
import {Icon} from './Icon';
import {EASE_OUT, NATIVE_DRIVER, useReducedMotion} from './motion';
import {themed, useTheme} from './theme';

const ABOVE = 22;
const BELOW = 72;

/** The surface's colour thinning out to nothing over `height`, from the edge the content runs under. */
const Fade = React.memo(function Fade({colour, width, height, up}: {colour: string; width: number; height: number; up?: boolean}) {
  const id = `fade${useId().replace(/[^a-zA-Z0-9]/g, '')}`;
  if (width <= 0) return null;
  // Eased, so the content dissolves rather than meeting a visible band.
  const stops = [[0, 0], [0.3, 0.42], [0.6, 0.8], [1, 1]];
  return <Svg width={width} height={height}>
    <Defs>
      <LinearGradient id={id} x1="0" y1={up ? '1' : '0'} x2="0" y2={up ? '0' : '1'}>
        {stops.map(([at, solid]) => <Stop key={at} offset={at} stopColor={colour} stopOpacity={solid} />)}
      </LinearGradient>
    </Defs>
    <Rect x="0" y="0" width={width} height={height} fill={`url(#${id})`} />
  </Svg>;
});

/**
 * A scrolling column on a surface. Where there is more above or below, the content dissolves into the surface instead
 * of being cut by its edge, and a round button at the foot scrolls on: a page with `onward="page"`, to the end with
 * "end". With `follow` it keeps to the end as content arrives, as long as the person is there. All of it lies over
 * the content and moves nothing.
 */
export function FadingScroll({surface, onward, label, follow, startAtEnd, contentContainerStyle, children}: {
  surface: string; onward: 'page' | 'end'; label: string; follow?: boolean; startAtEnd?: boolean; contentContainerStyle?: StyleProp<ViewStyle>; children: ReactNode;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const reduced = useReducedMotion();
  const scroll = useRef<ScrollView>(null);
  const at = useRef({y: 0, height: 0, content: 0});
  const pinned = useRef(!!startAtEnd);
  const lastY = useRef(0);
  // Keep fade SVG width bucketed (560px covers the entire right-sidebar range) and clipped by `overflow: 'hidden'`
  // so resizing the panel never re-renders FadingScroll or reallocates Direct2D SVG surfaces on Windows.
  const [fadeWidth, setFadeWidth] = useState(560);
  const [more, setMore] = useState({above: false, below: false});
  const seenAbove = useRef(false);
  const seenBelow = useRef(false);
  if (more.above) seenAbove.current = true;
  if (more.below) seenBelow.current = true;
  const above = useRef(new Animated.Value(0)).current;
  const below = useRef(new Animated.Value(0)).current;
  const look = useCallback(() => {
    const {y, height, content} = at.current;
    const next = {above: y > 2, below: content - height - y > 2};
    setMore(now => (now.above === next.above && now.below === next.below ? now : next));
  }, []);
  useEffect(() => {
    if (!seenAbove.current) return;
    const anim = Animated.timing(above, {toValue: more.above ? 1 : 0, duration: 150, easing: EASE_OUT, useNativeDriver: NATIVE_DRIVER});
    anim.start();
    return () => anim.stop();
  }, [above, more.above]);
  useEffect(() => {
    if (!seenBelow.current) return;
    const anim = Animated.timing(below, {toValue: more.below ? 1 : 0, duration: 150, easing: EASE_OUT, useNativeDriver: NATIVE_DRIVER});
    anim.start();
    return () => anim.stop();
  }, [below, more.below]);
  const on = useCallback(() => {
    if (onward === 'end') {
      pinned.current = true;
      scroll.current?.scrollToEnd({animated: !reduced});
    } else {
      scroll.current?.scrollTo({y: at.current.y + Math.max(120, at.current.height - BELOW - 24), animated: !reduced});
    }
  }, [onward, reduced]);
  const onFrameLayout = useCallback((event: LayoutChangeEvent) => {
    const w = event.nativeEvent.layout.width;
    if (w <= 0) return;
    const bucket = Math.max(560, Math.ceil(w / 256) * 256);
    setFadeWidth(prev => (prev === bucket ? prev : bucket));
  }, []);
  const onScroll = useCallback((event: NativeSyntheticEvent<NativeScrollEvent>) => {
    const y = event.nativeEvent.contentOffset.y;
    if (Math.abs(y - lastY.current) > 1) noteScrolling();
    const {height, content} = at.current;
    if (content - height - y <= 28) pinned.current = true;
    else if (y < lastY.current - 2) pinned.current = false;
    lastY.current = y;
    at.current.y = y;
    look();
  }, [look]);
  const onScrollLayout = useCallback((event: LayoutChangeEvent) => {
    at.current.height = event.nativeEvent.layout.height;
    if (startAtEnd && pinned.current && at.current.content > at.current.height) {
      scroll.current?.scrollToEnd({animated: false});
    }
    look();
  }, [startAtEnd, look]);
  const onContentSizeChange = useCallback((_: number, content: number) => {
    const {y, height, content: before} = at.current;
    at.current.content = content;
    if ((startAtEnd && pinned.current && content > height) || (follow && content > before && before - height - y <= 24)) {
      scroll.current?.scrollToEnd({animated: false});
    }
    look();
  }, [startAtEnd, follow, look]);
  const innerStyle = useMemo(() => (contentContainerStyle ? [styles.inner, contentContainerStyle] : styles.inner), [styles.inner, contentContainerStyle]);
  return <View style={styles.frame} onLayout={onFrameLayout}>
    <ScrollView ref={scroll} horizontal={false} showsHorizontalScrollIndicator={false} {...noFocusRing} style={styles.scroll}
      contentContainerStyle={innerStyle} keyboardShouldPersistTaps="handled" scrollEventThrottle={32}
      onScroll={onScroll}
      onLayout={onScrollLayout}
      onContentSizeChange={onContentSizeChange}>
      {children}
    </ScrollView>
    {seenAbove.current ? <Animated.View pointerEvents="none" style={[styles.above, {opacity: above}]}><Fade colour={surface} width={fadeWidth} height={ABOVE} up /></Animated.View> : null}
    {seenBelow.current ? <>
      <Animated.View pointerEvents="none" style={[styles.below, {opacity: below}]}><Fade colour={surface} width={fadeWidth} height={BELOW} /></Animated.View>
      <Animated.View pointerEvents={more.below ? 'box-none' : 'none'}
        style={[styles.onward, reduced ? {opacity: below} : {opacity: below, transform: [{translateY: below.interpolate({inputRange: [0, 1], outputRange: [6, 0]})}]}]}>
        <Pressable {...noFocusRing} accessibilityRole="button" accessibilityLabel={label} onPress={on} focusable={more.below}
          style={({pressed}) => [styles.button, pressed && {opacity: 0.7}]}>
          <CircleFill size={30} fill={surface} stroke={colors.inputBorder} strokeWidth={1} contentStyle={{paddingTop: 1}}>
            <Icon name="chevronDown" color={colors.secondary} size={16} />
          </CircleFill>
        </Pressable>
      </Animated.View>
    </> : null}
  </View>;
}

const useStyles = themed(colors => StyleSheet.create({
  frame: {flex: 1, minWidth: 0, overflow: 'hidden'},
  scroll: {flex: 1, minWidth: 0},
  inner: {width: '100%', minWidth: 0},
  above: {position: 'absolute', top: 0, left: 0, right: 0, height: ABOVE, overflow: 'hidden'},
  below: {position: 'absolute', bottom: 0, left: 0, right: 0, height: BELOW, overflow: 'hidden'},
  onward: {position: 'absolute', bottom: 14, left: 0, right: 0, alignItems: 'center'},
  button: {width: 30, height: 30, alignItems: 'center', justifyContent: 'center',
    shadowColor: colors.shadow, shadowOpacity: 0.12, shadowRadius: 8, shadowOffset: {width: 0, height: 2}},
}));
