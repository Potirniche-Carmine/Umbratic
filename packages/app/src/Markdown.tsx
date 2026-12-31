import React, {memo, useMemo, useRef, useState, type ReactNode} from 'react';
import {StyleSheet, Text, View, type StyleProp, type TextStyle} from 'react-native';
import {CodeBlock, SelectableText, ShellRunnerContext, type ShellRunner} from './CodeBlock';
import {mono, sans, type Colors} from './colors';
import {cursorStyle, hoverProps, ios, macos, noFocusRing, openLink, useHoverCursor, web, windows} from './host';
import {
  codeRuns, groupMarkdownSections, opaqueOver, parseBlocks, parseInlines, placePictures,
  splitStablePrefix, userHandle,
  type InlineNode, type ListItem, type MarkdownSection, type ProseBlock,
} from './markdownBlocks';
import {proseRuns} from './pressable';
/**
 * The blocks of the Markdown agents write in chat: paragraphs, headings, fenced code, lists (nested, with task boxes),
 * quotes, rules and pipe tables. Pure, so the interface's tests load it without React Native, and hand-rolled line by
 * line because a long reply is parsed again each time it grows while streaming.
 */
import type {MessageImage} from './protocol';
import {namesFile} from './syntax';
import {themed, useTheme} from './theme';
import {ReplyPictures, type ImagePreview} from './Thumb';

export {parseBlocks, namesFile, userHandle, SelectableText, ShellRunnerContext, type ShellRunner};

const CODE_EDGE = <Text style={{fontFamily: sans}}> </Text>;
const BULLETS = ['•', '◦', '▪'];
/** How far a sub-item of a list sits in from the item it is under. */
const LEVEL_INDENT = 18;
const RULE = '─'.repeat(8);

/** A handle as it stands on its ground: with a space at each end that does not break from it. */
export const mentioned = (handle: string) => `\u00a0${handle}\u00a0`;

type Styles = ReturnType<typeof useStyles>;
/** The size, height and colour of the text a caller asks for, which a table's cells take as prose does. */
type Metrics = {fontSize?: number; lineHeight?: number; color?: TextStyle['color']};
type Press = {person: string; onMentionPress?: (handle: string) => void; onFilePress?: (path: string) => void};
type InlineCtx = {styles: Styles; press: Press; streaming: boolean};

function hasWebSelection(): boolean {
  return web && (globalThis.getSelection()?.toString().length ?? 0) > 0;
}

function openAddress(url: string) {
  try { openLink(url); } catch { /* a link the system cannot open does nothing */ }
}

const InteractiveText = memo(function InteractiveText({
  role, label, onPress, baseStyle, hoverStyle, pressedStyle, children,
}: {
  role: 'link' | 'button'; label: string; onPress: () => void;
  baseStyle: StyleProp<TextStyle>; hoverStyle: TextStyle; pressedStyle: TextStyle; children: ReactNode;
}) {
  const [bits, setBits] = useState(0);
  const hovered = (web || windows) && (bits & 1) !== 0;
  const pressed = (bits & 2) !== 0;
  useHoverCursor('pointer', hovered);
  const onHover = (next: boolean) => setBits(b => (next ? (b | 1) : 0));
  const pressIn = () => setBits(b => b | 2);
  const pressOut = () => setBits(b => b & ~2);
  const style = !hovered && !pressed ? baseStyle : [baseStyle, hovered && hoverStyle, pressed && pressedStyle];
  // RCTVirtualTextView / RCTTextView on react-native-macos do not implement setOnMouseEnter:/setOnMouseLeave:;
  // cursorStyle('pointer') already sets the native pointer cursor on macOS without attaching View hover handlers.
  // Windows has no cursor style, but tells of the pointer over a text inside a text, so there the hover sets it.
  return <Text
    {...(web || windows ? hoverProps(onHover) : {})}
    {...(web ? {onPointerDown: pressIn, onPointerUp: pressOut, onPointerCancel: pressOut} : {})}
    onPressIn={pressIn} onPressOut={pressOut}
    onPress={() => { if (!hasWebSelection()) onPress(); }}
    accessibilityRole={role} accessibilityLabel={label} style={style}>
    {children}
  </Text>;
});

/** Inline clickable file reference with pointer cursor, hover underline/tint, and instant press feedback. */
export function FileLink({code, onPress, style}: {code: string; onPress: (path: string) => void; style?: StyleProp<TextStyle>}) {
  const styles = useStyles();
  return <InteractiveText role="link" label={`Open ${code}`} onPress={() => onPress(code)}
    baseStyle={style ? [styles.fileCursor, style] : styles.fileCursor}
    hoverStyle={styles.fileHovered} pressedStyle={styles.filePressed}>{code}</InteractiveText>;
}

/**
 * Text on a ground of its own (code, a teammate's handle), cut where a line can break inside it. On the Mac
 * a ground that goes on past the end of a line is filled out to the edge of the text, so there the runs take turns
 * between two grounds no eye tells apart (one the same would join them), and none goes on past a line.
 */
function turns(text: string, turn: TextStyle): ReactNode {
  return macos ? codeRuns(text).map((run, i) => (i % 2 ? run : <Text key={i} style={turn}>{run}</Text>)) : text;
}

const ON_SURFACE = new WeakMap<Styles, Map<string, Styles>>();

function onSurface(styles: Styles, colors: Colors, surface: string): Styles {
  if (!macos) return styles;
  let made = ON_SURFACE.get(styles);
  if (!made) {
    made = new Map();
    ON_SURFACE.set(styles, made);
  }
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

function renderLinkNode(node: Extract<InlineNode, {type: 'link'}>, id: string, ctx: InlineCtx): ReactNode {
  const inner = node.children.map((child, i) => renderInlineNode(child, `${id}.${i}`, ctx));
  if (ctx.streaming) return <Text key={id} style={ctx.styles.link}>{inner}</Text>;
  const {onFilePress} = ctx.press;
  const open = node.opensFile && onFilePress ? () => onFilePress(node.target) : () => openAddress(node.target);
  return <InteractiveText key={id} role="link" label={node.target} onPress={open}
    baseStyle={ctx.styles.link} hoverStyle={ctx.styles.linkHovered} pressedStyle={ctx.styles.filePressed}>{inner}</InteractiveText>;
}

function renderMentionNode(node: Extract<InlineNode, {type: 'mention'}>, id: string, ctx: InlineCtx): ReactNode {
  const label = mentioned(node.text);
  const {onMentionPress} = ctx.press;
  if (node.team && onMentionPress) {
    return <InteractiveText key={id} role="button" label={`Inspect ${node.handle}`} onPress={() => onMentionPress(node.handle)}
      baseStyle={ctx.styles.mentionCursor} hoverStyle={ctx.styles.mentionHovered} pressedStyle={ctx.styles.filePressed}>
      {turns(label, ctx.styles.groundTurn)}
    </InteractiveText>;
  }
  return <Text key={id} style={ctx.styles.mention}>{turns(label, ctx.styles.groundTurn)}</Text>;
}

function renderInlineNode(node: InlineNode, id: string, ctx: InlineCtx): ReactNode {
  const {styles, press, streaming} = ctx;
  switch (node.type) {
    case 'text': return node.text;
    case 'break': return '\n';
    case 'code': return <Text key={id} style={styles.code}>{CODE_EDGE}{turns(node.code, styles.codeTurn)}{CODE_EDGE}</Text>;
    case 'file':
      return press.onFilePress && !streaming
        ? <InteractiveText key={id} role="link" label={`Open ${node.path}`} onPress={() => press.onFilePress?.(node.path)}
          baseStyle={styles.fileCursor} hoverStyle={styles.fileHovered} pressedStyle={styles.filePressed}>{node.label}</InteractiveText>
        : <Text key={id} style={styles.file}>{node.label}</Text>;
    case 'style':
      return <Text key={id} style={styles[node.style]}>{node.children.map((c, i) => renderInlineNode(c, `${id}.${i}`, ctx))}</Text>;
    case 'link': return renderLinkNode(node, id, ctx);
    case 'mention': return renderMentionNode(node, id, ctx);
  }
}

function renderInlines(text: string, key: string, ctx: InlineCtx): ReactNode[] {
  return parseInlines(text, ctx.press.person, Boolean(ctx.press.onFilePress))
    .map((node, i) => renderInlineNode(node, `${key}${i}`, ctx));
}

function itemMark(item: ListItem): string {
  const bullet = item.marker === '•' ? (BULLETS[item.depth % BULLETS.length] ?? '•') : item.marker;
  if (item.task === undefined) return bullet;
  const box = item.task ? '☑' : '☐';
  return item.marker === '•' ? box : `${bullet} ${box}`;
}

const Table = memo(function Table({section, marginTop, metrics, press, sectionIndex, styles, headStyles, streaming = false}: {
  section: Extract<MarkdownSection, {type: 'table'}>; marginTop: number; metrics: Metrics; press: Press;
  sectionIndex: number; styles: Styles; headStyles: Styles; streaming?: boolean;
}) {
  const {table, weight, word} = section;
  const size = metrics.fontSize ?? 14;
  const rows = [table.header, ...table.rows];
  return <View style={[styles.table, {marginTop}]}>
    {rows.map((row, r) => <View key={r} style={r === 0 ? styles.tableHead : styles.tableRow}>
      {row.map((cell, c) => {
        const align = table.align[c];
        return <View key={c} style={[styles.tableCell, {flexGrow: weight[c] ?? 4, minWidth: Math.min((word[c] ?? 0) * size * 0.6 + 16, 96)}]}>
          <SelectableText streaming={streaming} style={[styles.cellText, metrics, r === 0 && styles.bold, align ? {textAlign: align} : null]}>
            {renderInlines(cell, `${sectionIndex}.${r}.${c}.`, {styles: r === 0 ? headStyles : styles, press, streaming: false})}
          </SelectableText>
        </View>;
      })}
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
  const flat = StyleSheet.flatten(style);
  const text: StyleProp<TextStyle> = [styles.listText, {
    ...(flat.fontSize !== undefined ? {fontSize: flat.fontSize} : {}),
    ...(flat.lineHeight !== undefined ? {lineHeight: flat.lineHeight} : {}),
    ...(flat.color !== undefined ? {color: flat.color} : {}),
    ...(flat.fontWeight !== undefined ? {fontWeight: flat.fontWeight} : {}),
    ...(flat.fontStyle !== undefined ? {fontStyle: flat.fontStyle} : {}),
    ...(flat.fontFamily !== undefined ? {fontFamily: flat.fontFamily} : {}),
  }];
  const size = metrics.fontSize ?? 14.5;
  const marks = items.map(itemMark);
  // The marks of one level are as wide as its widest, so the items of a numbered list past 9 still start together.
  const widest = new Map<number, number>();
  items.forEach((item, row) => widest.set(item.depth, Math.max(widest.get(item.depth) ?? 0, (marks[row] ?? '').length)));
  const ctx: InlineCtx = {styles, press, streaming: false};
  return <View style={[styles.list, {marginTop}]}>
    {items.map((item, row) => <View key={row} style={[styles.listItem, item.depth ? {paddingLeft: item.depth * LEVEL_INDENT} : null]}>
      <Text selectable={macos} {...noFocusRing} style={[text, styles.listMark, {minWidth: Math.ceil((widest.get(item.depth)
        ?? 1) * size * 0.62)}]}>{marks[row]}</Text>
      <Text selectable {...noFocusRing} style={[text, styles.listBody]}>{renderInlines(item.text, `${sectionIndex}.${row}.`, ctx)}</Text>
    </View>)}
  </View>;
});

function renderProseBlock(block: ProseBlock, index: number, prefix: string, opts: {headingSize: number; ctx: InlineCtx}): ReactNode[] {
  const {headingSize, ctx} = opts;
  const {styles} = ctx;
  switch (block.type) {
    case 'paragraph': return renderInlines(block.text, prefix, ctx);
    case 'heading':
      return [<Text key={`h${index}`} style={block.level <= 2 ? [styles.bold, {fontSize: headingSize}] : styles.bold}>
        {renderInlines(block.text, prefix, ctx)}
      </Text>];
    case 'quote':
      return [<Text key={`q${index}`} style={styles.quote}>
        {block.text.split('\n').map((line, row) => <React.Fragment key={row}>
          {row > 0 ? '\n' : null}<Text style={styles.quoteBar}>{'▎ '}</Text>{renderInlines(line, `${prefix}${row}.`, ctx)}
        </React.Fragment>)}
      </Text>];
    case 'list':
      return [<Text key={`l${index}`}>
        {block.items.map((item, row) => <React.Fragment key={row}>
          {row > 0 ? '\n' : null}
          <Text style={styles.inlineListMark}>{`${item.depth ? '  '.repeat(item.depth) : ''}${itemMark(item)} `}</Text>
          {renderInlines(item.text, `${prefix}${row}.`, ctx)}
        </React.Fragment>)}
      </Text>];
    case 'rule': return [<Text key={`r${index}`} style={styles.rule}>{RULE}</Text>];
  }
}

const ProseSection = memo(function ProseSection({blocks, sectionIndex, styles, style, marginTop, metrics, press, streaming = false}: {
  blocks: ProseBlock[]; sectionIndex: number; styles: Styles; style?: StyleProp<TextStyle>; marginTop?: number; metrics: Metrics; press: Press;
    streaming?: boolean;
}) {
  const textStyle = style ? [styles.proseText, style] : styles.proseText;
  const top = marginTop ? {marginTop} : null;
  const size = metrics.fontSize ?? 15;
  const headingSize = Math.max(size, Math.min(Math.round(size * 1.2), Math.floor((metrics.lineHeight ?? 22) / 1.25)));
  const ctx: InlineCtx = {styles, press, streaming: false};
  const drawn = blocks.map((block, index) => ({
    nodes: renderProseBlock(block, index, `${sectionIndex}.${index}.`, {headingSize, ctx}),
    heading: block.type === 'heading',
  }));
  const runs = proseRuns(drawn, ios && !streaming);
  if (runs.length === 1 && runs[0]) {
    return <SelectableText streaming={streaming} style={top ? [textStyle, top] : textStyle}>{runs[0].nodes}</SelectableText>;
  }
  return <View style={[styles.root, top]}>
    {runs.map((run, i) => <SelectableText key={i} streaming={streaming}
      style={i && !run.afterHeading ? [textStyle, {marginTop: metrics.lineHeight ?? 22}] : textStyle}>{run.nodes}</SelectableText>)}
  </View>;
});

function useMarkdownSections(body: string, pictures: MessageImage[] | undefined, streaming: boolean): MarkdownSection[] {
  const streamRef = useRef<{stableText: string; stableSections: MarkdownSection[]}>({stableText: '', stableSections: []});
  return useMemo(() => {
    if (streaming && !pictures?.length) {
      const cache = streamRef.current;
      if (!body.startsWith(cache.stableText)) {
        cache.stableText = '';
        cache.stableSections = [];
      }
      const {stable, tail} = splitStablePrefix(body);
      if (stable.length > cache.stableText.length) {
        const added = groupMarkdownSections(parseBlocks(stable.slice(cache.stableText.length)), ios);
        cache.stableSections = cache.stableSections.length ? [...cache.stableSections, ...added] : added;
        cache.stableText = stable;
      }
      if (!tail) return cache.stableSections;
      const tailSections = groupMarkdownSections(parseBlocks(tail), ios);
      return cache.stableSections.length ? [...cache.stableSections, ...tailSections] : tailSections;
    }
    if (streamRef.current.stableText) streamRef.current = {stableText: '', stableSections: []};
    const blocks = parseBlocks(body);
    return groupMarkdownSections(pictures?.length ? placePictures(blocks, pictures) : blocks, ios);
  }, [body, pictures, streaming]);
}

function sectionGap(before: MarkdownSection | null | undefined, section: MarkdownSection): number {
  if (!before) return 0;
  const underHeading = before.type === 'prose' && before.blocks.at(-1)?.type === 'heading';
  return section.type === 'list' || underHeading ? 6 : 10;
}

function extractMetrics(style?: StyleProp<TextStyle>): Metrics {
  const flat = style ? StyleSheet.flatten(style) : undefined;
  return flat ? {fontSize: flat.fontSize, lineHeight: flat.lineHeight, color: flat.color} : {};
}

/** `surface` is the colour the text sits on, laid on the window: the window's own unless it says otherwise. */
export const Markdown = memo(function Markdown({
  body, style, surface, userName, streaming = false, onMentionPress, onFilePress, pictures, onPreviewImage,
}: {
  body: string; style?: StyleProp<TextStyle>; surface?: string; userName?: string; streaming?: boolean;
  onMentionPress?: (handle: string) => void; onFilePress?: (path: string) => void;
  pictures?: MessageImage[]; onPreviewImage?: (preview: ImagePreview) => void;
}) {
  const {colors} = useTheme();
  const base = useStyles();
  const ground = macos ? opaqueOver(surface ?? colors.bg, colors.bg) : colors.bg;
  const styles = onSurface(base, colors, ground);
  const headStyles = macos ? onSurface(base, colors, opaqueOver(colors.code, ground)) : styles;
  const sections = useMarkdownSections(body, pictures, streaming);
  // A link to a video that is kept opens the copy: the file itself may be out of reach, or gone.
  const openFile = useMemo(() => {
    if (!onFilePress || !pictures?.some(image => image.video)) return onFilePress;
    const kept = new Map(pictures.map(image => [image.source, image.video]));
    return (path: string) => onFilePress(kept.get(path) ?? path);
  }, [onFilePress, pictures]);
  const press = useMemo<Press>(() => ({person: userHandle(userName), onMentionPress, onFilePress: openFile}), [userName, onMentionPress, openFile]);
  const metrics = extractMetrics(style);

  if (sections.length === 1 && sections[0]?.type === 'prose') {
    return <ProseSection blocks={sections[0].blocks} sectionIndex={0} styles={styles} style={style} metrics={metrics} press={press} streaming={streaming} />;
  }
  const lastIndex = sections.length - 1;
  return <View style={styles.root}>
    {sections.map((section, i) => {
      const gap = sectionGap(i > 0 ? sections[i - 1] : null, section);
      const sectionStreaming = streaming && i === lastIndex;
      switch (section.type) {
        case 'list': return <List key={i} items={section.items} marginTop={gap} style={style} metrics={metrics} press={press} sectionIndex={i} styles={styles} />;
        case 'pictures': return <ReplyPictures key={i} pictures={section.pictures} marginTop={gap} onPreview={onPreviewImage} onPlay={openFile} />;
        case 'code': return <CodeBlock key={i} text={section.text} lang={section.lang} marginTop={gap} streaming={sectionStreaming} hideRun={streaming} />;
        // A table's head row has the code's gray ground, which the code in it is laid over.
        case 'table': return <Table key={i} section={section} marginTop={gap} metrics={metrics} press={press} sectionIndex={i} styles={styles}
          headStyles={headStyles} streaming={sectionStreaming} />;
        case 'prose': return <ProseSection key={i} blocks={section.blocks} sectionIndex={i} styles={styles} style={style} marginTop={gap} metrics={metrics}
          press={press} streaming={sectionStreaming} />;
      }
    })}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  root: {minWidth: 0, flexShrink: 1},
  proseText: {fontSize: 15, lineHeight: 22, color: colors.text, flexShrink: 1, minWidth: 0, maxWidth: 860},
  bold: {fontWeight: '600'}, italic: {fontStyle: 'italic'}, boldItalic: {fontWeight: '600', fontStyle: 'italic'},
    struck: {textDecorationLine: 'line-through'},
  code: {fontFamily: mono, fontSize: 13, backgroundColor: colors.code, color: colors.text, borderRadius: 4},
  // What a ground takes turns with on the Mac, set for the surface by `onSurface`.
  // A space in the font of the words around the code, which is narrower than one of the code's own.
  codeTurn: {}, groundTurn: {}, codeEdge: {fontFamily: sans},
  file: {fontFamily: mono, fontSize: 13, color: colors.link},
  fileCursor: {fontFamily: mono, fontSize: 13, color: colors.link, ...cursorStyle('pointer')},
  fileHovered: {textDecorationLine: 'underline', backgroundColor: colors.mention, borderRadius: 4},
  filePressed: {opacity: 0.72},
  link: {color: colors.link, ...cursorStyle('pointer')}, linkHovered: {textDecorationLine: 'underline'},
  mention: {color: colors.link, backgroundColor: colors.mention, fontWeight: '600', borderRadius: 4},
  mentionCursor: {color: colors.link, backgroundColor: colors.mention, fontWeight: '600', borderRadius: 4, ...cursorStyle('pointer')},
  mentionHovered: {textDecorationLine: 'underline'},
  quote: {color: colors.muted}, quoteBar: {color: colors.faint}, rule: {color: colors.faint},
  // A list sits a step smaller than the paragraph that leads into it, as in the design.
  listText: {fontSize: 14.5, lineHeight: 21, color: colors.text}, list: {gap: 4, minWidth: 0, maxWidth: 860},
  listItem: {flexDirection: 'row', alignItems: 'flex-start', minWidth: 0},
  listMark: {marginRight: 7, color: colors.secondary, fontVariant: ['tabular-nums']}, inlineListMark: {color: colors.secondary,
    fontVariant: ['tabular-nums']},
  iosSelectable: {padding: 0, paddingTop: 0, paddingBottom: 0, paddingHorizontal: 0}, listBody: {flex: 1, minWidth: 0},
  table: {borderRadius: 8, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, overflow: 'hidden', maxWidth: 860, minWidth: 0},
  tableHead: {flexDirection: 'row', backgroundColor: colors.code},
  tableRow: {flexDirection: 'row', borderTopWidth: StyleSheet.hairlineWidth, borderTopColor: colors.hairline},
  tableCell: {flexBasis: 0, flexShrink: 1, paddingHorizontal: 8, paddingVertical: 5},
  cellText: {fontSize: 14, lineHeight: 20, color: colors.text},
}));
