import React, {useRef, useState, type ReactNode} from 'react';
import {Pressable, StyleSheet, Text, TextInput, View, type StyleProp, type TextInputProps, type TextStyle, type ViewStyle} from 'react-native';
import {themed, useTheme} from './theme';
import {Button} from './controls';
import {pressEscape, useConfirm, useEscape} from './escape';
import {desktop, keyProps, macos, noFocusRing, pressableHover, pressedKey, useHoverCursor, windows} from './host';
import {Backdrop} from './Menu';
import {Appear, FadeBackdrop, SPRING} from './motion';
import {Portal} from './Portal';

/** Dialog chrome rendered inside an already-open Portal layer. */
export function DialogSheet({title, onClose, children, actions, style}: {
  title: string; onClose: () => void; children?: ReactNode; actions?: ReactNode; style?: StyleProp<ViewStyle>;
}) {
  const styles = useStyles();
  useEscape(onClose);
  return <>
    <FadeBackdrop style={StyleSheet.absoluteFill}>
      <Backdrop label="Close dialog" onPress={onClose} style={styles.backdrop} />
    </FadeBackdrop>
    <View style={styles.center} pointerEvents="box-none">
      <Appear origin="center" from={0.96} response={SPRING.modal} accessibilityRole="none" accessibilityLabel={title}
        accessibilityViewIsModal style={[styles.card,
        style]}>
        <Text style={styles.title}>{title}</Text>
        {children}
        {actions && <View style={styles.actions}>{actions}</View>}
      </Appear>
    </View>
  </>;
}

/** A dialog in the middle of the window over a dimmed backdrop. A click on the backdrop or Escape closes it. */
export function Dialog({title, onClose, children, actions, style}: {
  title: string; onClose: () => void; children?: ReactNode; actions?: ReactNode; style?: StyleProp<ViewStyle>;
}) {
  return <Portal><DialogSheet title={title} onClose={onClose} actions={actions} style={style}>{children}</DialogSheet></Portal>;
}

/** Shared form shell for modal dialogs: title, fields, optional error, Cancel + primary confirm button. */
export function FormDialog({title, confirm, confirmLabels, canSubmit = true, error, leadingAction, onSubmit, onClose, style, children}: {
  title: string; confirm: string; confirmLabels?: string[]; canSubmit?: boolean; error?: string | null;
  leadingAction?: ReactNode; onSubmit: () => void; onClose: () => void;
  style?: StyleProp<ViewStyle>; children: ReactNode;
}) {
  const styles = useStyles();
  return <DialogSheet title={title} onClose={onClose} style={style} actions={<>
    {leadingAction && <View style={styles.leading}>{leadingAction}</View>}
    <Button label="Cancel" onPress={onClose} />
    <Button label={confirm} labels={confirmLabels} primary disabled={!canSubmit} onPress={onSubmit} />
  </>}>
    {children}
    {error ? <Text accessibilityRole="alert" style={styles.error}>{error}</Text> : null}
  </DialogSheet>;
}

export function DialogField({label, children}: {label: string; children: ReactNode}) {
  const styles = useStyles();
  return <View style={styles.field}><Text style={styles.fieldLabel}>{label}</Text>{children}</View>;
}

/** A single-line input framed in a rounded box, which is what puts placeholder, caret and text in the middle of it on
 * every OS: the box centres a field that is no taller than it has to be. */
export function SingleLineInput({style, inputStyle, spellCheck = false, onFocus, onBlur, onKeyPress, ...props}: Omit<TextInputProps, 'style'> & {
  style?: StyleProp<ViewStyle>; inputStyle?: StyleProp<TextStyle>;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const [focused, setFocused] = useState(false);
  const [over, setOver] = useState(false);
  useHoverCursor('field', over);
  const ref = useRef<TextInput>(null);
  const desktopKeys = desktop ? keyProps(['Escape'], () => pressEscape()) : {};
  // The box only hands a click to its field: Tab goes from field to field, past it.
  return <Pressable focusable={false} tabIndex={-1} onPress={() => ref.current?.focus()} {...pressableHover(setOver)}
    style={[styles.inputBox, focused && {borderColor: colors.muted}, style]}>
    <TextInput ref={ref} {...noFocusRing} spellCheck={spellCheck} placeholderTextColor={colors.faint}
      selectionColor={windows
      ? undefined
      : colors.selection}
      {...props} {...desktopKeys}
      onFocus={event => {
        setFocused(true);
        onFocus?.(event);
      }}
      onBlur={event => {
        setFocused(false);
        onBlur?.(event);
      }}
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
  const canSubmit = Boolean(allowEmpty) || Boolean(name);
  const submit = () => { if (canSubmit) {
    onClose();
    onSubmit(name);
  } };
  return <FormDialog title={title} confirm={confirm} canSubmit={canSubmit} onSubmit={submit} onClose={onClose}>
    <SingleLineInput autoFocus value={value} onChangeText={setValue} placeholder={placeholder}
      accessibilityLabel={title} onSubmitEditing={submit} selectTextOnFocus={Boolean(initial)} />
  </FormDialog>;
}

/** Asks for a name: a person's display name, or a new name for a channel. */
export function PromptDialog(props: PromptDialogProps) {
  return <Portal><PromptDialogBody {...props} /></Portal>;
}

/** Asks before something is taken away. Pressing Enter confirms; Escape cancels. */
export function ConfirmDialog({title, body, confirm, onConfirm, onClose}: {
  title: string; body: string; confirm: string; onConfirm: () => void; onClose: () => void;
}) {
  const styles = useStyles();
  const accept = () => {
    onClose();
    onConfirm();
  };
  useConfirm(accept);
  return <Dialog title={title} onClose={onClose} actions={<>
    <Button label="Cancel" onPress={onClose} />
    <Button label={confirm} primary onPress={accept} />
  </>}>
    <Text style={styles.body}>{body}</Text>
  </Dialog>;
}

/** How tall a field of one line of 14-point text is. A Mac draws the text from the top of its field, so there the
 * field is exactly its line (17 points): any taller and the text sits above the middle of the box. */
const FIELD = macos ? 17 : 22;

const useStyles = themed(colors => StyleSheet.create({
  backdrop: {backgroundColor: colors.backdrop},
  center: {...StyleSheet.absoluteFillObject, alignItems: 'center', justifyContent: 'center', padding: 24},
  card: {width: 396, maxWidth: '100%', backgroundColor: colors.raised, borderRadius: 16, padding: 20, gap: 16,
    borderWidth: StyleSheet.hairlineWidth, borderColor: colors.menuBorder,
    shadowColor: colors.shadow, shadowOpacity: 0.2, shadowRadius: 32, shadowOffset: {width: 0, height: 14}},
  title: {fontSize: 16, fontWeight: '600', color: colors.text, letterSpacing: -0.2},
  body: {fontSize: 14, lineHeight: 20, color: colors.secondary},
  field: {gap: 6},
  fieldLabel: {fontSize: 12.5, fontWeight: '500', color: colors.secondary},
  error: {fontSize: 12.5, color: colors.danger},
  actions: {flexDirection: 'row', justifyContent: 'flex-end', alignItems: 'center', gap: 8, marginTop: 2},
  leading: {marginRight: 'auto'},
  inputBox: {height: 38, borderRadius: 10, borderWidth: 1, borderColor: colors.inputBorder, paddingHorizontal: 11,
    backgroundColor: colors.panel, justifyContent: 'center'},
  inputField: {height: FIELD, paddingVertical: 0, paddingHorizontal: 0, fontSize: 14, color: colors.text,
    backgroundColor: 'transparent', borderWidth: 0},
}));
