import React, {createContext, useContext, useEffect, useMemo, type ReactNode} from 'react';
import {NativeModules, useColorScheme} from 'react-native';
import {darkColors, lightColors, type Colors} from './colors';
import type {Theme} from './protocol';

type Value = {colors: Colors; dark: boolean};
const ThemeContext = createContext<Value>({colors: lightColors, dark: false});

/** The colours of the theme on screen. */
export function useTheme(): Value {
  return useContext(ThemeContext);
}

/**
 * A component's styles for the theme on screen: `factory` runs once per palette, so switching back and forth costs
 * nothing after the first time.
 */
export function themed<T>(factory: (colors: Colors) => T): () => T {
  const made = new Map<Colors, T>();
  return () => {
    const {colors} = useTheme();
    let styles = made.get(colors);
    if (!styles) { styles = factory(colors); made.set(colors, styles); }
    return styles;
  };
}

type WindowModule = {setAppearance?: (theme: Theme) => void};

/** The light or dark colours, as the person chose in Settings; "system" follows the computer. */
export function ThemeProvider({theme, syncNative = true, children}: {theme: Theme; syncNative?: boolean; children: ReactNode}) {
  const scheme = useColorScheme();
  const dark = theme === 'dark' || (theme === 'system' && scheme === 'dark');
  // The desktop window draws its own chrome and backdrop: sync once the theme is known so startup never flickers.
  useEffect(() => {
    if (syncNative) (NativeModules.UmbraticWindow as WindowModule | undefined)?.setAppearance?.(theme);
  }, [theme, syncNative]);
  const value = useMemo(() => ({colors: dark ? darkColors : lightColors, dark}), [dark]);
  return <ThemeContext.Provider value={value}>{children}</ThemeContext.Provider>;
}
