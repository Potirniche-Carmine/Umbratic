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

/** True where Umbratic can update itself: the Mac app. */
export const selfUpdating = !!host?.appBuild;

const missing = () => Promise.reject(new Error('Updates come with the Mac app.'));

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

const never = () => () => undefined;
const no = () => false;

/** True while a downloaded update waits for a restart. Subscribing is what starts the checks. */
export function useUpdateReady(): boolean {
  return useSyncExternalStore(selfUpdating ? updates.subscribe : never, selfUpdating ? updates.isReady : no);
}
