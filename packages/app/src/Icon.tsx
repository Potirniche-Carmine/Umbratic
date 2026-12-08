import React from 'react';
import Svg, {Path, Rect} from 'react-native-svg';
import ArrowLeftIcon from 'lucide-react-native/icons/arrow-left';
import ArrowRightIcon from 'lucide-react-native/icons/arrow-right';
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
import MessageSquareIcon from 'lucide-react-native/icons/message-square';
import PanelLeftIcon from 'lucide-react-native/icons/panel-left';
import PanelRightIcon from 'lucide-react-native/icons/panel-right';
import PaperclipIcon from 'lucide-react-native/icons/paperclip';
import PencilIcon from 'lucide-react-native/icons/pencil';
import PlugIcon from 'lucide-react-native/icons/plug';
import RefreshIcon from 'lucide-react-native/icons/refresh-cw';
import ResetIcon from 'lucide-react-native/icons/rotate-ccw';
import SettingsIcon from 'lucide-react-native/icons/settings';
import ShieldCheckIcon from 'lucide-react-native/icons/shield-check';
import SlashIcon from 'lucide-react-native/icons/square-slash';
import PlusIcon from 'lucide-react-native/icons/plus';
import SearchIcon from 'lucide-react-native/icons/search';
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

// One import per icon keeps the rest of Lucide out of the bundle.
const icons = {
  arrowLeft: ArrowLeftIcon, arrowRight: ArrowRightIcon, arrowUp: ArrowUpIcon, bookOpen: BookOpenIcon, check: CheckIcon, chevronDown: ChevronDownIcon,
  chevronLeft: ChevronLeftIcon, chevronRight: ChevronRightIcon, circleAlert: CircleAlertIcon, circleCheck: CircleCheckIcon,
  copy: CopyIcon, download: DownloadIcon, up: UpIcon, more: MoreIcon, external: ExternalIcon, file: FileIcon, folder: FolderIcon,
  messageSquare: MessageSquareIcon, mic: MicIcon, micOff: MicOffIcon, panelLeft: PanelLeftIcon, panelRight: PanelRightIcon, paperclip: PaperclipIcon, pencil: PencilIcon,
  plug: PlugIcon, plus: PlusIcon, refresh: RefreshIcon, reset: ResetIcon, settings: SettingsIcon,
  shieldCheck: ShieldCheckIcon, search: SearchIcon, slash: SlashIcon, trash: TrashIcon, users: UsersIcon, close: CloseIcon,
};

export type IconName = keyof typeof icons;

export const Icon = React.memo(function Icon({name, color, size = 16, stroke = 1.8}: {name: IconName; color: string; size?: number; stroke?: number}) {
  const Glyph = icons[name];
  return <Glyph accessible={false} size={size} color={color} strokeWidth={stroke} />;
});
