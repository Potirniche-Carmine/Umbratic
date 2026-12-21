import React, {useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {PanResponder, View, type LayoutChangeEvent, type StyleProp, type ViewStyle} from 'react-native';
import {useEscape} from './escape';
import {lockDragCursor} from './host';
import {DRAG_SLOP, dragOffset, dropIndex, moved, rowShift} from './reorder';

type Drag = {from: number; dy: number; off?: boolean};

/**
 * Rows of one height that the person drags up and down to put in order. A press that moves less than a few points is the
 * row's own click. While one is dragged it follows the pointer and the others make room; letting go drops it, Escape
 * or anything that takes the pointer away leaves the order as it was.
 */
export function DragList({keys, gap = 0, lifted, onReorder, children}: {
  keys: string[]; gap?: number;
  /** How the row being dragged stands out over the others. */
  lifted: ViewStyle;
  /** Absent where the order cannot be changed. */
  onReorder?: (keys: string[]) => void;
  children: (index: number) => React.ReactNode;
}) {
  // `off`: called off, and only waiting for the pointer to be let go.
  const [drag, setDrag] = useState<Drag | null>(null);
  const dragRef = useRef(drag);
  const height = useRef(0);
  const list = keys.join('\n');
  const latest = useRef({keys, onReorder});
  latest.current = {keys, onReorder};

  const put = useCallback((next: Drag | null) => {
    dragRef.current = next;
    setDrag(next);
  }, []);
  const cancel = useCallback(() => {
    const now = dragRef.current;
    if (now && !now.off) { lockDragCursor(null); put({...now, off: true}); }
  }, [put]);
  useEscape(cancel, !!drag && !drag.off);
  // A row that came or went under the pointer ends the drag.
  useEffect(() => cancel, [list, cancel]);

  // The row the pointer went down on. The list takes the gesture, not the row: a quick pointer has left its row by the
  // first move, and the row would no longer be asked.
  const pressed = useRef(0);
  // How far the pointer had gone when the row was taken: the gesture counts again from there.
  const taken = useRef(0);
  const gapRef = useRef(gap);
  gapRef.current = gap;
  const responder = useMemo(() => {
    const wants = (dy: number) => {
      const {keys: all, onReorder: reorder} = latest.current;
      if (!reorder || all.length < 2 || Math.abs(dy) <= DRAG_SLOP) return false;
      taken.current = dy;
      return true;
    };
    const move = (dy: number) => {
      const now = dragRef.current;
      if (now && !now.off && now.dy !== dy) put({from: now.from, dy});
    };
    const end = (drop: boolean) => {
      const now = dragRef.current;
      if (!now) return;
      lockDragCursor(null);
      put(null);
      if (!drop || now.off) return;
      const {keys: all, onReorder: reorder} = latest.current;
      const to = dropIndex(now.from, now.dy, height.current + gapRef.current, all.length);
      if (to !== now.from) reorder?.(moved(all, now.from, to));
    };
    return PanResponder.create({
      onMoveShouldSetPanResponder: (_, gesture) => wants(gesture.dy),
      onMoveShouldSetPanResponderCapture: (_, gesture) => wants(gesture.dy),
      onPanResponderTerminationRequest: () => false,
      onPanResponderGrant: () => {
        lockDragCursor('default');
        put({from: pressed.current, dy: taken.current});
      },
      onPanResponderMove: (_, gesture) => move(taken.current + gesture.dy),
      onPanResponderRelease: () => end(true),
      onPanResponderTerminate: () => end(false),
    });
  }, [put]);

  const onLayout = useCallback((event: LayoutChangeEvent) => { height.current = event.nativeEvent.layout.height; }, []);
  const pitch = height.current + gap;
  const shown = drag && !drag.off ? drag : null;
  const to = shown ? dropIndex(shown.from, shown.dy, pitch, keys.length) : 0;
  useEffect(() => () => { if (dragRef.current) lockDragCursor(null); }, []);

  return <View {...responder.panHandlers} collapsable={false} style={{gap}}>
    {keys.map((key, index) => {
      const held = drag?.from === index;
      const offset = !shown ? 0 : held ? dragOffset(index, shown.dy, pitch, keys.length) : rowShift(index, shown.from, to, pitch);
      // While held, what is in the row takes no pointer: on web a press is the browser's click, which would otherwise
      // follow the drag and open the row, or take it off.
      return <View key={key} collapsable={false} onLayout={onLayout}
        onStartShouldSetResponderCapture={() => { pressed.current = index; return false; }}
        style={[offset ? {transform: [{translateY: offset}]} : null, held && !drag.off && lifted]}>
        <View pointerEvents={held ? 'none' : undefined}>{children(index)}</View>
      </View>;
    })}
  </View>;
}
