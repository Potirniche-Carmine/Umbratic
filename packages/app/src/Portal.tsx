import React, {createContext, useContext, useId, useLayoutEffect, useState, type ReactNode} from 'react';
import {StyleSheet, View} from 'react-native';

type Layers = {set: (key: string, node: ReactNode | null) => void};
const PortalContext = createContext<Layers>({set: () => undefined});

/**
 * Where menus, popovers and dialogs draw: over the whole window, whatever part of the interface opened them, so a
 * popover from the composer is not clipped by it and a click anywhere outside reaches its backdrop.
 */
export function PortalHost({children}: {children: ReactNode}) {
  const [layers, setLayers] = useState<[string, ReactNode][]>([]);
  const [api] = useState<Layers>(() => ({
    set: (key, node) => setLayers(list => {
      const at = list.findIndex(([item]) => item === key);
      if (node === null) return at < 0 ? list : list.filter(([item]) => item !== key);
      if (at >= 0 && Object.is(list[at][1], node)) return list;
      if (at < 0) return [...list, [key, node]];
      const next = [...list];
      next[at] = [key, node];
      return next;
    }),
  }));
  return <PortalContext.Provider value={api}>
    <View style={styles.root}>
      {children}
      {layers.map(([key, node]) => <View key={key} style={StyleSheet.absoluteFill} pointerEvents="box-none">{node}</View>)}
    </View>
  </PortalContext.Provider>;
}

/** Draws `children` in the window's top layer, in the order the portals opened. Handed over in a layout effect, so
 * the top layer draws in the same pass as the opener: a text field in it keeps every key typed fast. */
export function Portal({children}: {children: ReactNode}) {
  const key = useId();
  const {set} = useContext(PortalContext);
  useLayoutEffect(() => { set(key, children); }, [key, children, set]);
  useLayoutEffect(() => () => set(key, null), [key, set]);
  return null;
}

const styles = StyleSheet.create({root: {flex: 1}});
