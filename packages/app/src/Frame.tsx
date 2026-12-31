import React, {useMemo} from 'react';
import {StyleSheet, View} from 'react-native';
import {pressConfirm, pressEscape, useConfirmActive, useEscapeActive} from './escape';
import {keyProps} from './host';
import {PortalHost} from './Portal';
import {themed} from './theme';

/** The window's background, where Escape/Enter land when nothing else has the focus, and the layer menus draw in. */
export function Frame({children}: {children: React.ReactNode}) {
  const styles = useStyles();
  const escapeActive = useEscapeActive();
  const confirmActive = useConfirmActive();
  const frameKeys = useMemo(() => {
    const wanted: string[] = [];
    if (escapeActive) wanted.push('Escape');
    if (confirmActive) wanted.push('Enter');
    // Bubble rather than capture on Windows so focused inputs (like the composer) receive Enter before the root view.
    return keyProps(wanted, ({key}) => (key === 'Escape' ? pressEscape() : pressConfirm()), {capture: false});
  }, [escapeActive, confirmActive]);
  return <View style={styles.root} {...frameKeys}>
    <PortalHost>{children}</PortalHost>
  </View>;
}

const useStyles = themed(colors => StyleSheet.create({root: {flex: 1, backgroundColor: colors.bg}}));
