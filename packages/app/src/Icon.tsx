import React from 'react';
import Svg, {Circle, Path, Rect} from 'react-native-svg';
import ArrowUpIcon from 'lucide-react-native/icons/arrow-up';
import BookOpenIcon from 'lucide-react-native/icons/book-open';
import CheckIcon from 'lucide-react-native/icons/check';
import ChevronDownIcon from 'lucide-react-native/icons/chevron-down';
import ChevronLeftIcon from 'lucide-react-native/icons/chevron-left';
import ChevronRightIcon from 'lucide-react-native/icons/chevron-right';
import CircleAlertIcon from 'lucide-react-native/icons/circle-alert';
import CircleCheckIcon from 'lucide-react-native/icons/circle-check';
import CopyIcon from 'lucide-react-native/icons/copy';
import UpIcon from 'lucide-react-native/icons/corner-left-up';
import DownloadIcon from 'lucide-react-native/icons/download';
import MoreIcon from 'lucide-react-native/icons/ellipsis';
import ExternalIcon from 'lucide-react-native/icons/external-link';
import FileIcon from 'lucide-react-native/icons/file';
import FolderIcon from 'lucide-react-native/icons/folder';
import PaperclipIcon from 'lucide-react-native/icons/paperclip';
import PencilIcon from 'lucide-react-native/icons/pencil';
import PlugIcon from 'lucide-react-native/icons/plug';
import RefreshIcon from 'lucide-react-native/icons/refresh-cw';
import ResetIcon from 'lucide-react-native/icons/rotate-ccw';
import SettingsIcon from 'lucide-react-native/icons/settings';
import ShieldCheckIcon from 'lucide-react-native/icons/shield-check';
import SlashIcon from 'lucide-react-native/icons/square-slash';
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
function PanelLeftGlyph({size = 16, color = 'currentColor', accessible = false}: GlyphProps) {
  return <Svg width={size} height={size} viewBox="0 0 16 16" fill="none" accessible={accessible}>
    <Rect x={1.75} y={2.25} width={12.5} height={11.5} rx={2.5} stroke={color} strokeWidth={1.5} />
    <Path d="M6.25 2.5v11" stroke={color} strokeWidth={1.5} />
  </Svg>;
}

function PanelLeftOpenGlyph({size = 16, color = 'currentColor', accessible = false}: GlyphProps) {
  return <Svg width={size} height={size} viewBox="0 0 16 16" fill="none" accessible={accessible}>
    <Rect x={1.75} y={2.25} width={12.5} height={11.5} rx={2.5} stroke={color} strokeWidth={1.5} />
    <Path d="M4.25 2.25H6.25V13.75H4.25A2.5 2.5 0 0 1 1.75 11.25V4.75A2.5 2.5 0 0 1 4.25 2.25Z" fill={color} />
  </Svg>;
}

function PanelRightGlyph({size = 16, color = 'currentColor', accessible = false}: GlyphProps) {
  return <Svg width={size} height={size} viewBox="0 0 16 16" fill="none" accessible={accessible}>
    <Rect x={1.75} y={2.25} width={12.5} height={11.5} rx={2.5} stroke={color} strokeWidth={1.5} />
    <Path d="M9.75 2.5v11" stroke={color} strokeWidth={1.5} />
  </Svg>;
}

function PanelRightOpenGlyph({size = 16, color = 'currentColor', accessible = false}: GlyphProps) {
  return <Svg width={size} height={size} viewBox="0 0 16 16" fill="none" accessible={accessible}>
    <Rect x={1.75} y={2.25} width={12.5} height={11.5} rx={2.5} stroke={color} strokeWidth={1.5} />
    <Path d="M9.75 2.25H11.75A2.5 2.5 0 0 1 14.25 4.75V11.25A2.5 2.5 0 0 1 11.75 13.75H9.75V2.25Z" fill={color} />
  </Svg>;
}

function ArrowLeftGlyph({size = 16, color = 'currentColor', accessible = false}: GlyphProps) {
  return <Svg width={size} height={size} viewBox="0 0 16 16" fill="none" accessible={accessible}>
    <Path d="M13 8H3.25M7.25 4L3.25 8l4 4" stroke={color} strokeWidth={1.6} strokeLinecap="round" strokeLinejoin="round" />
  </Svg>;
}

function ArrowRightGlyph({size = 16, color = 'currentColor', accessible = false}: GlyphProps) {
  return <Svg width={size} height={size} viewBox="0 0 16 16" fill="none" accessible={accessible}>
    <Path d="M3 8h9.75M8.75 4l4 4-4 4" stroke={color} strokeWidth={1.6} strokeLinecap="round" strokeLinejoin="round" />
  </Svg>;
}

function SearchGlyph({size = 16, color = 'currentColor', accessible = false}: GlyphProps) {
  return <Svg width={size} height={size} viewBox="0 0 16 16" fill="none" accessible={accessible}>
    <Circle cx={7.25} cy={7.25} r={4.5} stroke={color} strokeWidth={1.6} />
    <Path d="M10.65 10.65L13.75 13.75" stroke={color} strokeWidth={1.65} strokeLinecap="round" />
  </Svg>;
}

function ChatDotsGlyph({size = 16, color = 'currentColor', accessible = false}: GlyphProps) {
  return <Svg width={size} height={size} viewBox="0 0 16 16" fill="none" accessible={accessible}>
    <Path d="M4.25 2.75h7.5a2.5 2.5 0 0 1 2.5 2.5v4a2.5 2.5 0 0 1-2.5 2.5h-7L1.75 13.75V5.25a2.5 2.5 0 0 1 2.5-2.5Z" stroke={color} strokeWidth={1.5} strokeLinecap="round" strokeLinejoin="round" />
    <Circle cx={5} cy={7.25} r={0.85} fill={color} />
    <Circle cx={8} cy={7.25} r={0.85} fill={color} />
    <Circle cx={11} cy={7.25} r={0.85} fill={color} />
  </Svg>;
}

function ChatPairGlyph({size = 16, color = 'currentColor', accessible = false}: GlyphProps) {
  return <Svg width={size} height={size} viewBox="0 0 16 16" fill="none" accessible={accessible}>
    <Path d="M10.25 4.25v-.5a2 2 0 0 0-2-2h-4.5a2 2 0 0 0-2 2v6.5l2.5-2h.25" stroke={color} strokeWidth={1.5} strokeLinecap="round" strokeLinejoin="round" />
    <Path d="M7.75 5.75h4.5a2 2 0 0 1 2 2v6.5l-2.5-2h-4a2 2 0 0 1-2-2v-2.5a2 2 0 0 1 2-2Z" stroke={color} strokeWidth={1.5} strokeLinecap="round" strokeLinejoin="round" />
  </Svg>;
}

function StreamGlyph({size = 16, color = 'currentColor', accessible = false}: GlyphProps) {
  return <Svg width={size} height={size} viewBox="0 0 16 16" fill="none" accessible={accessible}>
    <Circle cx={4.25} cy={3.75} r={1.75} stroke={color} strokeWidth={1.5} />
    <Circle cx={4.25} cy={12.25} r={1.75} stroke={color} strokeWidth={1.5} />
    <Circle cx={11.75} cy={5.25} r={1.75} stroke={color} strokeWidth={1.5} />
    <Path d="M4.25 5.5v5M11.75 7v.25a2.5 2.5 0 0 1-2.5 2.5h-5" stroke={color} strokeWidth={1.5} strokeLinecap="round" strokeLinejoin="round" />
  </Svg>;
}

function ThreadGlyph({size = 16, color = 'currentColor', accessible = false}: GlyphProps) {
  return <Svg width={size} height={size} viewBox="0 0 16 16" fill="none" accessible={accessible}>
    <Rect x={1.75} y={1.75} width={12.5} height={12.5} rx={2.5} stroke={color} strokeWidth={1.5} />
    <Path d="M4.75 4.75h6.5M4.75 7.75h6.5M4.75 10.75h4" stroke={color} strokeWidth={1.5} strokeLinecap="round" strokeLinejoin="round" />
  </Svg>;
}

// One import per icon keeps the rest of Lucide out of the bundle.
const icons = {
  arrowLeft: ArrowLeftGlyph, arrowRight: ArrowRightGlyph, arrowUp: ArrowUpIcon, bookOpen: BookOpenIcon, check: CheckIcon,
  chatDots: ChatDotsGlyph, chatPair: ChatPairGlyph, chevronDown: ChevronDownIcon,
  chevronLeft: ChevronLeftIcon, chevronRight: ChevronRightIcon, circleAlert: CircleAlertIcon, circleCheck: CircleCheckIcon,
  copy: CopyIcon, download: DownloadIcon, up: UpIcon, more: MoreIcon, external: ExternalIcon, file: FileIcon, folder: FolderIcon,
  mic: MicIcon, micOff: MicOffIcon,
  panelLeft: PanelLeftGlyph, panelLeftOpen: PanelLeftOpenGlyph, panelRight: PanelRightGlyph, panelRightOpen: PanelRightOpenGlyph,
  paperclip: PaperclipIcon, pencil: PencilIcon,
  plug: PlugIcon, plus: PlusIcon, refresh: RefreshIcon, reset: ResetIcon, settings: SettingsIcon,
  shieldCheck: ShieldCheckIcon, search: SearchGlyph, slash: SlashIcon, stream: StreamGlyph, thread: ThreadGlyph,
  trash: TrashIcon, users: UsersIcon, close: CloseIcon,
};

export type IconName = keyof typeof icons;

export const Icon = React.memo(function Icon({name, color, size = 16, stroke = 1.8}: {name: IconName; color: string; size?: number; stroke?: number}) {
  const Glyph = icons[name];
  return <Glyph accessible={false} size={size} color={color} strokeWidth={stroke} />;
});
