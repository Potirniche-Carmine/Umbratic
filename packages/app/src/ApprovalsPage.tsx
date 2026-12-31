import React, {memo, useEffect, useRef, useState} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import {AppIcon} from './AppIcon';
import {approvalGroups} from './asking';
import {mono} from './colors';
import {IconButton, Tip} from './controls';
import {Icon, type IconName} from './Icon';
import type {Approval} from './protocol';
import {themed, useTheme} from './theme';

export type ApprovalActions = {
  approvals: () => Promise<Approval[]>;
  removeApproval: (id: string) => Promise<Approval[]>;
  onApprovals: (heard: () => void) => () => void;
};

const ICONS: Record<Exclude<Approval['kind'], 'app'>, IconName> = {command: 'terminal', file: 'file', tool: 'plug'};

/** Settings › Approvals: what the person answered with Always allow, the apps first, each with a × that has it asked again. */
export const ApprovalsPage = memo(function ApprovalsPage({actions, onError}: {actions: ApprovalActions; onError: (why: string | null) => void}) {
  const styles = useStyles();
  const [kept, setKept] = useState<Approval[] | null>(null);
  const alive = useRef(true);
  useEffect(() => { alive.current = true; return () => { alive.current = false; }; }, []);
  useEffect(() => {
    const look = () => {
      void actions.approvals().then(
        list => { if (alive.current) setKept(list); },
        cause => { if (alive.current) onError(cause instanceof Error ? cause.message : String(cause)); },
      );
    };
    look();
    return actions.onApprovals(look);
  }, [actions, onError]);
  if (!kept) return null;
  const remove = (item: Approval) => {
    onError(null);
    setKept(list => list && list.filter(one => one.id !== item.id));
    void actions.removeApproval(item.id).then(list => { if (alive.current) setKept(list); }, cause => {
      if (alive.current) onError(cause instanceof Error ? cause.message : String(cause));
      void actions.approvals().then(list => { if (alive.current) setKept(list); }, () => undefined);
    });
  };
  if (!kept.length) return <View style={styles.group}><Text style={styles.none}>What you answer with Always allow is listed here.</Text></View>;
  return <>{approvalGroups(kept).map(group => <View key={group[0]?.kind === 'app' ? 'apps' : 'rest'} style={styles.group}>
    {group.map((item, index) => <ApprovalRow key={item.id} item={item} last={index === group.length - 1} onRemove={remove} />)}
  </View>)}</>;
});

function ApprovalRow({item, last, onRemove}: {item: Approval; last: boolean; onRemove: (item: Approval) => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const app = item.kind === 'app' || Boolean(item.icon);
  const under = [item.detail, item.project].filter(Boolean).join(' · ');
  return <View style={[styles.row, last && styles.last]}>
    {app || item.kind === 'app' ? <AppIcon app={{name: item.name, icon: item.icon}} size={32} />
      : <View style={styles.tile}><Icon name={ICONS[item.kind]} size={16} color={colors.secondary} /></View>}
    <View style={styles.words}>
      <Text numberOfLines={2} style={[styles.name, item.kind === 'command' && !app && styles.command]}>{item.name}</Text>
      {under ? <Text numberOfLines={1} ellipsizeMode="middle" style={styles.under}>{under}</Text> : null}
    </View>
    <Tip text="Ask again"><IconButton icon="close" size={14} label={`Ask again for ${item.name}`} onPress={() => onRemove(item)} /></Tip>
  </View>;
}

const useStyles = themed(colors => StyleSheet.create({
  group: {borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder, borderRadius: 12, marginBottom: 18, backgroundColor: colors.raised},
  row: {minHeight: 56, flexDirection: 'row', alignItems: 'center', gap: 12, paddingLeft: 14, paddingRight: 12, paddingVertical: 9,
    borderBottomWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline},
  last: {borderBottomWidth: 0},
  tile: {width: 32, height: 32, borderRadius: 8, alignItems: 'center', justifyContent: 'center', backgroundColor: colors.fill},
  words: {flex: 1, minWidth: 0, gap: 2},
  name: {fontSize: 14, color: colors.text},
  command: {fontFamily: mono, fontSize: 12.5, lineHeight: 17},
  under: {fontSize: 12.5, color: colors.muted},
  none: {fontSize: 13.5, color: colors.muted, paddingHorizontal: 16, paddingVertical: 16},
}));
