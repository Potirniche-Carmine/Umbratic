import React, {useEffect, useState} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import Svg, {Circle, Path} from 'react-native-svg';
import {since} from './attention';
import {brandColors, lightColors, mono} from './colors';
import {Button, CommandBox, Switch} from './controls';
import {ConfirmDialog, Dialog, DialogSheet, SingleLineInput} from './Dialog';
import {copyText, openLink} from './host';
import {Icon} from './Icon';
import {Portal} from './Portal';
import type {Remote, RemotePairing, RemotePhone, RemoteRelay} from './protocol';
import {Group, Row} from './SettingsPage';
import {themed, useTheme} from './theme';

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

/** The three ways a phone reaches this computer, as Settings › Remote names them. */
type Way = 'tailscale' | 'cloudflare' | 'server';

const WAYS: {way: Way; label: string; caption: string; button: string}[] = [
  {way: 'tailscale', label: 'Tailscale', caption: 'Free, with nothing to run', button: 'Use'},
  {way: 'cloudflare', label: 'Cloudflare', caption: 'A relay on your Cloudflare account', button: 'Add'},
  {way: 'server', label: 'Your own server', caption: 'A relay on a server of yours', button: 'Add'},
];

/** The Docs' page for each way, and for remote control as a whole. */
const GUIDES: Record<Way | 'overview', string> = {
  overview: 'https://umbratic.ai/docs/remote-control',
  tailscale: 'https://umbratic.ai/docs/remote-tailscale',
  cloudflare: 'https://umbratic.ai/docs/remote-cloudflare',
  server: 'https://umbratic.ai/docs/remote-server',
};

/**
 * Settings › Remote: the switch; with no way chosen, the three ways, each with its mark: Tailscale with Use (this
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
  const [asking, setAsking] = useState<Way | null>(null);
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
  const way = relay ? wayOf(relay) : null;
  const chosen = way ? WAYS.find(item => item.way === way)! : null;
  const missing = relay?.kind === 'tailscale' && !relay.origin;

  return <>
    <Group>
      <Row label="Remote control" caption={error ?? undefined} danger={!!error} last={!remote.on}>
        <Switch label="Remote control" value={remote.on} onChange={on => { void run(() => actions.set(on)); }} />
      </Row>
      {!remote.on ? null : chosen && relay ? <Row label={chosen.label} icon={<WayMark way={chosen.way} />} last
        caption={missing ? 'Not running on this computer' : statusWords(remote.status)}>
        {missing ? <Button label="Get Tailscale" icon="external" quiet onPress={() => openLink('https://tailscale.com/download')} /> : null}
        <Button label="Remove" onPress={() => setForgetting(true)} />
      </Row> : WAYS.map((item, index) => <Row key={item.way} label={item.label} caption={item.caption} icon={<WayMark way={item.way} />}
        last={index === WAYS.length - 1}>
        <Button label={item.button} onPress={() => { if (item.way === 'tailscale') void run(actions.tailscale); else setAsking(item.way); }} />
      </Row>)}
    </Group>
    {relay && remote.phones.length ? <Group>
      {remote.phones.map((phone, index) => <Row key={phone.id} label={phone.name} last={index === remote.phones.length - 1}
        caption={phone.here ? 'Here now' : phone.seenAt ? `Last seen ${seen(phone.seenAt, now)}` : undefined}>
        <Button label="Remove" onPress={() => setRemoving(phone)} />
      </Row>)}
    </Group> : null}
    {remote.on ? <View style={styles.footer}>
      <Button label="Setup guide" icon="external" quiet onPress={() => openLink(way ? GUIDES[way] : GUIDES.overview)} />
      {relay ? <Button label="Pair a device" icon="plus" disabled={missing} onPress={() => {
        void run(actions.pair).then(state => { if (state?.pairing) setPairing(true); });
      }} /> : null}
    </View> : null}
    {asking && asking !== 'tailscale' ? <Portal><AddressDialog way={asking} computerKey={remote.key} onClose={() => setAsking(null)}
      onUse={origin => { void run(() => actions.relay(origin)); }} /></Portal> : null}
    {pairing && remote.pairing ? <PairDialog pairing={remote.pairing} onClose={() => { setPairing(false); void run(actions.cancelPair); }} /> : null}
    {removing ? <ConfirmDialog title={`Remove ${removing.name}?`} body="It will no longer reach this computer. To use it again, pair it again." confirm="Remove"
      onClose={() => setRemoving(null)} onConfirm={() => { void run(() => actions.revoke(removing.id)); }} /> : null}
    {forgetting ? relay?.kind === 'tailscale' ? <ConfirmDialog title="Stop using Tailscale?" confirm="Remove"
      body="Your devices will no longer reach this computer."
      onClose={() => setForgetting(false)} onConfirm={() => { void run(actions.forget); }} /> : <ConfirmDialog title="Remove this relay?" confirm="Remove"
      body="Your devices will no longer reach this computer. The relay stays where you run it."
      onClose={() => setForgetting(false)} onConfirm={() => { void run(actions.forget); }} /> : null}
  </>;
}

/** Which way a relay is: the engine knows Tailscale or an address, and an address on `workers.dev` is Cloudflare's. */
export function wayOf(relay: RemoteRelay): Way {
  if (relay.kind === 'tailscale') return 'tailscale';
  return /^https:\/\/[^/]+\.workers\.dev\/?$/i.test(relay.origin ?? '') ? 'cloudflare' : 'server';
}

function statusWords(status: Remote['status']): string {
  switch (status) {
    case 'ready': return 'Ready';
    case 'connecting': return 'Connecting…';
    case 'offline': return 'Offline';
    default: return '';
  }
}

/** This computer's key, to set as a relay's `OWNER`, and the address of that relay. */
function AddressDialog({way, computerKey, onUse, onClose}: {way: Exclude<Way, 'tailscale'>; computerKey: string | null; onUse: (origin: string) => void; onClose: () => void}) {
  const styles = useStyles();
  const [origin, setOrigin] = useState('');
  const given = origin.trim();
  const use = () => { if (given) { onClose(); onUse(given); } };
  return <DialogSheet title="Relay address" onClose={onClose} style={styles.keyed} actions={<>
    <Button label="Setup guide" icon="external" quiet onPress={() => openLink(GUIDES[way])} style={styles.lead} />
    <Button label="Cancel" onPress={onClose} />
    <Button label="Use" primary disabled={!given} onPress={use} />
  </>}>
    {computerKey ? <View style={styles.field}>
      <Text style={styles.fieldLabel}>This computer's key</Text>
      <CommandBox command={computerKey} label="this computer's key" onCopy={() => copyText(computerKey)} />
    </View> : null}
    <View style={styles.field}>
      <Text style={styles.fieldLabel}>Address</Text>
      <SingleLineInput autoFocus autoCorrect={false} autoCapitalize="none" keyboardType="url" value={origin} onChangeText={setOrigin}
        placeholder={way === 'cloudflare' ? 'https://umbratic-relay.you.workers.dev' : 'https://relay.example.com'}
        accessibilityLabel="Relay address" onSubmitEditing={use} />
    </View>
  </DialogSheet>;
}

function seen(at: number, now: number): string {
  const ago = since(at, now);
  return ago === 'now' ? 'just now' : `${ago} ago`;
}

/** The QR, short 6-character code, 16-word pairing phrase (when directly reachable), and pairing link. */
function PairDialog({pairing, onClose}: {pairing: RemotePairing; onClose: () => void}) {
  const styles = useStyles();
  const [copied, setCopied] = useState<'code' | 'phrase' | null>(null);
  const words = pairing.phrase ? pairing.phrase.split(/\s+/).filter(Boolean) : [];
  const copy = (kind: 'code' | 'phrase', value: string) => {
    copyText(value);
    setCopied(kind);
    setTimeout(() => setCopied(current => (current === kind ? null : current)), 1600);
  };
  return <Dialog title="Pair a device" onClose={onClose} style={styles.pairing} actions={<Button label="Done" primary onPress={onClose} />}>
    <View style={styles.qrBox}><Qr rows={pairing.rows} /></View>
    {pairing.code ? <View style={styles.field}>
      <Text style={styles.fieldLabel}>Pairing code (for local Wi-Fi or IP address)</Text>
      <View style={styles.codeRow}>
        <Text selectable style={styles.codeValue}>{pairing.code}</Text>
        <Button label={copied === 'code' ? 'Copied' : 'Copy'} icon={copied === 'code' ? 'check' : 'copy'}
          onPress={() => copy('code', pairing.code)} />
      </View>
    </View> : null}
    {words.length === 16 ? <View style={styles.field}>
      <View style={styles.phraseHead}>
        <Text style={styles.fieldLabel}>Or type these 16 words on another computer</Text>
        <Button label={copied === 'phrase' ? 'Copied' : 'Copy'} icon={copied === 'phrase' ? 'check' : 'copy'} quiet
          onPress={() => copy('phrase', pairing.phrase!)} />
      </View>
      <View style={styles.phraseGrid}>
        {words.map((word, index) => <View key={index} style={styles.phraseWord}>
          <Text selectable={false} style={styles.phraseNum}>{index + 1}</Text>
          <Text selectable style={styles.phraseText}>{word}</Text>
        </View>)}
      </View>
    </View> : null}
    <View style={styles.field}>
      <Text style={styles.fieldLabel}>Or copy this link</Text>
      <CommandBox command={pairing.link} label="the pairing link" lines={1} onCopy={() => copyText(pairing.link)} />
    </View>
  </Dialog>;
}

/** Tailscale's mark: nine dots, the middle row and the one below its centre solid, the rest faint. */
const TAILSCALE_SOLID = [[3, 12], [12, 12], [21, 12], [12, 21]];
const TAILSCALE_FAINT = [[3, 3], [12, 3], [21, 3], [3, 21], [21, 21]];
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
    {TAILSCALE_FAINT.map(([cx, cy]) => <Circle key={`${cx},${cy}`} cx={cx} cy={cy} r={2.7} fill={colors.text} opacity={0.22} />)}
    {TAILSCALE_SOLID.map(([cx, cy]) => <Circle key={`${cx},${cy}`} cx={cx} cy={cy} r={2.7} fill={colors.text} />)}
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

const useStyles = themed(colors => StyleSheet.create({
  // Wide enough for a key, 43 characters, beside its Copy button.
  keyed: {width: 480},
  pairing: {width: 440},
  qrBox: {alignItems: 'center', alignSelf: 'center', borderRadius: 12, overflow: 'hidden'},
  field: {gap: 6},
  fieldLabel: {fontSize: 12.5, color: colors.muted},
  codeRow: {flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', gap: 10, paddingHorizontal: 12, paddingVertical: 8,
    borderRadius: 10, backgroundColor: colors.code, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  codeValue: {fontFamily: mono, fontSize: 18, fontWeight: '600', letterSpacing: 2, color: colors.text},
  phraseHead: {flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between'},
  phraseGrid: {flexDirection: 'row', flexWrap: 'wrap', gap: 6, padding: 10, borderRadius: 10, backgroundColor: colors.code,
    borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  phraseWord: {width: '23%', flexDirection: 'row', alignItems: 'baseline', gap: 5},
  phraseNum: {fontSize: 11, color: colors.faint, fontVariant: ['tabular-nums'], minWidth: 14, textAlign: 'right'},
  phraseText: {fontFamily: mono, fontSize: 13, color: colors.text},
  lead: {marginRight: 'auto'},
  footer: {flexDirection: 'row', justifyContent: 'space-between', alignItems: 'center'},
}));
