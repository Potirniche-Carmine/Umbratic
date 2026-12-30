import React, {createContext, useContext, useId, useLayoutEffect, useMemo, useState, type ReactNode, type RefObject} from 'react';
import {StyleSheet, View, useWindowDimensions} from 'react-native';

export type Viewport = {width: number; height: number};
export type Rect = {
  x: number; y: number; width: number; height: number;
  /** The pointer's place at a secondary click, not a view's: a menu anchored to it opens right there. */
  pointed?: boolean;
};

type Layers = {
  set: (key: string, node: ReactNode | null) => void;
  subscribe: (listener: () => void) => () => void;
  list: () => [string, ReactNode][];
};
const PortalContext = createContext<Layers>({set: () => undefined, subscribe: () => () => undefined, list: () => []});
const ViewportContext = createContext<Viewport>({width: 1028, height: 636});

function setLayerNode(node: View | null) {
  layer = node;
}

/**
 * Live logical dimensions of the app window, measured from the root container's own layout rather than relying solely
 * on Dimensions (which reports 0x0 on Windows System XAML Islands until resized).
 */
export function useViewport(): Viewport {
  return useContext(ViewportContext);
}

/** Renders open portal layers independently so opening/closing a menu never reconciles the app tree. */
function PortalLayers({store}: {store: Layers}) {
  const [, setTick] = useState(0);
  useLayoutEffect(() => store.subscribe(() => setTick(t => t + 1)), [store]);
  const layers = store.list();
  if (!layers.length) return null;
  return <>{layers.map(([key, node]) => <View key={key} style={StyleSheet.absoluteFill} pointerEvents="box-none">{node}</View>)}</>;
}

/**
 * Where menus, popovers and dialogs draw: over the whole window, whatever part of the interface opened them, so a
 * popover from the composer is not clipped by it and a click anywhere outside reaches its backdrop.
 */
export function PortalHost({children}: {children: ReactNode}) {
  const win = useWindowDimensions();
  const [measured, setMeasured] = useState<{width: number; height: number}>({width: 0, height: 0});
  const [api] = useState<Layers>(() => {
    let entries: [string, ReactNode][] = [];
    const listeners = new Set<() => void>();
    const emit = () => { for (const listener of listeners) listener(); };
    return {
      set: (key, node) => {
        const at = entries.findIndex(([item]) => item === key);
        if (node === null) {
          if (at < 0) return;
          entries = entries.filter(([item]) => item !== key);
          emit();
          return;
        }
        if (at >= 0 && Object.is(entries[at][1], node)) return;
        if (at < 0) entries = [...entries, [key, node]];
        else {
          const next = [...entries];
          next[at] = [key, node];
          entries = next;
        }
        emit();
      },
      subscribe: listener => {
        listeners.add(listener);
        return () => { listeners.delete(listener); };
      },
      list: () => entries,
    };
  });
  const viewport = useMemo<Viewport>(() => ({
    width: measured.width > 0 ? measured.width : (win.width > 0 ? win.width : 1028),
    height: measured.height > 0 ? measured.height : (win.height > 0 ? win.height : 636),
  }), [measured.width, measured.height, win.width, win.height]);

  const onLayout = (event: {nativeEvent: {layout: {width: number; height: number}}}) => {
    const {width, height} = event.nativeEvent.layout;
    if (width > 0 && height > 0) {
      setMeasured(prev => (prev.width === width && prev.height === height ? prev : {width, height}));
    }
  };

  return <ViewportContext.Provider value={viewport}>
    <PortalContext.Provider value={api}>
      <View ref={setLayerNode} collapsable={false} style={styles.root} onLayout={onLayout}>
        {children}
        <PortalLayers store={api} />
      </View>
    </PortalContext.Provider>
  </ViewportContext.Provider>;
}

/** The top layer, which the one PortalHost of the app draws, for `measure` to place an anchor in. */
let layer: View | null = null;

function inWindow(node: View | null): Promise<Rect> {
  return new Promise(resolve => {
    const target = node as (View & {measureInWindow?: (cb: (x: number, y: number, w: number, h: number) => void) => void}) | null;
    if (!target || typeof target.measureInWindow !== 'function') { resolve({x: 0, y: 0, width: 0, height: 0}); return; }
    target.measureInWindow((x, y, width, height) => resolve({
      x: Number.isFinite(x) ? x : 0,
      y: Number.isFinite(y) ? y : 0,
      width: Number.isFinite(width) ? width : 0,
      height: Number.isFinite(height) ? height : 0,
    }));
  });
}

/**
 * Where a view is in the top layer, for a popover to open beside it. Both are measured now, so the answer holds
 * wherever the layer sits: below Windows' top resize band, or on a web page scrolled since the app was laid out.
 */
export function measure(ref: RefObject<View | null>): Promise<Rect> {
  return Promise.all([inWindow(ref.current), inWindow(layer)]).then(([rect, origin]) => (
    {x: rect.x - origin.x, y: rect.y - origin.y, width: rect.width, height: rect.height}));
}

/** A place in the window (`pressedAt`) as an anchor in the top layer: where the pointer was at a secondary click, for
 * a menu to open right there. */
export function pointed(at: {x: number; y: number}): Promise<Rect> {
  return inWindow(layer).then(origin => ({x: at.x - origin.x, y: at.y - origin.y, width: 0, height: 0, pointed: true}));
}

/** The anchor of a row's menu, `width` wide: under the row with its right edge at the row's, or where the pointer was
 * when a secondary click there opened it. */
export function rowMenu(anchor: Rect, width: number, height: number = anchor.height): Rect {
  return anchor.pointed ? anchor : {x: anchor.x + anchor.width - width, y: anchor.y, width, height};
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
