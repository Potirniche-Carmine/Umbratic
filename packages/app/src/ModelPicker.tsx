import React, {memo, useCallback, useMemo, useRef, useState, type ReactNode} from 'react';
import {Pressable, ScrollView, StyleSheet, Text, TextInput, View, type StyleProp, type ViewStyle} from 'react-native';
import {CircleFill} from './Avatar';
import {Hoverable} from './controls';
import type {Size} from './aim';
import {pressEscape} from './escape';
import {desktop, hoverProps, macos, noFocusRing, pressedKey, useCursorOver, windows} from './host';
import {Icon} from './Icon';
import {measure, MenuRow, MenuRule, PopoverSheet, SubmenuPanel, useSubmenuAim, type Rect, type SubmenuAim} from './Menu';
import {Portal, useViewport} from './Portal';
import {ProviderMark} from './ProviderMark';
import type {Model, Provider, Seat} from './protocol';
import {DEFAULT, effortLabel, modelLabel, modelsMatching, pickModel, resolvedModel, searchWords} from './team';
import {themed, useTheme} from './theme';

export type PickerAction = {label: string; danger?: boolean; onPress: () => void};

export const MODEL_PICKER_WIDTH = 300;
const MAX_HEIGHT = 460;
/** A menu row, as Menu draws it. */
const ACTION_HEIGHT = 29;
/** The search field and the space around it. */
const SEARCH_HEIGHT = 30 + 8 + 2;

/** The round ⇄ itself, drawn and nothing more: the face it sits on is what is pressed. */
export function SwapGlyph({ring, size, hovered}: {ring: string; size: number; hovered?: boolean}) {
  const {colors} = useTheme();
  return <CircleFill size={size + 4} fill={ring}>
    <CircleFill size={size} fill={hovered ? colors.menuSelected : colors.menuField} stroke={colors.hairline} strokeWidth={StyleSheet.hairlineWidth}>
      <Icon name="swap" color={hovered ? colors.text : colors.secondary} size={Math.max(8, Math.round(size * 0.72))} stroke={2} />
    </CircleFill>
  </CircleFill>;
}

/** The small round ⇄ at the bottom-right of a face, or beside a group's name: it opens the model picker there. */
export const SwapBadge = memo(function SwapBadge({label, ring, size = 16, style, onOpen}: {
  label: string; ring: string; size?: number; style?: StyleProp<ViewStyle>; onOpen: (anchor: Rect) => void;
}) {
  const ref = useRef<View>(null);
  return <Hoverable ref={ref} accessibilityRole="button" accessibilityLabel={label} hitSlop={4} collapsable={false}
    onPress={() => { measure(ref).then(onOpen); }} style={({pressed}) => [style, pressed && {opacity: 0.7}]}>
    {({hovered}) => <SwapGlyph ring={ring} size={size} hovered={hovered} />}
  </Hoverable>;
});

/** How wide a model's submenu is. */
const SUBMENU_WIDTH = 180;
/** A rule in a menu, with the space around it. */
const RULE_HEIGHT = 15;

/** Whether a model has efforts or a fast mode to choose, in a submenu beside its row. */
function hasSubmenu(model: Model): boolean {
  return model.efforts.length > 0 || model.fast;
}

/** How big a model's submenu is: Default and its efforts, then Fast after a rule. */
function submenuSize(model: Model): Size {
  return {width: SUBMENU_WIDTH, height: 16 + (1 + model.efforts.length) * ACTION_HEIGHT + (model.fast ? RULE_HEIGHT + ACTION_HEIGHT : 0)};
}

/** A model's row: a check when it is on, a chevron when it has a submenu, lit while that is open. A model that runs on
 * this computer says Local, quietly, among its CLI's hosted ones. */
const ModelRow = memo(function ModelRow({id, label, providerMark, local, on, more, open, pointer, press, onPickId}: {
  id: string; label: string; providerMark?: Provider['id']; local?: boolean; on: boolean; more: boolean;
  open: boolean; pointer: SubmenuAim['pointer']; press: SubmenuAim['press']; onPickId: (id: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const ref = useRef<View>(null);
  const [hovered, setHovered] = useState(false);
  const pointerRef = useRef(pointer); pointerRef.current = pointer;
  const hover = useMemo(() => hoverProps((over, event) => {
    setHovered(over);
    pointerRef.current(id, more ? ref : null)(over, event);
  }), [id, more]);
  return <View ref={ref} collapsable={false} {...hover}
    style={[styles.row, (open || hovered) && {backgroundColor: open ? colors.menuSelected : colors.menuField}]}>
    <Pressable accessibilityRole="menuitem" accessibilityLabel={local ? `${label}, local` : label} accessibilityState={{selected: on, expanded: more ? open : undefined}}
      onPress={() => (more ? press(id, ref) : onPickId(id))} style={styles.rowPress}>
      <View style={styles.rowIcon}>{providerMark ? <ProviderMark provider={providerMark} size={13} /> : null}</View>
      <Text numberOfLines={1} selectable={false} style={styles.rowText}>{label}</Text>
      {local || on || more ? <View style={styles.rowTail}>
        {local ? <Text selectable={false} style={styles.local}>Local</Text> : null}
        {on ? <Icon name="check" color={colors.text} size={14} /> : null}
        {more ? <Icon name="chevronRight" color={colors.secondary} size={13} /> : null}
      </View> : null}
    </Pressable>
  </View>;
});

/** A row with no submenu of its own: pointing at it closes the one open, as `useSubmenuAim` allows. */
function Plain({id, aim, children}: {id: string; aim: SubmenuAim; children: ReactNode}) {
  const pointerRef = useRef(aim.pointer);
  pointerRef.current = aim.pointer;
  const hover = useMemo(() => hoverProps((over, event) => pointerRef.current(id, null)(over, event)), [id]);
  return <View {...hover}>{children}</View>;
}

/**
 * A model's submenu: Default and its efforts, of which a press takes the model and closes the picker, then Fast. Fast
 * holds its choice until an effort is pressed, or applies at once when the model is `current`, the seat that is on.
 */
function Efforts({provider, model, current, value, onPick, onClose}: {
  provider: Provider['id']; model: Model; current: Seat | null; value: Seat | null; onPick: (seat: Seat) => void; onClose: () => void;
}) {
  const {colors} = useTheme();
  const [fast, setFast] = useState(() => pickModel(value, provider, model).fast);
  const check = <Icon name="check" color={colors.text} size={14} />;
  // The same seat again is no pick at all.
  const take = (effort: string) => {
    const seat: Seat = {provider, model: model.id, effort, fast: model.fast && fast};
    onClose();
    if (!current || current.effort !== seat.effort || current.fast !== seat.fast) onPick(seat);
  };
  const toggleFast = () => {
    setFast(!fast);
    if (current) onPick({...current, fast: !fast});
  };
  return <>
    {[DEFAULT, ...model.efforts].map(effort => {
      const on = current?.effort === effort;
      return <MenuRow key={effort} label={effortLabel(effort)} selected={on} right={on ? check : null} onPress={() => take(effort)} />;
    })}
    {model.fast ? <>
      <MenuRule />
      <MenuRow label="Fast" right={fast ? check : null} onPress={toggleFast} />
    </> : null}
  </>;
}

type ModelPickerProps = {
  anchor: Rect; width?: number; label: string; providers: Provider[]; value: Seat | null;
  /** The resolved seat currently active, pinned first so changing effort is instant. */
  current?: Seat | null;
  /** Offers a first row "Team" whose pick is null (used for automations that run with the chat's team). */
  team?: boolean; unset?: boolean; actions?: PickerAction[];
  onPick: (seat: Seat | null) => void; onClose: () => void;
};

/**
 * The models of every signed-in CLI, with Team first when `team`, under a search field. A model with efforts or a
 * fast mode opens them in a submenu beside its row, and is taken only when an effort is; one without is taken at
 * once, and Enter takes the first model found. `actions` are rows at the foot, such as Remove or Off. With `unset`
 * nothing is checked: seats that differ, or a reviewer that is off; `value` is then only where a model's effort comes from.
 */
export const ModelPicker = memo(function ModelPicker(props: ModelPickerProps) {
  return <Portal><ModelPickerBody {...props} /></Portal>;
});

/** Kept inside the Portal subtree so the search field's value updates in the same pass as its typing on Windows. */
function ModelPickerBody({anchor, width = MODEL_PICKER_WIDTH, label, providers, value, current, team, unset, actions, onPick, onClose}: ModelPickerProps) {
  const {colors} = useTheme(); const styles = useStyles();
  const [query, setQuery] = useState('');
  // While searching, the list keeps the height it had before, so the field does not move as rows go.
  const [listHeight, setListHeight] = useState<number | null>(null);
  const fieldOver = useCursorOver('field');
  const searching = query.trim().length > 0;
  const found = useMemo(() => modelsMatching(providers, query), [providers, query]);
  const showTeam = useMemo(() => !!team && searchWords(query).every(word => 'team'.includes(word)), [team, query]);
  const close = (action: () => void) => () => { onClose(); action(); };
  const activeModel = useMemo(() => (!unset && value ? resolvedModel(value, providers) : undefined), [unset, value, providers]);
  const isOn = (provider: Provider['id'], model: Model) => !unset && !!value && value.provider === provider
    && (value.model === model.id || activeModel?.id === model.id);
  // Pin the currently active model at the top of the list (when not searching) so changing its reasoning effort takes one click.
  const leadSeat = value ?? current ?? null;
  const pinned = useMemo(() => {
    if (searching || !leadSeat) return null;
    const group = found.find(({provider}) => provider.id === leadSeat.provider);
    if (!group) return null;
    const model = leadSeat.model === DEFAULT
      ? (group.models.find(item => item.default) ?? group.models[0])
      : group.models.find(item => item.id === leadSeat.model);
    return model ? {provider: group.provider, model} : null;
  }, [searching, leadSeat, found]);
  const groups = useMemo(() => {
    if (!pinned) return found;
    return found
      .map(group => (group.provider.id === pinned.provider.id
        ? {...group, models: group.models.filter(item => item.id !== pinned.model.id)}
        : group))
      .filter(group => group.models.length > 0);
  }, [found, pinned]);
  const pickTeam = () => { if (unset || value) onPick(null); };
  // Enter takes the first row the search left, as it is shown: Team, else the first model found.
  const submit = () => {
    if (!searching) return;
    const first = found[0];
    if (showTeam) close(pickTeam)();
    else if (first) {
      const model = first.models[0];
      onClose();
      if (!isOn(first.provider.id, model)) onPick(pickModel(value, first.provider.id, model));
    }
  };
  const byId = useMemo(
    () => new Map<string, {provider: Provider['id']; model: Model}>(found.flatMap(({provider, models}) => models.map(model => [`${provider.id}/${model.id}`, {provider: provider.id, model}] as const))),
    [found],
  );
  const byIdRef = useRef(byId);
  byIdRef.current = byId;
  const isOnRef = useRef(isOn);
  isOnRef.current = isOn;
  const valueRef = useRef(value);
  valueRef.current = value;
  const onPickRef = useRef(onPick);
  onPickRef.current = onPick;
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  const onPickId = useCallback((id: string) => {
    const entry = byIdRef.current.get(id);
    if (!entry) return;
    onCloseRef.current();
    if (!isOnRef.current(entry.provider, entry.model)) {
      onPickRef.current(pickModel(valueRef.current, entry.provider, entry.model));
    }
  }, []);
  const aim = useSubmenuAim(id => {
    const entry = byId.get(id);
    return entry ? submenuSize(entry.model) : {width: SUBMENU_WIDTH, height: 0};
  });
  const opened = aim.open ? byId.get(aim.open.id) : undefined;
  // The list scrolled away from under the submenu: it closes. A host that reports a scroll that moved nothing is ignored.
  const scrolledTo = useRef(0);
  const onScroll = (event: {nativeEvent: {contentOffset: {y: number}}}) => {
    const y = event.nativeEvent.contentOffset.y;
    if (Math.abs(y - scrolledTo.current) < 1) return;
    scrolledTo.current = y;
    aim.close();
  };
  // It opens below the badge, or above it when there is more room there, and scrolls within what the window has.
  const viewport = useViewport();
  const below = viewport.height - (anchor.y + anchor.height) - 6 - 8;
  const roomAbove = anchor.y - 6 - 8;
  const above = below < 360 && roomAbove > below;
  const maxHeight = Math.max(80, Math.min(MAX_HEIGHT, above ? roomAbove : below) - SEARCH_HEIGHT - (actions?.length ? actions.length * ACTION_HEIGHT + 9 : 0));
  return <>
    <PopoverSheet anchor={anchor} width={width} offset={6} above={above} label={label} onClose={onClose} style={styles.panel}>
      <View {...fieldOver} style={styles.search}>
        <Icon name="search" color={colors.secondary} size={14} />
        <TextInput autoFocus {...noFocusRing} spellCheck={false} autoCorrect={false} autoCapitalize="none"
          value={query} onChangeText={text => { setQuery(text); aim.close(); }} onSubmitEditing={submit} placeholder="Search models…"
          onKeyPress={event => { if (!desktop && pressedKey(event).key === 'Escape') pressEscape(); }}
          placeholderTextColor={colors.placeholder} selectionColor={windows ? undefined : colors.selection} accessibilityLabel="Search models"
          style={styles.searchInput} />
      </View>
      <ScrollView {...noFocusRing} style={[{maxHeight}, searching && listHeight !== null && {height: Math.min(listHeight, maxHeight)}]}
        contentContainerStyle={styles.list} keyboardShouldPersistTaps="handled" onScroll={onScroll} scrollEventThrottle={16}
        onLayout={event => { if (!searching) setListHeight(event.nativeEvent.layout.height); }}>
        {showTeam ? <Plain id="team" aim={aim}>
          <MenuRow label="Team" selected={!unset && !value} right={!unset && !value ? <Icon name="check" color={colors.text} size={14} /> : null}
            onPress={close(pickTeam)} />
        </Plain> : null}
        {pinned ? <>
          {showTeam ? <MenuRule /> : null}
          <ModelRow key={`${pinned.provider.id}/${pinned.model.id}`} id={`${pinned.provider.id}/${pinned.model.id}`}
            providerMark={pinned.provider.id} label={modelLabel(pinned.model)} local={pinned.model.local}
            on={isOn(pinned.provider.id, pinned.model)} more={hasSubmenu(pinned.model)}
            open={aim.open?.id === `${pinned.provider.id}/${pinned.model.id}`} pointer={aim.pointer} press={aim.press}
            onPickId={onPickId} />
        </> : null}
        {groups.map(({provider, models}, index) => <View key={provider.id}>
          {showTeam || pinned || index > 0 ? <MenuRule /> : null}
          <View style={styles.section}>
            <View style={styles.rowIcon}><ProviderMark provider={provider.id} size={12} /></View>
            <Text selectable={false} style={styles.sectionTitle}>{provider.name}</Text>
          </View>
          {models.map(model => {
            const on = isOn(provider.id, model);
            const rowId = `${provider.id}/${model.id}`;
            return <ModelRow key={model.id} id={rowId} label={modelLabel(model)} local={model.local} on={on} more={hasSubmenu(model)}
              open={aim.open?.id === rowId} pointer={aim.pointer} press={aim.press}
              onPickId={onPickId} />;
          })}
        </View>)}
        {!showTeam && !found.length ? <Text selectable={false} numberOfLines={2} style={styles.empty}>{searching ? `No models match “${query.trim()}”` : 'No models found'}</Text> : null}
      </ScrollView>
      {actions?.length ? <View style={styles.foot}>
        <View style={styles.footRule} />
        {actions.map(action => <Plain key={action.label} id={`action/${action.label}`} aim={aim}>
          <MenuRow label={action.label} danger={action.danger} onPress={close(action.onPress)} />
        </Plain>)}
      </View> : null}
    </PopoverSheet>
    {aim.open && opened ? <SubmenuPanel open={aim.open} label={modelLabel(opened.model)} onReach={aim.reached}>
      <Efforts key={aim.open.id} provider={opened.provider} model={opened.model} current={isOn(opened.provider, opened.model) ? value : null}
        value={value} onPick={onPick} onClose={onClose} />
    </SubmenuPanel> : null}
  </>;
}

const useStyles = themed(colors => StyleSheet.create({
  panel: {paddingVertical: 0, overflow: 'hidden'},
  search: {flexDirection: 'row', alignItems: 'center', gap: 7, height: 30, marginHorizontal: 8, marginTop: 8, marginBottom: 2,
    borderRadius: 7, backgroundColor: colors.menuField, paddingHorizontal: 9},
  searchInput: {flex: 1, minWidth: 0, fontSize: 13.5, color: colors.text, height: macos ? 18 : 22, paddingVertical: 0, paddingHorizontal: 0,
    backgroundColor: 'transparent', borderWidth: 0},
  list: {paddingVertical: 6},
  empty: {fontSize: 12.5, color: colors.muted, paddingHorizontal: 14, paddingVertical: 10},
  foot: {paddingBottom: 4},
  footRule: {height: StyleSheet.hairlineWidth, backgroundColor: colors.menuBorder, marginHorizontal: 8, marginBottom: 4},
  section: {flexDirection: 'row', alignItems: 'center', marginHorizontal: 8, paddingTop: 4, paddingBottom: 4},
  sectionTitle: {fontSize: 11.5, fontWeight: '600', color: colors.muted},
  row: {height: ACTION_HEIGHT, marginHorizontal: 8, borderRadius: 6},
  rowPress: {flex: 1, flexDirection: 'row', alignItems: 'center', paddingRight: 11},
  rowIcon: {width: 30, paddingLeft: 2, alignItems: 'center', justifyContent: 'center'},
  rowText: {flex: 1, fontSize: 15, color: colors.text},
  rowTail: {flexDirection: 'row', alignItems: 'center', gap: 6, marginLeft: 6},
  local: {fontSize: 12, color: colors.muted},
}));
