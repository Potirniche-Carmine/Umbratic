import {requireNativeComponent, UIManager, type ViewProps} from 'react-native';
import {ios, macos, windows} from './host';

/** The app's own web view, showing `html` as a page: `native/shared/UMPageView.mm` on the Mac and the iPhone, and on Windows
 * `apps/windows/Umbratic/PageView.cpp`. Null where there is none, as on a Windows without the WebView2 Runtime. */
export const NativePage = (ios || macos || windows) && UIManager.hasViewManagerConfig('UmbraticPage')
  ? requireNativeComponent<ViewProps & {html: string}>('UmbraticPage') : null;
