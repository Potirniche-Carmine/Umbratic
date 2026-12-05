import {Clipboard, Linking, NativeModules, Platform} from 'react-native';

/** What the macOS host adds to React Native. In a browser it is absent and each call does nothing. */
type UmbraticWindow = {setDragRegion(x: number, y: number, width: number, height: number): void};
const window_ = NativeModules.UmbraticWindow as UmbraticWindow | undefined;

export const macos = Platform.OS === 'macos';
export const web = Platform.OS === 'web';

/** Room the title bar leaves at its left: the traffic lights macOS draws there, or a margin in a browser. */
export const TITLE_INSET = macos ? 78 : 16;

/** Tells the host which rectangle of the window drags it: the empty stretch of the title bar. */
export function setDragRegion(x: number, y: number, width: number, height: number) {
  window_?.setDragRegion(x, y, width, height);
}

export function copyText(text: string) {
  Clipboard.setString(text);
}

export function openLink(url: string) {
  Linking.openURL(url).catch(() => undefined);
}

export type KeyInfo = {key: string; shift: boolean};

/**
 * Props that hand a view the keys pressed while the focus is inside it. A browser passes every key down; macOS only
 * those named in `keyDownEvents`, and only without modifiers, so Shift-Enter still reaches a text field. The handler
 * returns true for a key it used, so a browser does nothing more with it.
 */
export function keyProps(keys: string[], handler: (key: KeyInfo) => boolean): object {
  if (macos) {
    return {
      keyDownEvents: keys.map(key => ({key})),
      onKeyDown: (event: {nativeEvent: {key: string; shiftKey?: boolean}}) => { handler({key: event.nativeEvent.key, shift: !!event.nativeEvent.shiftKey}); },
    };
  }
  if (web) {
    return {
      onKeyDown: (event: {key: string; shiftKey: boolean; preventDefault(): void; stopPropagation(): void}) => {
        if (keys.includes(event.key) && handler({key: event.key, shift: event.shiftKey})) { event.preventDefault(); event.stopPropagation(); }
      },
    };
  }
  return {};
}

/** The key a `TextInput`'s `onKeyPress` reports, with Shift where the platform says. */
export function pressedKey(event: {nativeEvent: {key: string; shiftKey?: boolean}}): KeyInfo {
  return {key: event.nativeEvent.key, shift: !!event.nativeEvent.shiftKey};
}

/** Props that call `handler` on a secondary click: the right button, or Control-click on a Mac. A browser reports it
 * as a context menu; macOS gives it no press, only the button of the touch that ends it. */
export function secondaryProps(handler: (() => void) | undefined): object {
  if (!handler) return {};
  if (web) return {onContextMenu: (event: {preventDefault(): void}) => { event.preventDefault(); handler(); }};
  if (macos) return {onTouchEnd: (event: {nativeEvent: {button?: number}}) => { if (event.nativeEvent.button === 2) handler(); }};
  return {};
}

/** Props that tell whether the pointer is over a view, its children included. Pressable's own hover leaves the view
 * when the pointer moves onto a button inside it in a browser; these do not. */
export function hoverProps(set: (hovered: boolean) => void): object {
  if (web) return {onPointerEnter: () => set(true), onPointerLeave: () => set(false)};
  if (macos) return {onMouseEnter: () => set(true), onMouseLeave: () => set(false)};
  return {};
}
