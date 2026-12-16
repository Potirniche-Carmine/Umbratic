import React, {memo, useRef, useState} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import {Avatar} from './Avatar';
import {ContextRing} from './ContextRing';
import {Hoverable, Segmented, SteadyText, Tip} from './controls';
import {folderName} from './dms';
import {hoverProps} from './host';
import {Icon, type IconName} from './Icon';
import {measure, MenuRow, Popover, type Rect} from './Menu';
import {ModelPicker, SwapBadge} from './ModelPicker';
import type {Channel, ContextUsage, Provider, Seat} from './protocol';
import {agentModelName, DEFAULT, effortLabel, resolvedModel} from './team';
import {themed, useTheme} from './theme';
import {useLiveContext} from './useEngine';

export const HEADER_HEIGHT = 52;

const WORKSPACES = [{id: 'local' as const, label: 'Local'}, {id: 'worktree' as const, label: 'Worktree'}];

/** A quiet pill in the header: an icon and a word, pressable or only shown. */
function Chip({icon, label, labels, menu, selected, accessibilityLabel, onPress}: {
  icon?: IconName; label: string; menu?: boolean; selected?: boolean; accessibilityLabel?: string; onPress?: () => void;
  /** Every label it can show, for a chip as wide as the widest whichever is shown. */
  labels?: string[];
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const ref = useRef<View>(null);
  if (!onPress) {
    return <View accessibilityLabel={accessibilityLabel} style={styles.chip}>
      {icon ? <Icon name={icon} color={colors.muted} size={13} /> : null}
      <Text selectable={false} numberOfLines={1} style={styles.chipText}>{label}</Text>
    </View>;
  }
  return <Hoverable ref={ref} accessibilityRole="button" accessibilityLabel={accessibilityLabel ?? label} accessibilityState={selected === undefined ? undefined : {selected}}
    onPress={onPress}
    style={({hovered, pressed}) => [styles.chip, selected ? {backgroundColor: colors.menuSelected} : hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
    {({hovered}) => <>
      {icon ? <Icon name={icon} color={hovered || selected ? colors.text : colors.muted} size={13} /> : null}
      {labels ? <SteadyText text={label} labels={labels} start style={[styles.chipText, (hovered || selected) && {color: colors.text}]} boxStyle={styles.steady} />
        : <Text selectable={false} numberOfLines={1} style={[styles.chipText, (hovered || selected) && {color: colors.text}]}>{label}</Text>}
      {menu ? <Icon name="chevronDown" color={hovered ? colors.text : colors.muted} size={12} /> : null}
    </>}
  </Hoverable>;
}

/** The members panel's or the past chats' switch, at the right of the header. */
function PanelToggle({open, label, onPress}: {open: boolean; label: string; onPress: () => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <Tip text={label}>
    <Hoverable accessibilityRole="button" accessibilityLabel={label} accessibilityState={{selected: open}} hitSlop={4} onPress={onPress}
      style={({hovered, pressed}) => [styles.toggle, hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
      {({hovered}) => <Icon name={open ? 'panelRightOpen' : 'panelRight'} color={hovered || open ? colors.text : colors.secondary} size={16} stroke={1.6} />}
    </Hoverable>
  </Tip>;
}

/** Above a channel's chat: its name, its folder, its Notes, and the members panel's switch. */
export const ChannelHeader = memo(function ChannelHeader({channel, panelOpen, panelTip, notesOpen, onBrowseFolder, onNotes, onTogglePanel}: {
  channel: Channel; panelOpen: boolean; panelTip: string; notesOpen: boolean; onBrowseFolder: () => void; onNotes: () => void; onTogglePanel: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [hovered, setHovered] = useState(false);
  return <View style={styles.header} {...hoverProps(setHovered)}>
    <View style={styles.titleWrap}>
      <Icon name="hash" color={colors.muted} size={16} />
      <Text selectable={false} numberOfLines={1} style={styles.title}>{channel.name}</Text>
    </View>
    {channel.folder ? <Chip icon="folder" label={folderName(channel.folder)} accessibilityLabel={`Folder ${channel.folder}. Change folder`} onPress={onBrowseFolder} />
      : hovered ? <Chip icon="folder" label="Add folder" onPress={onBrowseFolder} /> : null}
    <View style={styles.space} />
    <Chip icon="notes" label="Notes" selected={notesOpen} onPress={onNotes} />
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

const DmContextRing = memo(function DmContextRing({channelId, initial, leadName, working, onCompact, onNewSession}: {
  channelId: string; initial: ContextUsage | null; leadName: string; working: boolean; onCompact: () => void; onNewSession: () => void;
}) {
  const context = useLiveContext(channelId, initial);
  return context ? <ContextRing context={context} leadName={leadName} working={working} onCompact={onCompact} onNewSession={onNewSession} /> : null;
});

/**
 * Above a DM: the model, which ⇄ changes; its folder and workspace, chosen before the first message; its effort and
 * Fast; how full its context is, with Compact and New session; and the past chats' switch.
 */
export const DmHeader = memo(function DmHeader({channel, fresh, providers, working, panelOpen, panelTip,
  onPickModel, onBrowseFolder, onWorkspace, onEffort, onCompact, onNewSession, onTogglePanel}: {
  channel: Channel & {model: Seat}; fresh: boolean; providers: Provider[]; working: boolean;
  panelOpen: boolean; panelTip: string;
  onPickModel: (seat: Seat) => void; onBrowseFolder: () => void; onWorkspace: (worktree: boolean) => void;
  onEffort: (change: {effort?: string; fast?: boolean}) => void; onCompact: () => void; onNewSession: () => void; onTogglePanel: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [picker, setPicker] = useState<Rect | null>(null);
  const seat = channel.model;
  const provider = providers.find(item => item.id === seat.provider);
  const model = resolvedModel(seat, providers);
  const name = agentModelName({...seat, name: provider?.agent ?? seat.provider}, providers);
  const folder = channel.folder ? folderName(channel.folder) : null;
  return <View style={styles.header}>
    <View style={styles.titleWrap}>
      <View>
        <Avatar provider={seat.provider} size={24} />
        <SwapBadge label="Change model" ring={colors.bg} size={11} style={styles.badge} onOpen={setPicker} />
      </View>
      <Text selectable={false} numberOfLines={1} style={styles.title}>{name}</Text>
    </View>
    {fresh ? <Chip icon="folder" label={folder ?? 'Add folder'} accessibilityLabel={channel.folder ? `Folder ${channel.folder}. Change folder` : 'Add folder'} onPress={onBrowseFolder} />
      : folder ? <Chip icon="folder" label={folder} /> : null}
    {fresh ? <Segmented label="Workspace" value={channel.worktree ? 'worktree' : 'local'} options={WORKSPACES}
      onChange={value => onWorkspace(value === 'worktree')} style={styles.workspace} />
      : <Chip label={channel.worktree ? 'Worktree' : 'Local'} accessibilityLabel={`Workspace: ${channel.worktree ? 'Worktree' : 'Local'}`} />}
    {model?.efforts.length ? <EffortMenu seat={seat} efforts={model.efforts} onPick={effort => onEffort({effort})} /> : null}
    {model?.fast ? <Hoverable accessibilityRole="switch" accessibilityLabel="Fast" accessibilityState={{checked: seat.fast}} onPress={() => onEffort({fast: !seat.fast})}
      style={({hovered, pressed}) => [styles.chip, seat.fast ? {backgroundColor: colors.menuSelected} : hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.72}]}>
      <Text selectable={false} style={[styles.chipText, seat.fast && {color: colors.text}]}>Fast</Text>
    </Hoverable> : null}
    <View style={styles.space} />
    <DmContextRing channelId={channel.id} initial={channel.context ?? null} leadName={name} working={working} onCompact={onCompact} onNewSession={onNewSession} />
    <PanelToggle open={panelOpen} label={panelTip} onPress={onTogglePanel} />
    {picker ? <ModelPicker anchor={picker} label="Model" providers={providers} value={seat} onPick={next => { if (next) onPickModel(next); }}
      onClose={() => setPicker(null)} /> : null}
  </View>;
});

const useStyles = themed(colors => StyleSheet.create({
  header: {height: HEADER_HEIGHT, flexDirection: 'row', alignItems: 'center', gap: 6, paddingLeft: 18, paddingRight: 12,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, backgroundColor: colors.bg},
  titleWrap: {flexDirection: 'row', alignItems: 'center', gap: 8, minWidth: 0, flexShrink: 1, marginRight: 6},
  title: {fontSize: 15, fontWeight: '600', color: colors.text, flexShrink: 1},
  badge: {position: 'absolute', right: -6, bottom: -5},
  chip: {height: 26, flexDirection: 'row', alignItems: 'center', gap: 5, paddingHorizontal: 8, borderRadius: 7, flexShrink: 1, minWidth: 0},
  chipText: {fontSize: 12.5, color: colors.secondary, flexShrink: 1},
  steady: {flexShrink: 1, minWidth: 0},
  workspace: {width: 150, height: 26},
  space: {flex: 1, minWidth: 8},
  toggle: {width: 30, height: 28, borderRadius: 7, alignItems: 'center', justifyContent: 'center'},
}));
