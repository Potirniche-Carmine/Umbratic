import React, {memo, useCallback, useEffect, useMemo, useRef, useState, type ReactNode} from 'react';
import {Pressable, StyleSheet, Text, View, type StyleProp, type TextStyle} from 'react-native';
import {mono, sans} from './colors';
import {copyText, cursorStyle, hoverProps, noFocusRing, useHoverCursor, web} from './host';
import {Icon} from './Icon';
import {detectLanguage, tokenColor, tokenizeCode} from './syntax';
import {themed, useTheme} from './theme';

/**
 * The part of Markdown agents write in chat, drawn with plain Text: paragraphs, **bold**, *italic*, `code` on a gray
 * ground, a file's name or path in blue without one, fenced code, lists, headings as bold lines, links as their
 * text, and a teammate's @handle in blue on a blue ground, which opens what it did. Written here rather than taken from a library so
 * it stays small and draws the same on every host.
 */
type Block =
  | {type: 'paragraph'; text: string}
  | {type: 'heading'; text: string}
  | {type: 'code'; text: string; lang?: string}
  | {type: 'list'; ordered: boolean; items: {marker: string; text: string}[]};

/** Blocks fill their parent container cleanly instead of pinching wide screens into a narrow strip. */
const LIST_ITEM = /^\s*([-*+]|\d+[.)])\s+(.*)$/;

export function parseBlocks(source: string): Block[] {
  const lines = source.replace(/\r\n?/g, '\n').split('\n');
  const blocks: Block[] = [];
  let paragraph: string[] = [];
  const flush = () => { if (paragraph.length) { blocks.push({type: 'paragraph', text: paragraph.join('\n')}); paragraph = []; } };
  for (let index = 0; index < lines.length; index++) {
    const line = lines[index];
    const fence = /^\s*```([\w.+-]*)/.exec(line);
    if (fence) {
      flush();
      const lang = fence[1]?.trim() || undefined;
      const code: string[] = [];
      while (++index < lines.length && !/^\s*```/.test(lines[index])) code.push(lines[index]);
      blocks.push({type: 'code', text: code.join('\n'), lang});
      continue;
    }
    const heading = /^\s{0,3}#{1,6}\s+(.*?)\s*#*\s*$/.exec(line);
    if (heading) { flush(); blocks.push({type: 'heading', text: heading[1]}); continue; }
    const item = LIST_ITEM.exec(line);
    if (item) {
      flush();
      const ordered = /\d/.test(item[1]);
      const last = blocks[blocks.length - 1];
      const entry = {marker: ordered ? item[1].replace(')', '.') : '•', text: item[2]};
      if (last?.type === 'list' && last.ordered === ordered) last.items.push(entry);
      else blocks.push({type: 'list', ordered, items: [entry]});
      continue;
    }
    if (!line.trim()) { flush(); continue; }
    // A line under a list item that is indented carries the item on.
    const last = blocks[blocks.length - 1];
    if (!paragraph.length && last?.type === 'list' && /^\s+\S/.test(line) && lines[index - 1]?.trim()) {
      last.items[last.items.length - 1].text += ` ${line.trim()}`;
      continue;
    }
    paragraph.push(line);
  }
  flush();
  return blocks;
}

const INLINE = /(`[^`\n]+`)|(\*\*[^\n]+?\*\*)|(\*[^*\s][^*\n]*?\*)|(_[^_\s][^_\n]*?_)|(\[[^\]\n]+\]\([^)\s]+\))|(@[\p{L}][\p{L}\p{N}_-]*)/gu;

type InlineStyles = {
  code: TextStyle; codeEdge: TextStyle; file: TextStyle; fileHovered: TextStyle; filePressed: TextStyle;
  bold: TextStyle; italic: TextStyle; mention: TextStyle; mentionHovered: TextStyle;
};

/** The endings of the files agents name. A bare `name.ext` is a file only with one of them: `event.type` has the
 * same shape. */
const ENDING = /\.(?:[cm]?[jt]sx?|json[c5]?|rs|pyi?|ipynb|rb|go|java|kts?|gradle|swift|storyboard|xib|mm?|[ch](?:pp|xx)?|cc|hh|inl|def|asm|s|cs|s?css|sass|less|html?|xaml|xml|svg|mdx?|txt|tex|rst|toml|ya?ml|lock|sh|bash|zsh|fish|ps1|psm1|bat|cmd|sql|sqlite|db|ini|conf|cfg|env|plist|proto|vue|svelte|php|lua|dart|zig|ex|exs|erl|hs|ml|r|jl|graphql|gql|prisma|tf|hcl|nix|cmake|dockerfile|csv|log|png|jpe?g|gif|webp|ico|icns|pdf|zip|gz|dmg|wasm|map|csproj|vcxproj|sln|props|targets|appxmanifest|wapproj|rc|entitlements|pbxproj|xcconfig|xcodeproj)$/i;
/** Files that have no such ending, and dot-directories excluded when matching dotfiles. */
const KNOWN = /^(?:Makefile|Dockerfile|LICENSE|README|CHANGELOG|Gemfile|Podfile|Justfile|Rakefile|Procfile|Vagrantfile|Brewfile|CODEOWNERS|NOTICE|AUTHORS)$/;
const DOTFILE = /^\.[A-Za-z][\w.-]*$/;
const DOT_DIR = /^\.(?:git|github|gitlab|vscode|idea|cargo|venv|next|nuxt|expo|cache|turbo|gradle|mvn)$/i;

/**
 * Whether a piece of inline code names a file (not a folder), which is drawn in link colour and opens in the file
 * viewer when clicked: a path (`src/engine.rs:120`, `packages/app/src/App.tsx`), or a file's name (`App.tsx`,
 * `.gitignore`, `Makefile`). Bare folder paths, globs, commands, options, addresses and expressions are not.
 */
export function namesFile(code: string): boolean {
  const suffix = /(?::\d+){1,2}$|#L\d+(?:-L?\d+)?$/i.exec(code);
  const name = suffix ? code.slice(0, suffix.index) : code;
  if (!name || /[/\\]$/.test(name) || /\*/.test(name)) return false;
  if (!/^(?:[A-Za-z]:)?[\w.~/\\+-]+$/.test(name) || name.startsWith('-')) return false;
  const slash = Math.max(name.lastIndexOf('/'), name.lastIndexOf('\\'));
  const base = slash >= 0 ? name.slice(slash + 1) : name;
  if (!base || base === '.' || base === '..') return false;
  if (ENDING.test(base) || KNOWN.test(base)) return true;
  if (DOTFILE.test(base) && !DOT_DIR.test(base)) return true;
  return !!suffix && slash >= 0 && /[A-Za-z]/.test(base);
}

/** The handles a team has: only these are a teammate's name in a text, not any word after an @. */
const HANDLE = /^(lead|reviewer|worker-\d+)$/;

/** The person's @-mention handle: the first word of their name (stripped to handle characters), or "You". */
export function userHandle(userName?: string): string {
  const first = (userName ?? '').trim().split(/\s+/)[0] ?? '';
  const cleaned = first.replace(/^@+/, '').replace(/[^\p{L}\p{N}_-]/gu, '');
  const lower = cleaned.toLowerCase();
  if (!cleaned || !/^\p{L}/u.test(cleaned) || HANDLE.test(lower) || lower.startsWith('worker-')) return 'You';
  return cleaned;
}

/** A handle as it stands on its ground: with a space at each end that does not break from it. */
export const mentioned = (handle: string) => `\u00a0${handle}\u00a0`;

/** Inline clickable file reference with pointer cursor, hover underline/tint, and instant press feedback. */
export function FileLink({code, onPress, style}: {code: string; onPress: (path: string) => void; style?: StyleProp<TextStyle>}) {
  const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const [pressed, setPressed] = useState(false);
  useHoverCursor('pointer', hovered);
  const onHover = useCallback((next: boolean) => {
    setHovered(next);
    if (!next) setPressed(false);
  }, []);
  const webPress: object = web
    ? {onPointerDown: () => setPressed(true), onPointerUp: () => setPressed(false), onPointerCancel: () => setPressed(false)}
    : {};
  return <Text {...hoverProps(onHover)} {...webPress} onPress={() => onPress(code)}
    onPressIn={() => setPressed(true)} onPressOut={() => setPressed(false)}
    accessibilityRole="link" accessibilityLabel={`Open ${code}`}
    style={[styles.file, style, cursorStyle('pointer'), hovered && styles.fileHovered, pressed && styles.filePressed]}>
    {code}
  </Text>;
}

/** Inline clickable teammate @handle mention with pointer cursor and subtle hover/press feedback. */
function MentionLink({label, handle, onPress}: {label: string; handle: string; onPress: (handle: string) => void}) {
  const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const [pressed, setPressed] = useState(false);
  useHoverCursor('pointer', hovered);
  const onHover = useCallback((next: boolean) => {
    setHovered(next);
    if (!next) setPressed(false);
  }, []);
  const webPress: object = web
    ? {onPointerDown: () => setPressed(true), onPointerUp: () => setPressed(false), onPointerCancel: () => setPressed(false)}
    : {};
  return <Text {...hoverProps(onHover)} {...webPress} onPress={() => onPress(handle)}
    onPressIn={() => setPressed(true)} onPressOut={() => setPressed(false)}
    accessibilityRole="button" accessibilityLabel={`Inspect ${handle}`}
    style={[styles.mention, cursorStyle('pointer'), hovered && styles.mentionHovered, pressed && styles.filePressed]}>
    {label}
  </Text>;
}

/** The runs of a line of text, each drawn with its style. */
export function inline(
  text: string,
  styles: InlineStyles,
  key = '',
  onMentionPress?: (handle: string) => void,
  personHandle?: string,
  onFilePress?: (path: string) => void,
): ReactNode[] {
  const out: ReactNode[] = [];
  const personLower = personHandle?.toLowerCase();
  let at = 0;
  for (const match of text.matchAll(INLINE)) {
    const start = match.index ?? 0;
    const token = match[0];
    // An @ inside a word (an e-mail address) is not a mention; an _ inside a word is not italic.
    if ((match[6] || match[4]) && start > 0 && /[\p{L}\p{N}_]/u.test(text[start - 1])) continue;
    const mentionName = match[6] ? token.slice(1).toLowerCase() : '';
    const isTeamHandle = !!match[6] && HANDLE.test(mentionName);
    const isPersonHandle = !!match[6] && !isTeamHandle && (mentionName === 'you' || (!!personLower && mentionName === personLower));
    if (match[6] && !isTeamHandle && !isPersonHandle) continue;
    if (start > at) out.push(text.slice(at, start));
    const id = `${key}${start}`;
    if (match[1]) {
      const code = token.slice(1, -1);
      // A background ends where its letters do, so code gets a narrow space of its own ground at each end.
      out.push(namesFile(code)
        ? (onFilePress
          ? <FileLink key={id} code={code} onPress={onFilePress} />
          : <Text key={id} style={styles.file}>{code}</Text>)
        : <Text key={id} style={styles.code}><Text style={styles.codeEdge}> </Text>{code}<Text style={styles.codeEdge}> </Text></Text>);
    }
    else if (match[2]) out.push(<Text key={id} style={styles.bold}>{inline(token.slice(2, -2), styles, `${id}.`, onMentionPress, personHandle, onFilePress)}</Text>);
    else if (match[3] || match[4]) out.push(<Text key={id} style={styles.italic}>{inline(token.slice(1, -1), styles, `${id}.`, onMentionPress, personHandle, onFilePress)}</Text>);
    else if (match[5]) out.push(token.slice(1, token.indexOf('](')));
    else if (isTeamHandle) {
      out.push(onMentionPress
        ? <MentionLink key={id} label={mentioned(token)} handle={mentionName} onPress={onMentionPress} />
        : <Text key={id} style={styles.mention}>{mentioned(token)}</Text>);
    } else {
      out.push(<Text key={id} style={styles.mention}>{mentioned(token)}</Text>);
    }
    at = start + token.length;
  }
  if (at < text.length) out.push(text.slice(at));
  return out;
}

/**
 * Fenced code block rendered without a nested ScrollView so vertical wheel scrolling over code always scrolls the
 * enclosing chat or sidebar cleanly on macOS, Windows, and web. Long lines wrap and can be copied with one click.
 */
function CodeBlock({text, lang, marginTop}: {text: string; lang?: string; marginTop: number}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const [copyHovered, setCopyHovered] = useState(false);
  const [copied, setCopied] = useState(false);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useHoverCursor('pointer', copyHovered);
  useEffect(() => () => { if (timer.current !== undefined) clearTimeout(timer.current); }, []);
  const detected = useMemo(() => detectLanguage(lang), [lang]);
  const highlighted = useMemo(() => (detected === 'plain' ? null : tokenizeCode(text, detected)), [text, detected]);
  const onCopy = () => {
    copyText(text);
    setCopied(true);
    if (timer.current !== undefined) clearTimeout(timer.current);
    timer.current = setTimeout(() => setCopied(false), 1600);
  };
  return <View {...hoverProps(setHovered)} style={[styles.codeBlock, {marginTop}]}>
    <View style={styles.codeBar}>
      <Text selectable={false} style={styles.codeLang}>{lang ?? ''}</Text>
      <Pressable {...noFocusRing} accessibilityRole="button" accessibilityLabel="Copy code" onPress={onCopy} hitSlop={4}
        onHoverIn={() => setCopyHovered(true)} onHoverOut={() => setCopyHovered(false)}
        style={({pressed}) => [styles.copyBtn, cursorStyle('pointer'), (hovered || copyHovered || copied) && styles.copyBtnVisible,
          copyHovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
        <Icon name={copied ? 'check' : 'copy'} color={copied ? colors.text : colors.muted} size={12} />
        <Text selectable={false} style={[styles.copyText, copied && {color: colors.text}]}>{copied ? 'Copied' : 'Copy'}</Text>
      </Pressable>
    </View>
    <View style={styles.codeInner}>
      {highlighted
        ? <Text selectable {...noFocusRing} style={styles.codeText}>
          {highlighted.map((lineTokens, row) => <React.Fragment key={row}>
            {row > 0 ? '\n' : null}
            {lineTokens.map((token, idx) => (token.kind === 'plain' ? token.text : <Text key={idx} style={{color: tokenColor(token.kind, colors)}}>{token.text}</Text>))}
          </React.Fragment>)}
        </Text>
        : <Text selectable {...noFocusRing} style={styles.codeText}>{text}</Text>}
    </View>
  </View>;
}

export const Markdown = memo(function Markdown({body, style, userName, onMentionPress, onFilePress}: {
  body: string; style?: StyleProp<TextStyle>; userName?: string; onMentionPress?: (handle: string) => void; onFilePress?: (path: string) => void;
}) {
  const styles = useStyles();
  const blocks = useMemo(() => parseBlocks(body), [body]);
  const person = useMemo(() => userHandle(userName), [userName]);
  return <View style={styles.root}>
    {blocks.map((block, index) => {
      const gap = index === 0 ? 0 : block.type === 'list' ? 2 : block.type === 'heading' ? 12 : 10;
      switch (block.type) {
        case 'paragraph': return <Text key={index} selectable {...noFocusRing} style={[styles.text, styles.paragraph, style, {marginTop: gap}]}>{inline(block.text, styles, '', onMentionPress, person, onFilePress)}</Text>;
        case 'heading': return <Text key={index} selectable {...noFocusRing} style={[styles.text, style, styles.bold, {marginTop: gap}]}>{inline(block.text, styles, '', onMentionPress, person, onFilePress)}</Text>;
        case 'code': return <CodeBlock key={index} text={block.text} lang={block.lang} marginTop={gap} />;
        case 'list': return <View key={index} style={{marginTop: gap, gap: 2}}>
          {block.items.map((item, row) => <View key={row} style={styles.item}>
            <Text selectable={false} style={[styles.text, styles.listText, style, styles.marker, block.ordered && styles.number]}>{block.ordered ? item.marker : '•'}</Text>
            <Text selectable {...noFocusRing} style={[styles.text, styles.listText, style, styles.itemText]}>{inline(item.text, styles, '', onMentionPress, person, onFilePress)}</Text>
          </View>)}
        </View>;
      }
    })}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  root: {minWidth: 0, flexShrink: 1},
  text: {fontSize: 15, lineHeight: 22, color: colors.text, flexShrink: 1},
  paragraph: {maxWidth: 860},
  bold: {fontWeight: '600'},
  italic: {fontStyle: 'italic'},
  code: {fontFamily: mono, fontSize: 13, backgroundColor: colors.code, color: colors.text, borderRadius: 4},
  // A space in the font of the words around the code, which is narrower than one of the code's own.
  codeEdge: {fontFamily: sans},
  file: {fontFamily: mono, fontSize: 13, color: colors.link},
  fileHovered: {textDecorationLine: 'underline', backgroundColor: colors.mention, borderRadius: 4},
  filePressed: {opacity: 0.72},
  mention: {color: colors.link, backgroundColor: colors.mention, fontWeight: '600', borderRadius: 4},
  mentionHovered: {textDecorationLine: 'underline'},
  codeBlock: {backgroundColor: colors.code, borderRadius: 10, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, overflow: 'hidden'},
  codeBar: {flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', paddingLeft: 12, paddingRight: 6, paddingTop: 5, paddingBottom: 2},
  codeLang: {fontSize: 11, fontWeight: '500', color: colors.muted, textTransform: 'lowercase'},
  copyBtn: {flexDirection: 'row', alignItems: 'center', gap: 4, paddingHorizontal: 7, height: 22, borderRadius: 6, opacity: 0.65},
  copyBtnVisible: {opacity: 1},
  copyText: {fontSize: 11.5, fontWeight: '500', color: colors.muted},
  codeInner: {paddingHorizontal: 12, paddingTop: 2, paddingBottom: 10},
  codeText: {fontFamily: mono, fontSize: 13, lineHeight: 19, color: colors.text},
  // A list sits a step smaller than the paragraph that leads into it, as in the design.
  listText: {fontSize: 14.5, lineHeight: 21},
  item: {flexDirection: 'row'},
  marker: {width: 14, paddingLeft: 1},
  number: {width: 22},
  itemText: {flex: 1},
}));
