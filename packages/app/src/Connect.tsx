import React, {useEffect, useRef} from 'react';
import {Image, ScrollView, StyleSheet, Text, View, type ImageStyle, type StyleProp} from 'react-native';
import {themed, useTheme} from './theme';
import {Button, CommandBox} from './controls';
import {copyText, onReturn, openLink} from './host';
import {Icon} from './Icon';
import type {Provider, ProviderId} from './protocol';
import {ProviderMark} from './ProviderMark';

const logo = require('../assets/umbratic.png');

/** What the engine is doing with a CLI, as its row says it. */
const BUSY = {installing: 'Installing…', updating: 'Updating…', signingIn: 'Finish signing in in your browser…'};

/** One CLI: its mark and name, and what it needs next: installing, signing in, or a newer version. */
function ProviderRow({provider, last, onRefresh, onInstall, onUpdate, onSignIn, onCancel}: {provider: Provider; last: boolean} & ProviderActions) {
  const {colors} = useTheme(); const styles = useStyles();
  const checkAgain = <Button label="Check again" quiet onPress={() => onRefresh()} accessibilityLabel={`Check again for ${provider.name}`} />;
  let state: React.ReactNode;
  let detail: React.ReactNode = null;
  if (provider.busy) {
    const doing = {installing: 'installing', updating: 'updating', signingIn: 'signing in to'}[provider.busy];
    state = <Button label="Cancel" onPress={() => onCancel(provider.id)} accessibilityLabel={`Cancel ${doing} ${provider.name}`} />;
    detail = <View style={styles.detail}>
      <Text accessibilityLiveRegion="polite" style={styles.waiting}>{BUSY[provider.busy]}</Text>
      {provider.busy === 'signingIn' && provider.link ? <View style={styles.actions}>
        <Button label="Open sign-in page" icon="external" quiet onPress={() => openLink(provider.link!)} />
      </View> : null}
    </View>;
  } else if (provider.signedIn) {
    state = <View style={styles.connected}>
      <Icon name="check" color={colors.pass} size={15} stroke={2.2} />
      <Text style={styles.connectedText}>Connected</Text>
      {provider.version ? <Text style={styles.version}>{provider.version}</Text> : null}
      {provider.newer ? <Button label={`Update to ${provider.newer}`} onPress={() => onUpdate(provider.id)}
        accessibilityLabel={`Update ${provider.name} to ${provider.newer}`} style={styles.update} /> : null}
    </View>;
  } else if (!provider.installed) {
    state = <Button label="Install" primary onPress={() => onInstall(provider.id)} accessibilityLabel={`Install ${provider.name}`} />;
    // The maker's own command, for a terminal, once installing from here has not worked.
    if (provider.error) detail = <View style={styles.detail}>
      <CommandBox command={provider.install} onCopy={() => copyText(provider.install)} />
      <View style={styles.actions}>{checkAgain}</View>
    </View>;
  } else if (provider.canSignIn) {
    state = <Button label="Sign in" primary onPress={() => onSignIn(provider.id)} accessibilityLabel={`Sign in to ${provider.name}`} />;
  } else {
    state = <Text style={styles.state}>Not signed in</Text>;
    detail = <View style={styles.detail}>
      <CommandBox command={provider.signIn} onCopy={() => copyText(provider.signIn)} />
      <View style={styles.actions}>{checkAgain}</View>
    </View>;
  }
  return <View style={[styles.provider, last && {borderBottomWidth: 0}]}>
    <View style={styles.providerTop}>
      <View style={styles.mark}><ProviderMark provider={provider.id} size={18} color={provider.id === 'codex' ? colors.text : undefined} /></View>
      <Text style={styles.name}>{provider.name}</Text>
      {state}
    </View>
    {provider.error ? <Text accessibilityRole="alert" style={styles.error}>{provider.error}</Text> : null}
    {detail}
  </View>;
}

export type ProviderActions = {
  /** Looks for the CLIs again; with `updates`, for their newest versions too. */
  onRefresh: (updates?: boolean) => void;
  onInstall: (id: ProviderId) => void; onUpdate: (id: ProviderId) => void; onSignIn: (id: ProviderId) => void;
  /** Stops an install, an update or a sign-in. */
  onCancel: (id: ProviderId) => void;
};

/**
 * The three CLIs in a framed list, each with what it needs next. The Connect screen and Settings both show it. While
 * it is on screen it looks again as it appears and each time the person comes back to Umbratic, so what they did in a
 * terminal or a browser shows without a button.
 */
export function ProviderList({providers, ...actions}: {providers: Provider[]} & ProviderActions) {
  const styles = useStyles();
  const refresh = useRef(actions.onRefresh);
  refresh.current = actions.onRefresh;
  useEffect(() => {
    refresh.current();
    return onReturn(() => refresh.current());
  }, []);
  return <View style={styles.list}>
    {providers.map((provider, index) => <ProviderRow key={provider.id} provider={provider} last={index === providers.length - 1} {...actions} />)}
  </View>;
}

/** The logo, drawn in the theme's ink. */
export function Logo({style}: {style?: StyleProp<ImageStyle>}) {
  const {colors, dark} = useTheme();
  return <Image source={logo} accessibilityLabel="Umbratic" style={[style, dark && {tintColor: colors.logo}]} resizeMode="contain" />;
}

/** Shown until a CLI is connected, and from Connections in the folder menu: the three CLIs and how to connect each. */
export function Connect({providers, onContinue, ...actions}: {providers: Provider[]; onContinue: () => void} & ProviderActions) {
  const styles = useStyles();
  const ready = providers.some(provider => provider.signedIn);
  return <ScrollView contentContainerStyle={styles.page}>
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
  provider: {paddingHorizontal: 14, paddingVertical: 12, borderBottomWidth: StyleSheet.hairlineWidth, borderBottomColor: colors.hairline, gap: 8},
  providerTop: {flexDirection: 'row', alignItems: 'center', gap: 10, minHeight: 30},
  mark: {width: 30, height: 30, borderRadius: 8, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, alignItems: 'center', justifyContent: 'center'},
  name: {flex: 1, fontSize: 15, fontWeight: '500', color: colors.text},
  state: {fontSize: 13, color: colors.muted},
  connected: {flexDirection: 'row', alignItems: 'center', gap: 5},
  connectedText: {fontSize: 13, color: colors.text},
  version: {fontSize: 12, color: colors.muted, marginLeft: 3},
  update: {marginLeft: 8},
  detail: {marginLeft: 40, gap: 6},
  actions: {flexDirection: 'row', justifyContent: 'flex-end', gap: 6},
  waiting: {fontSize: 13, color: colors.secondary},
  error: {marginLeft: 40, fontSize: 12, lineHeight: 17, color: colors.danger},
  continue: {alignSelf: 'center', marginTop: 22, paddingHorizontal: 22, height: 34},
}));
