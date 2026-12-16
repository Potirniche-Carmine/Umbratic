import React from 'react';
import Svg, {Circle, Path, Rect} from 'react-native-svg';
import ArrowUpIcon from 'lucide-react-native/icons/arrow-up';
import ArchiveIcon from 'lucide-react-native/icons/archive';
import UnarchiveIcon from 'lucide-react-native/icons/archive-restore';
import SwapIcon from 'lucide-react-native/icons/arrow-left-right';
import BookOpenIcon from 'lucide-react-native/icons/book-open';
import BotIcon from 'lucide-react-native/icons/bot';
import CheckIcon from 'lucide-react-native/icons/check';
import ChevronDownIcon from 'lucide-react-native/icons/chevron-down';
import ChevronLeftIcon from 'lucide-react-native/icons/chevron-left';
import ChevronRightIcon from 'lucide-react-native/icons/chevron-right';
import CircleAlertIcon from 'lucide-react-native/icons/circle-alert';
import CircleCheckIcon from 'lucide-react-native/icons/circle-check';
import ClockIcon from 'lucide-react-native/icons/clock';
import GoalIcon from 'lucide-react-native/icons/goal';
import CopyIcon from 'lucide-react-native/icons/copy';
import UpIcon from 'lucide-react-native/icons/corner-left-up';
import DownloadIcon from 'lucide-react-native/icons/download';
import MoreIcon from 'lucide-react-native/icons/ellipsis';
import NotesIcon from 'lucide-react-native/icons/notebook-text';
import ExternalIcon from 'lucide-react-native/icons/external-link';
import FileIcon from 'lucide-react-native/icons/file';
import FolderIcon from 'lucide-react-native/icons/folder';
import BranchIcon from 'lucide-react-native/icons/git-branch';
import ZapIcon from 'lucide-react-native/icons/zap';
import HashIcon from 'lucide-react-native/icons/hash';
import BoardIcon from 'lucide-react-native/icons/square-kanban';
import ListTodoIcon from 'lucide-react-native/icons/list-todo';
import PaperclipIcon from 'lucide-react-native/icons/paperclip';
import PauseIcon from 'lucide-react-native/icons/pause';
import PencilIcon from 'lucide-react-native/icons/pencil';
import PlayIcon from 'lucide-react-native/icons/play';
import PlugIcon from 'lucide-react-native/icons/plug';
import RefreshIcon from 'lucide-react-native/icons/refresh-cw';
import ResetIcon from 'lucide-react-native/icons/rotate-ccw';
import SettingsIcon from 'lucide-react-native/icons/settings';
import ShieldCheckIcon from 'lucide-react-native/icons/shield-check';
import SlashIcon from 'lucide-react-native/icons/square-slash';
import TerminalIcon from 'lucide-react-native/icons/square-terminal';
import PlusIcon from 'lucide-react-native/icons/plus';
import TrashIcon from 'lucide-react-native/icons/trash-2';
import UsersIcon from 'lucide-react-native/icons/users';
import CloseIcon from 'lucide-react-native/icons/x';

type GlyphProps = {size?: number; color?: string; strokeWidth?: number; accessible?: boolean};

function MicIcon({size = 16, color = 'currentColor', strokeWidth = 1.8, accessible = false}: GlyphProps) {
  return <Svg width={size} height={size} viewBox="0 0 24 24" fill="none" accessible={accessible}>
    <Rect x={9} y={3} width={6} height={11} rx={3} stroke={color} strokeWidth={strokeWidth} />
    <Path d="M6 10v1a6 6 0 0 0 12 0v-1M12 17v4M9 21h6" stroke={color} strokeWidth={strokeWidth} strokeLinecap="round" strokeLinejoin="round" />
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

// One import per icon keeps the rest of Lucide out of the bundle.
const icons = {
  archive: ArchiveIcon, unarchive: UnarchiveIcon, arrowLeft: ArrowLeftGlyph, arrowRight: ArrowRightGlyph, arrowUp: ArrowUpIcon, bookOpen: BookOpenIcon, bot: BotIcon, check: CheckIcon,
  chatDots: ChatDotsGlyph, chevronDown: ChevronDownIcon,
  chevronLeft: ChevronLeftIcon, chevronRight: ChevronRightIcon, circleAlert: CircleAlertIcon, circleCheck: CircleCheckIcon, clock: ClockIcon,
  copy: CopyIcon, download: DownloadIcon, up: UpIcon, more: MoreIcon, external: ExternalIcon, file: FileIcon, folder: FolderIcon, goal: GoalIcon,
  hash: HashIcon, board: BoardIcon, swap: SwapIcon, listTodo: ListTodoIcon,
  mic: MicIcon, micOff: MicOffIcon,
  panelLeft: PanelLeftGlyph, panelLeftOpen: PanelLeftOpenGlyph, panelRight: PanelRightGlyph, panelRightOpen: PanelRightOpenGlyph,
  notes: NotesIcon, paperclip: PaperclipIcon, pause: PauseIcon, pencil: PencilIcon, play: PlayIcon,
  plug: PlugIcon, plus: PlusIcon, refresh: RefreshIcon, reset: ResetIcon, settings: SettingsIcon,
  shieldCheck: ShieldCheckIcon, search: SearchGlyph, slash: SlashIcon, terminal: TerminalIcon,
  trash: TrashIcon, users: UsersIcon, close: CloseIcon, branch: BranchIcon, zap: ZapIcon,
};

export type IconName = keyof typeof icons;

/** The pixel-snapped 16-unit glyphs: each keeps its own stroke unless one is given. */
const snapped = new Set<IconName>(['panelLeft', 'panelLeftOpen', 'panelRight', 'panelRightOpen', 'arrowLeft', 'arrowRight', 'search', 'chatDots']);

/**
 * A glyph in one colour. `stroke` (1.8 by default) is in the 24-unit grid of the drawing, so it thins as the icon
 * shrinks: below 16px it is thickened to draw as wide a line as at 16px, so small icons do not fade. The 16-unit
 * glyphs take `stroke` as given, or their own.
 */
export const Icon = React.memo(function Icon({name, color, size = 16, stroke}: {name: IconName; color: string; size?: number; stroke?: number}) {
  const Glyph = icons[name];
  if (snapped.has(name)) return <Glyph accessible={false} size={size} color={color} strokeWidth={stroke} />;
  const line = stroke ?? 1.8;
  const strokeWidth = size < 16 ? Math.min(line * 16 / size, 3) : line;
  return <Glyph accessible={false} size={size} color={color} strokeWidth={strokeWidth} />;
});
