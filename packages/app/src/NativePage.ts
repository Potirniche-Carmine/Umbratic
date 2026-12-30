import {requireNativeComponent, UIManager, type ViewProps} from 'react-native';
import {macos, windows} from './host';

/** The desktop app's own web view, showing `html` as a page: `native/macos/UMPageView.mm` on the Mac, and on Windows
 * `apps/windows/Umbratic/PageView.cpp`. Null where there is none, as on a Windows without the WebView2 Runtime. */
export const NativePage = (macos || windows) && UIManager.hasViewManagerConfig('UmbraticPage')
  ? requireNativeComponent<ViewProps & {html: string}>('UmbraticPage') : null;
