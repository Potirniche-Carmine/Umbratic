import React, {memo, useState} from 'react';
import {Image, StyleSheet, View} from 'react-native';
import {Icon} from './Icon';
import type {AskApp} from './protocol';
import {themed, useTheme} from './theme';

/** An app's own icon; a plain one where it has none, or this device cannot draw it. */
export const AppIcon = memo(function AppIcon({app, size}: {app: AskApp; size: number}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const [failed, setFailed] = useState(false);
  const box = {width: size, height: size};
  if (app.icon && !failed) return <Image source={{uri: app.icon}} accessible={false} resizeMode="contain" onError={() => setFailed(true)} style={box} />;
  return <View style={[styles.plain, box, {borderRadius: size / 4}]}><Icon name="monitor" color={colors.secondary} size={size / 2} /></View>;
});

const useStyles = themed(colors => StyleSheet.create({
  plain: {alignItems: 'center', justifyContent: 'center', backgroundColor: colors.fill},
}));
