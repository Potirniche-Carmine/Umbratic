import React from 'react';
import {PixelRatio} from 'react-native';
import Svg, {Circle, Path, Rect} from 'react-native-svg';
import {outline, type Shape} from './glyph';
import {__iconData as ArrowUpIcon} from 'lucide-react-native/icons/arrow-up';
import {__iconData as ArchiveIcon} from 'lucide-react-native/icons/archive';
import {__iconData as UnarchiveIcon} from 'lucide-react-native/icons/archive-arrow-up';
import {__iconData as SwapIcon} from 'lucide-react-native/icons/arrow-left-right';
import {__iconData as AtIcon} from 'lucide-react-native/icons/at-sign';
import {__iconData as BellIcon} from 'lucide-react-native/icons/bell';
import {__iconData as CpuIcon} from 'lucide-react-native/icons/cpu';
import {__iconData as InfoIcon} from 'lucide-react-native/icons/info';
import {__iconData as KeyboardIcon} from 'lucide-react-native/icons/keyboard';
import {__iconData as MessageIcon} from 'lucide-react-native/icons/message-square';
import {__iconData as PhoneIcon} from 'lucide-react-native/icons/smartphone';
import {__iconData as BookOpenIcon} from 'lucide-react-native/icons/book-open';
import {__iconData as BotIcon} from 'lucide-react-native/icons/bot';
import {__iconData as CheckIcon} from 'lucide-react-native/icons/check';
import {__iconData as ChevronDownIcon} from 'lucide-react-native/icons/chevron-down';
import {__iconData as ChevronLeftIcon} from 'lucide-react-native/icons/chevron-left';
import {__iconData as ChevronRightIcon} from 'lucide-react-native/icons/chevron-right';
import {__iconData as CircleAlertIcon} from 'lucide-react-native/icons/circle-exclamation-point';
import {__iconData as CircleCheckIcon} from 'lucide-react-native/icons/circle-check';
import {__iconData as ClockIcon} from 'lucide-react-native/icons/clock';
import {__iconData as GoalIcon} from 'lucide-react-native/icons/goal';
import {__iconData as CopyIcon} from 'lucide-react-native/icons/copy';
import {__iconData as UpIcon} from 'lucide-react-native/icons/corner-left-up';
import {__iconData as DownloadIcon} from 'lucide-react-native/icons/download';
import {__iconData as EraserIcon} from 'lucide-react-native/icons/eraser';
import {__iconData as NotesIcon} from 'lucide-react-native/icons/notebook-text';
import {__iconData as ExternalIcon} from 'lucide-react-native/icons/external-link';
import {__iconData as FileIcon} from 'lucide-react-native/icons/file';
import {__iconData as FolderIcon} from 'lucide-react-native/icons/folder';
import {__iconData as BranchIcon} from 'lucide-react-native/icons/git-branch';
import {__iconData as GlobeIcon} from 'lucide-react-native/icons/globe';
import {__iconData as MonitorIcon} from 'lucide-react-native/icons/monitor';
import {__iconData as ServerIcon} from 'lucide-react-native/icons/server';
import {__iconData as SettingsIcon} from 'lucide-react-native/icons/settings';
import {__iconData as ZapIcon} from 'lucide-react-native/icons/zap';
import {__iconData as ListTodoIcon} from 'lucide-react-native/icons/list-todo';
import {__iconData as PaperclipIcon} from 'lucide-react-native/icons/paperclip';
import {__iconData as PauseIcon} from 'lucide-react-native/icons/pause';
import {__iconData as PencilIcon} from 'lucide-react-native/icons/pencil';
import {__iconData as PlayIcon} from 'lucide-react-native/icons/play';
import {__iconData as PlugIcon} from 'lucide-react-native/icons/plug';
import {__iconData as UnplugIcon} from 'lucide-react-native/icons/unplug';
import {__iconData as RefreshIcon} from 'lucide-react-native/icons/refresh-cw';
import {__iconData as ResetIcon} from 'lucide-react-native/icons/rotate-ccw';
import {__iconData as ShieldCheckIcon} from 'lucide-react-native/icons/shield-check';
import {__iconData as SlashIcon} from 'lucide-react-native/icons/square-slash';
import {__iconData as TerminalIcon} from 'lucide-react-native/icons/square-terminal';
import {__iconData as MinusIcon} from 'lucide-react-native/icons/minus';
import {__iconData as PlusIcon} from 'lucide-react-native/icons/plus';
import {__iconData as ShapesIcon} from 'lucide-react-native/icons/shapes';
import {__iconData as TextWrapIcon} from 'lucide-react-native/icons/text-wrap';
import {__iconData as TrashIcon} from 'lucide-react-native/icons/trash';
import {__iconData as UsersIcon} from 'lucide-react-native/icons/users';
import {__iconData as CloseIcon} from 'lucide-react-native/icons/x';

type GlyphProps = {size?: number; color?: string; strokeWidth?: number; accessible?: boolean};

function MicIcon({size = 16, color = 'currentColor', strokeWidth = 1.8, accessible = false}: GlyphProps) {
  return <Svg width={size} height={size} viewBox="0 0 24 24" fill="none" accessible={accessible}>
    <Rect x={9} y={3} width={6} height={11} rx={3} stroke={color} strokeWidth={strokeWidth} />
    <Path d="M6 10v1a6 6 0 0 0 12 0v-1M12 17v4M9 21h6" stroke={color} strokeWidth={strokeWidth} strokeLinecap="round" strokeLinejoin="round" />
  </Svg>;
}

const SETTINGS_PATH = outline(SettingsIcon.node as readonly Shape[]);

function SettingsGlyph({size = 16, color = 'currentColor', strokeWidth = 1.8, accessible = false}: GlyphProps) {
  return <Svg width={size} height={size} viewBox="0 0 24 24" fill="none" accessible={accessible}>
    <Path d={SETTINGS_PATH} stroke={color} strokeWidth={strokeWidth} strokeLinecap="round" strokeLinejoin="round" />
  </Svg>;
}

function MicOffIcon({size = 16, color = 'currentColor', strokeWidth = 1.8, accessible = false}: GlyphProps) {
  return <Svg width={size} height={size} viewBox="0 0 24 24" fill="none" accessible={accessible}>
    <Rect x={9} y={3} width={6} height={11} rx={3} stroke={color} strokeWidth={strokeWidth} />
    <Path d="M6 10v1a6 6 0 0 0 12 0v-1M12 17v4M9 21h6M4 4l16 16" stroke={color} strokeWidth={strokeWidth} strokeLinecap="round" strokeLinejoin="round" />
  </Svg>;
}

/** Pixel-snapped 16x16 toolbar icons so small top-bar controls stay crisp at 1x and 2x without fractional downscaling. */
function PanelLeftGlyph({size = 16, color = 'currentColor', strokeWidth, accessible = false}: GlyphProps) {
  return <Svg width={size} height={size} viewBox="0 0 16 16" fill="none" accessible={accessible}>
    <Rect x={1.75} y={2.25} width={12.5} height={11.5} rx={2.5} stroke={color} strokeWidth={strokeWidth ?? 1.5} />
    <Path d="M6.25 2.5v11" stroke={color} strokeWidth={strokeWidth ?? 1.5} />
  </Svg>;
}

function PanelLeftOpenGlyph({size = 16, color = 'currentColor', strokeWidth, accessible = false}: GlyphProps) {
  return <Svg width={size} height={size} viewBox="0 0 16 16" fill="none" accessible={accessible}>
    <Rect x={1.75} y={2.25} width={12.5} height={11.5} rx={2.5} stroke={color} strokeWidth={strokeWidth ?? 1.5} />
    <Path d="M4.25 2.25H6.25V13.75H4.25A2.5 2.5 0 0 1 1.75 11.25V4.75A2.5 2.5 0 0 1 4.25 2.25Z" fill={color} />
  </Svg>;
}

function PanelRightGlyph({size = 16, color = 'currentColor', strokeWidth, accessible = false}: GlyphProps) {
  return <Svg width={size} height={size} viewBox="0 0 16 16" fill="none" accessible={accessible}>
    <Rect x={1.75} y={2.25} width={12.5} height={11.5} rx={2.5} stroke={color} strokeWidth={strokeWidth ?? 1.5} />
    <Path d="M9.75 2.5v11" stroke={color} strokeWidth={strokeWidth ?? 1.5} />
  </Svg>;
}

function PanelRightOpenGlyph({size = 16, color = 'currentColor', strokeWidth, accessible = false}: GlyphProps) {
  return <Svg width={size} height={size} viewBox="0 0 16 16" fill="none" accessible={accessible}>
    <Rect x={1.75} y={2.25} width={12.5} height={11.5} rx={2.5} stroke={color} strokeWidth={strokeWidth ?? 1.5} />
    <Path d="M9.75 2.25H11.75A2.5 2.5 0 0 1 14.25 4.75V11.25A2.5 2.5 0 0 1 11.75 13.75H9.75V2.25Z" fill={color} />
  </Svg>;
}

function ArrowLeftGlyph({size = 16, color = 'currentColor', strokeWidth, accessible = false}: GlyphProps) {
  return <Svg width={size} height={size} viewBox="0 0 16 16" fill="none" accessible={accessible}>
    <Path d="M13 8H3.25M7.25 4L3.25 8l4 4" stroke={color} strokeWidth={strokeWidth ?? 1.6} strokeLinecap="round" strokeLinejoin="round" />
  </Svg>;
}

function ArrowRightGlyph({size = 16, color = 'currentColor', strokeWidth, accessible = false}: GlyphProps) {
  return <Svg width={size} height={size} viewBox="0 0 16 16" fill="none" accessible={accessible}>
    <Path d="M3 8h9.75M8.75 4l4 4-4 4" stroke={color} strokeWidth={strokeWidth ?? 1.6} strokeLinecap="round" strokeLinejoin="round" />
  </Svg>;
}

function SearchGlyph({size = 16, color = 'currentColor', strokeWidth, accessible = false}: GlyphProps) {
  return <Svg width={size} height={size} viewBox="0 0 16 16" fill="none" accessible={accessible}>
    <Circle cx={7.25} cy={7.25} r={4.5} stroke={color} strokeWidth={strokeWidth ?? 1.6} />
    <Path d="M10.65 10.65L13.75 13.75" stroke={color} strokeWidth={strokeWidth ?? 1.65} strokeLinecap="round" />
  </Svg>;
}

function ChatDotsGlyph({size = 16, color = 'currentColor', strokeWidth, accessible = false}: GlyphProps) {
  return <Svg width={size} height={size} viewBox="0 0 16 16" fill="none" accessible={accessible}>
    <Path d="M4.25 2.75h7.5a2.5 2.5 0 0 1 2.5 2.5v4a2.5 2.5 0 0 1-2.5 2.5h-7L1.75 13.75V5.25a2.5 2.5 0 0 1 2.5-2.5Z" stroke={color} strokeWidth={strokeWidth ?? 1.5} strokeLinecap="round" strokeLinejoin="round" />
    <Circle cx={5} cy={7.25} r={0.85} fill={color} />
    <Circle cx={8} cy={7.25} r={0.85} fill={color} />
    <Circle cx={11} cy={7.25} r={0.85} fill={color} />
  </Svg>;
}

/** Pixel-snapped 16x16 speech bubble with two writing lines, for the title bar's Feedback button. */
function FeedbackGlyph({size = 16, color = 'currentColor', strokeWidth, accessible = false}: GlyphProps) {
  return <Svg width={size} height={size} viewBox="0 0 16 16" fill="none" accessible={accessible}>
    <Path d="M4.25 2.75h7.5a2.5 2.5 0 0 1 2.5 2.5v4a2.5 2.5 0 0 1-2.5 2.5h-7L1.75 13.75V5.25a2.5 2.5 0 0 1 2.5-2.5Z" stroke={color} strokeWidth={strokeWidth ?? 1.5} strokeLinecap="round" strokeLinejoin="round" />
    <Path d="M5.25 6h5.5M5.25 8.5h3.75" stroke={color} strokeWidth={strokeWidth ?? 1.45} strokeLinecap="round" />
  </Svg>;
}

/** Three filled dots, each a whole number of the screen's pixels across and the same room apart, so they come out round
 * and alike at every size. Lucide's are drawn as tiny rings, which fall apart when they are fitted to the pixels. */
function MoreGlyph({size = 16, color = 'currentColor', accessible = false}: GlyphProps) {
  const box = Math.round(size * (PixelRatio.get() || 1));
  // As wide as the box is even or odd, so the middle dot sits on the box's middle and on whole pixels at once.
  const dot = Math.max(2, Math.round((box * 0.17 - box % 2) / 2) * 2 + box % 2);
  const step = Math.round(box * 0.31);
  return <Svg width={size} height={size} viewBox={`0 0 ${box} ${box}`} fill="none" accessible={accessible}>
    {[-step, 0, step].map(x => <Circle key={x} cx={box / 2 + x} cy={box / 2} r={dot / 2} fill={color} />)}
  </Svg>;
}

/** A board of two lists in its frame, on the 16-unit grid: every edge of the lists is on a whole or half point. */
function BoardGlyph({size = 16, color = 'currentColor', strokeWidth, accessible = false}: GlyphProps) {
  return <Svg width={size} height={size} viewBox="0 0 16 16" fill="none" accessible={accessible}>
    <Rect x={1.75} y={1.75} width={12.5} height={12.5} rx={3} stroke={color} strokeWidth={strokeWidth ?? 1.5} />
    <Rect x={4.5} y={4.5} width={2.5} height={7} rx={0.75} fill={color} />
    <Rect x={9} y={4.5} width={2.5} height={4} rx={0.75} fill={color} />
  </Svg>;
}

// One import per icon keeps the rest of Lucide out of the bundle. Each is the icon's drawing, on Lucide's 24-unit grid.
const drawings = {
  at: AtIcon, bell: BellIcon, cpu: CpuIcon, info: InfoIcon, keyboard: KeyboardIcon, message: MessageIcon, phone: PhoneIcon,
  archive: ArchiveIcon, unarchive: UnarchiveIcon, arrowUp: ArrowUpIcon, bookOpen: BookOpenIcon, bot: BotIcon, check: CheckIcon,
  chevronDown: ChevronDownIcon, chevronLeft: ChevronLeftIcon, chevronRight: ChevronRightIcon, circleAlert: CircleAlertIcon, circleCheck: CircleCheckIcon, clock: ClockIcon,
  copy: CopyIcon, download: DownloadIcon, up: UpIcon, eraser: EraserIcon, external: ExternalIcon, file: FileIcon, folder: FolderIcon, globe: GlobeIcon, goal: GoalIcon,
  swap: SwapIcon, listTodo: ListTodoIcon,
  notes: NotesIcon, paperclip: PaperclipIcon, pause: PauseIcon, pencil: PencilIcon, play: PlayIcon,
  plug: PlugIcon, unplug: UnplugIcon, plus: PlusIcon, minus: MinusIcon, refresh: RefreshIcon, reset: ResetIcon,
  monitor: MonitorIcon, server: ServerIcon, shieldCheck: ShieldCheckIcon, slash: SlashIcon, terminal: TerminalIcon,
  shapes: ShapesIcon, textWrap: TextWrapIcon, trash: TrashIcon, users: UsersIcon, close: CloseIcon, branch: BranchIcon, zap: ZapIcon,
};

/** The glyphs drawn here: the microphone, settings cogwheel (un-snapped Lucide geometry), and pixel-snapped 16-unit toolbar icons. */
const glyphs = {
  mic: MicIcon, micOff: MicOffIcon, settings: SettingsGlyph, arrowLeft: ArrowLeftGlyph, arrowRight: ArrowRightGlyph, board: BoardGlyph, more: MoreGlyph, chatDots: ChatDotsGlyph, feedback: FeedbackGlyph, search: SearchGlyph,
  panelLeft: PanelLeftGlyph, panelLeftOpen: PanelLeftOpenGlyph, panelRight: PanelRightGlyph, panelRightOpen: PanelRightOpenGlyph,
};

export type IconName = keyof typeof drawings | keyof typeof glyphs;

const snapped = new Set<IconName>(['panelLeft', 'panelLeftOpen', 'panelRight', 'panelRightOpen', 'arrowLeft', 'arrowRight', 'search', 'chatDots', 'feedback', 'board', 'more']);

/** The outlines already fitted, by icon, size and the screen's pixels: a list of rows draws the same few many times. */
const fitted = new Map<string, {d: string; box: number; line: number}>();

/** A Lucide drawing fitted to the screen's pixels (`glyph.ts`): its path, in pixels of an icon `size` points across
 * on a screen of `scale` pixels a point, with lines `points` wide that fill whole pixels. */
function fit(name: keyof typeof drawings, size: number, points: number, scale: number) {
  const key = `${name}:${size}:${points}:${scale}`;
  let known = fitted.get(key);
  if (!known) {
    const pixels = points * scale;
    const whole = Math.max(1, Math.round(pixels / 1.2));
    const box = size * scale;
    known = {d: outline(drawings[name].node as readonly Shape[], box, whole), box, line: Math.max(pixels, whole)};
    fitted.set(key, known);
  }
  return known;
}

/** Shared leaf SVG elements keyed by icon, colour, size, stroke and pixel ratio. */
const ELEMENT_CACHE = new Map<string, React.ReactElement>();
const MAX_ELEMENT_CACHE = 256;

function cacheElement(key: string, el: React.ReactElement): React.ReactElement {
  if (ELEMENT_CACHE.size >= MAX_ELEMENT_CACHE) {
    const oldest = ELEMENT_CACHE.keys().next().value;
    if (oldest !== undefined) ELEMENT_CACHE.delete(oldest);
  }
  ELEMENT_CACHE.set(key, el);
  return el;
}

/**
 * A glyph in one colour. `stroke` (1.8 by default) is in the 24-unit grid of the drawing, so it thins as the icon
 * shrinks: below 16px it is thickened to draw as wide a line as at 16px, so small icons do not fade. A Lucide drawing
 * is fitted to the screen's pixels, so its straight lines are sharp where a point is one pixel too. The 16-unit
 * glyphs take `stroke` as given, or their own.
 */
export const Icon = React.memo(function Icon({name, color, size = 16, stroke}: {name: IconName; color: string; size?: number; stroke?: number}) {
  const scale = PixelRatio.get() || 1;
  const cacheKey = `${name}:${color}:${size}:${stroke ?? ''}:${scale}`;
  const cached = ELEMENT_CACHE.get(cacheKey);
  if (cached) return cached;
  if (name in glyphs) {
    const Glyph = glyphs[name as keyof typeof glyphs];
    const line = stroke ?? 1.8;
    const strokeWidth = snapped.has(name) ? stroke : size < 16 ? Math.min(line * 16 / size, 3) : line;
    return cacheElement(cacheKey, <Glyph accessible={false} size={size} color={color} strokeWidth={strokeWidth} />);
  }
  const line = stroke ?? 1.8;
  const points = (size < 16 ? Math.min(line * 16 / size, 3) : line) * size / 24;
  const {d, box, line: width} = fit(name as keyof typeof drawings, size, points, scale);
  return cacheElement(cacheKey, <Svg width={size} height={size} viewBox={`0 0 ${box} ${box}`} fill="none" accessible={false}>
    <Path d={d} stroke={color} strokeWidth={width} strokeLinecap="round" strokeLinejoin="round" />
  </Svg>);
});
