import React, {memo, useCallback, useEffect, useMemo, useRef, useState, type ReactNode} from 'react';
import {Pressable, StyleSheet, Text, View, type StyleProp, type TextStyle} from 'react-native';
import {mono, sans} from './colors';
import {copyText, cursorStyle, hoverProps, noFocusRing, useHoverCursor, web} from './host';
import {Icon} from './Icon';
import {detectLanguage, namesFile, tokenColor, tokenizeCode} from './syntax';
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
const FENCE = /^\s*```([\w.+-]*)/;
const LIST_ITEM = /^\s*([-*+]|\d+[.)])\s+(.*)$/;
const HAS_INLINE = /[`*_[@<]/;
const INLINE = /(`[^`\n]+`)|(\*\*[^\n]+?\*\*)|(\*[^*\s][^*\n]*?\*)|(_[^_\s][^_\n]*?_)|(\[[^\]\n]+\]\([^)\s]+\))|(@[\p{L}][\p{L}\p{N}_-]*)|(<(kbd|code|b|strong|i|em)>[^\n]+?<\/\8>)/gu;
const WORD_BEFORE = /[\p{L}\p{N}_]/u;
const CODE_EDGE = <Text style={{fontFamily: sans}}> </Text>;

export function parseBlocks(source: string): Block[] {
  const text = source.indexOf('\r') >= 0 ? source.replace(/\r\n?/g, '\n') : source;
  const total = text.length;
  const blocks: Block[] = [];
  let paraText: string | null = null;
  let prevBlank = true;
  const flush = () => { if (paraText !== null) { blocks.push({type: 'paragraph', text: paraText}); paraText = null; } };
  let pos = 0;
  while (pos <= total) {
    let nl = text.indexOf('\n', pos);
    if (nl < 0) nl = total;
    let lead = pos;
    while (lead < nl) {
      const c = text.charCodeAt(lead);
      if (c !== 32 && c !== 9) break;
      lead++;
    }
    if (lead === nl) {
      flush();
      prevBlank = true;
      pos = nl + 1;
      continue;
    }
    const first = text.charCodeAt(lead);
    if (first === 96 && lead + 2 < nl && text.charCodeAt(lead + 1) === 96 && text.charCodeAt(lead + 2) === 96) {
      const line = text.slice(pos, nl);
      const fence = FENCE.exec(line);
      if (fence) {
        flush();
        const lang = fence[1]?.trim() || undefined;
        let codeStart = nl + 1;
        let codeEnd = total;
        let nextPos = total + 1;
        let scan = codeStart;
        while (scan <= total) {
          let end = text.indexOf('\n', scan);
          if (end < 0) end = total;
          let fl = scan;
          while (fl < end && (text.charCodeAt(fl) === 32 || text.charCodeAt(fl) === 9)) fl++;
          if (fl + 2 < end && text.charCodeAt(fl) === 96 && text.charCodeAt(fl + 1) === 96 && text.charCodeAt(fl + 2) === 96) {
            codeEnd = scan > codeStart ? scan - 1 : codeStart;
            nextPos = end + 1;
            break;
          }
          scan = end + 1;
        }
        blocks.push({type: 'code', text: codeStart <= codeEnd ? text.slice(codeStart, codeEnd) : '', lang});
        prevBlank = false;
        pos = nextPos;
        continue;
      }
    }
    if (first === 35 && lead - pos <= 3) {
      let hashes = lead;
      while (hashes < nl && hashes - lead < 6 && text.charCodeAt(hashes) === 35) hashes++;
      if (hashes < nl && (text.charCodeAt(hashes) === 32 || text.charCodeAt(hashes) === 9)) {
        let start = hashes + 1;
        while (start < nl && (text.charCodeAt(start) === 32 || text.charCodeAt(start) === 9)) start++;
        let end = nl;
        while (end > start && (text.charCodeAt(end - 1) === 32 || text.charCodeAt(end - 1) === 9)) end--;
        let stripped = end;
        while (stripped > start && text.charCodeAt(stripped - 1) === 35) stripped--;
        if (stripped < end) {
          let beforeHash = stripped;
          while (beforeHash > start && (text.charCodeAt(beforeHash - 1) === 32 || text.charCodeAt(beforeHash - 1) === 9)) beforeHash--;
          end = beforeHash;
        }
        flush();
        blocks.push({type: 'heading', text: text.slice(start, end)});
        prevBlank = false;
        pos = nl + 1;
        continue;
      }
    }
    if (first === 45 || first === 42 || first === 43) {
      const after = lead + 1;
      if (after < nl && (text.charCodeAt(after) === 32 || text.charCodeAt(after) === 9)) {
        let textStart = after + 1;
        while (textStart < nl && (text.charCodeAt(textStart) === 32 || text.charCodeAt(textStart) === 9)) textStart++;
        flush();
        const last = blocks[blocks.length - 1];
        const entry = {marker: '•', text: text.slice(textStart, nl)};
        if (last?.type === 'list' && !last.ordered) last.items.push(entry);
        else blocks.push({type: 'list', ordered: false, items: [entry]});
        prevBlank = false;
        pos = nl + 1;
        continue;
      }
    } else if (first >= 48 && first <= 57) {
      const item = LIST_ITEM.exec(text.slice(pos, nl));
      if (item) {
        flush();
        const last = blocks[blocks.length - 1];
        const entry = {marker: item[1].replace(')', '.'), text: item[2]};
        if (last?.type === 'list' && last.ordered) last.items.push(entry);
        else blocks.push({type: 'list', ordered: true, items: [entry]});
        prevBlank = false;
        pos = nl + 1;
        continue;
      }
    }
    // A line under a list item that is indented carries the item on.
    const last = blocks[blocks.length - 1];
    if (paraText === null && lead > pos && last?.type === 'list' && !prevBlank) {
      last.items[last.items.length - 1].text += ` ${text.slice(lead, nl).trimEnd()}`;
      prevBlank = false;
      pos = nl + 1;
      continue;
    }
    const line = text.slice(pos, nl);
    paraText = paraText === null ? line : `${paraText}\n${line}`;
    prevBlank = false;
    pos = nl + 1;
  }
  flush();
  return blocks;
}

type InlineStyles = {
  code: TextStyle; codeEdge: TextStyle; file: TextStyle; fileCursor: TextStyle; fileHovered: TextStyle; filePressed: TextStyle;
  bold: TextStyle; italic: TextStyle; mention: TextStyle; mentionCursor: TextStyle; mentionHovered: TextStyle;
};

export {namesFile};

/** The handles a team has, and those of a Direct agent's subagents: only these are a teammate's name in a text, not any word after an @. */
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
export const mentioned = (handle: string) => `\u00a0${handle}\u00a0`;

function hasWebSelection(): boolean {
  if (!web) return false;
  const scope = globalThis as {getSelection?: () => {toString(): string} | null};
  return (scope.getSelection?.()?.toString().length ?? 0) > 0;
}

const FileLinkInner = memo(function FileLinkInner({code, onPress, style, styles}: {
  code: string; onPress: (path: string) => void; style?: StyleProp<TextStyle>; styles: InlineStyles;
}) {
  const [bits, setBits] = useState(0);
  const hovered = web && (bits & 1) !== 0;
  const pressed = (bits & 2) !== 0;
  useHoverCursor('pointer', hovered);
  const onHover = useCallback((next: boolean) => {
    setBits(b => (next ? (b | 1) : 0));
  }, []);
  // RCTVirtualTextView / RCTTextView on react-native-macos do not implement setOnMouseEnter:/setOnMouseLeave:;
  // cursorStyle('pointer') already sets the native pointer cursor on macOS without attaching View hover handlers.
  const webHover: object = web ? hoverProps(onHover) : {};
  const webPress: object = web
    ? {onPointerDown: () => setBits(b => b | 2), onPointerUp: () => setBits(b => b & ~2), onPointerCancel: () => setBits(b => b & ~2)}
    : {};
  const textStyle = !hovered && !pressed
    ? (style ? [styles.fileCursor, style] : styles.fileCursor)
    : [styles.fileCursor, style, hovered && styles.fileHovered, pressed && styles.filePressed];
  return <Text {...webHover} {...webPress} onPress={() => { if (!hasWebSelection()) onPress(code); }}
    onPressIn={() => setBits(b => b | 2)} onPressOut={() => setBits(b => b & ~2)}
    accessibilityRole="link" accessibilityLabel={`Open ${code}`}
    style={textStyle}>
    {code}
  </Text>;
});

/** Inline clickable file reference with pointer cursor, hover underline/tint, and instant press feedback. */
export function FileLink({code, onPress, style}: {code: string; onPress: (path: string) => void; style?: StyleProp<TextStyle>}) {
  const styles = useStyles();
  return <FileLinkInner code={code} onPress={onPress} style={style} styles={styles} />;
}

/** Inline clickable teammate @handle mention with pointer cursor and subtle hover/press feedback. */
const MentionLink = memo(function MentionLink({label, handle, onPress, styles}: {
  label: string; handle: string; onPress: (handle: string) => void; styles: InlineStyles;
}) {
  const [bits, setBits] = useState(0);
  const hovered = web && (bits & 1) !== 0;
  const pressed = (bits & 2) !== 0;
  useHoverCursor('pointer', hovered);
  const onHover = useCallback((next: boolean) => {
    setBits(b => (next ? (b | 1) : 0));
  }, []);
  const webHover: object = web ? hoverProps(onHover) : {};
  const webPress: object = web
    ? {onPointerDown: () => setBits(b => b | 2), onPointerUp: () => setBits(b => b & ~2), onPointerCancel: () => setBits(b => b & ~2)}
    : {};
  const textStyle = !hovered && !pressed
    ? styles.mentionCursor
    : [styles.mentionCursor, hovered && styles.mentionHovered, pressed && styles.filePressed];
  return <Text {...webHover} {...webPress} onPress={() => { if (!hasWebSelection()) onPress(handle); }}
    onPressIn={() => setBits(b => b | 2)} onPressOut={() => setBits(b => b & ~2)}
    accessibilityRole="button" accessibilityLabel={`Inspect ${handle}`}
    style={textStyle}>
    {label}
  </Text>;
});

/** The runs of a line of text, each drawn with its style. */
export function inline(
  text: string,
  styles: InlineStyles,
  key = '',
  onMentionPress?: (handle: string) => void,
  personHandle?: string,
  onFilePress?: (path: string) => void,
): ReactNode[] {
  if (!HAS_INLINE.test(text)) return [text];
  const out: ReactNode[] = [];
  const personLower = personHandle?.toLowerCase();
  let at = 0;
  INLINE.lastIndex = 0;
  let match: RegExpExecArray | null;
  while ((match = INLINE.exec(text)) !== null) {
    const start = match.index;
    const token = match[0];
    // An @ inside a word (an e-mail address) is not a mention; an _ inside a word is not italic.
    if ((match[6] || match[4]) && start > 0 && WORD_BEFORE.test(text[start - 1])) continue;
    const mentionName = match[6] ? token.slice(1).toLowerCase() : '';
    const isTeamHandle = !!match[6] && HANDLE.test(mentionName);
    const isPersonHandle = !!match[6] && !isTeamHandle && (mentionName === 'you' || (!!personLower && mentionName === personLower));
    if (match[6] && !isTeamHandle && !isPersonHandle) continue;
    if (start > at) out.push(text.slice(at, start));
    const id = `${key}${start}`;
    const nextIndex = INLINE.lastIndex;
    if (match[1]) {
      const code = token.slice(1, -1);
      // A background ends where its letters do, so code gets a narrow space of its own ground at each end.
      out.push(namesFile(code)
        ? (onFilePress
          ? <FileLinkInner key={id} code={code} onPress={onFilePress} styles={styles} />
          : <Text key={id} style={styles.file}>{code}</Text>)
        : <Text key={id} style={styles.code}>{CODE_EDGE}{code}{CODE_EDGE}</Text>);
    } else if (match[2]) {
      const inner = inline(token.slice(2, -2), styles, `${id}.`, onMentionPress, personHandle, onFilePress);
      INLINE.lastIndex = nextIndex;
      out.push(<Text key={id} style={styles.bold}>{inner}</Text>);
    } else if (match[3] || match[4]) {
      const inner = inline(token.slice(1, -1), styles, `${id}.`, onMentionPress, personHandle, onFilePress);
      INLINE.lastIndex = nextIndex;
      out.push(<Text key={id} style={styles.italic}>{inner}</Text>);
    } else if (match[5]) {
      out.push(token.slice(1, token.indexOf('](')));
    } else if (match[7]) {
      // What a reply writes as HTML: a key or code as code, the rest as bold or italic.
      const tag = match[8];
      const body = token.slice(tag.length + 2, -tag.length - 3);
      if (tag === 'kbd' || tag === 'code') {
        out.push(<Text key={id} style={styles.code}>{CODE_EDGE}{body}{CODE_EDGE}</Text>);
      } else {
        const inner = inline(body, styles, `${id}.`, onMentionPress, personHandle, onFilePress);
        INLINE.lastIndex = nextIndex;
        out.push(<Text key={id} style={tag === 'b' || tag === 'strong' ? styles.bold : styles.italic}>{inner}</Text>);
      }
    } else if (isTeamHandle) {
      out.push(onMentionPress
        ? <MentionLink key={id} label={mentioned(token)} handle={mentionName} onPress={onMentionPress} styles={styles} />
        : <Text key={id} style={styles.mention}>{mentioned(token)}</Text>);
    } else {
      out.push(<Text key={id} style={styles.mention}>{mentioned(token)}</Text>);
    }
    at = start + token.length;
  }
  if (at === 0) return [text];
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

type ProseBlock = Exclude<Block, {type: 'code'}>;
type Section = {type: 'prose'; blocks: ProseBlock[]} | {type: 'code'; text: string; lang?: string};

/** Groups contiguous prose blocks (paragraphs, headings, lists) so native text selection spans across them in one drag. */
function groupSections(blocks: Block[]): Section[] {
  const sections: Section[] = [];
  for (let i = 0; i < blocks.length; i++) {
    const block = blocks[i];
    if (block.type === 'code') {
      sections.push({type: 'code', text: block.text, lang: block.lang});
      continue;
    }
    const last = sections[sections.length - 1];
    if (last?.type === 'prose') last.blocks.push(block);
    else sections.push({type: 'prose', blocks: [block]});
  }
  return sections;
}

const SECTIONS_CACHE = new Map<string, Section[]>();
const MAX_SECTIONS_CACHE = 256;

function sectionsOf(body: string): Section[] {
  const cached = SECTIONS_CACHE.get(body);
  if (cached) {
    SECTIONS_CACHE.delete(body);
    SECTIONS_CACHE.set(body, cached);
    return cached;
  }
  const sections = groupSections(parseBlocks(body));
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
  person: string,
  onMentionPress?: (handle: string) => void,
  onFilePress?: (path: string) => void,
): ReactNode[] {
  const children: ReactNode[] = [];
  const listStyle = style ? [styles.listText, style] : styles.listText;
  for (let index = 0; index < blocks.length; index++) {
    const block = blocks[index];
    if (index > 0) {
      const prev = blocks[index - 1];
      children.push(block.type === 'list' || prev.type === 'heading' ? '\n' : '\n\n');
    }
    const prefix = `${sectionIndex}.${index}.`;
    if (block.type === 'paragraph') {
      const nodes = inline(block.text, styles, prefix, onMentionPress, person, onFilePress);
      for (let n = 0; n < nodes.length; n++) children.push(nodes[n]);
    } else if (block.type === 'heading') {
      children.push(<Text key={`h${index}`} style={styles.bold}>{inline(block.text, styles, prefix, onMentionPress, person, onFilePress)}</Text>);
    } else {
      const items = block.items;
      for (let row = 0; row < items.length; row++) {
        if (row > 0) children.push('\n');
        const item = items[row];
        children.push(<Text key={`l${index}.${row}`} style={listStyle}>
          {`${block.ordered ? item.marker : '•'} `}
          {inline(item.text, styles, `${prefix}${row}.`, onMentionPress, person, onFilePress)}
        </Text>);
      }
    }
  }
  return children;
}

export const Markdown = memo(function Markdown({body, style, userName, onMentionPress, onFilePress}: {
  body: string; style?: StyleProp<TextStyle>; userName?: string; onMentionPress?: (handle: string) => void; onFilePress?: (path: string) => void;
}) {
  const styles = useStyles();
  const sections = sectionsOf(body);
  const person = userHandle(userName);
  if (sections.length === 1 && sections[0].type === 'prose') {
    const children = renderProseBlocks(sections[0].blocks, 0, styles, style, person, onMentionPress, onFilePress);
    return <Text selectable {...noFocusRing} style={style ? [styles.proseText, style] : styles.proseText}>{children}</Text>;
  }
  return <View style={styles.root}>
    {sections.map((section, sectionIndex) => {
      const gap = sectionIndex === 0 ? 0 : 10;
      if (section.type === 'code') {
        return <CodeBlock key={sectionIndex} text={section.text} lang={section.lang} marginTop={gap} />;
      }
      const baseStyle = gap === 0 ? styles.proseText : styles.proseTextGap;
      const children = renderProseBlocks(section.blocks, sectionIndex, styles, style, person, onMentionPress, onFilePress);
      return <Text key={sectionIndex} selectable {...noFocusRing} style={style ? [baseStyle, style] : baseStyle}>{children}</Text>;
    })}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  root: {minWidth: 0, flexShrink: 1},
  proseText: {fontSize: 15, lineHeight: 22, color: colors.text, flexShrink: 1, minWidth: 0, maxWidth: 860},
  proseTextGap: {fontSize: 15, lineHeight: 22, color: colors.text, flexShrink: 1, minWidth: 0, maxWidth: 860, marginTop: 10},
  bold: {fontWeight: '600'},
  italic: {fontStyle: 'italic'},
  code: {fontFamily: mono, fontSize: 13, backgroundColor: colors.code, color: colors.text, borderRadius: 4},
  // A space in the font of the words around the code, which is narrower than one of the code's own.
  codeEdge: {fontFamily: sans},
  file: {fontFamily: mono, fontSize: 13, color: colors.link},
  fileCursor: {fontFamily: mono, fontSize: 13, color: colors.link, ...(cursorStyle('pointer') as TextStyle)},
  fileHovered: {textDecorationLine: 'underline', backgroundColor: colors.mention, borderRadius: 4},
  filePressed: {opacity: 0.72},
  mention: {color: colors.link, backgroundColor: colors.mention, fontWeight: '600', borderRadius: 4},
  mentionCursor: {color: colors.link, backgroundColor: colors.mention, fontWeight: '600', borderRadius: 4, ...(cursorStyle('pointer') as TextStyle)},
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
}));
