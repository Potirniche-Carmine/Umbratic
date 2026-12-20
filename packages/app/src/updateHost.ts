import {NativeModules} from 'react-native';
import {useSyncExternalStore} from 'react';
import {checkForUpdates, type AppBuild} from './updates';
import {createUpdateController, type NativeUpdateState} from './updateFlow';

/**
 * The Mac host's updater (`native/macos/UmbraticUpdate.mm`). It is handed a release's tag, never a URL: it builds the
 * download address itself, checks the archive, and swaps the app on restart. A browser has none: there Umbratic is
 * updated with the Mac app.
 */
type UpdateModule = {
  appBuild(): Promise<AppBuild>;
  prepareUpdate(tag: string): Promise<void>;
  updateState(): Promise<NativeUpdateState>;
  installUpdate(): Promise<void>;
  openUpdateRelease(tag: string, download: boolean): Promise<void>;
};
const host = NativeModules.UmbraticUpdate as UpdateModule | undefined;

/** True where Umbratic can update itself: the desktop apps for macOS and Windows. The Linux app has no updater and
 * checks for none: the install command or the AUR package updates it (README.md, "Install"). */
export const selfUpdating = !!host?.appBuild;

const missing = () => Promise.reject(new Error('Updates come with the desktop app.'));

/** The one update controller: the title bar's pill and Settings read the same. */
export const updates = createUpdateController({
  build: () => (host ? host.appBuild() : missing()),
  state: () => (host ? host.updateState() : missing()),
  prepare: tag => (host ? host.prepareUpdate(tag) : missing()),
  check: (build, signal) => checkForUpdates(build, {signal}),
  open: tag => (host ? host.openUpdateRelease(tag, false) : missing()),
});

/** Quits, swaps in the downloaded version and opens it again. */
export function installUpdate(): Promise<void> {
  return host ? host.installUpdate() : missing();
}

export type UpdateNotice = 'available' | 'ready' | null;

const never = () => () => undefined;
const none = (): UpdateNotice => null;
const notice = (): UpdateNotice => (updates.isReady() ? 'ready' : updates.hasUpdate() ? 'available' : null);

/** What the title bar says about updates: a newer version was found, or it is downloaded and waits for a restart.
 * Subscribing is what starts the checks. */
export function useUpdateNotice(): UpdateNotice {
  return useSyncExternalStore(selfUpdating ? updates.subscribe : never, selfUpdating ? notice : none);
}
