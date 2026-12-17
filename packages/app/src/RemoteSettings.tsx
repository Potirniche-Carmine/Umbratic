import React, {useEffect, useRef, useState} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import Svg, {Path} from 'react-native-svg';
import {since} from './attention';
import {lightColors, mono} from './colors';
import {Button, Switch} from './controls';
import {ConfirmDialog, Dialog} from './Dialog';
import {copyText, openLink} from './host';
import type {Remote, RemotePairing, RemotePhone} from './protocol';
import {Group, Row} from './SettingsPage';
import {themed} from './theme';

/** What Settings › Remote asks of the engine: each answers with the whole state. */
export type RemoteActions = {
  get: () => Promise<Remote>;
  /** The state whenever it changes. Returns what stops it. */
  listen: (heard: (remote: Remote) => void) => () => void;
  set: (on: boolean) => Promise<Remote>;
  signIn: () => Promise<Remote>;
  cancelSignIn: () => Promise<Remote>;
  signOut: () => Promise<Remote>;
  pair: () => Promise<Remote>;
  cancelPair: () => Promise<Remote>;
  revoke: (id: string) => Promise<Remote>;
};

/** Modules of quiet zone round the QR, as the standard asks. */
const QUIET = 4;
/** How wide the QR is drawn, quiet zone included. */
const QR_SIZE = 264;

/**
 * Settings › Remote: the switch; signed out, Sign in, which shows the code to compare and opens the relay's page;
 * signed in, the account with Sign out, the paired phones (here now, or when last seen) with Remove, and Pair a phone,
 * which shows the QR until the phone is paired or the time is over.
 */
export function RemoteSettings({actions}: {actions: RemoteActions}) {
  const styles = useStyles();
  const [remote, setRemote] = useState<Remote | null>(null);
  const [refused, setRefused] = useState<string | null>(null);
  const [pairing, setPairing] = useState(false);
  const [removing, setRemoving] = useState<RemotePhone | null>(null);
  const [now, setNow] = useState(Date.now());

  useEffect(() => {
    let current = true;
    actions.get().then(state => { if (current) setRemote(state); }, () => undefined);
    const off = actions.listen(setRemote);
    return () => { current = false; off(); };
  }, [actions]);
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), 30000);
    return () => clearInterval(timer);
  }, []);
  // The dialog closes itself once the pairing is over: the phone paired, or the time ran out.
  useEffect(() => { if (pairing && remote && !remote.pairing) setPairing(false); }, [pairing, remote]);

  const run = (ask: () => Promise<Remote>) => ask().then(state => { setRefused(null); setRemote(state); return state; }, cause => {
    setRefused(cause instanceof Error ? cause.message : String(cause));
    return null;
  });
  if (!remote) return null;
  const error = refused ?? remote.error;
  const status = remote.on && remote.email && remote.status === 'offline' ? 'Offline' : undefined;

  return <>
    <Group>
      <Row label="Remote control" caption={error ?? undefined} danger={!!error} last={!remote.on}>
        <Switch label="Remote control" value={remote.on} onChange={on => { void run(() => actions.set(on)); }} />
      </Row>
      {remote.on ? remote.email ? <Row label={remote.email} caption={status} last>
        <Button label="Sign out" onPress={() => { void run(actions.signOut); }} />
      </Row> : remote.signIn ? <Row label="Code" last>
        <View style={styles.signing}>
          <Text selectable style={styles.code}>{shownCode(remote.signIn.code)}</Text>
          <Button label="Cancel" onPress={() => { void run(actions.cancelSignIn); }} />
        </View>
      </Row> : <Row label="Account" last>
        <Button label="Sign in" primary onPress={() => {
          void run(actions.signIn).then(state => { if (state?.signIn) openLink(state.signIn.url); });
        }} />
      </Row> : null}
    </Group>
    {remote.on && remote.email && remote.phones.length ? <Group>
      {remote.phones.map((phone, index) => <Row key={phone.id} label={phone.name} last={index === remote.phones.length - 1}
        caption={phone.here ? 'Here now' : phone.seenAt ? `Last seen ${seen(phone.seenAt, now)}` : undefined}>
        <Button label="Remove" onPress={() => setRemoving(phone)} />
      </Row>)}
    </Group> : null}
    {remote.on && remote.email ? <View style={styles.footer}>
      <Button label="Pair a phone" icon="plus" onPress={() => {
        void run(actions.pair).then(state => { if (state?.pairing) setPairing(true); });
      }} />
    </View> : null}
    {pairing && remote.pairing ? <PairDialog pairing={remote.pairing} onClose={() => { setPairing(false); void run(actions.cancelPair); }} /> : null}
    {removing ? <ConfirmDialog title={`Remove ${removing.name}?`} body="It will no longer reach this computer. To use it again, pair it again." confirm="Remove"
      onClose={() => setRemoving(null)} onConfirm={() => { void run(() => actions.revoke(removing.id)); }} /> : null}
  </>;
}

/** The code as the relay's page writes it (`relay/public/device.js`), since the two are compared. */
function shownCode(code: string): string {
  return `${code.slice(0, 4)}-${code.slice(4)}`;
}

function seen(at: number, now: number): string {
  const ago = since(at, now);
  return ago === 'now' ? 'just now' : `${ago} ago`;
}

function PairDialog({pairing, onClose}: {pairing: RemotePairing; onClose: () => void}) {
  const styles = useStyles();
  const [copied, setCopied] = useState(false);
  const timer = useRef<ReturnType<typeof setTimeout>>(undefined);
  useEffect(() => () => clearTimeout(timer.current), []);
  return <Dialog title="Pair a phone" onClose={onClose} actions={<>
    <Button label={copied ? 'Copied' : 'Copy link'} labels={['Copy link', 'Copied']} onPress={() => {
      copyText(pairing.link);
      setCopied(true);
      clearTimeout(timer.current);
      timer.current = setTimeout(() => setCopied(false), 1500);
    }} />
    <Button label="Done" primary onPress={onClose} />
  </>}>
    <View style={styles.qrBox}><Qr rows={pairing.rows} /></View>
  </Dialog>;
}

/** The QR, dark modules on white with its quiet zone, the same in both themes so every camera reads it. */
function Qr({rows}: {rows: string[]}) {
  const count = rows.length + QUIET * 2;
  let path = '';
  rows.forEach((row, y) => {
    for (let x = 0; x < row.length; x++) {
      if (row[x] === '1') path += `M${x + QUIET} ${y + QUIET}h1v1h-1z`;
    }
  });
  return <Svg width={QR_SIZE} height={QR_SIZE} viewBox={`0 0 ${count} ${count}`} accessibilityLabel="QR code to pair a phone">
    <Path d={`M0 0h${count}v${count}h-${count}z`} fill={lightColors.bg} />
    <Path d={path} fill={lightColors.text} />
  </Svg>;
}

const useStyles = themed(colors => StyleSheet.create({
  signing: {flexDirection: 'row', alignItems: 'center', gap: 12},
  code: {fontFamily: mono, fontSize: 17, letterSpacing: 2, color: colors.text},
  qrBox: {alignItems: 'center'},
  footer: {flexDirection: 'row', justifyContent: 'flex-end'},
}));
