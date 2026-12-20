/**
 * What the iPhone app adds to React Native (`native/ios/`, `native/shared/UMRandom.mm`): the system's random numbers, the Keychain, the QR scanner
 * and the photo picker. Nothing here exists on the desktop.
 */
import {NativeModules, requireNativeComponent, type ViewProps} from 'react-native';
import type {ImageAttachment} from '../protocol';
import {setRandomSource} from '../remote/random';
import {nativeRandom, type RandomModule} from '../remote/systemRandom';

type KeychainModule = {
  get(key: string, reason: string): Promise<string | null>;
  set(key: string, value: string): Promise<boolean>;
  remove(key: string): Promise<boolean>;
  simulator?: boolean;
  deviceName?: string;
};
type PhotosModule = {pick(limit: number): Promise<(ImageAttachment & {width: number; height: number})[]>};
type AudioModule = {start(): Promise<boolean>; take(): Promise<string>; stop(): Promise<string>; cancel(): Promise<void>};

const random = NativeModules.UmbraticRandom as RandomModule | undefined;
const keychain = NativeModules.UmbraticKeychain as KeychainModule | undefined;
const photos = NativeModules.UmbraticPhotos as PhotosModule | undefined;
const scanner = NativeModules.UmbraticScanner as {available?: boolean} | undefined;
const audioRecorder = NativeModules.UmbraticAudio as AudioModule | undefined;

/**
 * Hands the remote link the system's secure random numbers. Throws when the app was built without them: a phone with
 * guessable keys must not pair at all.
 */
export function installSystemRandom() {
  if (!random) throw new Error('This build of Umbratic has no secure random numbers.');
  setRandomSource(nativeRandom(random));
}

/** This iPhone's name, as the computer lists it. */
export const deviceName = keychain?.deviceName || 'iPhone';
/** A build for the iOS Simulator: no camera, and maybe no Face ID. */
export const simulator = !!keychain?.simulator;
/** Whether there is a camera to scan a pairing code with. */
export const canScan = !!scanner?.available;

const PAIRING = 'pairing';

/** The kept pairing as it was written, after Face ID. Null when there is none; throws when the person cancelled. */
export function readKept(): Promise<string | null> {
  if (!keychain) return Promise.reject(new Error('This build of Umbratic cannot reach the Keychain.'));
  return keychain.get(PAIRING, 'Unlock Umbratic');
}

export function keep(value: string): Promise<void> {
  if (!keychain) return Promise.reject(new Error('This build of Umbratic cannot reach the Keychain.'));
  return keychain.set(PAIRING, value).then(() => undefined);
}

export function forget(): Promise<void> {
  return keychain ? keychain.remove(PAIRING).then(() => undefined) : Promise.resolve();
}

/** Photos the person picks, each a downscaled JPEG `data:` URL. Empty when they picked none. */
export function pickPhotos(limit: number): Promise<ImageAttachment[]> {
  if (!photos) return Promise.resolve([]);
  return photos.pick(limit).then(list => list.map(({uri, mediaType}) => ({uri, mediaType})));
}

type ScannerProps = ViewProps & {
  onCode?: (event: {nativeEvent: {data: string}}) => void;
  onDenied?: () => void;
};

/** The camera, reading QR codes. */
export const ScannerView = scanner ? requireNativeComponent<ScannerProps>('UmbraticScanner') : null;

export const canRecord = !!audioRecorder;

export function startRecording(): Promise<boolean> {
  if (!audioRecorder) return Promise.reject(new Error('Voice dictation is not available on this device.'));
  return audioRecorder.start();
}

/** What the microphone heard since it was last asked, as base64 16-bit samples at 16 kHz; empty when nothing. */
export function takeRecording(): Promise<string> {
  if (!audioRecorder) return Promise.resolve('');
  return audioRecorder.take();
}

/** Closes the microphone, and gives the last of what it heard, as `takeRecording` does. */
export function stopRecording(): Promise<string> {
  if (!audioRecorder) return Promise.resolve('');
  return audioRecorder.stop();
}

export function cancelRecording(): Promise<void> {
  return audioRecorder ? audioRecorder.cancel() : Promise.resolve();
}
