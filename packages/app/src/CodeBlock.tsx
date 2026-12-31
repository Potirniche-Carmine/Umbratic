import React, {createContext, memo, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode} from 'react';
import {ScrollView, StyleSheet, Text, TextInput, View, type StyleProp, type TextStyle, type ViewStyle} from 'react-native';
import {mono, type Colors} from './colors';
import {Hoverable} from './controls';
import {copyText, hoverProps, ios, isScrolling, noFocusRing} from './host';
import {Icon} from './Icon';
import {isRunnableLang, prepareShellCommand} from './markdownBlocks';
import {holdsPress} from './pressable';
import type {ShellEvent} from './protocol';
import {detectLanguage, tokenColor, tokenizeCode, type Token} from './syntax';
import {themed, useTheme} from './theme';

/**
 * Native selectable text: on iOS uses a non-editable multiline `UITextView` (`TextInput editable={false} multiline
 * scrollEnabled={false}`) so double-tap word selection, drag selection handles, and multi-paragraph selection work
 * natively with the system Copy menu instead of React Native `<Text selectable>`'s whole-block long-press only.
 * The field ignores a press on the text inside it, so content with a link, file or mention to tap stays a Text.
 */
export function SelectableText({children, style, streaming = false}: {
  children: ReactNode; style?: StyleProp<TextStyle>; streaming?: boolean;
}) {
  const styles = useStyles();
  if (ios && !streaming && !holdsPress(children)) {
    return <TextInput editable={false} multiline scrollEnabled={false} contextMenuHidden={false} dataDetectorTypes="link"
      style={[style, styles.iosSelectable]}>{children}</TextInput>;
  }
  return <Text selectable {...noFocusRing} style={style}>{children}</Text>;
}

/** Provided near desktop chat so shell-like code blocks can run commands on the chat's computer. */
export type ShellRunner = {
  channelId: string;
  run: (channelId: string, command: string, lang?: string) => Promise<{id: string}>;
  write: (id: string, text: string) => Promise<null>;
  stop: (id: string) => Promise<null>;
  onShell: (heard: (event: ShellEvent) => void) => () => void;
};

export const ShellRunnerContext = createContext<ShellRunner | null>(null);

const MAX_SHELL_OUTPUT = 200_000;
const trimOutput = (text: string) => (text.length > MAX_SHELL_OUTPUT ? text.slice(text.length - MAX_SHELL_OUTPUT) : text);

type ShellRun =
  | {kind: 'idle'}
  | {kind: 'running'; id: string | null; output: string}
  | {kind: 'done'; output: string; exit: number | null; error: string | null};

type Styles = ReturnType<typeof useStyles>;

const CodeLines = memo(function CodeLines({text, highlighted, styles, colors, innerStyle, streaming = false}: {
  text: string; highlighted: Token[][] | null; styles: Styles; colors: Colors; innerStyle?: StyleProp<ViewStyle>; streaming?: boolean;
}) {
  return <View style={innerStyle ?? styles.codeInner}>
    {highlighted
      ? <SelectableText streaming={streaming} style={styles.codeText}>
        {highlighted.map((lineTokens, row) => <React.Fragment key={row}>
          {row > 0 ? '\n' : null}
          {lineTokens.map((token, idx) => (token.kind === 'plain' ? token.text : <Text key={idx} style={{color: tokenColor(token.kind,
            colors)}}>{token.text}</Text>))}
        </React.Fragment>)}
      </SelectableText>
      : <SelectableText streaming={streaming} style={styles.codeText}>{text}</SelectableText>}
  </View>;
});

function useShellRun(runner: ShellRunner | null, text: string, lang?: string) {
  const [run, setRun] = useState<ShellRun>({kind: 'idle'});
  const [inputText, setInputText] = useState('');
  const unsubRef = useRef<(() => void) | null>(null);
  const activeIdRef = useRef<string | null>(null);
  const stopListening = useCallback(() => {
    unsubRef.current?.();
    unsubRef.current = null;
  }, []);
  useEffect(() => stopListening, [stopListening]);

  const onRun = useCallback(() => {
    if (!runner) return;
    if (activeIdRef.current) void runner.stop(activeIdRef.current).catch(() => null);
    stopListening();
    activeIdRef.current = null;
    setInputText('');
    setRun({kind: 'running', id: null, output: ''});
    const pending: ShellEvent[] = [];
    let resolvedId: string | null = null;
    const handleEvent = (event: ShellEvent) => {
      if (event.output) setRun(prev => (prev.kind === 'running' ? {...prev, output: trimOutput(prev.output + event.output)} : prev));
      if (event.exit !== undefined) {
        activeIdRef.current = null;
        stopListening();
        setRun(prev => ({kind: 'done', output: prev.kind === 'idle' ? '' : prev.output, exit: event.exit ?? null, error: null}));
      }
    };
    unsubRef.current = runner.onShell(event => {
      if (resolvedId === null) pending.push(event);
      else if (event.id === resolvedId) handleEvent(event);
    });
    void runner.run(runner.channelId, prepareShellCommand(text, lang), lang).then(res => {
      resolvedId = res.id;
      activeIdRef.current = res.id;
      for (const event of pending.splice(0)) if (event.id === resolvedId) handleEvent(event);
    }, (err: unknown) => {
      activeIdRef.current = null;
      stopListening();
      setRun({kind: 'done', output: '', exit: null, error: err instanceof Error ? err.message : String(err)});
    });
  }, [runner, text, lang, stopListening]);

  const onStop = useCallback(() => {
    if (runner && activeIdRef.current) void runner.stop(activeIdRef.current).catch(() => null);
  }, [runner]);

  const onSubmitInput = useCallback(() => {
    if (!runner || !activeIdRef.current) return;
    const toSend = `${inputText}\n`;
    setInputText('');
    void runner.write(activeIdRef.current, toSend).catch(() => null);
  }, [runner, inputText]);

  return {run, inputText, setInputText, onRun, onStop, onSubmitInput};
}

function ShellPanel({shell, styles, colors}: {shell: ReturnType<typeof useShellRun>; styles: Styles; colors: Colors}) {
  const outScrollRef = useRef<ScrollView | null>(null);
  const {run} = shell;
  if (run.kind === 'idle') return null;
  const err = run.kind === 'done' ? run.error : null;
  return <View style={styles.shellPanel}>
    {run.output || err ? <ScrollView ref={outScrollRef} style={styles.shellScroll} contentContainerStyle={styles.shellScrollInner}
      onContentSizeChange={() => outScrollRef.current?.scrollToEnd({animated: false})}>
      {run.output ? <SelectableText streaming={run.kind === 'running'} style={styles.shellOutput}>{run.output}</SelectableText> : null}
      {err ? <SelectableText style={styles.shellError}>{err}</SelectableText> : null}
    </ScrollView> : null}
    <View style={styles.shellFooter}>
      {run.kind === 'running' ? <>
        <TextInput value={shell.inputText} onChangeText={shell.setInputText} onSubmitEditing={shell.onSubmitInput}
          placeholder="Type input..." placeholderTextColor={colors.faint} returnKeyType="send" blurOnSubmit={false}
          autoCapitalize="none" autoCorrect={false} style={[styles.shellInput, noFocusRing]} />
        <Hoverable accessibilityRole="button" accessibilityLabel="Stop command" onPress={shell.onStop} hitSlop={4}
          style={({hovered, pressed}) => [styles.shellStopBtn, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
          <Text selectable={false} style={styles.copyText}>Stop</Text>
        </Hoverable>
      </> : (!run.error && (run.exit === 0 ? <Icon name="check" color={colors.muted} size={12} /> : (
        <Text selectable={false} style={run.exit !== null ? styles.shellExitError : styles.shellExitMuted}>
          {run.exit !== null ? `Exit ${run.exit}` : 'Stopped'}
        </Text>
      )))}
    </View>
  </View>;
}

function CodeActionButton({label, icon, text, visible, active, onPress, styles, colors}: {
  label: string; icon: 'play' | 'close' | 'copy' | 'check'; text: string; visible: boolean; active?: boolean;
  onPress: () => void; styles: Styles; colors: Colors;
}) {
  return <Hoverable accessibilityRole="button" accessibilityLabel={label} onPress={onPress} hitSlop={4}
    style={({hovered, pressed}) => [styles.copyBtn, (visible || hovered) && styles.copyBtnVisible,
      hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
    <Icon name={icon} color={active ? colors.text : colors.muted} size={icon === 'play' || icon === 'close' ? 11 : 12} />
    <Text selectable={false} style={[styles.copyText, active && {color: colors.text}]}>{text}</Text>
  </Hoverable>;
}

function CodeActions({canRun, shell, visible, copied, onCopy, styles, colors}: {
  canRun: boolean; shell: ReturnType<typeof useShellRun>; visible: boolean; copied: boolean;
  onCopy: () => void; styles: Styles; colors: Colors;
}) {
  /**
   * Everything running in a chat, browsers first, then computer-use windows, subagents, commands, and tasks, each oldest
   * first. A live browser or computer window opens its preview popup; agents at work other than the lead (a DM's
   * subagents; a channel's workers and reviewer) open their log; a channel's tasks being worked on open their thread; and
   * the sub-agents, commands and to-dos in `logs`, the steps of the turns under way: a sub-agent or a command opens what
   * it did, a to-do nothing.
   */
  const running = shell.run.kind === 'running';
  const runLabel = shell.run.kind === 'done' ? 'Run again' : 'Run';
  return <View style={styles.codeActions}>
    {canRun ? <CodeActionButton label={runLabel} icon={running ? 'close' : 'play'} text={running ? 'Stop' : runLabel}
      visible={visible} onPress={running ? shell.onStop : shell.onRun} styles={styles} colors={colors} /> : null}
    <CodeActionButton label="Copy code" icon={copied ? 'check' : 'copy'} text={copied ? 'Copied' : 'Copy'}
      visible={visible} active={copied} onPress={onCopy} styles={styles} colors={colors} />
  </View>;
}

function noLangPad(canRun: boolean, runKind: ShellRun['kind']): number {
  if (!canRun) return 68;
  return runKind === 'done' ? 142 : 114;
}

/**
 * Fenced code block rendered without a nested ScrollView so vertical wheel scrolling over code always scrolls the
 * enclosing chat or sidebar cleanly on macOS, Windows, and web. Long lines wrap and can be copied with one click.
 * When `ShellRunnerContext` is present and the language is shell-like (or unset), a Run button runs the command
 * inside Umbratic with a live output panel underneath.
 */
export const CodeBlock = memo(function CodeBlock({text, lang, marginTop, streaming = false, hideRun = false}: {
  text: string; lang?: string; marginTop: number; streaming?: boolean; hideRun?: boolean;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const runner = useContext(ShellRunnerContext);
  const canRun = Boolean(runner) && !streaming && !hideRun && isRunnableLang(lang);
  const [hovered, setHovered] = useState(false);
  const [copied, setCopied] = useState(false);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const shell = useShellRun(runner, text, lang);
  useEffect(() => () => { if (timer.current !== undefined) clearTimeout(timer.current); }, []);
  const detected = useMemo(() => detectLanguage(lang), [lang]);
  const highlighted = useMemo(() => (streaming || detected === 'plain' ? null : tokenizeCode(text, detected)), [text, detected, streaming]);
  const onCopy = () => {
    copyText(text);
    setCopied(true);
    if (timer.current !== undefined) clearTimeout(timer.current);
    timer.current = setTimeout(() => setCopied(false), 1600);
  };
  const visible = hovered || copied || shell.run.kind === 'running';
  const actions = <CodeActions canRun={canRun} shell={shell} visible={visible} copied={copied} onCopy={onCopy} styles={styles} colors={colors} />;
  return <View {...hoverProps(next => { if (!next || !isScrolling()) setHovered(next); })} style={[styles.codeBlock, {marginTop}]}>
    {lang ? <>
      <View style={styles.codeBar}><Text selectable={false} style={styles.codeLang}>{lang}</Text>{actions}</View>
      <CodeLines text={text} highlighted={highlighted} styles={styles} colors={colors} streaming={streaming} />
    </> : <View style={styles.codeNoLangWrap}>
      <CodeLines text={text} highlighted={highlighted} styles={styles} colors={colors}
        innerStyle={[styles.codeInnerNoLang, {paddingRight: noLangPad(canRun, shell.run.kind)}]} streaming={streaming} />
      <View style={styles.codeActionsFloat}>{actions}</View>
    </View>}
    <ShellPanel shell={shell} styles={styles} colors={colors} />
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  codeBlock: {backgroundColor: colors.code, borderRadius: 10, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, overflow: 'hidden'},
  codeBar: {flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingLeft: 12, paddingRight: 6, paddingTop: 5, paddingBottom: 2},
  codeLang: {fontSize: 11, fontWeight: '500', color: colors.muted, textTransform: 'lowercase'},
  codeActions: {flexDirection: 'row', alignItems: 'center', gap: 2},
  codeNoLangWrap: {position: 'relative'}, codeActionsFloat: {position: 'absolute', top: 8, right: 6},
  copyBtn: {flexDirection: 'row', alignItems: 'center', gap: 4, paddingHorizontal: 7, height: 22, borderRadius: 6, opacity: 0.65},
  copyBtnVisible: {opacity: 1}, copyText: {fontSize: 11.5, fontWeight: '500', color: colors.muted},
  codeInner: {paddingHorizontal: 12, paddingTop: 2, paddingBottom: 10}, codeInnerNoLang: {paddingHorizontal: 12, paddingVertical: 10},
  codeText: {fontFamily: mono, fontSize: 13, lineHeight: 19, color: colors.text},
  shellPanel: {borderTopWidth: StyleSheet.hairlineWidth, borderTopColor: colors.hairline},
  shellScroll: {maxHeight: 240}, shellScrollInner: {paddingHorizontal: 12, paddingVertical: 8},
  shellOutput: {fontFamily: mono, fontSize: 12.5, lineHeight: 18, color: colors.text},
  shellError: {fontFamily: mono, fontSize: 12.5, lineHeight: 18, color: colors.danger},
  shellFooter: {flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', gap: 8, paddingHorizontal: 12, paddingVertical: 6,
    borderTopWidth: StyleSheet.hairlineWidth, borderTopColor: colors.hairline},
  shellInput: {flex: 1, fontFamily: mono, fontSize: 12.5, color: colors.text, paddingVertical: 2, minWidth: 0},
  shellStopBtn: {paddingHorizontal: 8, height: 22, borderRadius: 6, alignItems: 'center', justifyContent: 'center'},
  shellExitError: {fontSize: 11.5, fontWeight: '500', color: colors.danger}, shellExitMuted: {fontSize: 11.5, fontWeight: '500', color: colors.muted},
  iosSelectable: {padding: 0, paddingTop: 0, paddingBottom: 0, paddingHorizontal: 0},
}));
