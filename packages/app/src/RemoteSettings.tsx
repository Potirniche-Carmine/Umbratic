import React, {useEffect, useState, type ReactNode} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import Svg, {Circle, Path} from 'react-native-svg';
import {since} from './attention';
import {useNow} from './Chat';
import {brandColors, lightColors} from './colors';
import {Button, CommandBox, Switch} from './controls';
import {ConfirmDialog, Dialog, DialogField, FormDialog, SingleLineInput} from './Dialog';
import {copyText, openLink} from './host';
import {Icon} from './Icon';
import {Portal} from './Portal';
import type {Remote, RemotePairing, RemotePhone, RemoteRelay} from './protocol';
import {themed, useTheme} from './theme';

/** What Settings › Phone & remote asks of the engine: each answers with the whole state. */
export type RemoteActions = {
  get: () => Promise<Remote>;
  /** The state whenever it changes. Returns what stops it. */
  listen: (heard: (remote: Remote) => void) => () => void;
  set: (on: boolean) => Promise<Remote>;
  tailscale: () => Promise<Remote>;
  relay: (origin: string) => Promise<Remote>;
  forget: () => Promise<Remote>;
  pair: () => Promise<Remote>;
  revoke: (id: string) => Promise<Remote>;
};

/** Modules of quiet zone round the QR, as the standard asks. */
const QUIET = 4;
/** How wide the QR is drawn, quiet zone included. */
const QR_SIZE = 200;

/** The three ways a phone reaches this computer, as Settings › Phone & remote names them. */
type Way = 'tailscale' | 'cloudflare' | 'server';

const WAYS = [
  {way: 'tailscale', label: 'Tailscale', caption: 'Free, with nothing to run'},
  {way: 'cloudflare', label: 'Cloudflare', caption: 'A relay on your Cloudflare account'},
  {way: 'server', label: 'Your own server', caption: 'A relay on a server of yours'},
] as const;

/** The Docs' page for each way, and for remote control as a whole. */
const guideUrl = (way: Way | null) => `https://umbratic.ai/docs/remote-${way ?? 'control'}`;

const STATUS_WORDS = {ready: 'Ready', connecting: 'Connecting…', offline: 'Offline', off: ''} as const;

/**
 * Settings › Phone & remote: the switch; with no way chosen, the three ways, each with its mark: Tailscale with Use (this
 * computer serves as the relay on its Tailscale address), and Cloudflare and Your own server with Add (this computer's
 * key for a relay they run, and its address); once one is chosen, that way alone, with how it is doing and Remove; then
 * the paired phones (here now, or when last seen) with Remove, and Pair a device, which shows the QR and its link until
 * the phone is paired or the time is over. Addresses stay off the page: only the way and whether it works are shown.
 */
export function RemoteSettings({actions}: {actions: RemoteActions}) {
  const styles = useStyles();
  const [remote, setRemote] = useState<Remote | null>(null);
  const [refused, setRefused] = useState<string | null>(null);
  const [pairing, setPairing] = useState(false);
  const [removing, setRemoving] = useState<RemotePhone | null>(null);
  const [forgetting, setForgetting] = useState(false);
  const [asking, setAsking] = useState<Exclude<Way, 'tailscale'> | null>(null);
  const now = useNow(!!remote?.pairing?.expiresAt);

  useEffect(() => {
    let current = true;
    actions.get().then(state => { if (current) setRemote(state); }, () => undefined);
    const off = actions.listen(setRemote);
    return () => { current = false; off(); };
  }, [actions]);
  // The dialog closes itself once the pairing is over: the phone paired, or the time ran out.
  useEffect(() => { if (pairing && remote && !remote.pairing) setPairing(false); }, [pairing, remote]);

  const run = (ask: () => Promise<Remote>) => ask().then(state => { setRefused(null); setRemote(state); return state; }, cause => {
    setRefused(cause instanceof Error ? cause.message : String(cause));
    return null;
  });
  const turn = (on: boolean) => {
    const show = (shown: boolean) => setRemote(last => last && {...last, on: shown});
    show(on);
    void run(() => actions.set(on)).then(state => { if (!state) show(!on); });
  };
  if (!remote) return null;
  const error = refused ?? remote.error;
  const relay = remote.on ? remote.relay : null;
  const way = relay ? wayOf(relay) : null;
  const chosen = way ? WAYS.find(item => item.way === way) ?? null : null;
  const isTailscale = relay?.kind === 'tailscale';
  const missing = isTailscale && !relay.origin;
  const confirm = removing
    ? {title: `Remove ${removing.name}?`, body: 'It will no longer reach this computer. To use it again, pair it again.',
      onClose: () => setRemoving(null), onConfirm: () => { void run(() => actions.revoke(removing.id)); }}
    : forgetting
      ? {title: isTailscale ? 'Stop using Tailscale?' : 'Remove this relay?',
        body: `Your devices will no longer reach this computer.${isTailscale ? '' : ' The relay stays where you run it.'}`,
        onClose: () => setForgetting(false), onConfirm: () => { void run(actions.forget); }}
      : null;

  return <>
    <View style={styles.group}>
      <Row label="Remote control" caption={error ?? 'Use Umbratic on this computer from your iPhone or another computer.'} danger={!!error} last={!remote.on}>
        <Switch label="Remote control" value={remote.on} onChange={turn} />
      </Row>
      {!remote.on ? null : chosen && relay ? <Row label={chosen.label} icon={<WayMark way={chosen.way} />} last
        caption={missing ? 'Not running on this computer' : STATUS_WORDS[remote.status]}>
        {missing ? <Button label="Get Tailscale" icon="external" quiet onPress={() => openLink('https://tailscale.com/download')} /> : null}
        <Button label="Remove" onPress={() => setForgetting(true)} />
      </Row> : WAYS.map((item, index) => <Row key={item.way} label={item.label} caption={item.caption} icon={<WayMark way={item.way} />}
        last={index === WAYS.length - 1}>
        <Button label={item.way === 'tailscale' ? 'Use' : 'Add'} onPress={() => { if (item.way === 'tailscale') void run(actions.tailscale); else setAsking(item.way); }} />
      </Row>)}
    </View>
    {relay && remote.phones.length ? <View style={styles.group}>
      {remote.phones.map((phone, index) => {
        const ago = phone.seenAt ? since(phone.seenAt, now) : null;
        return <Row key={phone.id} label={phone.name} last={index === remote.phones.length - 1}
          caption={phone.here ? 'Here now' : ago ? `Last seen ${ago === 'now' ? 'just now' : `${ago} ago`}` : undefined}>
          <Button label="Remove" onPress={() => setRemoving(phone)} />
        </Row>;
      })}
    </View> : null}
    {remote.on ? <View style={styles.footer}>
      <Button label="Setup guide" icon="external" quiet onPress={() => openLink(guideUrl(way))} />
      {relay ? <Button label="Pair a device" icon="plus" disabled={missing} onPress={() => {
        void run(actions.pair).then(state => { if (state?.pairing) setPairing(true); });
      }} /> : null}
    </View> : null}
    {asking ? <Portal><AddressDialog way={asking} computerKey={remote.key} onClose={() => setAsking(null)}
      onUse={origin => { void run(() => actions.relay(origin)); }} /></Portal> : null}
    {pairing && remote.pairing ? <PairDialog pairing={remote.pairing} relay={relay} onClose={() => setPairing(false)} /> : null}
    {confirm ? <ConfirmDialog confirm="Remove" {...confirm} /> : null}
  </>;
}

/** Which way a relay is: the engine knows Tailscale or an address, and an address on `workers.dev` is Cloudflare's. */
export function wayOf(relay: RemoteRelay): Way {
  if (relay.kind === 'tailscale') return 'tailscale';
  return /^https:\/\/[^/]+\.workers\.dev\/?$/i.test(relay.origin ?? '') ? 'cloudflare' : 'server';
}

function Row({label, caption, danger, icon, last, children}: {
  label: string; caption?: string; danger?: boolean; icon?: ReactNode; last?: boolean; children?: ReactNode;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  return <View style={[styles.row, last && {borderBottomWidth: 0}]}>
    {icon ? <View style={styles.rowIcon}>{icon}</View> : null}
    <View style={styles.rowCopy}>
      <Text style={styles.label}>{label}</Text>
      {caption ? <Text accessibilityRole={danger ? 'alert' : undefined} style={[styles.caption, danger && {color: colors.danger}]}>{caption}</Text> : null}
    </View>
    {children}
  </View>;
}

/** This computer's key, to set as a relay's `OWNER`, and the address of that relay. */
function AddressDialog({way, computerKey, onUse, onClose}: {way: Exclude<Way, 'tailscale'>; computerKey: string | null; onUse: (origin: string) => void; onClose: () => void}) {
  const styles = useStyles();
  const [origin, setOrigin] = useState('');
  const given = origin.trim();
  const use = () => { if (given) { onClose(); onUse(given); } };
  return <FormDialog title="Relay address" confirm="Use" canSubmit={!!given} onSubmit={use} onClose={onClose} style={styles.keyed}
    leadingAction={<Button label="Setup guide" icon="external" quiet onPress={() => openLink(guideUrl(way))} />}>
    {computerKey ? <DialogField label="This computer's key">
      <CommandBox command={computerKey} label="this computer's key" onCopy={() => copyText(computerKey)} />
    </DialogField> : null}
    <DialogField label="Address">
      <SingleLineInput autoFocus autoCorrect={false} autoCapitalize="none" keyboardType="url" value={origin} onChangeText={setOrigin}
        placeholder={way === 'cloudflare' ? 'https://umbratic-relay.you.workers.dev' : 'https://relay.example.com'}
        accessibilityLabel="Relay address" onSubmitEditing={use} />
    </DialogField>
  </FormDialog>;
}

/** The QR for iPhone and the 16-word pairing phrase for another computer (with relay address when using a relay). */
function PairDialog({pairing: {phrase, link, rows}, relay, onClose}: {pairing: RemotePairing; relay: RemoteRelay | null; onClose: () => void}) {
  const styles = useStyles();
  const [copied, setCopied] = useState(false);
  const words = phrase ? phrase.split(' ') : null;
  const copyPhrase = () => {
    if (!phrase) return;
    copyText(phrase);
    setCopied(true);
    setTimeout(() => setCopied(false), 1800);
  };
  const relayOrigin = words && relay?.kind === 'address' ? relay.origin : null;
  return <Dialog title="Pair a device" onClose={onClose} style={styles.pairing} actions={<>
    {phrase ? <Button label={copied ? 'Copied' : 'Copy phrase'} icon={copied ? 'check' : 'copy'} onPress={copyPhrase} style={styles.lead} /> : null}
    <Button label="Done" primary onPress={onClose} />
  </>}>
    <View style={styles.qrBox}><Qr rows={rows} /></View>
    {words ? <DialogField label={`Pairing phrase · ${words.length} words`}>
      <View style={styles.phraseBox}><Text style={styles.phrase} selectable>{phrase}</Text></View>
    </DialogField> : <DialogField label="Pairing link">
      <CommandBox command={link} label="the pairing link" lines={1} onCopy={() => copyText(link)} />
    </DialogField>}
    {relayOrigin ? <DialogField label="Relay address">
      <CommandBox command={relayOrigin} label="the relay address" lines={1} onCopy={() => copyText(relayOrigin)} />
    </DialogField> : null}
  </Dialog>;
}

/** Tailscale's mark: nine dots, the middle row and the one below its centre solid, the rest faint. */
const TAILSCALE_DOTS = [3, 12, 21];
/** Cloudflare's mark (Simple Icons, CC0): the large cloud and the small one, each in its own orange. */
const CLOUDFLARE_LARGE = 'M16.5088 16.8447c.1475-.5068.0908-.9707-.1553-1.3154-.2246-.3164-.6045-.499-1.0615-.5205l-8.6592-.1123a.1559.1559 0 0 1-.1333-.0713c-.0283-.042-.0351-.0986-.021-.1553.0278-.084.1123-.1484.2036-.1562l8.7359-.1123c1.0351-.0489 2.1601-.8868 2.5537-1.9136l.499-1.3013c.0215-.0561.0293-.1128.0147-.168-.5625-2.5463-2.835-4.4453-5.5499-4.4453-2.5039 0-4.6284 1.6177-5.3876 3.8614-.4927-.3658-1.1187-.5625-1.794-.499-1.2026.119-2.1665 1.083-2.2861 2.2856-.0283.31-.0069.6128.0635.894C1.5683 13.171 0 14.7754 0 16.752c0 .1748.0142.3515.0352.5273.0141.083.0844.1475.1689.1475h15.9814c.0909 0 .1758-.0645.2032-.1553l.12-.4268z';
const CLOUDFLARE_SMALL = 'M19.2656 11.2813c-.0771 0-.1611 0-.2383.0112-.0566 0-.1054.0415-.127.0976l-.3378 1.1744c-.1475.5068-.0918.9707.1543 1.3164.2256.3164.6055.498 1.0625.5195l1.8437.1133c.0557 0 .1055.0263.1329.0703.0283.043.0351.1074.0214.1562-.0283.084-.1132.1485-.204.1553l-1.921.1123c-1.041.0488-2.1582.8867-2.5527 1.914l-.1406.3585c-.0283.0713.0215.1416.0986.1416h6.5977c.0771 0 .1474-.0489.169-.126.1122-.4082.1757-.837.1757-1.2803 0-2.6025-2.125-4.727-4.7344-4.727';

/** The mark of each way: Tailscale's and Cloudflare's own, and a server for a relay of one's own. */
function WayMark({way}: {way: Way}) {
  const {colors} = useTheme();
  if (way === 'server') return <Icon name="server" size={18} color={colors.secondary} />;
  if (way === 'cloudflare') return <Svg width={22} height={22} viewBox="0 0 24 24" accessibilityLabel="Cloudflare">
    <Path d={CLOUDFLARE_LARGE} fill={brandColors.cloudflare} />
    <Path d={CLOUDFLARE_SMALL} fill={brandColors.cloudflareLight} />
  </Svg>;
  return <Svg width={18} height={18} viewBox="0 0 24 24" accessibilityLabel="Tailscale">
    {TAILSCALE_DOTS.flatMap(cy => TAILSCALE_DOTS.map(cx => (
      <Circle key={`${cx},${cy}`} cx={cx} cy={cy} r={2.7} fill={colors.text} opacity={cy === 12 || (cx === 12 && cy === 21) ? 1 : 0.22} />
    )))}
  </Svg>;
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
  return <Svg width={QR_SIZE} height={QR_SIZE} viewBox={`0 0 ${count} ${count}`} accessibilityLabel="QR code to pair a device">
    <Path d={`M0 0h${count}v${count}h-${count}z`} fill={lightColors.bg} />
    <Path d={path} fill={lightColors.text} />
  </Svg>;
}

const HAIR = StyleSheet.hairlineWidth;
const useStyles = themed(colors => StyleSheet.create({
  group: {borderWidth: HAIR, borderColor: colors.inputBorder, borderRadius: 12, marginBottom: 18, backgroundColor: colors.raised},
  row: {flexDirection: 'row', alignItems: 'center', gap: 16, minHeight: 52, paddingHorizontal: 16, paddingVertical: 11, borderBottomWidth: HAIR, borderColor: colors.hairline},
  rowIcon: {width: 22, height: 22, alignItems: 'center', justifyContent: 'center', marginRight: -4},
  rowCopy: {flex: 1, gap: 2},
  label: {fontSize: 14, color: colors.text},
  caption: {fontSize: 12.5, lineHeight: 17, color: colors.muted},
  // Wide enough for a key, 43 characters, beside its Copy button.
  keyed: {width: 480},
  pairing: {width: 440},
  qrBox: {alignItems: 'center', alignSelf: 'center', borderRadius: 12, overflow: 'hidden'},
  phraseBox: {paddingHorizontal: 12, paddingVertical: 10, borderRadius: 8, borderWidth: HAIR,
    borderColor: colors.inputBorder, backgroundColor: colors.bg},
  phrase: {fontSize: 14, lineHeight: 22, fontWeight: '500', color: colors.text},
  lead: {marginRight: 'auto'},
  footer: {flexDirection: 'row', justifyContent: 'space-between', alignItems: 'center'},
}));
