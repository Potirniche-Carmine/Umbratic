import React, {memo, useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {Animated, FlatList, ScrollView, StyleSheet, Text, View, type LayoutChangeEvent, type NativeScrollEvent, type NativeSyntheticEvent, type TextStyle, type ViewStyle} from 'react-native';
import {mono} from './colors';
import {Button, Hoverable} from './controls';
import {useEscape} from './escape';
import {copyText, noFocusRing, web} from './host';
import {Icon} from './Icon';
import {Backdrop} from './Menu';
import {Appear, EASE_OUT, FadeBackdrop, NATIVE_DRIVER, SPRING} from './motion';
import {Portal, useViewport} from './Portal';
import type {FileView} from './protocol';
import {detectLanguage, LANGUAGE_LABELS, parseFileRef, tokenizeCode, type Token, type TokenKind} from './syntax';
import {themed, useTheme} from './theme';

const LINE_HEIGHT = 20;
const VIRTUALIZE_AT = 120;
const OVERSCAN = 25;

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(bytes < 10 * 1024 ? 1 : 0)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

type FileViewerProps = {
  folderId: string;
  workstreamId?: string;
  reference: string;
  load: (folderId: string, path: string, workstreamId?: string) => Promise<FileView>;
  directFile?: FileView;
  onClose: () => void;
};

type FileViewerStyles = ReturnType<typeof useStyles>;

const CodeRow = memo(function CodeRow({lineNo, tokens, highlighted, gutterWidth, wrap, styles}: {
  lineNo: number; tokens: Token[]; highlighted: boolean; gutterWidth: number; wrap: boolean; styles: FileViewerStyles;
}) {
  const styleFor = (kind: TokenKind) => {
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
  return <View style={[styles.row, highlighted && styles.rowHighlighted]}>
    {highlighted ? <View style={styles.highlightBar} /> : null}
    <View style={[styles.gutter, {width: gutterWidth}]}>
      <Text selectable={false} style={[styles.lineNumber, highlighted && styles.lineNumberHighlighted]}>{lineNo}</Text>
    </View>
    <Text selectable {...noFocusRing} style={[styles.codeLine, wrap ? styles.codeLineWrap : styles.codeLineNoWrap]}>
      {tokens.length ? tokens.map((token, idx) => (
        token.kind === 'plain'
          ? token.text
          : <Text key={idx} style={styleFor(token.kind)}>{token.text}</Text>
      )) : ' '}
    </Text>
  </View>;
});

function FileViewerSheet({folderId, workstreamId, reference, load, directFile, onClose}: FileViewerProps) {
  const {colors} = useTheme(); const styles = useStyles();
  const viewport = useViewport();
  const parsed = useMemo(() => parseFileRef(reference), [reference]);
  const [file, setFile] = useState<FileView | null>(directFile ?? null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(!directFile);
  const [wrap, setWrap] = useState(true);
  const [copied, setCopied] = useState<'code' | 'path' | null>(null);
  const [bodySize, setBodySize] = useState<{width: number; height: number}>({width: 0, height: 0});
  const [noWrapScrollY, setNoWrapScrollY] = useState(0);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const verticalScroll = useRef<ScrollView>(null);
  const flatList = useRef<FlatList<Token[]>>(null);
  const contentOpacity = useRef(new Animated.Value(directFile ? 1 : 0)).current;
  const wasLoading = useRef(!directFile);

  useEscape(onClose);
  useEffect(() => () => { if (timer.current !== undefined) clearTimeout(timer.current); }, []);

  useEffect(() => {
    if (directFile) {
      setFile(directFile);
      setError(null);
      setLoading(false);
      return;
    }
    let active = true;
    setLoading(true);
    setError(null);
    setFile(null);
    load(folderId, parsed.path, workstreamId).then(
      loaded => { if (active) { setFile(loaded); setLoading(false); } },
      cause => { if (active) { setError(cause instanceof Error ? cause.message : String(cause)); setLoading(false); } },
    );
    return () => { active = false; };
  }, [folderId, workstreamId, parsed.path, load, directFile]);

  useEffect(() => {
    if (loading || !file || file.binary) {
      wasLoading.current = true;
      contentOpacity.setValue(0);
      return;
    }
    if (!wasLoading.current) {
      contentOpacity.setValue(1);
      return;
    }
    wasLoading.current = false;
    const fade = Animated.timing(contentOpacity, {
      toValue: 1,
      duration: 140,
      easing: EASE_OUT,
      useNativeDriver: NATIVE_DRIVER,
    });
    fade.start();
    return () => fade.stop();
  }, [loading, file, contentOpacity]);

  const onBodyLayout = useCallback((event: LayoutChangeEvent) => {
    const {width, height} = event.nativeEvent.layout;
    setBodySize(prev => (prev.width === width && prev.height === height ? prev : {width, height}));
  }, []);

  const lang = useMemo(() => detectLanguage(file?.name ?? parsed.path), [file?.name, parsed.path]);
  const tokenized = useMemo(() => (file && !file.binary ? tokenizeCode(file.content, lang) : []), [file, lang]);
  const maxLineChars = useMemo(() => {
    if (!file || file.binary) return 0;
    let max = 0;
    for (const line of file.content.split('\n')) if (line.length > max) max = line.length;
    return max;
  }, [file]);
  const virtualized = tokenized.length > VIRTUALIZE_AT;

  useEffect(() => {
    setNoWrapScrollY(0);
  }, [file]);

  useEffect(() => {
    if (!file || file.binary || !parsed.line) return;
    const offset = Math.max(0, (parsed.line - 5) * LINE_HEIGHT);
    const frame = requestAnimationFrame(() => {
      if (wrap && virtualized) flatList.current?.scrollToOffset({offset, animated: false});
      else verticalScroll.current?.scrollTo({y: offset, animated: false});
      if (!wrap) setNoWrapScrollY(offset);
    });
    return () => cancelAnimationFrame(frame);
  }, [file, parsed.line, wrap, virtualized]);

  const flashCopied = (which: 'code' | 'path', value: string) => {
    copyText(value);
    setCopied(which);
    if (timer.current !== undefined) clearTimeout(timer.current);
    timer.current = setTimeout(() => setCopied(null), 1600);
  };

  const titleName = file?.name ?? (parsed.path.split(/[/\\]/).pop() || parsed.path);
  const relPath = file?.relativePath ?? parsed.path;
  const showSubPath = relPath !== titleName;
  const targetStart = parsed.line;
  const targetEnd = parsed.endLine ?? parsed.line;
  const lineBadge = targetStart ? (targetEnd && targetEnd > targetStart ? `L${targetStart}–${targetEnd}` : `L${targetStart}`) : null;

  const digits = Math.max(3, String(tokenized.length || 1).length);
  const gutterWidth = Math.round(digits * 8.2 + 22);

  const cardWidth = Math.min(1080, Math.max(360, viewport.width - 56));
  const cardHeight = Math.min(780, Math.max(320, viewport.height - 72));
  const bodyHeight = bodySize.height || Math.max(240, cardHeight - 54);
  const bodyWidth = bodySize.width || cardWidth;

  const onNoWrapScroll = useCallback((event: NativeSyntheticEvent<NativeScrollEvent>) => {
    if (!virtualized) return;
    const y = event.nativeEvent.contentOffset.y;
    setNoWrapScrollY(prev => (Math.abs(y - prev) >= LINE_HEIGHT * 4 ? y : prev));
  }, [virtualized]);

  const renderFlatItem = useCallback(({item, index}: {item: Token[]; index: number}) => {
    const lineNo = index + 1;
    const highlighted = !!targetStart && lineNo >= targetStart && lineNo <= (targetEnd ?? targetStart);
    return <CodeRow lineNo={lineNo} tokens={item} highlighted={highlighted} gutterWidth={gutterWidth} wrap styles={styles} />;
  }, [targetStart, targetEnd, gutterWidth, styles]);

  const keyExtractor = useCallback((_: Token[], index: number) => String(index + 1), []);

  const codeRows = useMemo(() => {
    if (wrap && virtualized) return null;
    if (!wrap && virtualized) {
      const start = Math.max(0, Math.floor(noWrapScrollY / LINE_HEIGHT) - OVERSCAN);
      const end = Math.min(tokenized.length, Math.ceil((noWrapScrollY + bodyHeight) / LINE_HEIGHT) + OVERSCAN);
      const minNoWrapWidth = Math.max(bodyWidth, Math.ceil(maxLineChars * 8.1) + gutterWidth + 40);
      return <View style={[styles.codeSheetNoWrap, {minWidth: minNoWrapWidth}]}>
        {start > 0 ? <View style={{height: start * LINE_HEIGHT}} /> : null}
        {tokenized.slice(start, end).map((tokens, idx) => {
          const lineNo = start + idx + 1;
          const highlighted = !!targetStart && lineNo >= targetStart && lineNo <= (targetEnd ?? targetStart);
          return <CodeRow key={lineNo} lineNo={lineNo} tokens={tokens} highlighted={highlighted} gutterWidth={gutterWidth} wrap={false} styles={styles} />;
        })}
        {end < tokenized.length ? <View style={{height: (tokenized.length - end) * LINE_HEIGHT}} /> : null}
      </View>;
    }
    return <View style={wrap ? styles.codeSheet : styles.codeSheetNoWrap}>
      {tokenized.map((tokens, index) => {
        const lineNo = index + 1;
        const highlighted = !!targetStart && lineNo >= targetStart && lineNo <= (targetEnd ?? targetStart);
        return <CodeRow key={lineNo} lineNo={lineNo} tokens={tokens} highlighted={highlighted} gutterWidth={gutterWidth} wrap={wrap} styles={styles} />;
      })}
    </View>;
  }, [tokenized, virtualized, noWrapScrollY, bodyHeight, bodyWidth, maxLineChars, targetStart, targetEnd, gutterWidth, wrap, styles]);

  return <>
    <FadeBackdrop style={StyleSheet.absoluteFill}>
      <Backdrop label="Close file viewer" onPress={onClose} style={styles.backdrop} />
    </FadeBackdrop>
    <View style={styles.center} pointerEvents="box-none">
      <Appear origin="center" from={0.96} response={SPRING.modal} accessibilityRole="none" accessibilityLabel={`File viewer: ${titleName}`} accessibilityViewIsModal
        style={[styles.card, {width: cardWidth, height: cardHeight}]}>
        <View style={styles.header}>
          <View style={styles.headerLeft}>
            <Icon name="file" color={colors.link} size={16} />
            <View style={styles.titleStack}>
              <View style={styles.titleLine}>
                <Text selectable={false} numberOfLines={1} style={styles.fileName}>{titleName}</Text>
                {lineBadge ? <View style={styles.lineTag}><Text selectable={false} style={styles.lineTagText}>{lineBadge}</Text></View> : null}
                <View style={styles.langTag}><Text selectable={false} style={styles.langTagText}>{LANGUAGE_LABELS[lang]}</Text></View>
              </View>
              {showSubPath ? <Text selectable numberOfLines={1} {...noFocusRing} style={styles.filePath}>{relPath}</Text> : null}
            </View>
          </View>
          <View style={styles.headerRight}>
            {file && !file.binary ? <Text selectable={false} style={styles.meta}>
              {`${file.lines} ${file.lines === 1 ? 'line' : 'lines'} · ${formatBytes(file.size)}`}
            </Text> : null}
            {file && !file.binary ? <Hoverable press={0.96} accessibilityRole="button" accessibilityLabel={wrap ? 'Disable word wrap' : 'Enable word wrap'}
              onPress={() => setWrap(current => !current)}
              style={({hovered, pressed}) => [styles.pillBtn, wrap && styles.pillBtnActive, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
              <Text selectable={false} style={[styles.pillBtnText, wrap && {color: colors.text}]}>Wrap</Text>
            </Hoverable> : null}
            <Button label={copied === 'path' ? 'Path copied' : 'Copy path'} icon={copied === 'path' ? 'check' : 'copy'} quiet
              onPress={() => flashCopied('path', relPath)} style={styles.actionBtn} />
            {file && !file.binary ? <Button label={copied === 'code' ? 'Copied' : 'Copy'} icon={copied === 'code' ? 'check' : 'copy'} quiet
              onPress={() => flashCopied('code', file.content)} style={styles.actionBtn} /> : null}
            <Hoverable accessibilityRole="button" accessibilityLabel="Close file viewer" onPress={onClose} hitSlop={8}
              style={({hovered, pressed}) => [styles.closeBtn, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
              {({hovered}) => <Icon name="close" color={hovered ? colors.text : colors.muted} size={16} />}
            </Hoverable>
          </View>
        </View>

        {file?.truncated ? <View style={styles.banner}>
          <Text selectable={false} style={styles.bannerText}>
            {`Showing the first ${formatBytes(file.content.length)} of ${formatBytes(file.size)}.`}
          </Text>
        </View> : null}

        {loading ? <View style={styles.stateBox}>
          <Text selectable={false} style={styles.stateText}>Loading…</Text>
        </View> : error ? <View style={styles.stateBox}>
          <Icon name="circleAlert" color={colors.danger} size={18} />
          <Text selectable {...noFocusRing} style={[styles.stateText, {color: colors.danger}]}>{error}</Text>
        </View> : file?.binary ? <View style={styles.stateBox}>
          <Text selectable={false} style={styles.stateText}>{`Binary file (${formatBytes(file.size)}) cannot be previewed as text.`}</Text>
        </View> : <View style={styles.body} onLayout={onBodyLayout}>
          <Animated.View style={[styles.fill, {opacity: contentOpacity}]}>
            {wrap && virtualized ? (
              <FlatList ref={flatList} data={tokenized} renderItem={renderFlatItem} keyExtractor={keyExtractor}
                initialNumToRender={45} maxToRenderPerBatch={25} windowSize={5}
                horizontal={false} showsHorizontalScrollIndicator={false} {...noFocusRing}
                style={styles.fill} contentContainerStyle={styles.bodyContent} />
            ) : wrap ? (
              <ScrollView ref={verticalScroll} horizontal={false} showsHorizontalScrollIndicator={false} {...noFocusRing}
                style={styles.fill} contentContainerStyle={styles.bodyContent}>
                {codeRows}
              </ScrollView>
            ) : web ? (
              <ScrollView ref={verticalScroll} onScroll={onNoWrapScroll} scrollEventThrottle={32} {...noFocusRing}
                style={[styles.fill, {overflowX: 'auto', overflowY: 'auto'} as unknown as ViewStyle]} contentContainerStyle={styles.bodyContentNoWrap}>
                {codeRows}
              </ScrollView>
            ) : (
              <ScrollView horizontal showsHorizontalScrollIndicator showsVerticalScrollIndicator={false} {...noFocusRing}
                style={styles.fill} contentContainerStyle={styles.horizontalOuter}>
                <ScrollView ref={verticalScroll} onScroll={onNoWrapScroll} scrollEventThrottle={32}
                  horizontal={false} showsHorizontalScrollIndicator={false} showsVerticalScrollIndicator {...noFocusRing}
                  style={{height: bodyHeight, minWidth: bodyWidth, flexGrow: 0, flexShrink: 0}}
                  contentContainerStyle={styles.bodyContentNoWrap}>
                  {codeRows}
                </ScrollView>
              </ScrollView>
            )}
          </Animated.View>
        </View>}
      </Appear>
    </View>
  </>;
}

/**
 * In-app IDE-style file viewer opened when clicking a file reference in chat or agent logs: line numbers,
 * syntax color coding, target-line highlighting, wrap toggle, and copy actions.
 */
export function FileViewer(props: FileViewerProps) {
  return <Portal><FileViewerSheet {...props} /></Portal>;
}

const useStyles = themed(colors => StyleSheet.create({
  backdrop: {backgroundColor: colors.backdrop},
  center: {...StyleSheet.absoluteFillObject, alignItems: 'center', justifyContent: 'center', padding: 20},
  card: {backgroundColor: colors.bg, borderRadius: 14, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, overflow: 'hidden',
    shadowColor: colors.shadow, shadowOpacity: 0.24, shadowRadius: 34, shadowOffset: {width: 0, height: 14}},
  header: {flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', gap: 12, paddingLeft: 16, paddingRight: 10, paddingVertical: 10,
    backgroundColor: colors.panel, borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, zIndex: 2},
  headerLeft: {flexDirection: 'row', alignItems: 'center', gap: 10, flex: 1, minWidth: 0},
  titleStack: {flex: 1, minWidth: 0, gap: 1},
  titleLine: {flexDirection: 'row', alignItems: 'center', gap: 7, minWidth: 0},
  fileName: {fontSize: 14, fontWeight: '600', color: colors.text, flexShrink: 1},
  filePath: {fontFamily: mono, fontSize: 11.5, color: colors.muted},
  langTag: {backgroundColor: colors.tag, borderRadius: 5, paddingHorizontal: 6, height: 18, justifyContent: 'center', flexShrink: 0},
  langTagText: {fontSize: 11, fontWeight: '500', color: colors.tagText},
  lineTag: {backgroundColor: colors.mention, borderRadius: 5, paddingHorizontal: 6, height: 18, justifyContent: 'center', flexShrink: 0},
  lineTagText: {fontFamily: mono, fontSize: 11, fontWeight: '600', color: colors.link},
  headerRight: {flexDirection: 'row', alignItems: 'center', gap: 4, flexShrink: 0, zIndex: 3},
  meta: {fontSize: 11.5, color: colors.muted, marginRight: 6},
  pillBtn: {height: 26, paddingHorizontal: 9, borderRadius: 7, alignItems: 'center', justifyContent: 'center', borderWidth: StyleSheet.hairlineWidth, borderColor: 'transparent'},
  pillBtnActive: {backgroundColor: colors.tag, borderColor: colors.hairline},
  pillBtnText: {fontSize: 12, fontWeight: '500', color: colors.muted},
  actionBtn: {height: 26, paddingHorizontal: 8},
  closeBtn: {width: 28, height: 28, borderRadius: 7, alignItems: 'center', justifyContent: 'center'},
  banner: {backgroundColor: colors.panel, borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, paddingHorizontal: 16, paddingVertical: 6},
  bannerText: {fontSize: 12, color: colors.muted},
  stateBox: {flex: 1, flexDirection: 'row', alignItems: 'center', justifyContent: 'center', gap: 8, padding: 28},
  stateText: {fontSize: 13.5, color: colors.muted, textAlign: 'center'},
  body: {flex: 1, minWidth: 0, backgroundColor: colors.bg},
  fill: {flex: 1, minWidth: 0},
  bodyContent: {paddingVertical: 10, minWidth: '100%'},
  bodyContentNoWrap: {paddingVertical: 10, minWidth: '100%', alignSelf: 'flex-start', ...(web ? ({width: 'max-content'} as unknown as ViewStyle) : {})},
  horizontalOuter: {minWidth: '100%'},
  codeSheet: {width: '100%', minWidth: 0},
  codeSheetNoWrap: {minWidth: '100%', ...(web ? ({width: 'max-content'} as unknown as ViewStyle) : {})},
  row: {flexDirection: 'row', alignItems: 'flex-start', minHeight: LINE_HEIGHT, paddingRight: 16},
  rowHighlighted: {backgroundColor: colors.lineHighlight},
  highlightBar: {position: 'absolute', left: 0, top: 0, bottom: 0, width: 2.5, backgroundColor: colors.lineHighlightBorder, zIndex: 1},
  gutter: {paddingRight: 12, paddingLeft: 8, alignItems: 'flex-end', justifyContent: 'flex-start', flexShrink: 0,
    borderRightWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, marginRight: 12},
  lineNumber: {fontFamily: mono, fontSize: 12, lineHeight: LINE_HEIGHT, color: colors.faint, fontVariant: ['tabular-nums']},
  lineNumberHighlighted: {color: colors.link, fontWeight: '600'},
  codeLine: {fontFamily: mono, fontSize: 13, lineHeight: LINE_HEIGHT, color: colors.text},
  codeLineWrap: {flex: 1, minWidth: 0},
  codeLineNoWrap: {flexShrink: 0, ...(web ? ({whiteSpace: 'pre'} as unknown as TextStyle) : {})},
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
