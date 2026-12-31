import React, {createContext, memo, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode} from 'react';
import {Pressable, ScrollView, StyleSheet, Text, TextInput, View, type StyleProp, type TextStyle} from 'react-native';
import {mono, sans, type Colors} from './colors';
import {copyText, cursorStyle, hoverProps, ios, isScrolling, macos, noFocusRing, openLink, pressableHover, useHoverCursor, web, windows} from './host';
import {Icon} from './Icon';
import {codeRuns, groupMarkdownSections, isRunnableLang, opaqueOver, parseBlocks, placePictures, prepareShellCommand, splitStablePrefix, splitStreamingParagraph,
  type ListItem, type MarkdownSection, type ProseBlock} from './markdownBlocks';
import {holdsPress, proseRuns} from './pressable';
import type {MessageImage, ShellEvent} from './protocol';
import {detectLanguage, linkAddress, namesFile, codedFileLink, tokenizeCode, type Token, type TokenKind} from './syntax';
import {themed, useTheme} from './theme';
import {ReplyPictures, type ImagePreview} from './Thumb';

/**
 * The part of Markdown agents write in chat, drawn with plain Text: paragraphs, **bold**, *italic*, ~~struck~~, `code`
 * on a gray ground, a file's name or path in blue without one, fenced code, nested and task lists, quotes, rules,
 * headings, pipe tables, links that open in the browser, and a teammate's @handle in blue on a blue ground, which
 * opens what it did. A picture is drawn when the engine kept it for the message, and is a link otherwise. Written here rather than taken from a library so it stays small and draws the same on every host.
 */
export {parseBlocks};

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

function trimOutput(text: string): string {
  return text.length > MAX_SHELL_OUTPUT ? text.slice(text.length - MAX_SHELL_OUTPUT) : text;
}

const HAS_INLINE = /[`*_[@<&~\\]|:\/\//;
// 1 escape, 2 code, 3 bold italic, 4 bold, 5 struck, 6 *italic*, 7 _italic_, 8 link or image, 9 address, 10 @handle,
// 11 HTML pair (12 its tag), 13 <br>, 14 entity.
const INLINE = /(\\[!-\/:-@\[-`{-~])|(``[^\n]+?``|`[^`\n]+`)|(\*\*\*[^*\s][^\n]*?\*\*\*)|(\*\*[^\n]+?\*\*|__[^_\s][^\n]*?__)|(~~[^~\n]+?~~)|(\*[^*\s][^*\n]*?\*)|(_[^_\s][^_\n]*?_)|(!?\[[^\]\n]*\]\((?:<[^>\n]*>|[^)\s]+(?:\s+"[^"\n]*")?|[^)\n"<>]+\.(?:pdf|pptx?|docx?|xlsx?|od[tps]|csv|tsv|png|jpe?g|gif|webp|svg|bmp|html?|md))\))|(<https?:\/\/[^>\s]+>|https?:\/\/[^\s<>]*[^\s<>.,;:!?'")\]*_~])|(@[\p{L}][\p{L}\p{N}_-]*)|(<(kbd|code|b|strong|i|em|s|del)>[^\n]+?<\/\12>)|(<br\s*\/?>)|(&(?:amp|lt|gt|quot|apos|nbsp|#\d{1,6}|#[xX][0-9a-fA-F]{1,6});)/gu;
const WORD = /[\p{L}\p{N}_]/u;
const ENTITIES: Record<string, string> = {amp: '&', lt: '<', gt: '>', quot: '"', apos: "'", nbsp: ' '};
const OPENS_IN_BROWSER = /^(?:https?|mailto):/i;
const CODE_EDGE = <Text style={{fontFamily: sans}}> </Text>;
const BULLETS = ['•', '◦', '▪'];
/** How far a sub-item of a list sits in from the item it is under. */
const LEVEL_INDENT = 18;
const RULE = '─'.repeat(8);

type InlineStyles = {
  code: TextStyle; codeTurn: TextStyle; groundTurn: TextStyle; codeEdge: TextStyle; file: TextStyle; fileCursor: TextStyle; fileHovered: TextStyle; filePressed: TextStyle;
  bold: TextStyle; italic: TextStyle; boldItalic: TextStyle; struck: TextStyle; link: TextStyle; linkHovered: TextStyle;
  mention: TextStyle; mentionCursor: TextStyle; mentionHovered: TextStyle;
};

export {namesFile};

/** The handles a team has, and those of a DM agent's subagents: only these are a teammate's name in a text, not any word after an @. */
const HANDLE = /^(lead|reviewer|worker-\d+|subagent-\d+)$/;
const USER_HANDLE_CACHE = new Map<string, string>();

/** The person's @-mention handle: the first word of their name (stripped to handle characters), or "You". */
export function userHandle(userName?: string): string {
  if (!userName) return 'You';
  const cached = USER_HANDLE_CACHE.get(userName);
  if (cached !== undefined) return cached;
  const first = userName.trim().split(/\s+/)[0] ?? '';
  const cleaned = first.replace(/^@+/, '').replace(/[^\p{L}\p{N}_-]/gu, '');
  const lower = cleaned.toLowerCase();
  const result = (!cleaned || !/^\p{L}/u.test(cleaned) || HANDLE.test(lower) || lower.startsWith('worker-') || lower.startsWith('subagent-')) ? 'You' : cleaned;
  if (USER_HANDLE_CACHE.size >= 64) USER_HANDLE_CACHE.clear();
  USER_HANDLE_CACHE.set(userName, result);
  return result;
}

/** A handle as it stands on its ground: with a space at each end that does not break from it. */
export const mentioned = (handle: string) => ` ${handle} `;

function hasWebSelection(): boolean {
  if (!web) return false;
  const scope = globalThis as {getSelection?: () => {toString(): string} | null};
  return (scope.getSelection?.()?.toString().length ?? 0) > 0;
}

/** A pointer, an underline on hover and a dimming while pressed, for any run of text that opens something. */
function usePressLook() {
  const [bits, setBits] = useState(0);
  const hovered = (web || windows) && (bits & 1) !== 0;
  const pressed = (bits & 2) !== 0;
  useHoverCursor('pointer', hovered);
  // RCTVirtualTextView / RCTTextView on react-native-macos do not implement setOnMouseEnter:/setOnMouseLeave:;
  // cursorStyle('pointer') already sets the native pointer cursor on macOS without attaching View hover handlers.
  // Windows has no cursor style, but tells of the pointer over a text inside a text, so there the hover sets it.
  const props = useMemo<object>(() => {
    const onHover = (next: boolean) => setBits(b => (next ? (b | 1) : 0));
    const pressIn = () => setBits(b => b | 2);
    const pressOut = () => setBits(b => b & ~2);
    return {
      ...(web || windows ? hoverProps(onHover) : {}),
      ...(web ? {onPointerDown: pressIn, onPointerUp: pressOut, onPointerCancel: pressOut} : {}),
      onPressIn: pressIn,
      onPressOut: pressOut,
    };
  }, []);
  return {hovered, pressed, props};
}

const FileLinkInner = memo(function FileLinkInner({code, label, onPress, style, styles}: {
  code: string; label?: string; onPress: (path: string) => void; style?: StyleProp<TextStyle>; styles: InlineStyles;
}) {
  const {hovered, pressed, props} = usePressLook();
  const handlePress = useCallback(() => { if (!hasWebSelection()) onPress(code); }, [onPress, code]);
  const textStyle = !hovered && !pressed
    ? (style ? [styles.fileCursor, style] : styles.fileCursor)
    : [styles.fileCursor, style, hovered && styles.fileHovered, pressed && styles.filePressed];
  return <Text {...props} onPress={handlePress}
    accessibilityRole="link" accessibilityLabel={`Open ${code}`}
    style={textStyle}>
    {label ?? code}
  </Text>;
});

/** Inline clickable file reference with pointer cursor, hover underline/tint, and instant press feedback. */
export function FileLink({code, onPress, style}: {code: string; onPress: (path: string) => void; style?: StyleProp<TextStyle>}) {
  const styles = useStyles();
  return <FileLinkInner code={code} onPress={onPress} style={style} styles={styles} />;
}

/** A link's text: an address opens in the browser, a file's path opens the file. Never fires while text is being selected. */
const LinkText = memo(function LinkText({target, onOpen, styles, children}: {
  target: string; onOpen: (target: string) => void; styles: InlineStyles; children: ReactNode;
}) {
  const {hovered, pressed, props} = usePressLook();
  const handlePress = useCallback(() => { if (!hasWebSelection()) onOpen(target); }, [onOpen, target]);
  return <Text {...props} onPress={handlePress}
    accessibilityRole="link" accessibilityLabel={target}
    style={!hovered && !pressed ? styles.link : [styles.link, hovered && styles.linkHovered, pressed && styles.filePressed]}>
    {children}
  </Text>;
});

function openAddress(url: string) {
  try { openLink(url); } catch { /* a link the system cannot open does nothing */ }
}

/** Inline clickable teammate @handle mention with pointer cursor and subtle hover/press feedback. */
const MentionLink = memo(function MentionLink({label, handle, onPress, styles}: {
  label: string; handle: string; onPress: (handle: string) => void; styles: InlineStyles;
}) {
  const {hovered, pressed, props} = usePressLook();
  const handlePress = useCallback(() => { if (!hasWebSelection()) onPress(handle); }, [onPress, handle]);
  const textStyle = !hovered && !pressed
    ? styles.mentionCursor
    : [styles.mentionCursor, hovered && styles.mentionHovered, pressed && styles.filePressed];
  return <Text {...props} onPress={handlePress}
    accessibilityRole="button" accessibilityLabel={`Inspect ${handle}`}
    style={textStyle}>
    {turns(label, styles.groundTurn)}
  </Text>;
});

/**
 * Text on a ground of its own (code, a teammate's handle), cut where a line can break inside it. On the Mac
 * a ground that goes on past the end of a line is filled out to the edge of the text, so there the runs take turns
 * between two grounds no eye tells apart (one the same would join them), and none goes on past a line.
 */
function turns(text: string, turn: TextStyle): ReactNode {
  return macos ? codeRuns(text).map((run, i) => (i % 2 ? run : <Text key={i} style={turn}>{run}</Text>)) : text;
}

/** Code on its gray ground, with a narrow space of that ground at each end, since a ground ends where its letters do. */
function codeSpan(id: string, code: string, styles: InlineStyles): ReactNode {
  return <Text key={id} style={styles.code}>{CODE_EDGE}{turns(code, styles.codeTurn)}{CODE_EDGE}</Text>;
}

type Styles = ReturnType<typeof useStyles>;
const ON_SURFACE = new WeakMap<Styles, Map<string, Styles>>();

/**
 * The styles with their grounds made solid for the surface the text sits on. Two grounds side by side leave a seam
 * where they meet unless neither shows through, so on the Mac a ground is the colour it would look on that surface.
 */
function onSurface(styles: Styles, colors: Colors, surface: string): Styles {
  if (!macos) return styles;
  let made = ON_SURFACE.get(styles);
  if (!made) { made = new Map(); ON_SURFACE.set(styles, made); }
  let out = made.get(surface);
  if (!out) {
    const code = opaqueOver(colors.code, surface);
    const mention = opaqueOver(colors.mention, surface);
    out = {
      ...styles,
      code: {...styles.code, backgroundColor: code}, codeTurn: {backgroundColor: `${code}fe`},
      mention: {...styles.mention, backgroundColor: mention}, mentionCursor: {...styles.mentionCursor, backgroundColor: mention},
      groundTurn: {backgroundColor: `${mention}fe`},
    };
    made.set(surface, out);
  }
  return out;
}

function entity(token: string): string {
  const name = token.slice(1, -1);
  if (name.charCodeAt(0) !== 35) return ENTITIES[name] ?? token;
  const code = name[1] === 'x' || name[1] === 'X' ? parseInt(name.slice(2), 16) : parseInt(name.slice(1), 10);
  return code > 0 && code <= 0x10ffff ? String.fromCodePoint(code) : token;
}

/** The runs of a line of text, each drawn with its style. */
export function inline(
  text: string,
  styles: InlineStyles,
  key = '',
  onMentionPress?: (handle: string) => void,
  personHandle?: string,
  onFilePress?: (path: string) => void,
  streaming = false,
): ReactNode[] {
  if (!HAS_INLINE.test(text)) return [text];
  const out: ReactNode[] = [];
  const personLower = personHandle?.toLowerCase();
  // A link's own text opens no file of its own, so a link is never a press inside a press.
  const nested = (inner: string, id: string, next: number, inLink = false) => {
    const nodes = inline(inner, styles, `${id}.`, onMentionPress, personHandle, inLink ? undefined : onFilePress, streaming);
    INLINE.lastIndex = next;
    return nodes;
  };
  let at = 0;
  INLINE.lastIndex = 0;
  let match: RegExpExecArray | null;
  while ((match = INLINE.exec(text)) !== null) {
    const start = match.index;
    const token = match[0];
    const end = start + token.length;
    // An @ inside a word (an e-mail address) is not a mention; an _ inside a word (snake_case) is not emphasis.
    if (match[10] && start > 0 && WORD.test(text[start - 1])) continue;
    if ((match[7] || match[4]?.charCodeAt(0) === 95) && ((start > 0 && WORD.test(text[start - 1])) || (end < text.length && WORD.test(text[end])))) {
      INLINE.lastIndex = start + 1;
      continue;
    }
    const mentionName = match[10] ? token.slice(1).toLowerCase() : '';
    const isTeamHandle = !!match[10] && HANDLE.test(mentionName);
    const isPersonHandle = !!match[10] && !isTeamHandle && (mentionName === 'you' || (!!personLower && mentionName === personLower));
    if (match[10] && !isTeamHandle && !isPersonHandle) continue;
    if (start > at) out.push(text.slice(at, start));
    const id = `${key}${start}`;
    const next = INLINE.lastIndex;
    if (match[1]) {
      out.push(token[1]);
    } else if (match[2]) {
      let code = token.charCodeAt(1) === 96 ? token.slice(2, -2) : token.slice(1, -1);
      if (code.length > 2 && code[0] === ' ' && code[code.length - 1] === ' ') code = code.slice(1, -1);
      const link = codedFileLink(code);
      out.push(link || namesFile(code)
        ? (onFilePress && !streaming
          ? <FileLinkInner key={id} code={link?.path ?? code} label={link?.label} onPress={onFilePress} styles={styles} />
          : <Text key={id} style={styles.file}>{link?.label ?? code}</Text>)
        : codeSpan(id, code, styles));
    } else if (match[3]) {
      out.push(<Text key={id} style={styles.boldItalic}>{nested(token.slice(3, -3), id, next)}</Text>);
    } else if (match[4]) {
      out.push(<Text key={id} style={styles.bold}>{nested(token.slice(2, -2), id, next)}</Text>);
    } else if (match[5]) {
      out.push(<Text key={id} style={styles.struck}>{nested(token.slice(2, -2), id, next)}</Text>);
    } else if (match[6] || match[7]) {
      out.push(<Text key={id} style={styles.italic}>{nested(token.slice(1, -1), id, next)}</Text>);
    } else if (match[8]) {
      // A link draws as its text; an image that is not drawn (`placePictures`), as its description, linked to the picture.
      const image = token.charCodeAt(0) === 33;
      const split = token.indexOf('](');
      const label = token.slice(image ? 2 : 1, split);
      const address = linkAddress(token.slice(split + 2, -1));
      const opensFile = !OPENS_IN_BROWSER.test(address) && !!onFilePress && namesFile(address);
      if (OPENS_IN_BROWSER.test(address) || opensFile) {
        out.push(streaming
          ? <Text key={id} style={styles.link}>{label ? nested(label, id, next, true) : address}</Text>
          : <LinkText key={id} target={address} styles={styles} onOpen={opensFile ? onFilePress! : openAddress}>
            {label ? nested(label, id, next, true) : address}
          </LinkText>);
      } else {
        out.push(<React.Fragment key={id}>{nested(label || address, id, next)}</React.Fragment>);
      }
    } else if (match[9]) {
      const address = token.charCodeAt(0) === 60 ? token.slice(1, -1) : token;
      out.push(streaming
        ? <Text key={id} style={styles.link}>{address}</Text>
        : <LinkText key={id} target={address} styles={styles} onOpen={openAddress}>{address}</LinkText>);
    } else if (match[11]) {
      // What a reply writes as HTML: a key or code as code, the rest as bold, italic or struck.
      const tag = match[12];
      const body = token.slice(tag.length + 2, -tag.length - 3);
      if (tag === 'kbd' || tag === 'code') {
        out.push(codeSpan(id, body, styles));
      } else {
        const look = tag === 'b' || tag === 'strong' ? styles.bold : tag === 's' || tag === 'del' ? styles.struck : styles.italic;
        out.push(<Text key={id} style={look}>{nested(body, id, next)}</Text>);
      }
    } else if (match[13]) {
      out.push('\n');
    } else if (match[14]) {
      out.push(entity(token));
    } else if (isTeamHandle) {
      out.push(onMentionPress
        ? <MentionLink key={id} label={mentioned(token)} handle={mentionName} onPress={onMentionPress} styles={styles} />
        : <Text key={id} style={styles.mention}>{turns(mentioned(token), styles.groundTurn)}</Text>);
    } else {
      out.push(<Text key={id} style={styles.mention}>{turns(mentioned(token), styles.groundTurn)}</Text>);
    }
    at = end;
  }
  if (at === 0) return [text];
  if (at < text.length) out.push(text.slice(at));
  return out;
}

const tokenStyleFor = (kind: TokenKind, styles: ReturnType<typeof useStyles>): TextStyle | undefined => {
  switch (kind) {
    case 'keyword': return styles.tokKeyword;
    case 'string': return styles.tokString;
    case 'comment': return styles.tokComment;
    case 'number': return styles.tokNumber;
    case 'type': return styles.tokType;
    case 'function': return styles.tokFunction;
    case 'property': return styles.tokProperty;
    case 'operator': return styles.tokOperator;
    case 'tag': return styles.tokTag;
    default: return undefined;
  }
};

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
      style={[style, styles.iosSelectable]}>
      {children}
    </TextInput>;
  }
  return <Text selectable {...noFocusRing} style={style}>{children}</Text>;
}

const CodeLines = memo(function CodeLines({text, highlighted, styles, innerStyle, streaming = false}: {
  text: string; highlighted: Token[][] | null; styles: ReturnType<typeof useStyles>; innerStyle?: StyleProp<any>; streaming?: boolean;
}) {
  return <View style={innerStyle ?? styles.codeInner}>
    {highlighted
      ? <SelectableText streaming={streaming} style={styles.codeText}>
        {highlighted.map((lineTokens, row) => <React.Fragment key={row}>
          {row > 0 ? '\n' : null}
          {lineTokens.map((token, idx) => (token.kind === 'plain' ? token.text : <Text key={idx} style={tokenStyleFor(token.kind, styles)}>{token.text}</Text>))}
        </React.Fragment>)}
      </SelectableText>
      : <SelectableText streaming={streaming} style={styles.codeText}>{text}</SelectableText>}
  </View>;
});

type RunState = {
  status: 'idle' | 'running' | 'done';
  output: string;
  exit: number | null;
  error: string | null;
};

const IDLE_RUN: RunState = {status: 'idle', output: '', exit: null, error: null};

/**
 * Fenced code block rendered without a nested ScrollView so vertical wheel scrolling over code always scrolls the
 * enclosing chat or sidebar cleanly on macOS, Windows, and web. Long lines wrap and can be copied with one click.
 * When `ShellRunnerContext` is present and the language is shell-like (or unset), a Run button runs the command
 * inside Umbratic with a live output panel underneath.
 */
const CodeBlock = memo(function CodeBlock({text, lang, marginTop, streaming = false, hideRun = false}: {text: string; lang?: string; marginTop: number; streaming?: boolean; hideRun?: boolean}) {
  const {colors} = useTheme(); const styles = useStyles();
  const runner = useContext(ShellRunnerContext);
  const canRun = !!runner && !streaming && !hideRun && isRunnableLang(lang);
  const [hovered, setHovered] = useState(false);
  const [copyHovered, setCopyHovered] = useState(false);
  const [runHovered, setRunHovered] = useState(false);
  const [stopHovered, setStopHovered] = useState(false);
  const [copied, setCopied] = useState(false);
  const [runState, setRunState] = useState<RunState>(IDLE_RUN);
  const [inputText, setInputText] = useState('');
  const activeIdRef = useRef<string | null>(null);
  const unsubRef = useRef<(() => void) | null>(null);
  const outScrollRef = useRef<ScrollView | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const hover = useMemo(() => hoverProps(next => { if (!next || !isScrolling()) setHovered(next); }), []);
  useHoverCursor('pointer', copyHovered || runHovered || stopHovered);
  useEffect(() => () => {
    if (timer.current !== undefined) clearTimeout(timer.current);
    unsubRef.current?.();
    unsubRef.current = null;
  }, []);
  const detected = useMemo(() => detectLanguage(lang), [lang]);
  const highlighted = useMemo(() => (streaming || detected === 'plain' ? null : tokenizeCode(text, detected)), [text, detected, streaming]);
  const onCopy = useCallback(() => {
    copyText(text);
    setCopied(true);
    if (timer.current !== undefined) clearTimeout(timer.current);
    timer.current = setTimeout(() => setCopied(false), 1600);
  }, [text]);

  const stopListening = useCallback(() => {
    unsubRef.current?.();
    unsubRef.current = null;
  }, []);

  const onRun = useCallback(() => {
    if (!runner) return;
    const prevId = activeIdRef.current;
    if (prevId) runner.stop(prevId).catch(() => undefined);
    stopListening();
    activeIdRef.current = null;
    setInputText('');
    setRunState({status: 'running', output: '', exit: null, error: null});

    const command = prepareShellCommand(text, lang);
    const pending: ShellEvent[] = [];
    let resolvedId: string | null = null;

    const handleEvent = (event: ShellEvent) => {
      if (event.output) {
        setRunState(prev => ({...prev, output: trimOutput(prev.output + event.output)}));
      }
      if (event.exit !== undefined) {
        activeIdRef.current = null;
        stopListening();
        setRunState(prev => ({...prev, status: 'done', exit: event.exit ?? null}));
      }
    };

    unsubRef.current = runner.onShell(event => {
      if (resolvedId === null) {
        pending.push(event);
        return;
      }
      if (event.id !== resolvedId) return;
      handleEvent(event);
    });

    runner.run(runner.channelId, command, lang).then(res => {
      resolvedId = res.id;
      activeIdRef.current = res.id;
      const queued = pending.splice(0, pending.length);
      for (const event of queued) {
        if (event.id === resolvedId) handleEvent(event);
      }
    }, err => {
      activeIdRef.current = null;
      stopListening();
      const message = err instanceof Error ? err.message : String(err);
      setRunState({status: 'done', output: '', exit: null, error: message});
    });
  }, [runner, text, lang, stopListening]);

  const onStop = useCallback(() => {
    if (!runner || !activeIdRef.current) return;
    runner.stop(activeIdRef.current).catch(() => undefined);
  }, [runner]);

  const onSubmitInput = useCallback(() => {
    if (!runner || !activeIdRef.current) return;
    const toSend = `${inputText}\n`;
    setInputText('');
    runner.write(activeIdRef.current, toSend).catch(() => undefined);
  }, [runner, inputText]);

  const buttonsVisible = hovered || copyHovered || runHovered || copied || runState.status === 'running';
  const runLabel = runState.status === 'done' ? 'Run again' : 'Run';

  const actionButtons = <View style={styles.codeActions}>
    {canRun ? <Pressable {...noFocusRing} accessibilityRole="button" accessibilityLabel={runLabel}
      onPress={runState.status === 'running' ? onStop : onRun} hitSlop={4}
      {...pressableHover(setRunHovered)}
      style={({pressed}) => [styles.copyBtn, cursorStyle('pointer'), buttonsVisible && styles.copyBtnVisible,
        runHovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
      <Icon name={runState.status === 'running' ? 'close' : 'play'} color={colors.muted} size={11} />
      <Text selectable={false} style={styles.copyText}>{runState.status === 'running' ? 'Stop' : runLabel}</Text>
    </Pressable> : null}
    <Pressable {...noFocusRing} accessibilityRole="button" accessibilityLabel="Copy code" onPress={onCopy} hitSlop={4}
      {...pressableHover(setCopyHovered)}
      style={({pressed}) => [styles.copyBtn, cursorStyle('pointer'), buttonsVisible && styles.copyBtnVisible,
        copyHovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
      <Icon name={copied ? 'check' : 'copy'} color={copied ? colors.text : colors.muted} size={12} />
      <Text selectable={false} style={[styles.copyText, copied && {color: colors.text}]}>{copied ? 'Copied' : 'Copy'}</Text>
    </Pressable>
  </View>;

  const hasLang = !!lang;
  const noLangPadRight = canRun ? (runState.status === 'done' ? 142 : 114) : 68;

  return <View {...hover} style={[styles.codeBlock, {marginTop}]}>
    {hasLang
      ? <>
        <View style={styles.codeBar}>
          <Text selectable={false} style={styles.codeLang}>{lang}</Text>
          {actionButtons}
        </View>
        <CodeLines text={text} highlighted={highlighted} styles={styles} streaming={streaming} />
      </>
      : <View style={styles.codeNoLangWrap}>
        <CodeLines text={text} highlighted={highlighted} styles={styles} innerStyle={[styles.codeInnerNoLang, {paddingRight: noLangPadRight}]} streaming={streaming} />
        <View style={styles.codeActionsFloat}>{actionButtons}</View>
      </View>}
    {runState.status !== 'idle' ? <View style={styles.shellPanel}>
      {runState.output.length > 0 || runState.error ? <ScrollView ref={outScrollRef} style={styles.shellScroll} contentContainerStyle={styles.shellScrollInner}
        onContentSizeChange={() => outScrollRef.current?.scrollToEnd({animated: false})}>
        {runState.output.length > 0 ? <SelectableText streaming={runState.status === 'running'} style={styles.shellOutput}>{runState.output}</SelectableText> : null}
        {runState.error ? <SelectableText style={styles.shellError}>{runState.error}</SelectableText> : null}
      </ScrollView> : null}
      <View style={styles.shellFooter}>
        {runState.status === 'running'
          ? <>
            <TextInput value={inputText} onChangeText={setInputText} onSubmitEditing={onSubmitInput}
              placeholder="Type input..." placeholderTextColor={colors.faint} returnKeyType="send" blurOnSubmit={false}
              autoCapitalize="none" autoCorrect={false} style={[styles.shellInput, noFocusRing]} />
            <Pressable {...noFocusRing} accessibilityRole="button" accessibilityLabel="Stop command" onPress={onStop} hitSlop={4}
              {...pressableHover(setStopHovered)}
              style={({pressed}) => [styles.shellStopBtn, cursorStyle('pointer'), stopHovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
              <Text selectable={false} style={styles.copyText}>Stop</Text>
            </Pressable>
          </>
          : runState.error
            ? null
            : runState.exit === 0
              ? <Icon name="check" color={colors.muted} size={12} />
              : runState.exit !== null
                ? <Text selectable={false} style={styles.shellExitError}>{`Exit ${runState.exit}`}</Text>
                : <Text selectable={false} style={styles.shellExitMuted}>Stopped</Text>}
      </View>
    </View> : null}
  </View>;
});

type Section = MarkdownSection;
/** The size, height and colour of the text a caller asks for, which a table's cells take as prose does. */
type Metrics = {fontSize?: number; lineHeight?: number; color?: TextStyle['color']};
const EMPTY_METRICS: Metrics = {};
type Press = {person: string; onMentionPress?: (handle: string) => void; onFilePress?: (path: string) => void};

/**
 * A pipe table, in a View because its columns need one: each cell wraps within its column, whose share of the width
 * follows the longest text in it. No horizontal ScrollView, for the reason CodeBlock gives.
 */
const Table = memo(function Table({section, marginTop, metrics, press, sectionIndex, styles, headStyles, streaming = false}: {
  section: Extract<Section, {type: 'table'}>; marginTop: number; metrics: Metrics; press: Press; sectionIndex: number;
  styles: Styles; headStyles: Styles; streaming?: boolean;
}) {
  const {table, weight, word} = section;
  const size = metrics.fontSize ?? 14;
  const cellText = [styles.cellText, metrics];
  const rows = [table.header, ...table.rows];
  return <View style={[styles.table, {marginTop}]}>
    {rows.map((row, r) => <View key={r} style={r === 0 ? styles.tableHead : styles.tableRow}>
      {row.map((cell, c) => <View key={c} style={[styles.tableCell, {flexGrow: weight[c], minWidth: Math.min(word[c] * size * 0.6 + 16, 96)}]}>
        <SelectableText streaming={streaming} style={[cellText, r === 0 && styles.bold, table.align[c] ? {textAlign: table.align[c]!} : null]}>
          {inline(cell, r === 0 ? headStyles : styles, `${sectionIndex}.${r}.${c}.`, press.onMentionPress, press.person, press.onFilePress)}
        </SelectableText>
      </View>)}
    </View>)}
  </View>;
});

/**
 * A list, in a View because its lines need one: each item's mark stands in a column of its own, so an item that wraps
 * goes on under its own first word and not under its mark, and the items stand a little apart. A Text alone can do
 * neither, and a reply with lists in it then reads as one block.
 *
 * On the Mac a selection goes on from one text into the next (native/macos/UMTextSelection.mm), so the mark can be
 * selected there: a list copied with what is around it keeps its numbers.
 */
const List = memo(function List({items, marginTop, style, metrics, press, sectionIndex, styles}: {
  items: ListItem[]; marginTop: number; style: StyleProp<TextStyle>; metrics: Metrics; press: Press; sectionIndex: number; styles: Styles;
}) {
  // Of the caller's style a list takes how its words look, not where the whole text sits: its margins are the first
  // section's, and would otherwise come round again on every item.
  const text = useMemo(() => {
    const {fontSize, lineHeight, color, fontWeight, fontStyle, fontFamily} = (StyleSheet.flatten(style) ?? {}) as TextStyle;
    const look = Object.fromEntries(Object.entries({fontSize, lineHeight, color, fontWeight, fontStyle, fontFamily}).filter(([, value]) => value !== undefined));
    return [styles.listText, look as TextStyle];
  }, [style, styles]);
  const size = metrics.fontSize ?? 14.5;
  const marks = items.map(item => {
    const bullet = item.marker === '•' ? BULLETS[item.depth % BULLETS.length] : item.marker;
    const box = item.task === undefined ? '' : item.task ? '☑' : '☐';
    return !box ? bullet : item.marker === '•' ? box : `${bullet} ${box}`;
  });
  // The marks of one level are as wide as its widest, so the items of a numbered list past 9 still start together.
  const widest = new Map<number, number>();
  items.forEach((item, row) => widest.set(item.depth, Math.max(widest.get(item.depth) ?? 0, marks[row].length)));
  return <View style={[styles.list, {marginTop}]}>
    {items.map((item, row) => <View key={row} style={[styles.listItem, item.depth ? {paddingLeft: item.depth * LEVEL_INDENT} : null]}>
      <Text selectable={macos} {...noFocusRing} style={[text, styles.listMark, {minWidth: Math.ceil((widest.get(item.depth) ?? 1) * size * 0.62)}]}>{marks[row]}</Text>
      <Text selectable {...noFocusRing} style={[text, styles.listBody]}>
        {inline(item.text, styles, `${sectionIndex}.${row}.`, press.onMentionPress, press.person, press.onFilePress)}
      </Text>
    </View>)}
  </View>;
});

const SECTIONS_CACHE = new Map<string, Section[]>();
const BLOCKS_CACHE = new Map<string, ReturnType<typeof parseBlocks>>();
const MAX_SECTIONS_CACHE = 256;

function blocksOf(body: string, cache = true): ReturnType<typeof parseBlocks> {
  if (!cache) return parseBlocks(body);
  const cached = BLOCKS_CACHE.get(body);
  if (cached) {
    BLOCKS_CACHE.delete(body);
    BLOCKS_CACHE.set(body, cached);
    return cached;
  }
  const parsed = parseBlocks(body);
  if (BLOCKS_CACHE.size >= MAX_SECTIONS_CACHE) {
    const oldest = BLOCKS_CACHE.keys().next().value;
    if (oldest !== undefined) BLOCKS_CACHE.delete(oldest);
  }
  BLOCKS_CACHE.set(body, parsed);
  return parsed;
}

function sectionsOf(body: string, cache = true): Section[] {
  if (!cache) return groupMarkdownSections(parseBlocks(body), ios);
  const cached = SECTIONS_CACHE.get(body);
  if (cached) {
    SECTIONS_CACHE.delete(body);
    SECTIONS_CACHE.set(body, cached);
    return cached;
  }
  const sections = groupMarkdownSections(blocksOf(body, true), ios);
  if (SECTIONS_CACHE.size >= MAX_SECTIONS_CACHE) {
    const oldest = SECTIONS_CACHE.keys().next().value;
    if (oldest !== undefined) SECTIONS_CACHE.delete(oldest);
  }
  SECTIONS_CACHE.set(body, sections);
  return sections;
}

function renderProseBlocks(
  blocks: ProseBlock[],
  sectionIndex: number,
  styles: ReturnType<typeof useStyles>,
  style: StyleProp<TextStyle>,
  metrics: Metrics,
  press: Press,
): {nodes: ReactNode[]; heading: boolean}[] {
  const {person, onMentionPress, onFilePress} = press;
  const drawn: {nodes: ReactNode[]; heading: boolean}[] = [];
  // A top heading is a step larger than the body, but no taller than the line it sits on, which a nested Text cannot change.
  const size = metrics.fontSize ?? 15;
  const headingSize = Math.max(size, Math.min(Math.round(size * 1.2), Math.floor((metrics.lineHeight ?? 22) / 1.25)));
  for (let index = 0; index < blocks.length; index++) {
    const block = blocks[index];
    const children: ReactNode[] = [];
    drawn.push({nodes: children, heading: block.type === 'heading'});
    const prefix = `${sectionIndex}.${index}.`;
    if (block.type === 'paragraph') {
      const nodes = inline(block.text, styles, prefix, onMentionPress, person, onFilePress);
      for (let n = 0; n < nodes.length; n++) children.push(nodes[n]);
    } else if (block.type === 'heading') {
      children.push(<Text key={`h${index}`} style={block.level <= 2 ? [styles.bold, {fontSize: headingSize}] : styles.bold}>
        {inline(block.text, styles, prefix, onMentionPress, person, onFilePress)}
      </Text>);
    } else if (block.type === 'quote') {
      const lines = block.text.split('\n');
      children.push(<Text key={`q${index}`} style={styles.quote}>
        {lines.map((line, row) => <React.Fragment key={row}>
          {row > 0 ? '\n' : null}
          <Text style={styles.quoteBar}>{'▎ '}</Text>
          {inline(line, styles, `${prefix}${row}.`, onMentionPress, person, onFilePress)}
        </React.Fragment>)}
      </Text>);
    } else if (block.type === 'list') {
      children.push(<Text key={`l${index}`}>
        {block.items.map((item, row) => {
          const bullet = item.marker === '•' ? BULLETS[item.depth % BULLETS.length] : item.marker;
          const box = item.task === undefined ? '' : item.task ? '☑' : '☐';
          const mark = !box ? bullet : item.marker === '•' ? box : `${bullet} ${box}`;
          const indent = item.depth ? '  '.repeat(item.depth) : '';
          return <React.Fragment key={row}>
            {row > 0 ? '\n' : null}
            <Text style={styles.inlineListMark}>{`${indent}${mark} `}</Text>
            {inline(item.text, styles, `${prefix}${row}.`, onMentionPress, person, onFilePress)}
          </React.Fragment>;
        })}
      </Text>);
    } else {
      children.push(<Text key={`r${index}`} style={styles.rule}>{RULE}</Text>);
    }
  }
  return drawn;
}

const StreamingInlineChunk = memo(function StreamingInlineChunk({text, styles, keyPrefix, person}: {
  text: string; styles: InlineStyles; keyPrefix: string; person: string;
}) {
  return <>{inline(text, styles, keyPrefix, undefined, person, undefined, true)}</>;
});

const ProseSection = memo(function ProseSection({blocks, sectionIndex, styles, style, marginTop, metrics, press, streaming = false}: {
  blocks: ProseBlock[]; sectionIndex: number; styles: Styles; style?: StyleProp<TextStyle>; marginTop?: number; metrics: Metrics; press: Press; streaming?: boolean;
}) {
  const textStyle = style ? [styles.proseText, style] : styles.proseText;
  const top = marginTop ? {marginTop} : null;
  const streamChunks = streaming && blocks.length === 1 && blocks[0].type === 'paragraph'
    ? splitStreamingParagraph(blocks[0].text)
    : null;
  // Only the iPhone's finished text is a text field, so only there is it split around what can be tapped.
  const runs = useMemo(
    () => (streamChunks && streamChunks.length > 1
      ? null
      : proseRuns(renderProseBlocks(blocks, sectionIndex, styles, style, metrics, press), ios && !streaming)),
    [blocks, sectionIndex, styles, style, metrics, press, streaming, !!(streamChunks && streamChunks.length > 1)],
  );
  if (streamChunks && streamChunks.length > 1) {
    return <SelectableText streaming style={top ? [textStyle, top] : textStyle}>
      {streamChunks.map((chunk, i) => <StreamingInlineChunk key={i} text={chunk} styles={styles} keyPrefix={`${sectionIndex}.0.${i}.`}
        person={press.person} />)}
    </SelectableText>;
  }
  if (runs!.length === 1) {
    return <SelectableText streaming={streaming} style={top ? [textStyle, top] : textStyle}>{runs![0].nodes}</SelectableText>;
  }
  return <View style={[styles.root, top]}>
    {runs!.map((run, i) => <SelectableText key={i} streaming={streaming}
      style={i && !run.afterHeading ? [textStyle, {marginTop: metrics.lineHeight ?? 22}] : textStyle}>{run.nodes}</SelectableText>)}
  </View>;
});

/** `surface` is the colour the text sits on, laid on the window: the window's own unless it says otherwise. */
export const Markdown = memo(function Markdown({body, style, surface, userName, streaming = false, onMentionPress, onFilePress, pictures, onPreviewImage}: {
  body: string; style?: StyleProp<TextStyle>; surface?: string; userName?: string; streaming?: boolean; onMentionPress?: (handle: string) => void; onFilePress?: (path: string) => void;
  /** The pictures the engine kept for this text, drawn where it shows them. */
  pictures?: MessageImage[]; onPreviewImage?: (preview: ImagePreview) => void;
}) {
  const {colors} = useTheme();
  const base = useStyles();
  const ground = macos ? opaqueOver(surface ?? colors.bg, colors.bg) : colors.bg;
  const styles = onSurface(base, colors, ground);
  const streamCacheRef = useRef<{stableText: string; stableSections: Section[]}>({stableText: '', stableSections: []});
  const sections = useMemo(() => {
    if (streaming && !pictures?.length) {
      const cache = streamCacheRef.current;
      if (!body.startsWith(cache.stableText)) {
        cache.stableText = '';
        cache.stableSections = [];
      }
      const {stable, tail} = splitStablePrefix(body);
      if (stable.length > cache.stableText.length) {
        const added = stable.slice(cache.stableText.length);
        const addedSections = groupMarkdownSections(parseBlocks(added), ios);
        cache.stableSections = cache.stableSections.length ? [...cache.stableSections, ...addedSections] : addedSections;
        cache.stableText = stable;
      }
      if (!tail) return cache.stableSections;
      const tailSections = groupMarkdownSections(parseBlocks(tail), ios);
      return cache.stableSections.length ? [...cache.stableSections, ...tailSections] : tailSections;
    }
    if (streamCacheRef.current.stableText) {
      streamCacheRef.current = {stableText: '', stableSections: []};
    }
    return pictures?.length ? groupMarkdownSections(placePictures(blocksOf(body, !streaming), pictures), ios) : sectionsOf(body, !streaming);
  }, [body, pictures, streaming]);
  const person = userHandle(userName);
  // A link to a video that is kept opens the copy: the file itself may be out of reach, or gone.
  const openFile = useMemo(() => {
    if (!onFilePress || !pictures?.some(image => image.video)) return onFilePress;
    const kept = new Map(pictures.map(image => [image.source, image.video]));
    return (path: string) => onFilePress(kept.get(path) ?? path);
  }, [onFilePress, pictures]);
  const press = useMemo<Press>(() => ({person, onMentionPress, onFilePress: openFile}), [person, onMentionPress, openFile]);
  const metrics = useMemo<Metrics>(() => {
    if (!style) return EMPTY_METRICS;
    const flat = StyleSheet.flatten(style) as TextStyle | undefined;
    if (!flat) return EMPTY_METRICS;
    const picked: Metrics = {};
    if (flat.fontSize !== undefined) picked.fontSize = flat.fontSize;
    if (flat.lineHeight !== undefined) picked.lineHeight = flat.lineHeight;
    if (flat.color !== undefined) picked.color = flat.color;
    return picked;
  }, [style]);
  if (sections.length === 1 && sections[0].type === 'prose') {
    return <ProseSection blocks={sections[0].blocks} sectionIndex={0} styles={styles} style={style} metrics={metrics} press={press} streaming={streaming} />;
  }
  const lastIndex = sections.length - 1;
  return <View style={styles.root}>
    {sections.map((section, sectionIndex) => {
      // A list sits close under the line that leads into it, and what follows a heading close under the heading.
      const before = sectionIndex > 0 ? sections[sectionIndex - 1] : null;
      const underHeading = before?.type === 'prose' && before.blocks[before.blocks.length - 1].type === 'heading';
      const gap = !before ? 0 : section.type === 'list' || underHeading ? 6 : 10;
      const sectionStreaming = streaming && sectionIndex === lastIndex;
      if (section.type === 'list') {
        return <List key={sectionIndex} items={section.items} marginTop={gap} style={style} metrics={metrics} press={press} sectionIndex={sectionIndex} styles={styles} />;
      }
      if (section.type === 'pictures') return <ReplyPictures key={sectionIndex} pictures={section.pictures} marginTop={gap} onPreview={onPreviewImage} onPlay={openFile} />;
      if (section.type === 'code') {
        return <CodeBlock key={sectionIndex} text={section.text} lang={section.lang} marginTop={gap}
          streaming={sectionStreaming} hideRun={streaming} />;
      }
      if (section.type === 'table') {
        // A table's head row has the code's gray ground, which the code in it is laid over.
        return <Table key={sectionIndex} section={section} marginTop={gap} metrics={metrics} press={press} sectionIndex={sectionIndex}
          styles={styles} headStyles={macos ? onSurface(base, colors, opaqueOver(colors.code, ground)) : styles} streaming={sectionStreaming} />;
      }
      return <ProseSection key={sectionIndex} blocks={section.blocks} sectionIndex={sectionIndex} styles={styles} style={style} marginTop={gap} metrics={metrics} press={press} streaming={sectionStreaming} />;
    })}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  root: {minWidth: 0, flexShrink: 1},
  proseText: {fontSize: 15, lineHeight: 22, color: colors.text, flexShrink: 1, minWidth: 0, maxWidth: 860},
  bold: {fontWeight: '600'},
  italic: {fontStyle: 'italic'},
  boldItalic: {fontWeight: '600', fontStyle: 'italic'},
  struck: {textDecorationLine: 'line-through'},
  code: {fontFamily: mono, fontSize: 13, backgroundColor: colors.code, color: colors.text, borderRadius: 4},
  // What a ground takes turns with on the Mac, set for the surface by `onSurface`.
  codeTurn: {},
  groundTurn: {},
  // A space in the font of the words around the code, which is narrower than one of the code's own.
  codeEdge: {fontFamily: sans},
  file: {fontFamily: mono, fontSize: 13, color: colors.link},
  fileCursor: {fontFamily: mono, fontSize: 13, color: colors.link, ...(cursorStyle('pointer') as TextStyle)},
  fileHovered: {textDecorationLine: 'underline', backgroundColor: colors.mention, borderRadius: 4},
  filePressed: {opacity: 0.72},
  link: {color: colors.link, ...(cursorStyle('pointer') as TextStyle)},
  linkHovered: {textDecorationLine: 'underline'},
  mention: {color: colors.link, backgroundColor: colors.mention, fontWeight: '600', borderRadius: 4},
  mentionCursor: {color: colors.link, backgroundColor: colors.mention, fontWeight: '600', borderRadius: 4, ...(cursorStyle('pointer') as TextStyle)},
  mentionHovered: {textDecorationLine: 'underline'},
  quote: {color: colors.muted},
  quoteBar: {color: colors.faint},
  rule: {color: colors.faint},
  codeBlock: {backgroundColor: colors.code, borderRadius: 10, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, overflow: 'hidden'},
  codeBar: {flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingLeft: 12, paddingRight: 6, paddingTop: 5, paddingBottom: 2},
  codeLang: {fontSize: 11, fontWeight: '500', color: colors.muted, textTransform: 'lowercase'},
  codeActions: {flexDirection: 'row', alignItems: 'center', gap: 2},
  codeNoLangWrap: {position: 'relative'},
  codeActionsFloat: {position: 'absolute', top: 8, right: 6},
  copyBtn: {flexDirection: 'row', alignItems: 'center', gap: 4, paddingHorizontal: 7, height: 22, borderRadius: 6, opacity: 0.65},
  copyBtnVisible: {opacity: 1},
  copyText: {fontSize: 11.5, fontWeight: '500', color: colors.muted},
  codeInner: {paddingHorizontal: 12, paddingTop: 2, paddingBottom: 10},
  codeInnerNoLang: {paddingHorizontal: 12, paddingVertical: 10},
  codeText: {fontFamily: mono, fontSize: 13, lineHeight: 19, color: colors.text},
  shellPanel: {borderTopWidth: StyleSheet.hairlineWidth, borderTopColor: colors.hairline},
  shellScroll: {maxHeight: 240},
  shellScrollInner: {paddingHorizontal: 12, paddingVertical: 8},
  shellOutput: {fontFamily: mono, fontSize: 12.5, lineHeight: 18, color: colors.text},
  shellError: {fontFamily: mono, fontSize: 12.5, lineHeight: 18, color: colors.danger},
  shellFooter: {flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', gap: 8, paddingHorizontal: 12, paddingVertical: 6, borderTopWidth: StyleSheet.hairlineWidth, borderTopColor: colors.hairline},
  shellInput: {flex: 1, fontFamily: mono, fontSize: 12.5, color: colors.text, paddingVertical: 2, minWidth: 0},
  shellStopBtn: {paddingHorizontal: 8, height: 22, borderRadius: 6, alignItems: 'center', justifyContent: 'center'},
  shellExitError: {fontSize: 11.5, fontWeight: '500', color: colors.danger},
  shellExitMuted: {fontSize: 11.5, fontWeight: '500', color: colors.muted},
  // A list sits a step smaller than the paragraph that leads into it, as in the design.
  listText: {fontSize: 14.5, lineHeight: 21, color: colors.text},
  list: {gap: 4, minWidth: 0, maxWidth: 860},
  listItem: {flexDirection: 'row', alignItems: 'flex-start', minWidth: 0},
  listMark: {marginRight: 7, color: colors.secondary, fontVariant: ['tabular-nums']},
  inlineListMark: {color: colors.secondary, fontVariant: ['tabular-nums']},
  iosSelectable: {padding: 0, paddingTop: 0, paddingBottom: 0, paddingHorizontal: 0},
  listBody: {flex: 1, minWidth: 0},
  table: {borderRadius: 8, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, overflow: 'hidden', maxWidth: 860, minWidth: 0},
  tableHead: {flexDirection: 'row', backgroundColor: colors.code},
  tableRow: {flexDirection: 'row', borderTopWidth: StyleSheet.hairlineWidth, borderTopColor: colors.hairline},
  tableCell: {flexBasis: 0, flexShrink: 1, paddingHorizontal: 8, paddingVertical: 5},
  cellText: {fontSize: 14, lineHeight: 20, color: colors.text},
  tokKeyword: {color: colors.synKeyword},
  tokString: {color: colors.synString},
  tokComment: {color: colors.synComment},
  tokNumber: {color: colors.synNumber},
  tokType: {color: colors.synType},
  tokFunction: {color: colors.synFunction},
  tokProperty: {color: colors.synProperty},
  tokOperator: {color: colors.synOperator},
  tokTag: {color: colors.synTag},
}));
