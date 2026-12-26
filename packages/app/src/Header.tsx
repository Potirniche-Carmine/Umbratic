import React, {memo, useRef, useState} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import {Avatar, CircleDot} from './Avatar';
import {ContextRing} from './ContextRing';
import {Checkbox, Hoverable, SteadyText, Tip} from './controls';
import {folderName} from './projects';
import {Icon, type IconName} from './Icon';
import {measure, MenuRow, Popover, type Rect} from './Menu';
import {ModelPicker, SwapBadge} from './ModelPicker';
import type {LoadedLocal} from './localModels';
import type {Channel, ContextUsage, Provider, Seat} from './protocol';
import {agentModelName, DEFAULT, effortLabel, resolvedModel} from './team';
import {themed, useTheme} from './theme';
import {useLiveContext} from './useEngine';

export const HEADER_HEIGHT = 52;

/** A pill in the header: an icon and a word. Pressable, it has a hairline outline at rest; only shown, the same size
 * without one, so a control that turns read-only stays where it was. `on` fills it, as a switch that is on. */
function Chip({icon, label, labels, count, menu, selected, on, role, accessibilityLabel, onPress}: {
  icon?: IconName; label: string; menu?: boolean;
  /** A quiet word after the label, as `+2`. */
  count?: string; selected?: boolean; on?: boolean; role?: 'button' | 'switch';
  accessibilityLabel?: string; onPress?: () => void;
  /** Every label it can show, for a chip as wide as the widest whichever is shown. */
  labels?: string[];
}) {
  const {colors} = useTheme(); const styles = useStyles();
  if (!onPress) {
    return <View accessibilityLabel={accessibilityLabel ?? label} style={[styles.chip, styles.chipStatic]}>
      {icon ? <Icon name={icon} color={colors.secondary} size={15} /> : null}
      <Text selectable={false} numberOfLines={1} style={styles.chipText}>{label}</Text>
      {count ? <Text selectable={false} style={[styles.chipText, styles.count, {color: colors.muted}]}>{count}</Text> : null}
    </View>;
  }
  const state = role === 'switch' ? {checked: !!on} : selected === undefined ? undefined : {selected};
  return <Hoverable accessibilityRole={role ?? 'button'} accessibilityLabel={accessibilityLabel ?? label} accessibilityState={state}
    onPress={onPress}
    style={({hovered, pressed}) => [styles.chip, on ? styles.chipOn : selected ? {backgroundColor: colors.menuSelected} : hovered && {backgroundColor: colors.fill},
      pressed && {opacity: 0.72}]}>
    {({hovered}) => {
      const tint = on ? colors.onInk : hovered || selected ? colors.text : colors.secondary;
      return <>
        {icon ? <Icon name={icon} color={tint} size={15} /> : null}
        {labels ? <SteadyText text={label} labels={labels} start style={[styles.chipText, {color: tint}]} boxStyle={styles.steady} />
          : <Text selectable={false} numberOfLines={1} style={[styles.chipText, {color: tint}]}>{label}</Text>}
        {count ? <Text selectable={false} style={[styles.chipText, styles.count, {color: on ? tint : colors.muted}]}>{count}</Text> : null}
        {menu ? <Icon name="chevronDown" color={tint} size={13} /> : null}
      </>;
    }}
  </Hoverable>;
}

/** A thin upright line between the header's groups of controls. */
function Divider() {
  const styles = useStyles();
  return <View style={styles.divider} />;
}

/** The members panel's switch, at the right of a team chat's header. */
function PanelToggle({open, label, onPress}: {open: boolean; label: string; onPress: () => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <Tip text={label}>
    <Hoverable accessibilityRole="button" accessibilityLabel={label} accessibilityState={{selected: open}} hitSlop={4} onPress={onPress}
      style={({hovered, pressed}) => [styles.toggle, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
      {({hovered}) => <Icon name={open ? 'panelRightOpen' : 'panelRight'} color={hovered || open ? colors.text : colors.secondary} size={16} stroke={1.6} />}
    </Hoverable>
  </Tip>;
}

/** A green dot that says a model of this computer is in memory, with its name where the header does not say it. */
function LoadedMark({name}: {name?: string}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <Tip text={name ? `${name} is loaded in memory` : 'Loaded in memory'}>
    <View accessibilityLabel={name ? `${name} is loaded in memory` : 'Loaded in memory'} style={styles.loaded}>
      <CircleDot size={7} color={colors.pass} />
      {name ? <Text selectable={false} numberOfLines={1} style={styles.chipText}>{name}</Text> : null}
    </View>
  </Tip>;
}

/** Gives a loaded model's memory back. Not there while a turn uses the model. */
function Unload({loaded, onUnload}: {loaded: LoadedLocal; onUnload: (id: string) => void}) {
  if (loaded.inUse) return null;
  return <Tip text="Unload the model from memory"><Chip label="Unload" accessibilityLabel={`Unload ${loaded.name} from memory`} onPress={() => onUnload(loaded.id)} /></Tip>;
}

/** Above a team chat: its name, its folder, a model of this computer its team has in memory with Unload,
 * and the members panel's switch. */
export const ChannelHeader = memo(function ChannelHeader({channel, panelOpen, panelTip, loaded, onUnload, onFolders, onTogglePanel}: {
  channel: Channel; panelOpen: boolean; panelTip: string; onTogglePanel: () => void;
  /** Absent for another computer's chat, whose folders stay as they are. */
  onFolders?: () => void;
  /** The local model in memory, when one of the chat's agents is on it. */
  loaded?: LoadedLocal | null; onUnload: (id: string) => void;
}) {
  const styles = useStyles();
  const more = channel.extraFolders.length;
  return <View style={styles.header}>
    <View style={styles.titleWrap}>
      <Text selectable={false} numberOfLines={1} style={styles.title}>{channel.name}</Text>
    </View>
    <Divider />
    {channel.folder ? <Chip icon="folder" label={folderName(channel.folder)} count={more ? `+${more}` : undefined}
      accessibilityLabel={`Folder ${channel.folder}${more ? ` and ${more} more` : ''}${onFolders ? '. Change folders' : ''}`} onPress={onFolders} />
      : more > 0 ? <Chip icon="folder" label="No folder" count={`+${more}`}
        accessibilityLabel={`${more} extra ${more === 1 ? 'folder' : 'folders'}${onFolders ? '. Change folders' : ''}`} onPress={onFolders} />
      : onFolders ? <Chip icon="folder" label="Add folder" onPress={onFolders} /> : null}
    {loaded ? <><Divider /><LoadedMark name={loaded.name} /><Unload loaded={loaded} onUnload={onUnload} /></> : null}
    <View style={styles.space} />
    <PanelToggle open={panelOpen} label={panelTip} onPress={onTogglePanel} />
  </View>;
});

/** The effort a DM is on, and the efforts its model takes. */
function EffortMenu({seat, efforts, onPick}: {seat: Seat; efforts: string[]; onPick: (effort: string) => void}) {
  const {colors} = useTheme();
  const ref = useRef<View>(null);
  const [anchor, setAnchor] = useState<Rect | null>(null);
  return <View ref={ref} collapsable={false}>
    <Chip label={effortLabel(seat.effort)} labels={[DEFAULT, ...efforts].map(effortLabel)} menu accessibilityLabel={`Effort: ${effortLabel(seat.effort)}`}
      onPress={() => { measure(ref).then(setAnchor); }} />
    {anchor ? <Popover anchor={anchor} width={180} offset={6} label="Effort" onClose={() => setAnchor(null)}>
      {[DEFAULT, ...efforts].map(effort => <MenuRow key={effort} label={effortLabel(effort)} selected={seat.effort === effort}
        right={seat.effort === effort ? <Icon name="check" color={colors.text} size={14} /> : null}
        onPress={() => { setAnchor(null); if (effort !== seat.effort) onPick(effort); }} />)}
    </Popover> : null}
  </View>;
}

const DmContextRing = memo(function DmContextRing({channelId, initial, working, onCompact, onNewChat}: {
  channelId: string; initial: ContextUsage | null; working: boolean; onCompact?: () => void; onNewChat: () => void;
}) {
  const context = useLiveContext(channelId, initial);
  return context ? <ContextRing context={context} working={working} onCompact={onCompact} onNewChat={onNewChat} /> : null;
});

/**
 * Above a direct chat: the model, which ⇄ changes, with a green dot while it is a model of this computer in memory;
 * where it works, its folders (all editable before the first message, extra folders after) and whether in a worktree
 * of its own; how it runs, its effort and Fast, and Unload for a model in memory; and how full its context is, with
 * Compact and New chat.
 */
export const DmHeader = memo(function DmHeader({channel, fresh, providers, working, loaded, onUnload,
  onPickModel, onFolders, onWorkspace, onEffort, onCompact, onNewChat}: {
  channel: Channel & {model: Seat}; fresh: boolean; providers: Provider[]; working: boolean;
  /** The local model in memory, when it is this chat's. */
  loaded?: LoadedLocal | null; onUnload: (id: string) => void;
  onPickModel: (seat: Seat) => void; onNewChat: () => void;
  /** Absent for another computer's chat, which keeps its folder, workspace, effort and context as they are. */
  onFolders?: () => void; onWorkspace?: (worktree: boolean) => void; onEffort?: (change: {effort?: string; fast?: boolean}) => void; onCompact?: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [picker, setPicker] = useState<Rect | null>(null);
  const seat = channel.model;
  const provider = providers.find(item => item.id === seat.provider);
  const model = resolvedModel(seat, providers);
  const name = agentModelName({...seat, name: provider?.agent ?? seat.provider}, providers);
  const folder = channel.folder ? folderName(channel.folder) : null;
  const more = channel.extraFolders.length;
  const tuning = !!model?.efforts.length || !!model?.fast || (!!loaded && !loaded.inUse);
  return <View style={styles.header}>
    <View style={styles.titleWrap}>
      <View>
        <Avatar provider={seat.provider} size={28} />
        <SwapBadge label="Change model" ring={colors.bg} size={14} style={styles.badge} onOpen={setPicker} />
      </View>
      <Text selectable={false} numberOfLines={1} style={styles.title}>{name}</Text>
      {loaded ? <LoadedMark /> : null}
    </View>
    <Divider />
    {folder ? <Chip icon="folder" label={folder} count={more ? `+${more}` : undefined}
      accessibilityLabel={`Folder ${channel.folder}${more ? ` and ${more} more` : ''}${onFolders ? '. Change folders' : ''}`} onPress={onFolders} />
      : more > 0 ? <Chip icon="folder" label="No folder" count={`+${more}`}
        accessibilityLabel={`${more} extra ${more === 1 ? 'folder' : 'folders'}${onFolders ? '. Change folders' : ''}`} onPress={onFolders} />
      : <Chip icon="folder" label={fresh && onFolders ? 'Add folder' : 'No folder'}
        accessibilityLabel={onFolders ? (fresh ? 'Add folder' : 'Add extra folders') : 'No folder'} onPress={onFolders} />}
    {fresh && onWorkspace ? <Tip text="Work in a git worktree of its own">
      <Checkbox label="Worktree" value={!!channel.worktree} onChange={onWorkspace} />
    </Tip>
      : channel.worktree ? <Chip icon="branch" label="Worktree" /> : null}
    {tuning ? <Divider /> : null}
    {model?.efforts.length ? (onEffort ? <EffortMenu seat={seat} efforts={model.efforts} onPick={effort => onEffort({effort})} />
      : <Chip label={effortLabel(seat.effort)} accessibilityLabel={`Effort: ${effortLabel(seat.effort)}`} />) : null}
    {model?.fast && (onEffort || seat.fast) ? <Chip icon="zap" label="Fast" role="switch" on={seat.fast} onPress={onEffort ? () => onEffort({fast: !seat.fast}) : undefined} /> : null}
    {loaded ? <Unload loaded={loaded} onUnload={onUnload} /> : null}
    <View style={styles.space} />
    <DmContextRing channelId={channel.id} initial={channel.context ?? null} working={working} onCompact={onCompact} onNewChat={onNewChat} />
    {picker ? <ModelPicker anchor={picker} label="Model" providers={providers} value={seat} onPick={next => { if (next) onPickModel(next); }}
      onClose={() => setPicker(null)} /> : null}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  header: {height: HEADER_HEIGHT, flexDirection: 'row', alignItems: 'center', gap: 6, paddingLeft: 18, paddingRight: 12,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, backgroundColor: colors.bg},
  titleWrap: {flexDirection: 'row', alignItems: 'center', gap: 10, minWidth: 0, flexShrink: 1},
  title: {fontSize: 15, fontWeight: '600', color: colors.text, flexShrink: 1},
  badge: {position: 'absolute', right: -7, bottom: -6},
  divider: {width: StyleSheet.hairlineWidth, height: 18, marginHorizontal: 6, backgroundColor: colors.inputBorder},
  chip: {height: 26, flexDirection: 'row', alignItems: 'center', gap: 5, paddingHorizontal: 8, borderRadius: 7, flexShrink: 1, minWidth: 0,
    borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  chipStatic: {borderColor: 'transparent'},
  chipOn: {backgroundColor: colors.ink, borderColor: colors.ink},
  chipText: {fontSize: 12.5, color: colors.secondary, flexShrink: 1},
  count: {flexShrink: 0},
  loaded: {height: 26, flexDirection: 'row', alignItems: 'center', gap: 6, paddingHorizontal: 2, flexShrink: 1, minWidth: 0},
  steady: {flexShrink: 1, minWidth: 0},
  space: {flex: 1, minWidth: 8},
  toggle: {width: 30, height: 28, borderRadius: 7, alignItems: 'center', justifyContent: 'center'},
}));
