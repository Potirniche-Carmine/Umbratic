import React, {useRef, useState, type ReactNode} from 'react';
import {Pressable, StyleSheet, Text, TextInput, View, type StyleProp, type TextInputProps, type TextStyle, type ViewStyle} from 'react-native';
import type {Colors} from './colors';
import {themed, useTheme} from './theme';
import {Button} from './controls';
import {pressEscape, useEscape} from './escape';
import {desktop, keyProps, noFocusRing, pressedKey} from './host';
import {Portal} from './Portal';

/** Dialog chrome rendered inside an already-open Portal layer. */
export function DialogSheet({title, onClose, children, actions, style}: {
  title: string; onClose: () => void; children?: ReactNode; actions?: ReactNode; style?: StyleProp<ViewStyle>;
}) {
  const styles = useStyles();
  useEscape(onClose);
  return <>
    <Pressable accessibilityLabel="Close dialog" focusable={false} style={[StyleSheet.absoluteFill, styles.backdrop]} onPress={onClose} />
    <View style={styles.center} pointerEvents="box-none">
      <View accessibilityRole="none" accessibilityLabel={title} accessibilityViewIsModal style={[styles.card, style]}>
        <Text style={styles.title}>{title}</Text>
        {children}
        {actions && <View style={styles.actions}>{actions}</View>}
      </View>
    </View>
  </>;
}

/** A dialog in the middle of the window over a dimmed backdrop. A click on the backdrop or Escape closes it. */
export function Dialog({title, onClose, children, actions, style}: {
  title: string; onClose: () => void; children?: ReactNode; actions?: ReactNode; style?: StyleProp<ViewStyle>;
}) {
  return <Portal><DialogSheet title={title} onClose={onClose} actions={actions} style={style}>{children}</DialogSheet></Portal>;
}

/** A single-line input framed in a rounded box so placeholder, caret and text stay dead-center vertically on every OS. */
export function SingleLineInput({style, inputStyle, spellCheck = false, onFocus, onBlur, onKeyPress, ...props}: Omit<TextInputProps, 'style'> & {
  style?: StyleProp<ViewStyle>;
  inputStyle?: StyleProp<TextStyle>;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [focused, setFocused] = useState(false);
  const ref = useRef<TextInput>(null);
  const desktopKeys = desktop ? keyProps(['Escape'], () => pressEscape()) : {};
  return <Pressable focusable={false} onPress={() => ref.current?.focus()}
    style={[styles.inputBox, focused && {borderColor: colors.muted}, style]}>
    <TextInput ref={ref} {...noFocusRing} spellCheck={spellCheck} placeholderTextColor={colors.faint}
      {...props} {...desktopKeys}
      onFocus={event => { setFocused(true); onFocus?.(event); }}
      onBlur={event => { setFocused(false); onBlur?.(event); }}
      onKeyPress={event => {
        if (!desktop && pressedKey(event).key === 'Escape') pressEscape();
        onKeyPress?.(event);
      }}
      style={[styles.inputField, inputStyle]} />
  </Pressable>;
}

type PromptDialogProps = {
  title: string; initial?: string; placeholder?: string; confirm: string; allowEmpty?: boolean;
  onSubmit: (value: string) => void; onClose: () => void;
};

/** Keeps editing state inside the Portal subtree so controlled TextInput updates stay synchronous on Windows. */
function PromptDialogBody({title, initial = '', placeholder, confirm, allowEmpty, onSubmit, onClose}: PromptDialogProps) {
  const [value, setValue] = useState(initial);
  const name = value.trim();
  const canSubmit = allowEmpty || !!name;
  const submit = () => { if (canSubmit) { onClose(); onSubmit(name); } };
  return <DialogSheet title={title} onClose={onClose} actions={<>
    <Button label="Cancel" onPress={onClose} />
    <Button label={confirm} primary disabled={!canSubmit} onPress={submit} />
  </>}>
    <SingleLineInput autoFocus value={value} onChangeText={setValue} placeholder={placeholder}
      accessibilityLabel={title} onSubmitEditing={submit} selectTextOnFocus={!!initial} />
  </DialogSheet>;
}

/** Asks for a name: a new workstream, a person's display name, or a new name for a folder or a workstream. */
export function PromptDialog(props: PromptDialogProps) {
  return <Portal><PromptDialogBody {...props} /></Portal>;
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
export const dialogInput = (colors: Colors): TextStyle => ({height: 36, borderRadius: 8, borderWidth: 1, borderColor: colors.inputBorder,
  paddingHorizontal: 10, paddingVertical: 0, fontSize: 14, color: colors.text, backgroundColor: colors.raised});

const useStyles = themed(colors => StyleSheet.create({
  backdrop: {backgroundColor: colors.backdrop},
  center: {...StyleSheet.absoluteFillObject, alignItems: 'center', justifyContent: 'center', padding: 24},
  card: {width: 380, maxWidth: '100%', backgroundColor: colors.raised, borderRadius: 14, padding: 20, gap: 14,
    shadowColor: colors.shadow, shadowOpacity: 0.18, shadowRadius: 30, shadowOffset: {width: 0, height: 12}},
  title: {fontSize: 16, fontWeight: '600', color: colors.text},
  body: {fontSize: 14, lineHeight: 20, color: colors.secondary},
  actions: {flexDirection: 'row', justifyContent: 'flex-end', gap: 8, marginTop: 4},
  inputBox: {height: 36, borderRadius: 8, borderWidth: 1, borderColor: colors.inputBorder, paddingHorizontal: 10,
    backgroundColor: colors.raised, justifyContent: 'center'},
  inputField: {height: 22, paddingVertical: 0, paddingHorizontal: 0, fontSize: 14, color: colors.text,
    backgroundColor: 'transparent', borderWidth: 0},
}));
