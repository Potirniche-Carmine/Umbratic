import React, {memo, useRef, useState} from 'react';
import {Pressable, StyleSheet, Text, TextInput, View} from 'react-native';
import {answersAtOnce, answersOf, nextUnanswered, ready} from './asking';
import {DictateGlyph, type Speech} from './Composer';
import {Button, Hoverable, IconButton, Tip} from './controls';
import {pressEscape} from './escape';
import {desktop, keyProps, macos, noFocusRing, pressedKey, useHoverCursor, windows} from './host';
import {Icon} from './Icon';
import type {AskQuestion, Asking} from './protocol';
import {themed, useTheme} from './theme';
import {useFieldDictation} from './useFieldDictation';

type Choices = Record<number, string[]>;
type Others = Record<number, string>;

/**
 * What an agent asks the person in its own words, over the message box: one question at a time, with a tab for each
 * when there are several, its options in a numbered list, and a last row to write or dictate an answer of their own.
 * One question with one choice is answered by the click; otherwise Send sends them all. The X dismisses it. The
 * agent's turn waits for either.
 */
export const QuestionCard = memo(function QuestionCard({asking, questions, speech, onAnswer, onDismiss}: {
  asking: Asking; questions: AskQuestion[]; speech?: Speech;
  onAnswer: (id: string, answers: Record<string, string>) => void; onDismiss: (id: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [chosen, setChosen] = useState<Choices>({});
  // What the person wrote for each question: a single choice's answer when not empty, or one more of several.
  const [other, setOther] = useState<Others>({});
  const [current, setCurrent] = useState(0);
  const [busy, setBusy] = useState(false);
  const field = useRef<TextInput>(null);
  const atOnce = answersAtOnce(questions);
  const several = questions.length > 1;
  const question = questions[current];
  const written = other[current] ?? '';
  const answers = answersOf(questions, chosen, other);

  const write = (index: number, text: string) => {
    setOther(others => ({...others, [index]: text}));
    if (!questions[index].multiSelect && text.trim()) setChosen(picked => ({...picked, [index]: []}));
  };
  const dictation = useFieldDictation({speech, text: written, setText: text => write(current, text), focus: () => field.current?.focus()});

  const send = (picked: Choices, own: Others) => {
    if (busy || !ready(questions, picked, own)) return;
    dictation.stop();
    setBusy(true);
    onAnswer(asking.id, answersOf(questions, picked, own));
  };
  const dismiss = () => { if (busy) return; dictation.stop(); setBusy(true); onDismiss(asking.id); };
  const show = (index: number) => { if (index === current) return; dictation.stop(); setCurrent(index); };
  const pick = (label: string) => {
    if (busy) return;
    const mine = chosen[current] ?? [];
    if (question.multiSelect) {
      setChosen({...chosen, [current]: mine.includes(label) ? mine.filter(item => item !== label) : [...mine, label]});
      return;
    }
    // A single choice takes the place of what was written.
    dictation.stop();
    const picked = {...chosen, [current]: [label]};
    const own = without(other, current);
    setChosen(picked);
    setOther(own);
    if (atOnce) { send(picked, own); return; }
    const next = nextUnanswered(questions, picked, own, current);
    if (next !== null) show(next);
  };
  // Enter in the field: on to the next question still without an answer, or Send once there is none.
  const submit = () => {
    const next = several ? nextUnanswered(questions, chosen, other, current) : null;
    if (next !== null && next !== current) show(next);
    else send(chosen, other);
  };

  return <View accessibilityRole="alert" style={styles.card}>
    {several ? <View style={[styles.tabs, styles.clearsX]}>
      {questions.map((item, index) => {
        const on = index === current;
        const label = item.header || `Question ${index + 1}`;
        return <Hoverable key={index} accessibilityRole="tab" accessibilityLabel={`${label}: ${item.question}`} accessibilityState={{selected: on}}
          onPress={() => show(index)}
          style={({hovered, pressed}) => [styles.pill, on ? {backgroundColor: colors.menuSelected} : hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.8}]}>
          {item.question in answers ? <Icon name="check" color={on ? colors.text : colors.secondary} size={11} stroke={2.2} /> : null}
          <Text selectable={false} numberOfLines={1} style={[styles.pillText, {color: on ? colors.text : colors.muted}]}>{label}</Text>
        </Hoverable>;
      })}
    </View> : question.header ? <View style={[styles.tabs, styles.clearsX]}>
      <View style={[styles.pill, {backgroundColor: colors.tag}]}>
        <Text selectable={false} numberOfLines={1} style={[styles.pillText, {color: colors.tagText}]}>{question.header}</Text>
      </View>
    </View> : null}
    <Text style={[styles.asks, !several && !question.header && styles.clearsX]}>{question.question}</Text>
    <View style={[styles.list, busy && styles.disabled]}>
      {question.options.map((option, index) => <Choice key={option.label} number={index + 1} label={option.label} description={option.description}
        question={question.question} multi={question.multiSelect} selected={!!chosen[current]?.includes(option.label)} disabled={busy}
        onPress={() => pick(option.label)} />)}
      <OwnAnswer key={current} number={question.options.length + 1} multi={question.multiSelect} value={written} question={question.question}
        disabled={busy} field={field} dictation={dictation}
        onChange={text => { dictation.typed(text); write(current, text); }} onSubmit={submit} />
    </View>
    {!atOnce || written.trim() ? <View style={styles.foot}>
      <Button label="Send" primary disabled={busy || !ready(questions, chosen, other)} onPress={() => send(chosen, other)}
        accessibilityLabel={`Send answers: ${questions[0].question}`} />
    </View> : null}
    <Tip text="Dismiss" style={styles.x}>
      <IconButton icon="close" label={`Dismiss: ${questions[0].question}`} size={14} disabled={busy} onPress={dismiss} />
    </Tip>
  </View>;
});

/** The number a row is picked by, or for a question of several answers the box that is ticked. */
function Marker({number, multi, selected}: {number: number; multi: boolean; selected: boolean}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <View style={styles.marker}>
    {multi ? <View style={[styles.box, selected ? {backgroundColor: colors.ink, borderColor: colors.ink} : {borderColor: colors.secondary}]}>
      {selected ? <Icon name="check" color={colors.onInk} size={11} stroke={2.6} /> : null}
    </View> : <View style={[styles.badge, {backgroundColor: selected ? colors.ink : colors.tag}]}>
      <Text selectable={false} style={[styles.badgeText, {color: selected ? colors.onInk : colors.tagText}]}>{number}</Text>
    </View>}
  </View>;
}

/** An option: its number, its label, and what it means under it; chosen, it is filled. */
function Choice({number, label, description, question, multi, selected, disabled, onPress}: {
  number: number; label: string; description: string; question: string; multi: boolean; selected: boolean; disabled: boolean; onPress: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <Hoverable accessibilityRole={multi ? 'checkbox' : 'button'} accessibilityLabel={`${label}: ${question}`}
    accessibilityState={multi ? {checked: selected, disabled} : {selected, disabled}} disabled={disabled} onPress={onPress}
    style={({hovered, pressed}) => [styles.row, selected ? {backgroundColor: colors.menuSelected} : hovered && !disabled && {backgroundColor: colors.fill},
      pressed && !disabled && {opacity: 0.8}]}>
    <Marker number={number} multi={multi} selected={selected} />
    <View style={styles.words}>
      <Text selectable={false} style={styles.label}>{label}</Text>
      {description ? <Text selectable={false} numberOfLines={2} style={styles.description}>{description}</Text> : null}
    </View>
    {selected && !multi ? <View style={styles.marker}><Icon name="check" color={colors.text} size={15} stroke={2} /></View> : null}
  </Hoverable>;
}

/** The last row: the person's own answer, written or dictated. Enter goes on as Send does. */
function OwnAnswer({number, multi, value, question, disabled, field, dictation, onChange, onSubmit}: {
  number: number; multi: boolean; value: string; question: string; disabled: boolean; field: React.RefObject<TextInput | null>;
  dictation: ReturnType<typeof useFieldDictation>; onChange: (text: string) => void; onSubmit: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [over, setOver] = useState(false);
  useHoverCursor('field', over && !disabled);
  const filled = !!value.trim();
  const desktopKeys = desktop ? keyProps(['Escape'], () => pressEscape()) : {};
  const micTip = dictation.loading ? 'Loading dictation\u2026' : dictation.dictating ? 'Stop dictation' : 'Dictate';
  return <Pressable focusable={false} tabIndex={-1} disabled={disabled} onPress={() => field.current?.focus()}
    onHoverIn={() => setOver(true)} onHoverOut={() => setOver(false)}
    style={[styles.row, styles.ownRow, filled ? {backgroundColor: colors.menuSelected} : over && !disabled && {backgroundColor: colors.fill}]}>
    <Marker number={number} multi={multi} selected={filled} />
    <TextInput ref={field} {...noFocusRing} editable={!disabled} value={value} placeholder={'Type something\u2026'} placeholderTextColor={colors.faint}
      selectionColor={windows ? undefined : colors.selection} accessibilityLabel={`Your answer: ${question}`}
      onChangeText={onChange} onSubmitEditing={onSubmit} onBlur={dictation.blurred} {...desktopKeys}
      onKeyPress={event => { if (!desktop && pressedKey(event).key === 'Escape') pressEscape(); }}
      style={styles.input} />
    {dictation.available ? <Tip text={micTip}>
      {/* Not focusable: a click must leave the focus in the field, whose dictation would otherwise end under it. */}
      <Hoverable accessibilityRole="button" focusable={false} accessibilityLabel={micTip} accessibilityState={{selected: dictation.dictating, disabled}}
        disabled={disabled} hitSlop={6} onPress={dictation.toggle} style={({pressed}) => [pressed && {opacity: 0.72}]}>
        {({hovered}) => <DictateGlyph active={dictation.dictating} loading={dictation.loading} hovered={hovered} available />}
      </Hoverable>
    </Tip> : null}
  </Pressable>;
}

function without(others: Others, index: number): Others {
  const next = {...others};
  delete next[index];
  return next;
}

const useStyles = themed(colors => StyleSheet.create({
  // As wide as the message box under it.
  card: {flex: 1, marginHorizontal: -6, gap: 10, paddingTop: 12, paddingBottom: 10, paddingHorizontal: 12, borderRadius: 14,
    backgroundColor: colors.raised, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  tabs: {flexDirection: 'row', flexWrap: 'wrap', gap: 4, paddingHorizontal: 2},
  pill: {flexDirection: 'row', alignItems: 'center', gap: 4, height: 22, paddingHorizontal: 8, borderRadius: 6},
  pillText: {fontSize: 11.5, fontWeight: '500'},
  clearsX: {marginRight: 28},
  asks: {fontSize: 15, lineHeight: 21, fontWeight: '500', color: colors.text, paddingHorizontal: 2},
  list: {gap: 2},
  row: {flexDirection: 'row', alignItems: 'flex-start', gap: 10, paddingVertical: 8, paddingHorizontal: 8, borderRadius: 8},
  ownRow: {alignItems: 'center', paddingVertical: 4},
  // As tall as a label's first line, so the number sits beside it.
  marker: {height: 20, justifyContent: 'center', alignItems: 'center'},
  badge: {width: 20, height: 20, borderRadius: 6, alignItems: 'center', justifyContent: 'center'},
  badgeText: {fontSize: 11.5, fontWeight: '600'},
  box: {width: 16, height: 16, marginHorizontal: 2, borderRadius: 4, borderWidth: 1.5, alignItems: 'center', justifyContent: 'center'},
  words: {flex: 1, minWidth: 0, gap: 1},
  label: {fontSize: 14, lineHeight: 20, fontWeight: '500', color: colors.text},
  description: {fontSize: 12.5, lineHeight: 17, color: colors.secondary},
  input: {flex: 1, minWidth: 0, height: macos ? 17 : 22, paddingVertical: 0, paddingHorizontal: 0, fontSize: 14, color: colors.text,
    backgroundColor: 'transparent', borderWidth: 0},
  disabled: {opacity: 0.5},
  foot: {flexDirection: 'row', justifyContent: 'flex-end'},
  x: {position: 'absolute', top: 8, right: 8},
}));
