import React, {useState, type ReactNode} from 'react';
import {Pressable, StyleSheet, Text, TextInput, View, type StyleProp, type TextStyle, type ViewStyle} from 'react-native';
import type {Colors} from './colors';
import {themed, useTheme} from './theme';
import {Button} from './controls';
import {pressEscape, useEscape} from './escape';
import {noFocusRing, pressedKey} from './host';
import {Portal} from './Portal';

/** A dialog in the middle of the window over a dimmed backdrop. A click on the backdrop or Escape closes it. */
export function Dialog({title, onClose, children, actions, style}: {
  title: string; onClose: () => void; children?: ReactNode; actions?: ReactNode; style?: StyleProp<ViewStyle>;
}) {
  const styles = useStyles();
  useEscape(onClose);
  return <Portal>
    <Pressable accessibilityLabel="Close dialog" focusable={false} style={[StyleSheet.absoluteFill, styles.backdrop]} onPress={onClose} />
    <View style={styles.center} pointerEvents="box-none">
      <View accessibilityRole="none" accessibilityLabel={title} accessibilityViewIsModal style={[styles.card, style]}>
        <Text style={styles.title}>{title}</Text>
        {children}
        {actions && <View style={styles.actions}>{actions}</View>}
      </View>
    </View>
  </Portal>;
}

/** Asks for a name: a new workstream, a person's display name, or a new name for a folder or a workstream. */
export function PromptDialog({title, initial = '', placeholder, confirm, allowEmpty, onSubmit, onClose}: {
  title: string; initial?: string; placeholder?: string; confirm: string; allowEmpty?: boolean;
  onSubmit: (value: string) => void; onClose: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [value, setValue] = useState(initial);
  const name = value.trim();
  const canSubmit = allowEmpty || !!name;
  const submit = () => { if (canSubmit) { onClose(); onSubmit(name); } };
  return <Dialog title={title} onClose={onClose} actions={<>
    <Button label="Cancel" onPress={onClose} />
    <Button label={confirm} primary disabled={!canSubmit} onPress={submit} />
  </>}>
    <TextInput autoFocus {...noFocusRing} value={value} onChangeText={setValue} placeholder={placeholder} placeholderTextColor={colors.faint}
      accessibilityLabel={title} onSubmitEditing={submit} selectTextOnFocus
      onKeyPress={event => { if (pressedKey(event).key === 'Escape') pressEscape(); }} style={styles.input} />
  </Dialog>;
}

/** Asks before something is taken away. */
export function ConfirmDialog({title, body, confirm, onConfirm, onClose}: {
  title: string; body: string; confirm: string; onConfirm: () => void; onClose: () => void;
}) {
  const styles = useStyles();
  return <Dialog title={title} onClose={onClose} actions={<>
    <Button label="Cancel" onPress={onClose} />
    <Button label={confirm} primary onPress={() => { onClose(); onConfirm(); }} />
  </>}>
    <Text style={styles.body}>{body}</Text>
  </Dialog>;
}

/** A one-line field, as dialogs draw it. */
export const dialogInput = (colors: Colors): TextStyle => ({height: 34, borderRadius: 8, borderWidth: 1, borderColor: colors.inputBorder,
  paddingHorizontal: 10, paddingVertical: 0, fontSize: 14, color: colors.text, backgroundColor: colors.raised});

const useStyles = themed(colors => StyleSheet.create({
  backdrop: {backgroundColor: colors.backdrop},
  center: {...StyleSheet.absoluteFillObject, alignItems: 'center', justifyContent: 'center', padding: 24},
  card: {width: 380, maxWidth: '100%', backgroundColor: colors.raised, borderRadius: 14, padding: 20, gap: 14,
    shadowColor: colors.shadow, shadowOpacity: 0.18, shadowRadius: 30, shadowOffset: {width: 0, height: 12}},
  title: {fontSize: 16, fontWeight: '600', color: colors.text},
  body: {fontSize: 14, lineHeight: 20, color: colors.secondary},
  actions: {flexDirection: 'row', justifyContent: 'flex-end', gap: 8, marginTop: 4},
  input: dialogInput(colors),
}));
