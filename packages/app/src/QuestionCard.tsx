import React, {memo, useState} from 'react';
import {StyleSheet, Text, View} from 'react-native';
import {answersAtOnce, answersOf, ready} from './asking';
import {Button, Hoverable, IconButton, Tip} from './controls';
import {SingleLineInput} from './Dialog';
import type {AskQuestion, Asking} from './protocol';
import {themed, useTheme} from './theme';

type Choices = Record<number, string[]>;
type Others = Record<number, string>;

/**
 * What an agent asks the person in its own words, over the message box: each question with its options, and Other for
 * their own answer. One question with one choice is answered by the click; otherwise Send sends them all. The X
 * dismisses it. The agent's turn waits for either.
 */
export const QuestionCard = memo(function QuestionCard({asking, questions, onAnswer, onDismiss}: {
  asking: Asking; questions: AskQuestion[]; onAnswer: (id: string, answers: Record<string, string>) => void; onDismiss: (id: string) => void;
}) {
  const styles = useStyles();
  const [chosen, setChosen] = useState<Choices>({});
  // A question's Other field is open while it has an entry here, empty or not.
  const [other, setOther] = useState<Others>({});
  const [busy, setBusy] = useState(false);
  const atOnce = answersAtOnce(questions);
  const send = (picked: Choices, written: Others) => {
    if (busy || !ready(questions, picked, written)) return;
    setBusy(true);
    onAnswer(asking.id, answersOf(questions, picked, written));
  };
  const dismiss = () => { if (busy) return; setBusy(true); onDismiss(asking.id); };
  const pick = (index: number, label: string) => {
    const question = questions[index];
    const current = chosen[index] ?? [];
    const next = question.multiSelect
      ? {...chosen, [index]: current.includes(label) ? current.filter(item => item !== label) : [...current, label]}
      : {...chosen, [index]: [label]};
    // One choice of one: the click is the answer. A single choice also closes that question's Other.
    const written = question.multiSelect ? other : without(other, index);
    setChosen(next);
    setOther(written);
    if (atOnce) send(next, written);
  };
  const toggleOther = (index: number) => {
    if (index in other) { setOther(without(other, index)); return; }
    setOther({...other, [index]: ''});
    if (!questions[index].multiSelect) setChosen({...chosen, [index]: []});
  };
  return <View accessibilityRole="alert" style={styles.card}>
    {questions.map((question, index) => <View key={index} style={styles.question}>
      {question.header ? <Text selectable={false} numberOfLines={1} style={[styles.header, index === 0 && styles.clearsX]}>{question.header}</Text> : null}
      <Text style={[styles.asks, index === 0 && !question.header && styles.clearsX]}>{question.question}</Text>
      <View style={styles.options}>
        {question.options.map(option => <Choice key={option.label} label={option.label} tip={option.description} question={question.question}
          selected={!!chosen[index]?.includes(option.label)} disabled={busy} onPress={() => pick(index, option.label)} />)}
        <Choice label={'Other\u2026'} question={question.question} selected={index in other} disabled={busy} onPress={() => toggleOther(index)} />
      </View>
      {index in other ? <SingleLineInput autoFocus editable={!busy} value={other[index]} placeholder="Your answer"
        accessibilityLabel={`Your answer: ${question.question}`} onChangeText={text => setOther({...other, [index]: text})}
        onSubmitEditing={() => send(chosen, other)} style={styles.field} /> : null}
    </View>)}
    {!atOnce || Object.keys(other).length ? <View style={styles.foot}>
      <Button label="Send" primary disabled={busy || !ready(questions, chosen, other)} onPress={() => send(chosen, other)}
        accessibilityLabel={`Send answers: ${questions[0].question}`} />
    </View> : null}
    <Tip text="Dismiss" style={styles.x}>
      <IconButton icon="close" label={`Dismiss: ${questions[0].question}`} size={14} disabled={busy} onPress={dismiss} />
    </Tip>
  </View>;
});

/** An option: its label, what it means when pointed at, filled while chosen. */
function Choice({label, tip, question, selected, disabled, onPress}: {
  label: string; tip?: string; question: string; selected: boolean; disabled: boolean; onPress: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const chip = <View style={[styles.chip, selected && {backgroundColor: colors.ink, borderColor: colors.ink}, disabled && styles.disabled]}>
    <Hoverable accessibilityRole="button" accessibilityLabel={`${label}: ${question}`} accessibilityState={{selected, disabled}} disabled={disabled}
      onPress={onPress} style={({hovered, pressed}) => [styles.press, hovered && !disabled && (selected ? {opacity: 0.88} : {backgroundColor: colors.fill}),
        pressed && !disabled && {opacity: 0.72}]}>
      <Text selectable={false} numberOfLines={1} style={[styles.label, {color: selected ? colors.onInk : colors.text}]}>{label}</Text>
    </Hoverable>
  </View>;
  return tip ? <Tip text={tip}>{chip}</Tip> : chip;
}

function without(others: Others, index: number): Others {
  const next = {...others};
  delete next[index];
  return next;
}

const useStyles = themed(colors => StyleSheet.create({
  // As wide as the message box under it.
  card: {flex: 1, marginHorizontal: -6, gap: 14, paddingVertical: 12, paddingHorizontal: 14, borderRadius: 14,
    backgroundColor: colors.raised, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  question: {gap: 6},
  header: {fontSize: 11.5, fontWeight: '500', color: colors.muted},
  clearsX: {marginRight: 24},
  asks: {fontSize: 14, lineHeight: 20, color: colors.text},
  options: {flexDirection: 'row', flexWrap: 'wrap', gap: 6, marginTop: 2},
  // The permission row's chips.
  chip: {borderRadius: 7, backgroundColor: colors.raised, borderWidth: StyleSheet.hairlineWidth, borderColor: colors.inputBorder},
  press: {height: 26, justifyContent: 'center', paddingHorizontal: 9, borderRadius: 7},
  label: {fontSize: 12.5, fontWeight: '500'},
  disabled: {opacity: 0.5},
  field: {marginTop: 2},
  foot: {flexDirection: 'row', justifyContent: 'flex-end'},
  x: {position: 'absolute', top: 8, right: 8},
}));
