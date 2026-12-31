import React, {useEffect, useRef} from 'react';
import {Animated, StyleSheet, Text, View} from 'react-native';
import Svg, {Circle} from 'react-native-svg';
import {Button} from './controls';
import {EASE_OUT, NATIVE_DRIVER, Spin} from './motion';
import {themed, useTheme} from './theme';

const SPINNER_SIZE = 24;
const SPINNER_STROKE = 2.25;
const SPINNER_RADIUS = (SPINNER_SIZE - SPINNER_STROKE) / 2;
const SPINNER_AROUND = 2 * Math.PI * SPINNER_RADIUS;

/** One line in the middle of an empty screen, with why and what to do about it. */
export function Centered({children, detail, action}: {children?: string; detail?: string; action?: React.ReactNode}) {
  const styles = useStyles();
  return <View style={styles.centered}>
    {children ? <Text style={styles.quiet}>{children}</Text> : null}
    {detail ? <Text selectable style={styles.detail}>{detail}</Text> : null}
    {action}
  </View>;
}

/** Shown while the window waits for an engine's first snapshot: a clean arc spinner, optionally naming the computer. */
export function LoadingSpinner({label, text}: {label: string; text?: string}) {
  const {colors} = useTheme(); const styles = useStyles();
  const opacity = useRef(new Animated.Value(0)).current;
  useEffect(() => {
    const fade = Animated.timing(opacity, {toValue: 1, duration: 160, easing: EASE_OUT, useNativeDriver: NATIVE_DRIVER});
    fade.start();
    return () => fade.stop();
  }, [opacity]);
  return <View style={styles.centered} accessibilityRole="progressbar" accessibilityLabel={label}>
    <Animated.View style={[styles.spinnerWrap, {opacity}]}>
      <Spin active style={styles.spinner}>
        <Svg width={SPINNER_SIZE} height={SPINNER_SIZE}>
          <Circle cx={SPINNER_SIZE / 2} cy={SPINNER_SIZE / 2} r={SPINNER_RADIUS} stroke={colors.hairline} strokeWidth={SPINNER_STROKE} fill="none" />
          <Circle cx={SPINNER_SIZE / 2} cy={SPINNER_SIZE / 2} r={SPINNER_RADIUS} stroke={colors.secondary} strokeWidth={SPINNER_STROKE}
            fill="none" strokeLinecap="round" strokeDasharray={`${SPINNER_AROUND * 0.28} ${SPINNER_AROUND}`} />
        </Svg>
      </Spin>
      {text ? <Text style={styles.quiet}>{text}</Text> : null}
    </Animated.View>
  </View>;
}

/** Keeps a fault in drawing the interface from leaving an empty window: it says so, and **Reload** draws it afresh. */
export class Guard extends React.Component<{children: React.ReactNode}, {failed: boolean}> {
  state = {failed: false};
  static getDerivedStateFromError() { return {failed: true}; }
  render() {
    return this.state.failed ? <Failed onReload={() => this.setState({failed: false})} /> : this.props.children;
  }
}

function Failed({onReload}: {onReload: () => void}) {
  const styles = useStyles();
  return <View style={[styles.window, styles.centered]}>
    <Text style={styles.quiet}>Something went wrong.</Text>
    <Button label="Reload" onPress={onReload} />
  </View>;
}

const useStyles = themed(colors => StyleSheet.create({
  window: {backgroundColor: colors.bg},
  centered: {flex: 1, alignItems: 'center', justifyContent: 'center', padding: 24, gap: 8},
  // Why the engine did not start, in the host's words: small, and no wider than a paragraph.
  detail: {maxWidth: 520, fontSize: 12, lineHeight: 17, color: colors.muted, textAlign: 'center'},
  spinnerWrap: {alignItems: 'center', gap: 12},
  spinner: {width: SPINNER_SIZE, height: SPINNER_SIZE, alignItems: 'center', justifyContent: 'center'},
  quiet: {fontSize: 15, color: colors.muted, textAlign: 'center'},
}));
