import React, {createContext, useCallback, useContext, useEffect, useId, useLayoutEffect, useMemo, useState, useSyncExternalStore, type ReactNode, type RefObject} from 'react';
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
const noop = () => { /* empty */ };
const PortalContext = createContext<Layers>({set: noop, subscribe: () => noop, list: () => []});
const ViewportContext = createContext<Viewport>({width: 1028, height: 636});

/** The top layer, which the one PortalHost of the app draws, for `measure` to place an anchor in. */
let layer: View | null = null;
let layerOrigin: {x: number; y: number} | null = null;

function setLayerNode(node: View | null) {
  if (layer !== node) layerOrigin = null;
  layer = node;
}

export const useViewport = (): Viewport => useContext(ViewportContext);

/** Renders open portal layers independently so opening/closing a menu never reconciles the app tree. */
function PortalLayers({store}: {store: Layers}) {
  const layers = useSyncExternalStore(store.subscribe, store.list, store.list);
  if (!layers.length) return null;
  return <>{layers.map(([key, node]) => <View key={key} style={StyleSheet.absoluteFill} pointerEvents="box-none">{node}</View>)}</>;
}

export function PortalHost({children}: {children: ReactNode}) {
  const win = useWindowDimensions();
  const [measured, setMeasured] = useState({width: 0, height: 0});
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
        if (at >= 0 && Object.is(entries[at]?.[1], node)) return;
        entries = at < 0 ? [...entries, [key, node]] : entries.map((e, i) => (i === at ? [key, node] : e));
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
    width: measured.width || win.width || 1028,
    height: measured.height || win.height || 636,
  }), [measured.width, measured.height, win.width, win.height]);

  const updateOrigin = useCallback(() => {
    if (!layer) {
      layerOrigin = null;
      return;
    }
    void inWindow(layer).then(rect => { layerOrigin = {x: rect.x, y: rect.y}; });
  }, []);

  useEffect(() => {
    updateOrigin();
    return () => { layerOrigin = null; };
  }, [win.width, win.height, updateOrigin]);

  const onLayout = (event: {nativeEvent: {layout: {width: number; height: number}}}) => {
    const {width, height} = event.nativeEvent.layout;
    if (width > 0 && height > 0) setMeasured(prev => (prev.width === width && prev.height === height ? prev : {width, height}));
    updateOrigin();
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

function inWindow(node: View | null): Promise<Rect> {
  return new Promise(resolve => {
    if (!node || typeof node.measureInWindow !== 'function') {
      resolve({x: 0, y: 0, width: 0, height: 0});
      return;
    }
    node.measureInWindow((x, y, width, height) => resolve({
      x: Number.isFinite(x) ? x : 0, y: Number.isFinite(y) ? y : 0,
      width: Number.isFinite(width) ? width : 0, height: Number.isFinite(height) ? height : 0,
    }));
  });
}

async function originOf(): Promise<{x: number; y: number}> {
  if (layerOrigin) return layerOrigin;
  const origin = await inWindow(layer);
  if (layer) layerOrigin = {x: origin.x, y: origin.y};
  return origin;
}

export async function measure(ref: RefObject<View | null>): Promise<Rect> {
  const [rect, origin] = await Promise.all([inWindow(ref.current), originOf()]);
  return {x: rect.x - origin.x, y: rect.y - origin.y, width: rect.width, height: rect.height};
}

/** A place in the window (`pressedAt`) as an anchor in the top layer: where the pointer was at a secondary click, for
 * a menu to open right there. */
export async function pointed(at: {x: number; y: number}): Promise<Rect> {
  const origin = await originOf();
  return {x: at.x - origin.x, y: at.y - origin.y, width: 0, height: 0, pointed: true};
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
