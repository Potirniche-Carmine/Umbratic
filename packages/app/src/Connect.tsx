import React, {useEffect, useRef, useState} from 'react';
import {Image, ScrollView, StyleSheet, Text, View, type ImageStyle, type StyleProp} from 'react-native';
import {themed, useTheme} from './theme';
import {Button, CommandBox} from './controls';
import {Dialog} from './Dialog';
import {copyText, noFocusRing, onReturn, openLink} from './host';
import type {Provider, ProviderId} from './protocol';
import {ProviderMark} from './ProviderMark';

const logo = require('../assets/umbratic.png');

/** What the engine is doing with a CLI, as its row says it. */
const BUSY = {installing: 'Installing…', updating: 'Updating…', signingIn: 'Finish signing in in your browser…'};

/** The command that does in a terminal what the row could not do from here. */
function terminalCommand(provider: Provider): string {
  if (!provider.installed) return provider.install;
  return provider.signedIn ? `${provider.cli} update` : provider.signIn;
}

/**
 * One CLI: its mark, its name over a dot and a line that say how it stands, and at the right what it needs next. The
 * row is the same height and its name and line are in the same place whatever it says, so nothing moves when a CLI
 * changes.
 */
function ProviderRow({provider, last, onDetails, onInstall, onUpdate, onSignIn, onCancel}: {
  provider: Provider; last: boolean; onDetails: () => void;
} & Omit<ProviderActions, 'onRefresh'>) {
  const {colors} = useTheme(); const styles = useStyles();
  const busy = provider.busy;
  const error = !busy && provider.error ? provider.error.replace(/\s+/g, ' ').trim() : null;
  const connected = !busy && !error && provider.signedIn;
  const line = busy ? BUSY[busy] : error ?? (provider.signedIn ? `Connected${provider.version ? ` · ${provider.version}` : ''}` : provider.installed ? 'Not signed in' : 'Not installed');
  let actions: React.ReactNode;
  if (busy) {
    const doing = {installing: 'installing', updating: 'updating', signingIn: 'signing in to'}[busy];
    actions = <>
      {busy === 'signingIn' && provider.link ? <Button label="Open sign-in page" icon="external" quiet onPress={() => openLink(provider.link!)} /> : null}
      <Button label="Cancel" style={styles.next} onPress={() => onCancel(provider.id)} accessibilityLabel={`Cancel ${doing} ${provider.name}`} />
    </>;
  } else {
    const details = error ? <Button label="Details" quiet onPress={onDetails} accessibilityLabel={`What went wrong with ${provider.name}`} /> : null;
    const next = provider.signedIn
      ? provider.newer ? <Button label={`Update to ${provider.newer}`} onPress={() => onUpdate(provider.id)} accessibilityLabel={`Update ${provider.name} to ${provider.newer}`} /> : null
      : !provider.installed ? <Button label="Install" primary style={styles.next} onPress={() => onInstall(provider.id)} accessibilityLabel={`Install ${provider.name}`} />
      : provider.canSignIn ? <Button label="Sign in" primary style={styles.next} onPress={() => onSignIn(provider.id)} accessibilityLabel={`Sign in to ${provider.name}`} />
      // A CLI that signs in only in a terminal: the dialog has its command.
      : <Button label="Sign in…" primary style={styles.next} onPress={onDetails} accessibilityLabel={`How to sign in to ${provider.name}`} />;
    actions = <>{details}{next}</>;
  }
  return <View style={[styles.provider, last && {borderBottomWidth: 0}]}>
    <View style={styles.mark}><ProviderMark provider={provider.id} size={18} color={provider.id === 'codex' || provider.id === 'grok' ? colors.text : undefined} /></View>
    <View style={styles.copy}>
      <Text selectable={false} numberOfLines={1} style={styles.name}>{provider.name}</Text>
      <View style={styles.lineRow}>
        <View style={[styles.dot, {backgroundColor: busy ? colors.working : error ? colors.danger : provider.signedIn ? colors.pass : colors.faint}]} />
        <Text numberOfLines={1} accessibilityRole={error ? 'alert' : undefined} accessibilityLiveRegion="polite"
          style={[styles.line, connected && {color: colors.secondary}, error ? {color: colors.danger} : null]}>{line}</Text>
      </View>
    </View>
    <View style={styles.actions}>{actions}</View>
  </View>;
}

/** What went wrong with a CLI in full, or how to sign in to one that does so only in a terminal, with the command. */
function ProviderDetails({provider, onClose}: {provider: Provider; onClose: () => void}) {
  const styles = useStyles();
  const command = terminalCommand(provider);
  return <Dialog title={provider.name} onClose={onClose} style={styles.details} actions={<Button label="Done" primary onPress={onClose} />}>
    {provider.error ? <Text selectable {...noFocusRing} accessibilityRole="alert" style={styles.detailsError}>{provider.error}</Text> : null}
    <Text style={styles.detailsLead}>{provider.error ? 'You can also run this in a terminal:' : 'Run this in a terminal and sign in there:'}</Text>
    <CommandBox command={command} onCopy={() => copyText(command)} />
  </Dialog>;
}

export type ProviderActions = {
  /** Looks for the CLIs again; with `updates`, for their newest versions too. */
  onRefresh: (updates?: boolean) => void;
  onInstall: (id: ProviderId) => void; onUpdate: (id: ProviderId) => void; onSignIn: (id: ProviderId) => void;
  /** Stops an install, an update or a sign-in. */
  onCancel: (id: ProviderId) => void;
};

/**
 * The CLIs in a framed list, each with what it needs next. The Connect screen and Settings both show it. While it is
 * on screen it looks again as it appears and each time the person comes back to Umbratic, so what they did in a
 * terminal or a browser shows without a button.
 */
export function ProviderList({providers, onRefresh, ...actions}: {providers: Provider[]} & ProviderActions) {
  const styles = useStyles();
  const [details, setDetails] = useState<ProviderId | null>(null);
  const refresh = useRef(onRefresh);
  refresh.current = onRefresh;
  useEffect(() => {
    refresh.current();
    return onReturn(() => refresh.current());
  }, []);
  // The dialog goes away with what it was about: an error that cleared, or a sign-in that took.
  const explained = providers.find(provider => provider.id === details && !provider.busy && (provider.error || !provider.signedIn));
  return <View style={styles.list}>
    {providers.map((provider, index) => <ProviderRow key={provider.id} provider={provider} last={index === providers.length - 1}
      onDetails={() => setDetails(provider.id)} {...actions} />)}
    {explained ? <ProviderDetails provider={explained} onClose={() => setDetails(null)} /> : null}
  </View>;
}

/** The logo, drawn in the theme's ink. */
export function Logo({style}: {style?: StyleProp<ImageStyle>}) {
  const {colors, dark} = useTheme();
  return <Image source={logo} accessibilityLabel="Umbratic" style={[style, dark && {tintColor: colors.logo}]} resizeMode="contain" />;
}

/** Shown until a CLI is connected, and from Connections in the folder menu: the CLIs and how to connect each. */
export function Connect({providers, onContinue, ...actions}: {providers: Provider[]; onContinue: () => void} & ProviderActions) {
  const styles = useStyles();
  const ready = providers.some(provider => provider.signedIn);
  return <ScrollView {...noFocusRing} contentContainerStyle={styles.page} keyboardShouldPersistTaps="handled">
    <View style={styles.column}>
      <Logo style={styles.logo} />
      <Text style={styles.title}>Connect at least one</Text>
      <ProviderList providers={providers} {...actions} />
      <Button label="Continue" primary disabled={!ready} onPress={onContinue} style={styles.continue} />
    </View>
  </ScrollView>;
}

/** After connecting, until there is a folder: one button that opens the folder browser. */
export function NoFolder({onAdd}: {onAdd: () => void}) {
  const styles = useStyles();
  return <View style={styles.page}>
    <View style={[styles.column, styles.center]}>
      <Logo style={styles.logo} />
      <Text style={[styles.title, styles.titleOnly]}>Add a folder for your team to work in</Text>
      <Button label="Choose folder…" primary onPress={onAdd} style={styles.continue} />
    </View>
  </View>;
}

const useStyles = themed(colors => StyleSheet.create({
  page: {flexGrow: 1, alignItems: 'center', justifyContent: 'center', padding: 32},
  // Wide enough for the longest install command on one line.
  column: {width: 620, maxWidth: '100%', alignItems: 'stretch'},
  center: {alignItems: 'center'},
  logo: {width: 32, height: 40, alignSelf: 'center'},
  title: {fontSize: 20, fontWeight: '600', color: colors.text, textAlign: 'center', marginTop: 18, marginBottom: 22},
  titleOnly: {marginBottom: 0},
  list: {borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, borderRadius: 12, overflow: 'hidden'},
  // One height for every state: a button coming or going, or a longer line, moves nothing.
  provider: {flexDirection: 'row', alignItems: 'center', gap: 10, height: 58, paddingHorizontal: 14,
    borderBottomWidth: StyleSheet.hairlineWidth, borderBottomColor: colors.hairline},
  mark: {width: 30, height: 30, borderRadius: 8, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, alignItems: 'center', justifyContent: 'center'},
  copy: {flex: 1, minWidth: 0, gap: 1},
  name: {fontSize: 15, lineHeight: 20, fontWeight: '500', color: colors.text},
  lineRow: {flexDirection: 'row', alignItems: 'center', gap: 6, height: 18},
  // Always there, so the words beside it start in the same place in every state.
  dot: {width: 7, height: 7, borderRadius: 3.5},
  line: {flexShrink: 1, fontSize: 13, lineHeight: 18, color: colors.muted},
  actions: {flexDirection: 'row', alignItems: 'center', gap: 6},
  // Install, Sign in and Cancel take each other's place: one width, so the swap moves nothing.
  next: {minWidth: 76},
  details: {width: 460},
  detailsError: {fontSize: 13, lineHeight: 19, color: colors.danger},
  detailsLead: {fontSize: 13, lineHeight: 19, color: colors.secondary, marginBottom: -6},
  continue: {alignSelf: 'center', marginTop: 22, paddingHorizontal: 22, height: 34},
}));
