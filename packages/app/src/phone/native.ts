import {NativeModules, requireNativeComponent, type ViewProps} from 'react-native';
import type {NativeNoticeStatus} from '../native';
import type {ImageAttachment} from '../protocol';
import {setRandomSource} from '../remote/random';
import {nativeRandom} from '../remote/systemRandom';

const random = NativeModules.UmbraticRandom;
const keychain = NativeModules.UmbraticKeychain;
const photos = NativeModules.UmbraticPhotos;
const scanner = NativeModules.UmbraticScanner;
const audio = NativeModules.UmbraticAudio;
const prefs = NativeModules.UmbraticPreferences;
const notifications = NativeModules.UmbraticNotifications;

/** Whether the person let Umbratic notify: `undetermined` until they were asked. */
export type NoticeStatus = NativeNoticeStatus;
/** This iPhone's name, as the computer lists it. */
export const deviceName = keychain?.deviceName ?? 'iPhone';
/** A build for the iOS Simulator: no camera, and maybe no Face ID. */
export const simulator = Boolean(keychain?.simulator);
/** Whether there is a camera to scan a pairing code with. */
export const canScan = Boolean(scanner?.available);
export const canRecord = Boolean(audio);
/** The phone's own settings as they were kept (`prefs.ts` reads them), read as the app starts. */
export const keptPrefs = prefs?.kept ?? '';

export function installSystemRandom() {
  if (!random) throw new Error('This build of Umbratic has no secure random numbers.');
  setRandomSource(nativeRandom(random));
}

const PAIRING = 'pairing';
const noKeychain = () => Promise.reject(new Error('This build of Umbratic cannot reach the Keychain.'));

/** The kept pairing as it was written, after Face ID. Null when there is none; throws when the person cancelled. */
export const readKept = (): Promise<string | null> => (keychain ? keychain.get(PAIRING, 'Unlock Umbratic') : noKeychain());
export const keep = (value: string): Promise<void> => (keychain ? keychain.set(PAIRING, value).then(() => { /* empty */ }) : noKeychain());
export const forget = (): Promise<void> => (keychain ? keychain.remove(PAIRING).then(() => { /* empty */ }) : Promise.resolve());
/** Photos the person picks, each a downscaled JPEG `data:` URL. Empty when they picked none. */
export const pickPhotos = (limit: number): Promise<ImageAttachment[]> =>
  (photos ? photos.pick(limit).then(list => list.map(({uri, mediaType}) => ({uri, mediaType}))) : Promise.resolve([]));

type ScannerProps = ViewProps & {onCode?: (event: {nativeEvent: {data: string}}) => void; onDenied?: () => void};
/** The camera, reading QR codes. */
export const ScannerView = scanner ? requireNativeComponent<ScannerProps>('UmbraticScanner') : null;

export const startRecording = (): Promise<boolean> =>
  (audio ? audio.start() : Promise.reject(new Error('Voice dictation is not available on this device.')));
/** What the microphone heard since it was last asked, as base64 16-bit samples at 16 kHz; empty when nothing. */
export const takeRecording = (): Promise<string> => (audio ? audio.take() : Promise.resolve(''));
/** Closes the microphone, and gives the last of what it heard, as `takeRecording` does. */
export const stopRecording = (): Promise<string> => (audio ? audio.stop() : Promise.resolve(''));
export const cancelRecording = (): Promise<void> => (audio ? audio.cancel() : Promise.resolve());
export const keepPrefs = (text: string) => { prefs?.keep(text); };
export const noticeStatus = (): Promise<NoticeStatus> => (notifications ? notifications.status() : Promise.resolve('denied'));
/** Asks once whether Umbratic may notify; iOS asks no more after. Gives the answer. */
export const askToNotify = (): Promise<NoticeStatus> => (notifications ? notifications.ask() : Promise.resolve('denied'));
/** Keeps the app running for the short while iOS gives one that was just left. Resolves when that is over. */
export const keepAwhile = (): Promise<void> => (notifications ? notifications.keepAwhile() : Promise.resolve());
export const endAwhile = () => { notifications?.endAwhile(); };
