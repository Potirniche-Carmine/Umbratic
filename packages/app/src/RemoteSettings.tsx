import React, {useEffect, useRef, useState} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import Svg, {Path} from 'react-native-svg';
import {since} from './attention';
import {lightColors} from './colors';
import {Button, CommandBox, Switch} from './controls';
import {ConfirmDialog, Dialog, DialogSheet, SingleLineInput} from './Dialog';
import {copyText} from './host';
import {Portal} from './Portal';
import type {Remote, RemotePairing, RemotePhone} from './protocol';
import {Group, Row} from './SettingsPage';
import {themed} from './theme';

/** What Settings › Remote asks of the engine: each answers with the whole state. */
export type RemoteActions = {
  get: () => Promise<Remote>;
  /** The state whenever it changes. Returns what stops it. */
  listen: (heard: (remote: Remote) => void) => () => void;
  set: (on: boolean) => Promise<Remote>;
  tailscale: () => Promise<Remote>;
  relay: (origin: string) => Promise<Remote>;
  forget: () => Promise<Remote>;
  pair: () => Promise<Remote>;
  cancelPair: () => Promise<Remote>;
  revoke: (id: string) => Promise<Remote>;
};

/** Modules of quiet zone round the QR, as the standard asks. */
const QUIET = 4;
/** How wide the QR is drawn, quiet zone included. */
const QR_SIZE = 264;

/**
 * Settings › Remote: the switch; with no relay, Tailscale with Use (this computer serves as the relay on its Tailscale
 * address) and Relay address with Add (this computer's key for a relay they run, and its address); with Tailscale, its
 * address, or that it is not running here, with Remove; with a relay address, its host and this computer's code with
 * Remove; then the paired phones (here now, or when last seen) with Remove, and Pair a phone, which shows the QR until
 * the phone is paired or the time is over.
 */
export function RemoteSettings({actions}: {actions: RemoteActions}) {
  const styles = useStyles();
  const [remote, setRemote] = useState<Remote | null>(null);
  const [refused, setRefused] = useState<string | null>(null);
  const [pairing, setPairing] = useState(false);
  const [removing, setRemoving] = useState<RemotePhone | null>(null);
  const [forgetting, setForgetting] = useState(false);
  const [asking, setAsking] = useState<'address' | null>(null);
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
  const relay = remote.on ? remote.relay : null;

  return <>
    <Group>
      <Row label="Remote control" caption={error ?? undefined} danger={!!error} last={!remote.on}>
        <Switch label="Remote control" value={remote.on} onChange={on => { void run(() => actions.set(on)); }} />
      </Row>
      {!remote.on ? null : relay?.kind === 'tailscale' ? <Row label="Tailscale" last
        caption={relay.origin ? hostOf(relay.origin) : 'Not running on this computer'}>
        <Button label="Remove" onPress={() => setForgetting(true)} />
      </Row> : relay ? <Row label={hostOf(relay.origin ?? '')} last
        caption={remote.status === 'offline' ? 'Offline' : remote.code ? `Code ${shownCode(remote.code)}` : undefined}>
        <Button label="Remove" onPress={() => setForgetting(true)} />
      </Row> : <>
        <Row label="Tailscale">
          <Button label="Use" onPress={() => { void run(actions.tailscale); }} />
        </Row>
        <Row label="Relay address" last>
          <Button label="Add" onPress={() => setAsking('address')} />
        </Row>
      </>}
    </Group>
    {relay && remote.phones.length ? <Group>
      {remote.phones.map((phone, index) => <Row key={phone.id} label={phone.name} last={index === remote.phones.length - 1}
        caption={phone.here ? 'Here now' : phone.seenAt ? `Last seen ${seen(phone.seenAt, now)}` : undefined}>
        <Button label="Remove" onPress={() => setRemoving(phone)} />
      </Row>)}
    </Group> : null}
    {relay ? <View style={styles.footer}>
      <Button label="Pair a phone" icon="plus" onPress={() => {
        void run(actions.pair).then(state => { if (state?.pairing) setPairing(true); });
      }} />
    </View> : null}
    {asking === 'address' ? <Portal><AddressDialog computerKey={remote.key} onClose={() => setAsking(null)}
      onUse={origin => { void run(() => actions.relay(origin)); }} /></Portal> : null}
    {pairing && remote.pairing ? <PairDialog pairing={remote.pairing} onClose={() => { setPairing(false); void run(actions.cancelPair); }} /> : null}
    {removing ? <ConfirmDialog title={`Remove ${removing.name}?`} body="It will no longer reach this computer. To use it again, pair it again." confirm="Remove"
      onClose={() => setRemoving(null)} onConfirm={() => { void run(() => actions.revoke(removing.id)); }} /> : null}
    {forgetting ? relay?.kind === 'tailscale' ? <ConfirmDialog title="Stop using Tailscale?" confirm="Remove"
      body="Your phones will no longer reach this computer."
      onClose={() => setForgetting(false)} onConfirm={() => { void run(actions.forget); }} /> : <ConfirmDialog title="Remove this relay?" confirm="Remove"
      body="Your phones will no longer reach this computer. The relay stays where you run it."
      onClose={() => setForgetting(false)} onConfirm={() => { void run(actions.forget); }} /> : null}
  </>;
}

/** The relay as it is named on screen: its address without the scheme. */
function hostOf(origin: string): string {
  return origin.replace(/^https?:\/\//, '').replace(/\/$/, '');
}

/** The code as the relay's page writes it, `0000-0000-0000`, since the two are compared by eye. */
function shownCode(code: string): string {
  return /^\d{12}$/.test(code) ? `${code.slice(0, 4)}-${code.slice(4, 8)}-${code.slice(8)}` : code;
}

/** This computer's key, to set as a relay's `OWNER`, and the address of that relay. */
function AddressDialog({computerKey, onUse, onClose}: {computerKey: string | null; onUse: (origin: string) => void; onClose: () => void}) {
  const styles = useStyles();
  const [origin, setOrigin] = useState('');
  const given = origin.trim();
  const use = () => { if (given) { onClose(); onUse(given); } };
  return <DialogSheet title="Relay address" onClose={onClose} style={styles.keyed} actions={<>
    <Button label="Cancel" onPress={onClose} />
    <Button label="Use" primary disabled={!given} onPress={use} />
  </>}>
    {computerKey ? <CommandBox command={computerKey} label="this computer's key" onCopy={() => copyText(computerKey)} /> : null}
    <SingleLineInput autoFocus autoCorrect={false} autoCapitalize="none" keyboardType="url" value={origin} onChangeText={setOrigin}
      placeholder="https://…" accessibilityLabel="Relay address" onSubmitEditing={use} />
  </DialogSheet>;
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
  body: {fontSize: 14, lineHeight: 20, color: colors.secondary},
  // Wide enough for a key, 43 characters, beside its Copy button.
  keyed: {width: 480},
  qrBox: {alignItems: 'center'},
  footer: {flexDirection: 'row', justifyContent: 'flex-end'},
}));
