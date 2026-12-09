import React, {memo, useCallback, useEffect, useMemo, useRef, useState} from 'react';
import {Animated, Easing, Image, Pressable, ScrollView, StyleSheet, Text, View, type NativeScrollEvent, type NativeSyntheticEvent} from 'react-native';
import {Avatar, CircleDot, CircleFill} from './Avatar';
import {themed, useTheme} from './theme';
import {Button, Hoverable} from './controls';
import {copyText, cursorStyle, fileUri, hoverProps, noFocusRing, secondaryProps, useHoverCursor, web} from './host';
import {Icon} from './Icon';
import {ImageContextMenu, ImageLightbox, openImageContextMenu, suggestedImageName} from './ImageLightbox';
import {Markdown, mentioned} from './Markdown';
import {Arrive, NATIVE_DRIVER, useReducedMotion} from './motion';
import {useViewport} from './Portal';
import {isControlClick, measure, type Rect} from './Menu';
import {landingView} from './landing';
import type {Activity, Agent, Landing, LandingAction, Message, MessageImage, Provider} from './protocol';
import {commanded} from './commands';
import {chosen, groupRuns, modelStarts, names, question, recommended, timeline, took, workRows, type Choice, type Moment, type Run} from './runs';
import {agentModelName, authorModelName, roleLabel} from './team';
import {TITLE_HEIGHT} from './TitleBar';
import {Did, useSteps, type StepsSource} from './Work';

/** The chat's column: spacious across desktop screens while staying comfortable to read. */
export const CHAT_WIDTH = 960;
/** A message's width, its face included: fills the chat column cleanly. */
const TEXT_WIDTH = 920;
const FACE = 28;
/** From the column's edge to where the words start: the face and the space after it. */
const GUTTER = FACE + 10;
/** Above a message inside a thread, and between one thread and the next. */
const ROW = 16;
const THREAD = 40;
/** Long chats open with the newest threads mounted and reveal earlier ones on demand to keep DOM & RAM lean. */
const INITIAL_THREADS = 10;
const OLDER_THREADS_STEP = 12;

type Step = Extract<Moment, {type: 'step'}>;
type AskedQuestion = ReturnType<typeof question>;

const QUESTION_CACHE = new Map<string, AskedQuestion>();
const MAX_QUESTION_CACHE = 256;

function cachedQuestion(body: string): AskedQuestion {
  const hit = QUESTION_CACHE.get(body);
  if (hit !== undefined) {
    QUESTION_CACHE.delete(body);
    QUESTION_CACHE.set(body, hit);
    return hit;
  }
  const parsed = question(body);
  if (QUESTION_CACHE.size >= MAX_QUESTION_CACHE) {
    const oldest = QUESTION_CACHE.keys().next().value;
    if (oldest !== undefined) QUESTION_CACHE.delete(oldest);
  }
  QUESTION_CACHE.set(body, parsed);
  return parsed;
}

/** A dot that breathes while the team works. */
export function Pulse({size = 7, color, paused = false}: {size?: number; color?: string; paused?: boolean}) {
  const {colors} = useTheme();
  const reduced = useReducedMotion();
  const still = reduced || paused;
  const value = useRef(new Animated.Value(still ? 0.9 : 0.35)).current;
  useEffect(() => {
    if (still) {
      value.setValue(0.9);
      return;
    }
    value.setValue(0.35);
    const loop = Animated.loop(Animated.sequence([
      Animated.timing(value, {toValue: 1, duration: 700, easing: Easing.inOut(Easing.ease), useNativeDriver: NATIVE_DRIVER}),
      Animated.timing(value, {toValue: 0.35, duration: 700, easing: Easing.inOut(Easing.ease), useNativeDriver: NATIVE_DRIVER}),
    ]));
    loop.start();
    return () => loop.stop();
  }, [value, still]);
  // Keep `value` permanently bound to the Animated.View so toggling `paused` never detaches its native animated node.
  return <Animated.View style={{opacity: value}}>
    <CircleDot size={size} color={color ?? colors.working} />
  </Animated.View>;
}

/**
 * The choices under a question of the lead's. Pressing one sends it as the person's answer. Once the person
 * has answered, by a choice or in their own words, the choices stay as they were asked, with the one taken marked.
 */
function Choices({choices, answer, onChoose}: {choices: Choice[]; answer: string | null; onChoose?: (choice: string) => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const open = answer === null && !!onChoose;
  return <View accessibilityRole="radiogroup" style={styles.choices}>
    {choices.map((choice, index) => {
      const label = chosen(choice.label);
      const isRecommended = recommended(choice.label);
      const taken = answer !== null && label === answer.trim();
      const dim = !open && !taken;
      return <Hoverable key={index} accessibilityRole="radio" accessibilityLabel={[choice.label, choice.detail].filter(Boolean).join('. ')}
        accessibilityState={{checked: taken, disabled: !open}} disabled={!open} onPress={() => onChoose?.(label)}
        style={({hovered, pressed}) => [
          styles.choice,
          index > 0 && styles.choiceRule,
          taken && styles.choiceTaken,
          open && hovered && {backgroundColor: colors.fill},
          pressed && {opacity: 0.72},
        ]}>
        {({hovered}) => <>
          <View style={styles.choiceMark}>
            <CircleFill size={16} fill={taken ? colors.ink : 'transparent'}
              stroke={taken ? colors.ink : open && hovered ? colors.text : dim ? colors.hairline : colors.faint} strokeWidth={1.5}>
              {taken ? <Icon name="check" color={colors.onInk} size={10} stroke={2.6} /> : null}
            </CircleFill>
          </View>
          <View style={styles.choiceWords}>
            <View style={styles.choiceHead}>
              <Text selectable={false} style={[styles.choiceText, taken && styles.choiceTextTaken, dim && {color: colors.muted}]}>
                {label}
              </Text>
              {isRecommended ? <View style={[styles.choiceBadge, dim && styles.choiceBadgeDim]}>
                <Text selectable={false} style={[styles.choiceBadgeText, dim && {color: colors.muted}]}>Recommended</Text>
              </View> : null}
            </View>
            {choice.detail ? <Text selectable={false} style={[styles.choiceDetail, dim && {color: colors.faint}]}>{choice.detail}</Text> : null}
          </View>
        </>}
      </Hoverable>;
    })}
  </View>;
}

/** End-of-task landing choice card rendered directly below the run that produced branch changes. */
function LandingCard({landing, onLand}: {landing: Landing; onLand?: (action: LandingAction) => Promise<unknown> | void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [busy, setBusy] = useState(false);
  const mounted = useRef(true);
  useEffect(() => () => { mounted.current = false; }, []);
  useEffect(() => { setBusy(false); }, [landing.status, landing.runId]);
  const view = landingView(landing);
  const trigger = (action: LandingAction) => {
    if (busy || !onLand) return;
    setBusy(true);
    Promise.resolve(onLand(action)).catch(() => undefined).finally(() => {
      if (mounted.current) setBusy(false);
    });
  };
  return <View style={styles.landingWrap}>
    <View style={styles.landingHead}>
      {view.heading ? <Text style={styles.ask}>{view.heading}</Text> : null}
      <Text style={styles.landingSummary}>{view.summary}</Text>
    </View>
    {view.error ? <View style={[styles.error, styles.landingError]}><Text style={styles.errorText}>{view.error}</Text></View> : null}
    <View accessibilityRole="radiogroup" style={styles.choices}>
      {view.options.map((option, index) => {
        const taken = !!option.taken;
        const action = option.action;
        const open = !taken && !!action && !!onLand && !busy;
        const dim = !taken && !open;
        return <Hoverable key={index} accessibilityRole="radio" accessibilityLabel={[option.label, option.detail].filter(Boolean).join('. ')}
          accessibilityState={{checked: taken, disabled: !open}} disabled={!open} onPress={() => action && trigger(action)}
          style={({hovered, pressed}) => [
            styles.choice,
            index > 0 && styles.choiceRule,
            taken && styles.choiceTaken,
            open && hovered && {backgroundColor: colors.fill},
            pressed && {opacity: 0.72},
          ]}>
          {({hovered}) => <>
            <View style={styles.choiceMark}>
              <CircleFill size={16} fill={taken ? colors.ink : 'transparent'}
                stroke={taken ? colors.ink : open && hovered ? colors.text : dim ? colors.hairline : colors.faint} strokeWidth={1.5}>
                {taken ? <Icon name="check" color={colors.onInk} size={10} stroke={2.6} /> : null}
              </CircleFill>
            </View>
            <View style={styles.choiceWords}>
              <View style={styles.choiceHead}>
                <Text selectable={false} style={[styles.choiceText, taken && styles.choiceTextTaken, dim && {color: colors.muted}]}>
                  {option.label}
                </Text>
                {option.recommended ? <View style={[styles.choiceBadge, dim && styles.choiceBadgeDim]}>
                  <Text selectable={false} style={[styles.choiceBadgeText, dim && {color: colors.muted}]}>Recommended</Text>
                </View> : null}
              </View>
              {option.detail ? <Text selectable={false} style={[styles.choiceDetail, dim && {color: colors.faint}]}>{option.detail}</Text> : null}
            </View>
          </>}
        </Hoverable>;
      })}
    </View>
  </View>;
}

/** Hover-revealed button that copies an entire chat message (all paragraphs and code blocks) in one click. */
function MessageCopyButton({body, onKeepVisible, floating}: {
  body: string; onKeepVisible: (keep: boolean) => void; floating?: boolean;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const [copied, setCopied] = useState(false);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  useHoverCursor('pointer', hovered);
  useEffect(() => { onKeepVisible(hovered || copied); }, [hovered, copied, onKeepVisible]);
  useEffect(() => () => {
    if (timer.current !== undefined) clearTimeout(timer.current);
    onKeepVisible(false);
  }, [onKeepVisible]);
  const onCopy = () => {
    copyText(body);
    setCopied(true);
    if (timer.current !== undefined) clearTimeout(timer.current);
    timer.current = setTimeout(() => setCopied(false), 1600);
  };
  const btn = <Pressable {...noFocusRing} accessibilityRole="button" accessibilityLabel="Copy message" onPress={onCopy} hitSlop={6}
    onHoverIn={() => setHovered(true)} onHoverOut={() => setHovered(false)}
    style={({pressed}) => [styles.copyBtn, cursorStyle('pointer'), hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.7}]}>
    <Icon name={copied ? 'check' : 'copy'} color={copied ? colors.text : colors.muted} size={12} />
    <Text selectable={false} style={[styles.copyBtnText, copied && {color: colors.text}]}>{copied ? 'Copied' : 'Copy'}</Text>
  </Pressable>;
  return floating ? <View style={styles.floatingCopy}>{btn}</View> : btn;
}

/**
 * One message of the main chat, on the line of its thread: the request, what the lead said it is starting,
 * and its answer hang on one line down the faces, so what belongs together reads as one. `head` draws the face and
 * the name over it: the first of several from the same sender has it, the ones after sit under it. `first` and
 * `last` say where the thread's line begins and ends. `answer` is what the person wrote back next, or null when they
 * have not yet.
 */
const webImageCache = new Map<string, string>();
let webImageCacheChars = 0;
const MAX_WEB_IMAGE_CACHE = 48;
const MAX_WEB_IMAGE_CHARS = 16 * 1024 * 1024;

function getWebImage(path: string): string | undefined {
  const hit = webImageCache.get(path);
  if (hit !== undefined) {
    webImageCache.delete(path);
    webImageCache.set(path, hit);
  }
  return hit;
}

function setWebImage(path: string, dataUrl: string) {
  const prev = webImageCache.get(path);
  if (prev !== undefined) {
    webImageCacheChars -= prev.length;
    webImageCache.delete(path);
  }
  if (dataUrl.length > MAX_WEB_IMAGE_CHARS) return;
  while (webImageCache.size >= MAX_WEB_IMAGE_CACHE || webImageCacheChars + dataUrl.length > MAX_WEB_IMAGE_CHARS) {
    const oldest = webImageCache.keys().next().value;
    if (oldest === undefined) break;
    const evicted = webImageCache.get(oldest);
    if (evicted) webImageCacheChars -= evicted.length;
    webImageCache.delete(oldest);
  }
  webImageCache.set(path, dataUrl);
  webImageCacheChars += dataUrl.length;
}

type ImagePreview = {uri: string; suggestedName: string};

const MessageThumb = memo(function MessageThumb({image, onReadImage, onPreview}: {
  image: MessageImage; onReadImage?: (path: string) => Promise<string>; onPreview?: (preview: ImagePreview) => void;
}) {
  const styles = useStyles();
  const [uri, setUri] = useState<string | null>(() => (web ? (getWebImage(image.path) ?? null) : fileUri(image.path)));
  const [menuAnchor, setMenuAnchor] = useState<Rect | null>(null);
  const thumbRef = useRef<View>(null);
  useEffect(() => {
    if (!web) { setUri(fileUri(image.path)); return; }
    const cached = getWebImage(image.path);
    if (cached) { setUri(cached); return; }
    if (!onReadImage) return;
    let cancelled = false;
    onReadImage(image.path).then(dataUrl => {
      setWebImage(image.path, dataUrl);
      if (!cancelled) setUri(dataUrl);
    }, () => {});
    return () => { cancelled = true; };
  }, [image.path, onReadImage]);
  const suggestedName = suggestedImageName(image.path);
  const openPreview = useCallback(() => { if (uri) onPreview?.({uri, suggestedName}); }, [uri, suggestedName, onPreview]);
  const openMenu = useCallback(() => {
    if (!uri) return;
    openImageContextMenu({
      uri,
      suggestedName,
      onOpen: openPreview,
      onFallback: () => { measure(thumbRef).then(setMenuAnchor); },
    });
  }, [uri, suggestedName, openPreview]);
  if (!uri) return <View style={styles.thumb} />;
  return <View ref={thumbRef} collapsable={false}>
    <Hoverable accessibilityRole="button" accessibilityLabel="View attached image"
      onPress={event => (isControlClick(event) ? openMenu() : openPreview())}
      {...secondaryProps(openMenu)}
      style={({pressed}) => [styles.thumbPress, pressed && {opacity: 0.8}]}>
      <Image source={{uri}} style={styles.thumb} resizeMode="cover" />
    </Hoverable>
    {menuAnchor ? (
      <ImageContextMenu anchor={menuAnchor} uri={uri} suggestedName={suggestedName} onOpen={openPreview} onClose={() => setMenuAnchor(null)} />
    ) : null}
  </View>;
});

const ChatMessage = memo(function ChatMessage({message, head, first, last, userName, sender, direct, asked, answer, onChoose, onOpenAgent, onOpenFile, onReadImage, onPreviewImage}: {
  message: Message; head: boolean; first: boolean; last: boolean; userName?: string; sender: string; direct?: boolean; asked: AskedQuestion; answer: string | null;
  onChoose?: (choice: string) => void; onOpenAgent: (handle: string, runId?: string) => void; onOpenFile?: (path: string) => void;
  onReadImage?: (path: string) => Promise<string>; onPreviewImage?: (preview: ImagePreview) => void;
}) {
  const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  const [keepCopy, setKeepCopy] = useState(false);
  const hover = useMemo(() => hoverProps(setHovered), []);
  const openAgent = useCallback((handle: string) => onOpenAgent(handle, message.runId), [onOpenAgent, message.runId]);
  const author = message.author;
  // What the person opened with a command on Direct shows the command as a chip, and their words after it.
  const command = direct && !author ? commanded(message.body) : null;
  const body = command ? command.rest : message.body;
  const above = first ? 0 : head ? ROW : 8;
  const showCopy = !!message.body && (hovered || keepCopy);
  return <View {...hover} style={[styles.message, {paddingTop: above}, !head && {paddingLeft: GUTTER}]}>
    {head && !first ? <View style={[styles.rail, {top: 0, height: above - 3}]} /> : null}
    {last ? null : <View style={[styles.rail, {top: head ? above + FACE + 5 : 0, bottom: 0}]} />}
    {head ? <View style={styles.face}><Avatar provider={author?.provider ?? null} userName={author ? undefined : userName} size={FACE} /></View> : null}
    <View style={styles.content}>
      {head ? <View style={styles.headerRow}>
        <Text selectable={false} numberOfLines={1} style={styles.header}>
          <Text style={styles.name}>{sender}</Text>
        </Text>
        {showCopy ? <MessageCopyButton body={message.body} onKeepVisible={setKeepCopy} /> : null}
      </View> : (showCopy ? <MessageCopyButton body={message.body} onKeepVisible={setKeepCopy} floating /> : null)}
      {asked ? <>
        {asked.before ? <Markdown body={asked.before} userName={userName} onMentionPress={openAgent} onFilePress={onOpenFile} /> : null}
        <Text selectable {...noFocusRing} style={[styles.ask, !!asked.before && styles.askAfter]}>{asked.ask}</Text>
        <Choices choices={asked.choices} answer={answer} onChoose={onChoose} />
      </> : (message.kind === 'error'
        ? <View style={styles.error}><Markdown body={message.body} style={styles.errorText} userName={userName} onMentionPress={openAgent} onFilePress={onOpenFile} /></View>
        : <>
          {command ? <Text selectable={false} style={styles.command}>{mentioned(command.command)}</Text> : null}
          {body ? <Markdown body={body} userName={userName} onMentionPress={openAgent} onFilePress={onOpenFile} /> : null}
        </>)}
      {message.images?.length ? (
        <View style={[styles.thumbs, !!message.body && styles.thumbsAfter]}>
          {message.images.map((image, index) => <MessageThumb key={`${image.path}-${index}`} image={image} onReadImage={onReadImage} onPreview={onPreviewImage} />)}
        </View>
      ) : null}
    </View>
  </View>;
});

/** One quiet line under the message that set the team to work, with its node on the line down from the face. It
 * opens what it is about. */
const Line = memo(function Line({text, live, paused, onPress}: {text: string; live?: boolean; paused?: boolean; onPress: () => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <Hoverable accessibilityRole="button" accessibilityLabel={`${text}. Open the details`} onPress={onPress}
    style={({pressed}) => [styles.step, pressed && {opacity: 0.6}]}>
    {({hovered}) => <>
      {live
        ? <View style={styles.nodeLive}>
          <CircleFill size={11} fill={colors.bg}><Pulse paused={paused} /></CircleFill>
        </View>
        : <View style={styles.node}><CircleFill size={8} fill={colors.bg} stroke={colors.faint} strokeWidth={1.5} /></View>}
      <Text selectable={false} numberOfLines={1} style={[styles.stepText, live && styles.liveText, hovered && {color: colors.text}]}>{text}</Text>
      {hovered ? <Icon name="chevronRight" color={colors.muted} size={13} /> : null}
    </>}
  </Hoverable>;
});

/** One quiet line naming the model that starts there in a Direct chat. */
const ModelLine = memo(function ModelLine({name, last}: {name: string; last?: boolean}) {
  const styles = useStyles();
  return <View accessibilityRole="text" accessibilityLabel={`${name} starts here`} style={[styles.model, last && styles.modelLast]}>
    <View style={styles.modelRule} />
    <Text selectable={false} numberOfLines={1} style={styles.modelText}>{name}</Text>
    <View style={styles.modelRule} />
  </View>;
});

/** A completed step line with stable press routing so step rows skip re-rendering on live activity updates. */
const StepLine = memo(function StepLine({step, runId, onOpenThreads, onOpenAgent}: {
  step: Step; runId: string; onOpenThreads: (runId: string) => void; onOpenAgent: (handle: string, runId?: string) => void;
}) {
  const onPress = useCallback(() => {
    if (step.handles.length > 1) onOpenThreads(runId);
    else onOpenAgent(step.handles[0], runId);
  }, [step.handles, runId, onOpenThreads, onOpenAgent]);
  return <Line text={step.text} onPress={onPress} />;
});

/** Who is at work now, abstracted to a quiet status line as the last line of the newest run. */
const LiveLine = memo(function LiveLine({runId, activity, agents, providers, direct, paused, onOpenAgent, onOpenThreads}: {
  runId: string; activity: Record<string, Activity>; agents: Agent[]; providers?: Provider[]; direct?: boolean; paused?: boolean;
  onOpenAgent: (handle: string, runId?: string) => void; onOpenThreads: (runId: string) => void;
}) {
  const known = new Set(agents.map(agent => agent.handle));
  const extraBusy = Object.values(activity)
    .filter(item => item.working && !known.has(item.handle))
    .map(item => item.handle)
    .sort((a, b) => a.localeCompare(b, undefined, {numeric: true}));
  const busy = [...agents.filter(agent => activity[agent.handle]?.working).map(agent => agent.handle), ...extraBusy];
  const showSubagents = Boolean(direct && extraBusy.length > 0);
  const text = showSubagents
    ? `${names(extraBusy)} ${extraBusy.length === 1 ? 'is' : 'are'} working…`
    : busy.length > 1 ? `${names(busy)} are working…`
      : direct && agents[0] ? `${agentModelName(agents[0], providers ?? [])} is working…`
        : busy.length ? (busy[0] === 'reviewer' ? 'Reviewer is reviewing…' : `${roleLabel(busy[0])} is working…`)
          : 'Lead is working…';
  const busyFirst = showSubagents ? extraBusy[0] : (busy[0] ?? 'lead');
  const many = showSubagents ? extraBusy.length > 1 : busy.length > 1;
  const onPress = useCallback(() => (many ? onOpenThreads(runId) : onOpenAgent(busyFirst, runId)), [many, busyFirst, runId, onOpenThreads, onOpenAgent]);
  return <Line live paused={paused} text={text} onPress={onPress} />;
});

/** The line an agent's finished work folds under in Direct mode. It opens the work in place, and closes it again. */
const WorkLine = memo(function WorkLine({text, open, onPress}: {text: string; open: boolean; onPress: () => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <Hoverable accessibilityRole="button" accessibilityLabel={text} accessibilityState={{expanded: open}} onPress={onPress}
    style={({pressed}) => [styles.step, pressed && {opacity: 0.6}]}>
    {({hovered}) => <>
      <View style={styles.node}><CircleFill size={8} fill={colors.bg} stroke={colors.faint} strokeWidth={1.5} /></View>
      <Text selectable={false} numberOfLines={1} style={[styles.stepText, hovered && {color: colors.text}]}>{text}</Text>
      <Icon name={open ? 'chevronDown' : 'chevronRight'} color={hovered ? colors.text : colors.faint} size={13} />
    </>}
  </Hoverable>;
});

/** What the agent did, as its CLI told it, with the lines about its subagents where they fell. Drawn only while the
 * work is open, so a chat full of finished work asks for none of it. */
const WorkRows = memo(function WorkRows({runId, lines, after, before, live, source, onOpenThreads, onOpenAgent, onOpenFile}: {
  runId: string; lines: Step[]; after: number; before: number | null; live: boolean; source: StepsSource;
  onOpenThreads: (runId: string) => void; onOpenAgent: (handle: string, runId?: string) => void; onOpenFile?: (path: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const {steps, loading, hasMore, loadingEarlier, loadEarlier} = useSteps(source, runId, 'lead');
  const rows = useMemo(() => workRows(lines, steps, after, before), [lines, steps, after, before]);
  // The log is read from its end: while the oldest step read is of this work, there may be more of it before.
  const earlier = hasMore && (!steps.length || steps[0].after >= after);
  if (!rows.length && !earlier) {
    return live || loading ? null : <Text selectable={false} style={styles.workNone}>No steps.</Text>;
  }
  return <View style={styles.work}>
    {earlier ? <Hoverable accessibilityRole="button" accessibilityLabel="Show earlier steps" disabled={loadingEarlier} onPress={loadEarlier}
      style={({hovered, pressed}) => [styles.workEarlier, hovered && {opacity: 0.8}, pressed && {opacity: 0.6}]}>
      <Text selectable={false} style={styles.workEarlierText}>{loadingEarlier ? 'Loading earlier steps…' : 'Show earlier steps'}</Text>
    </Hoverable> : null}
    {rows.map(row => (row.type === 'did'
      ? <View key={`did-${row.step.id}`} style={styles.did}>
        <Did step={row.step} rail={GUTTER - FACE / 2} surface={colors.bg} onOpenFile={onOpenFile} />
      </View>
      : <StepLine key={row.line.key} step={row.line} runId={runId} onOpenThreads={onOpenThreads} onOpenAgent={onOpenAgent} />))}
  </View>;
});

/**
 * In Direct mode, the agent's work between two messages: it streams as its CLI tells it while it happens, and once
 * what it wrote is in, it folds under one line, which opens it again.
 */
const Work = memo(function Work({runId, lines, after, before, ms, live, source, activity, agents, providers, paused, onOpenThreads, onOpenAgent, onOpenFile}: {
  runId: string; lines: Step[]; after: number; before: number | null; ms: number; live: boolean; source: StepsSource;
  activity: Record<string, Activity>; agents: Agent[]; providers: Provider[]; paused?: boolean;
  onOpenThreads: (runId: string) => void; onOpenAgent: (handle: string, runId?: string) => void; onOpenFile?: (path: string) => void;
}) {
  const styles = useStyles();
  const [open, setOpen] = useState(false);
  const toggle = useCallback(() => setOpen(now => !now), []);
  return <View style={styles.steps}>
    {live ? null : <WorkLine text={`Worked for ${took(ms)}`} open={open} onPress={toggle} />}
    {live || open ? <WorkRows runId={runId} lines={lines} after={after} before={before} live={live} source={source}
      onOpenThreads={onOpenThreads} onOpenAgent={onOpenAgent} onOpenFile={onOpenFile} /> : null}
    {live ? <LiveLine runId={runId} activity={activity} agents={agents} providers={providers} direct paused={paused}
      onOpenAgent={onOpenAgent} onOpenThreads={onOpenThreads} /> : null}
  </View>;
});

/**
 * What the chat draws, top to bottom: a message, or the steps between two of them. In Direct mode the steps are the
 * agent's work: `after` is the `seq` of what it wrote before it, `before` that of what it wrote at its end, null while
 * it goes on, and `ms` how long it took.
 */
type Block =
  | {type: 'message'; key: string; message: Message; head: boolean; runId: string; asked: AskedQuestion; answer: string | null}
  | {type: 'steps'; key: string; steps: Step[]; runId: string; live: boolean; after: number; before: number | null; ms: number};

/** What belongs together: a request, what the team did about it and the answer, and after an answer that asked the
 * person something, what they chose and what came of that. */
type Thread = {key: string; blocks: Block[]; model?: string};

/**
 * The main chat of the open workstream, newest at the bottom, a thread for each request: what the person asked, a
 * line for each step the team took, and what the lead answered, on one line down the page. It follows new
 * messages while the person is at the bottom, and leaves them where they are when they have scrolled up to read.
 */
export const Chat = memo(function Chat({workstreamId, working, agents, messages, runs: precomputedRuns, landing, providers, activity, steps, userName, direct, paused, loading, onSend, onLand, onOpenThreads, onOpenAgent, onOpenFile, onReadImage}: {
  workstreamId: string | null; working: boolean; agents: Agent[]; messages: Message[]; runs?: Run[]; landing?: Landing | null; providers: Provider[]; activity: Record<string, Activity>; steps?: StepsSource; userName?: string; direct?: boolean; paused?: boolean; loading?: boolean;
  onSend: (body: string) => void; onLand?: (action: LandingAction) => Promise<unknown> | void; onOpenThreads: (runId: string) => void; onOpenAgent: (handle: string, runId?: string) => void;
  onOpenFile?: (path: string) => void; onReadImage?: (path: string) => Promise<string>;
}) {
  const styles = useStyles();
  const viewport = useViewport();
  const scroll = useRef<ScrollView>(null);
  const atBottom = useRef(true);
  const [preview, setPreview] = useState<ImagePreview | null>(null);
  const closePreview = useCallback(() => setPreview(null), []);
  const [shownThreads, setShownThreads] = useState(INITIAL_THREADS);
  const person = userName?.trim() || 'You';

  useEffect(() => {
    setShownThreads(INITIAL_THREADS);
  }, [workstreamId]);

  const showEarlier = useCallback(() => {
    atBottom.current = false;
    setShownThreads(count => count + OLDER_THREADS_STEP);
  }, []);

  const lead = agents[0];
  const {threads, nextModel} = useMemo(() => {
    const runs = precomputedRuns ?? groupRuns(messages);
    // On Direct the model that starts with a run is named over it, in a thread of its own.
    const starts = direct ? modelStarts(runs, lead, providers) : null;
    const out: Thread[] = [];
    // The message drawn last, and whether it asked the person something: what they write next answers it.
    let before: Extract<Block, {type: 'message'}> | null = null;
    let asked = false;
    for (let index = 0; index < runs.length; index++) {
      const run = runs[index];
      const moments = timeline(run);
      const opens = moments[0]?.type === 'message' && moments[0].message.from === 'user';
      const model = starts?.runs[run.id];
      let thread = asked && opens && !model ? out[out.length - 1] : null;
      if (!thread) { thread = {key: run.id, blocks: [], model}; out.push(thread); }
      const blocks = thread.blocks;
      // The run's steps that are still open: the ones the next message comes after.
      const open = () => {
        const last = blocks[blocks.length - 1];
        return last?.type === 'steps' && last.runId === run.id ? last : null;
      };
      // What the agent wrote last in this run, and when the run's last message was written: where its work now began.
      let after = 0;
      let since = run.messages[0]?.at ?? 0;
      for (let m = 0; m < moments.length; m++) {
        const moment = moments[m];
        if (moment.type === 'message') {
          const message = moment.message;
          if (before && message.from === 'user' && (blocks[blocks.length - 1] === before || (asked && !blocks.length))) before.answer = message.body;
          // In Direct mode the agent's work up to what it wrote folds under a line over it, steps or none.
          if (direct && message.from !== 'user') {
            const work = open() ?? {type: 'steps' as const, key: `work-${run.id}-${blocks.length}`, steps: [], runId: run.id, live: false, after, before: null, ms: 0};
            if (work !== blocks[blocks.length - 1]) blocks.push(work);
            work.before = message.seq;
            work.ms = message.at - since;
          }
          // In Direct mode what the person writes while the agent works goes above that work, which stays one piece
          // and is timed from where it began.
          const at = direct && message.from === 'user' && open() ? blocks.length - 1 : blocks.length;
          const last = blocks[at - 1];
          const parsedQuestion = message.author && message.kind === 'message' ? cachedQuestion(message.body) : null;
          before = {type: 'message', key: message.id, message, runId: run.id, asked: parsedQuestion, answer: null,
            head: !(last?.type === 'message' && last.message.from === message.from)};
          blocks.splice(at, 0, before);
          asked = !!parsedQuestion;
          if (message.from !== 'user') after = message.seq;
          if (at === blocks.length - 1) since = message.at;
        } else {
          const steps = open();
          if (steps) steps.steps.push(moment);
          else blocks.push({type: 'steps', key: direct ? `work-${run.id}-${blocks.length}` : `steps-${moment.key}`, steps: [moment], runId: run.id, live: false, after, before: null, ms: 0});
        }
      }
      if (working && index === runs.length - 1) {
        const steps = open();
        if (steps) steps.live = true;
        else blocks.push({type: 'steps', key: direct ? `work-${run.id}-${blocks.length}` : `steps-live-${run.id}-${blocks.length}`, steps: [], runId: run.id, live: true, after, before: null, ms: 0});
      }
    }
    return {threads: out, nextModel: starts?.next ?? null};
  }, [precomputedRuns, messages, working, direct, lead?.provider, lead?.model, providers]);

  // What was here when the workstream opened is drawn in place with zero animation wrapper overhead; what comes
  // after is added to `arrived` so it animates in once and keeps a stable tree shape without remounting.
  const seen = useRef<{id: string | null; keys: Set<string> | null; arrived: Set<string>}>({id: null, keys: null, arrived: new Set()});
  if (seen.current.id !== workstreamId) seen.current = {id: workstreamId, keys: null, arrived: new Set()};
  const shouldArrive = (key: string) => {
    if (seen.current.arrived.has(key)) return true;
    if (seen.current.keys && !seen.current.keys.has(key)) {
      seen.current.arrived.add(key);
      return true;
    }
    return false;
  };
  useEffect(() => {
    if (!threads.length && !seen.current.keys) return;
    const keys = seen.current.keys ?? (seen.current.keys = new Set());
    for (const thread of threads) for (const block of thread.blocks) { keys.add(block.key); if (block.type === 'steps') for (const step of block.steps) keys.add(step.key); }
    if (landing) keys.add(`landing-${landing.runId}`);
  }, [threads, landing]);

  const lastY = useRef(0);
  useEffect(() => { atBottom.current = true; lastY.current = 0; }, [workstreamId]);
  // Only scrolling up lets go of the end. The scroll that follows a message arrives after the scroll to the end and
  // can find the next message already there, a little short of the end it measures by then: that is still the end.
  const onScroll = (event: NativeSyntheticEvent<NativeScrollEvent>) => {
    const {contentOffset, layoutMeasurement, contentSize} = event.nativeEvent;
    const y = contentOffset.y;
    if (y + layoutMeasurement.height >= contentSize.height - 40) atBottom.current = true;
    else if (y < lastY.current) atBottom.current = false;
    lastY.current = y;
  };

  if (!threads.length) {
    if (loading) return <View style={styles.scroll} />;
    // Placed from the window's height, not centred in what the composer leaves: it stays put as the composer grows.
    return <View style={[styles.empty, {paddingTop: Math.max(24, Math.round((viewport.height - TITLE_HEIGHT) / 2) - 80)}]}>
      <Text style={styles.emptyText}>{direct ? 'What would you like to work on?' : 'Tell the team what to do.'}</Text>
    </View>;
  }
  const hiddenCount = Math.max(0, threads.length - shownThreads);
  const visibleThreads = hiddenCount > 0 ? threads.slice(hiddenCount) : threads;
  const ending = threads[threads.length - 1].blocks;
  const newest = ending[ending.length - 1];
  const anchoredIndex = !landing || working || !visibleThreads.length
    ? -1
    : (() => {
        const found = visibleThreads.findIndex(thread => thread.blocks.some(block => block.runId === landing.runId));
        return found >= 0 ? found : visibleThreads.length - 1;
      })();
  return <ScrollView ref={scroll} horizontal={false} showsHorizontalScrollIndicator={false} {...noFocusRing} style={styles.scroll} contentContainerStyle={styles.scrollContent} keyboardShouldPersistTaps="handled"
    onScroll={onScroll} scrollEventThrottle={32}
    onContentSizeChange={() => { if (atBottom.current) scroll.current?.scrollToEnd({animated: false}); }}>
    <View style={styles.column}>
      {hiddenCount > 0 ? (
        <View style={styles.earlier}>
          <Button label="Show earlier messages" quiet onPress={showEarlier} />
        </View>
      ) : null}
      {visibleThreads.map((thread, at) => <View key={thread.key} style={at > 0 && styles.thread}>
        {thread.model ? <ModelLine name={thread.model} /> : null}
        {thread.blocks.map((block, index) => {
          if (block.type === 'message') {
            const sender = block.message.author ? authorModelName(block.message.author, block.message.from, agents, providers) : person;
            const msgEl = <ChatMessage key={block.key} message={block.message} head={block.head} first={index === 0} last={index === thread.blocks.length - 1}
              userName={userName} sender={sender} direct={direct} asked={block.asked} answer={block.answer} onChoose={block === newest && !working ? onSend : undefined}
              onOpenAgent={onOpenAgent} onOpenFile={onOpenFile} onReadImage={onReadImage} onPreviewImage={setPreview} />;
            return shouldArrive(block.key) ? <Arrive key={block.key} fresh>{msgEl}</Arrive> : msgEl;
          }
          if (direct && steps) {
            return <Work key={block.key} runId={block.runId} lines={block.steps} after={block.after} before={block.before} ms={block.ms} live={block.live}
              source={steps} activity={activity} agents={agents} providers={providers} paused={paused}
              onOpenThreads={onOpenThreads} onOpenAgent={onOpenAgent} onOpenFile={onOpenFile} />;
          }
          return <View key={block.key} style={styles.steps}>
            {block.steps.map(step => {
              const stepEl = <StepLine key={step.key} step={step} runId={block.runId} onOpenThreads={onOpenThreads} onOpenAgent={onOpenAgent} />;
              return shouldArrive(step.key) ? <Arrive key={step.key} fresh>{stepEl}</Arrive> : stepEl;
            })}
            {block.live ? <LiveLine runId={block.runId} activity={activity} agents={agents} providers={providers} direct={direct} paused={paused}
              onOpenAgent={onOpenAgent} onOpenThreads={onOpenThreads} /> : null}
          </View>;
        })}
        {landing && at === anchoredIndex ? (() => {
          const cardKey = `landing-${landing.runId}`;
          const cardEl = <LandingCard key={cardKey} landing={landing} onLand={onLand} />;
          return shouldArrive(cardKey) ? <Arrive key={cardKey} fresh>{cardEl}</Arrive> : cardEl;
        })() : null}
      </View>)}
      {nextModel ? <ModelLine name={nextModel} last /> : null}
    </View>
    {preview ? <ImageLightbox uri={preview.uri} suggestedName={preview.suggestedName} onClose={closePreview} /> : null}
  </ScrollView>;
});

const useStyles = themed(colors => StyleSheet.create({
  scroll: {flex: 1},
  scrollContent: {flexGrow: 1, justifyContent: 'flex-end', paddingTop: 20, paddingBottom: 26},
  column: {width: '100%', maxWidth: CHAT_WIDTH, paddingHorizontal: 28, alignSelf: 'center'},
  earlier: {alignItems: 'center', marginBottom: 20},
  thread: {marginTop: THREAD},
  message: {flexDirection: 'row', width: '100%', maxWidth: TEXT_WIDTH},
  // The thread's line, down the middle of the faces: from one face to the next, and through the steps between.
  rail: {position: 'absolute', left: FACE / 2 - 0.5, width: 1, backgroundColor: colors.hairline},
  face: {width: GUTTER, paddingTop: 1},
  content: {flex: 1, minWidth: 0},
  headerRow: {flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', gap: 8, height: 22, marginBottom: 2},
  header: {fontSize: 13, lineHeight: 22, color: colors.muted, flexShrink: 1},
  name: {fontSize: 15, fontWeight: '600', color: colors.text},
  copyBtn: {flexDirection: 'row', alignItems: 'center', gap: 4, paddingHorizontal: 7, height: 22, borderRadius: 6, flexShrink: 0},
  copyBtnText: {fontSize: 11.5, fontWeight: '500', color: colors.muted},
  floatingCopy: {position: 'absolute', right: 0, top: 0, zIndex: 2},
  // A command the person opened a message with: a mention's colours, on a line of its own over their words.
  command: {alignSelf: 'flex-start', fontSize: 15, lineHeight: 22, fontWeight: '600', color: colors.link, backgroundColor: colors.mention, borderRadius: 4, marginBottom: 2},
  // The model that starts here: its name between two hairlines, across the column.
  model: {flexDirection: 'row', alignItems: 'center', gap: 12, maxWidth: TEXT_WIDTH, marginBottom: 20},
  modelLast: {marginTop: THREAD, marginBottom: 0},
  modelRule: {flex: 1, height: StyleSheet.hairlineWidth, backgroundColor: colors.hairline},
  modelText: {fontSize: 12.5, lineHeight: 18, color: colors.muted},
  error: {backgroundColor: colors.dangerTint, borderRadius: 8, paddingHorizontal: 10, paddingVertical: 6, marginTop: 2},
  errorText: {color: colors.danger},
  thumbs: {flexDirection: 'row', flexWrap: 'wrap', gap: 8},
  thumbsAfter: {marginTop: 8},
  thumbPress: {borderRadius: 8},
  thumb: {width: 80, height: 80, borderRadius: 8, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, backgroundColor: colors.fill},
  ask: {fontSize: 15, lineHeight: 22, fontWeight: '600', color: colors.text},
  askAfter: {marginTop: 14},
  choices: {width: '100%', maxWidth: 620, marginTop: 10, borderRadius: 12, overflow: 'hidden',
    backgroundColor: colors.raised, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  choice: {flexDirection: 'row', alignItems: 'flex-start', gap: 11, paddingHorizontal: 14, paddingVertical: 11},
  choiceRule: {borderTopWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  choiceTaken: {backgroundColor: colors.fill},
  choiceMark: {width: 16, height: 16, marginTop: 2, alignItems: 'center', justifyContent: 'center', flexShrink: 0},
  choiceWords: {flex: 1, minWidth: 0, gap: 3},
  choiceHead: {flexDirection: 'row', alignItems: 'center', flexWrap: 'wrap', gap: 8},
  choiceText: {fontSize: 14, lineHeight: 20, fontWeight: '500', color: colors.text, flexShrink: 1},
  choiceTextTaken: {fontWeight: '600'},
  choiceBadge: {backgroundColor: colors.mention, borderRadius: 5, paddingHorizontal: 6, paddingVertical: 1.5},
  choiceBadgeDim: {backgroundColor: colors.tag},
  choiceBadgeText: {fontSize: 11, lineHeight: 15, fontWeight: '600', color: colors.link},
  choiceDetail: {fontSize: 13, lineHeight: 19, color: colors.secondary},
  // A line down from the face of the message that set the team to work, with a node on it for each step.
  steps: {marginLeft: FACE / 2 - 0.5, paddingTop: 8, paddingLeft: GUTTER - FACE / 2 - 0.5, borderLeftWidth: 1, borderColor: colors.hairline},
  step: {flexDirection: 'row', alignItems: 'center', gap: 4, height: 26, alignSelf: 'flex-start', maxWidth: '100%'},
  node: {position: 'absolute', left: -(GUTTER - FACE / 2) - 4, top: 9, width: 8, height: 8, alignItems: 'center', justifyContent: 'center'},
  nodeLive: {position: 'absolute', left: -(GUTTER - FACE / 2) - 5.5, top: 7.5, width: 11, height: 11, alignItems: 'center', justifyContent: 'center'},
  stepText: {fontSize: 13, lineHeight: 18, color: colors.muted, flexShrink: 1},
  liveText: {color: colors.secondary},
  work: {paddingBottom: 2, minWidth: 0, maxWidth: TEXT_WIDTH - GUTTER},
  // A step of the agent's own keeps the pitch of the lines about its subagents: 26 for one line of words.
  did: {paddingVertical: 3.5, minWidth: 0},
  workEarlier: {alignSelf: 'flex-start', height: 26, justifyContent: 'center'},
  workEarlierText: {fontSize: 12, lineHeight: 17, fontWeight: '500', color: colors.muted},
  workNone: {fontSize: 13, lineHeight: 26, color: colors.faint},
  landingWrap: {marginLeft: GUTTER, marginTop: 14, maxWidth: 620},
  landingHead: {flexDirection: 'row', alignItems: 'baseline', flexWrap: 'wrap', columnGap: 10, rowGap: 2},
  landingSummary: {fontSize: 12.5, lineHeight: 18, color: colors.muted},
  landingError: {marginTop: 8, alignSelf: 'flex-start'},
  empty: {flex: 1, alignItems: 'center'},
  emptyText: {fontSize: 15, color: colors.muted},
}));
