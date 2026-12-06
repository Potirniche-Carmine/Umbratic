import React from 'react';
import ArrowRightIcon from 'lucide-react-native/icons/arrow-right';
import ArrowUpIcon from 'lucide-react-native/icons/arrow-up';
import CheckIcon from 'lucide-react-native/icons/check';
import ChevronDownIcon from 'lucide-react-native/icons/chevron-down';
import ChevronLeftIcon from 'lucide-react-native/icons/chevron-left';
import ChevronRightIcon from 'lucide-react-native/icons/chevron-right';
import CircleAlertIcon from 'lucide-react-native/icons/circle-alert';
import CircleCheckIcon from 'lucide-react-native/icons/circle-check';
import CopyIcon from 'lucide-react-native/icons/copy';
import UpIcon from 'lucide-react-native/icons/corner-left-up';
import MoreIcon from 'lucide-react-native/icons/ellipsis';
import ExternalIcon from 'lucide-react-native/icons/external-link';
import FileIcon from 'lucide-react-native/icons/file';
import FolderIcon from 'lucide-react-native/icons/folder';
import PanelRightIcon from 'lucide-react-native/icons/panel-right';
import PencilIcon from 'lucide-react-native/icons/pencil';
import PlugIcon from 'lucide-react-native/icons/plug';
import ResetIcon from 'lucide-react-native/icons/rotate-ccw';
import SettingsIcon from 'lucide-react-native/icons/settings';
import ShieldCheckIcon from 'lucide-react-native/icons/shield-check';
import PlusIcon from 'lucide-react-native/icons/plus';
import SearchIcon from 'lucide-react-native/icons/search';
import TrashIcon from 'lucide-react-native/icons/trash-2';
import UsersIcon from 'lucide-react-native/icons/users';
import CloseIcon from 'lucide-react-native/icons/x';

// One import per icon keeps the rest of Lucide out of the bundle.
const icons = {
  arrowRight: ArrowRightIcon, arrowUp: ArrowUpIcon, check: CheckIcon, chevronDown: ChevronDownIcon, chevronLeft: ChevronLeftIcon, chevronRight: ChevronRightIcon,
  circleAlert: CircleAlertIcon, circleCheck: CircleCheckIcon, copy: CopyIcon,
  up: UpIcon, more: MoreIcon, external: ExternalIcon, file: FileIcon, folder: FolderIcon, panelRight: PanelRightIcon, pencil: PencilIcon,
  plug: PlugIcon, plus: PlusIcon, reset: ResetIcon, settings: SettingsIcon, shieldCheck: ShieldCheckIcon, search: SearchIcon, trash: TrashIcon, users: UsersIcon, close: CloseIcon,
};

export type IconName = keyof typeof icons;

export function Icon({name, color, size = 16, stroke = 1.8}: {name: IconName; color: string; size?: number; stroke?: number}) {
  const Glyph = icons[name];
  return <Glyph accessible={false} size={size} color={color} strokeWidth={stroke} />;
}
