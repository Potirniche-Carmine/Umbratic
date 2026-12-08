import React, {createContext, useContext, useId, useLayoutEffect, useMemo, useRef, useState, type ReactNode} from 'react';
import {StyleSheet, View, useWindowDimensions} from 'react-native';
import {windows} from './host';

export type Viewport = {width: number; height: number; offsetX: number; offsetY: number};

type Layers = {set: (key: string, node: ReactNode | null) => void};
const PortalContext = createContext<Layers>({set: () => undefined});
const ViewportContext = createContext<Viewport>({width: 1028, height: 636, offsetX: 0, offsetY: 0});

/**
 * Live logical dimensions of the app window, measured from the root container's own layout rather than relying solely
 * on Dimensions (which reports 0x0 on Windows System XAML Islands until resized). Also carries the portal layer's
 * window offset so popovers anchored via `measureInWindow` land cleanly even with Windows' top resize band.
 */
export function useViewport(): Viewport {
  return useContext(ViewportContext);
}

/**
 * Where menus, popovers and dialogs draw: over the whole window, whatever part of the interface opened them, so a
 * popover from the composer is not clipped by it and a click anywhere outside reaches its backdrop.
 */
export function PortalHost({children}: {children: ReactNode}) {
  const win = useWindowDimensions();
  const root = useRef<View>(null);
  const [measured, setMeasured] = useState<{width: number; height: number}>({width: 0, height: 0});
  const [offset, setOffset] = useState<{x: number; y: number}>({x: 0, y: 0});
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
  const viewport = useMemo<Viewport>(() => ({
    width: measured.width > 0 ? measured.width : (win.width > 0 ? win.width : 1028),
    height: measured.height > 0 ? measured.height : (win.height > 0 ? win.height : 636),
    offsetX: offset.x,
    offsetY: offset.y,
  }), [measured.width, measured.height, win.width, win.height, offset.x, offset.y]);

  const onLayout = (event: {nativeEvent: {layout: {width: number; height: number}}}) => {
    const {width, height} = event.nativeEvent.layout;
    if (width > 0 && height > 0) {
      setMeasured(prev => (prev.width === width && prev.height === height ? prev : {width, height}));
    }
    // Only Windows has a top resize-band offset; on macOS and web the root view is always at (0, 0).
    if (windows) {
      root.current?.measureInWindow((x, y) => {
        if (Number.isFinite(x) && Number.isFinite(y)) {
          setOffset(prev => (prev.x === x && prev.y === y ? prev : {x, y}));
        }
      });
    }
  };

  return <ViewportContext.Provider value={viewport}>
    <PortalContext.Provider value={api}>
      <View ref={root} collapsable={false} style={styles.root} onLayout={onLayout}>
        {children}
        {layers.map(([key, node]) => <View key={key} style={StyleSheet.absoluteFill} pointerEvents="box-none">{node}</View>)}
      </View>
    </PortalContext.Provider>
  </ViewportContext.Provider>;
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
