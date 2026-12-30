import {requireNativeComponent, UIManager, type ViewProps} from 'react-native';
import {macos} from './host';

/** The Mac app's own web view (`native/macos/UMPageView.mm`), showing `html` as a page. Null where there is none. */
export const NativePage = macos && UIManager.hasViewManagerConfig('UmbraticPage')
  ? requireNativeComponent<ViewProps & {html: string}>('UmbraticPage') : null;
