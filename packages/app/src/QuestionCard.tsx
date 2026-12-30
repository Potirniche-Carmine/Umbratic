import React, {memo, useRef, useState} from 'react';
import {Pressable, StyleSheet, Text, TextInput, View} from 'react-native';
import {answersAtOnce, answersOf, nextUnanswered, ready, stepOf} from './asking';
import {DictateGlyph, type Speech} from './Composer';
import {Button, Hoverable, IconButton, Tip} from './controls';
import {pressEscape} from './escape';
import {desktop, keyProps, macos, noFocusRing, pressableHover, pressedKey, useHoverCursor, windows} from './host';
import {Icon} from './Icon';
import type {AskQuestion, Asking} from './protocol';
import {chosen as cleanLabel, formatQuestionAnswers, matchQuestionAnswers, recommended as isRecommendedLabel, type ParsedQuestion} from './runs';
import {themed, useTheme} from './theme';
import {useFieldDictation} from './useFieldDictation';

type Choices = Record<number, string[]>;
type Others = Record<number, string>;

/**
 * What an agent asks the person in its own words, over the message box: one question at a time, with a tab for each
 * when there are several, its options in a numbered list, and a last row to write or dictate an answer of their own.
 * One question with one choice is answered by the click; otherwise Next goes on and Send sends them all. The X
 * dismisses it. The agent's turn waits for either.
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

  const step = stepOf(questions.map(item => item.question in answers), current);

  return <View accessibilityRole="alert" style={styles.card}>
    {several ? <View style={[styles.navBar, styles.clearsX]}>
      <View style={styles.tabs}>
        {questions.map((item, index) => {
          const on = index === current;
          const label = item.header || `Question ${index + 1}`;
          return <Hoverable key={index} accessibilityRole="tab" accessibilityLabel={`${label}: ${item.question}`} accessibilityState={{selected: on}}
            hitSlop={{top: 3, bottom: 3, left: 2, right: 2}} onPress={() => show(index)}
            style={({hovered, pressed}) => [styles.pill, on ? {backgroundColor: colors.menuSelected} : hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.8}]}>
            {item.question in answers ? <Icon name="check" color={on ? colors.text : colors.secondary} size={11} stroke={2.2} /> : null}
            <Text selectable={false} numberOfLines={1} style={[styles.pillText, {color: on ? colors.text : colors.muted}]}>{label}</Text>
          </Hoverable>;
        })}
      </View>
      <StepArrows current={current} total={questions.length} onStep={show} />
    </View> : question.header ? <View style={[styles.heading, styles.clearsX]}>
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
        disabled={busy} field={field} dictation={dictation} onSend={atOnce ? () => send(chosen, other) : undefined}
        onChange={text => { dictation.typed(text); write(current, text); }} onSubmit={submit} />
    </View>
    {!atOnce ? <View style={styles.foot}>
      <Button label={step.label} primary disabled={busy || !step.on} onPress={submit}
        accessibilityLabel={step.label === 'Next' ? 'Next unanswered question' : `Send answers: ${questions[0].question}`} />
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

/** Previous/next arrow buttons with a `1 / N` counter for stepping back and forth through multiple questions. */
function StepArrows({current, total, onStep}: {current: number; total: number; onStep: (index: number) => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const prevDisabled = current <= 0;
  const nextDisabled = current >= total - 1;
  return <View style={styles.stepper}>
    <Hoverable accessibilityRole="button" accessibilityLabel="Previous question" accessibilityState={{disabled: prevDisabled}}
      disabled={prevDisabled} hitSlop={4} onPress={() => onStep(current - 1)}
      style={({hovered, pressed}) => [styles.arrowBtn, hovered && !prevDisabled && {backgroundColor: colors.fill}, prevDisabled && styles.arrowDisabled, pressed && !prevDisabled && {opacity: 0.72}]}>
      <Icon name="chevronLeft" color={colors.secondary} size={14} stroke={2} />
    </Hoverable>
    <Text selectable={false} style={styles.stepCount}>{`${current + 1} / ${total}`}</Text>
    <Hoverable accessibilityRole="button" accessibilityLabel="Next question" accessibilityState={{disabled: nextDisabled}}
      disabled={nextDisabled} hitSlop={4} onPress={() => onStep(current + 1)}
      style={({hovered, pressed}) => [styles.arrowBtn, hovered && !nextDisabled && {backgroundColor: colors.fill}, nextDisabled && styles.arrowDisabled, pressed && !nextDisabled && {opacity: 0.72}]}>
      <Icon name="chevronRight" color={colors.secondary} size={14} stroke={2} />
    </Hoverable>
  </View>;
}

/** An option: its number, its label, optional Recommended badge, and what it means under it; chosen, it is filled. */
function Choice({number, label, description, question, multi, selected, disabled, onPress}: {
  number: number; label: string; description: string; question: string; multi: boolean; selected: boolean; disabled: boolean; onPress: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const shown = cleanLabel(label);
  const rec = isRecommendedLabel(label);
  return <Hoverable accessibilityRole={multi ? 'checkbox' : 'button'} accessibilityLabel={`${shown}: ${question}`}
    accessibilityState={multi ? {checked: selected, disabled} : {selected, disabled}} disabled={disabled} onPress={onPress}
    style={({hovered, pressed}) => [styles.row, selected ? {backgroundColor: colors.menuSelected} : hovered && !disabled && {backgroundColor: colors.fill},
      pressed && !disabled && {opacity: 0.8}]}>
    <Marker number={number} multi={multi} selected={selected} />
    <View style={styles.words}>
      <View style={styles.labelRow}>
        <Text selectable={false} style={styles.label}>{shown}</Text>
        {rec ? <View style={[styles.recBadge, {backgroundColor: colors.mention}]}>
          <Text selectable={false} style={[styles.recText, {color: colors.link}]}>Recommended</Text>
        </View> : null}
      </View>
      {description ? <Text selectable={false} numberOfLines={2} style={styles.description}>{description}</Text> : null}
    </View>
    {selected && !multi ? <View style={styles.marker}><Icon name="check" color={colors.text} size={15} stroke={2} /></View> : null}
  </Hoverable>;
}

/** Questions once answered, as the chat keeps them: each question with what was chosen or written for it. */
export const AnsweredQuestions = memo(function AnsweredQuestions({answered}: {answered: {question: string; answer: string}[]}) {
  const {colors} = useTheme(); const styles = useStyles();
  return <View style={[styles.card, styles.inlineCard]}>
    {answered.map((item, index) => <View key={index} style={[styles.answeredRow, index > 0 && styles.answeredRule]}>
      <Text style={styles.answeredAsk}>{item.question}</Text>
      {item.answer ? <View style={styles.answeredChoice}>
        <Icon name="check" color={colors.text} size={13} stroke={2.4} />
        <Text style={styles.answeredText}>{item.answer}</Text>
      </View> : <Text style={styles.answeredSkipped}>Skipped</Text>}
    </View>)}
  </View>;
});

/**
 * Inline multi-question card rendered inside chat messages when any CLI (Antigravity, Codex, Grok, OpenCode, or Claude
 * in Markdown) asks one or more questions with options. Uses the exact same numbered-badge, Recommended-pill, and
 * arrow-stepped card UI as live tool questions, and collapses to a quiet answered summary once submitted.
 */
export const InlineQuestionCard = memo(function InlineQuestionCard({questions, answer, onChoose}: {
  questions: ParsedQuestion[]; answer: string | null; onChoose?: (reply: string) => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [picked, setPicked] = useState<Record<number, string>>({});
  const [other, setOther] = useState<Record<number, string>>({});
  const [current, setCurrent] = useState(0);
  const field = useRef<TextInput>(null);
  const several = questions.length > 1;
  const open = answer === null && !!onChoose;

  if (!open) {
    const matched = answer ? matchQuestionAnswers(answer, questions).answers : {};
    return <AnsweredQuestions answered={questions.map((item, index) => ({question: item.ask, answer: matched[index] ?? ''}))} />;
  }

  const q = questions[current] ?? questions[0];
  const written = other[current] ?? '';
  const merged: Record<number, string> = {};
  questions.forEach((_, i) => {
    const value = (other[i]?.trim() || picked[i]?.trim() || '');
    if (value) merged[i] = value;
  });
  const step = stepOf(questions.map((_, i) => !!merged[i]), current);

  const nextUnansweredIndex = (nextMerged: Record<number, string>, from: number): number | null => {
    for (let step = 1; step < questions.length; step++) {
      const idx = (from + step) % questions.length;
      if (!nextMerged[idx]) return idx;
    }
    return null;
  };

  const goOn = () => {
    const next = nextUnansweredIndex(merged, current);
    if (next !== null) setCurrent(next);
    else submitAll(merged);
  };

  const submitAll = (nextMerged: Record<number, string>) => {
    if (!onChoose) return;
    const reply = formatQuestionAnswers(questions, nextMerged);
    if (reply) onChoose(reply);
  };

  const pickOption = (rawLabel: string) => {
    const clean = cleanLabel(rawLabel);
    if (!several) {
      onChoose?.(clean);
      return;
    }
    const nextPicked = {...picked, [current]: clean};
    const nextOther = without(other, current);
    const nextMerged = {...merged, [current]: clean};
    setPicked(nextPicked);
    setOther(nextOther);
    const next = nextUnansweredIndex(nextMerged, current);
    if (next !== null) setCurrent(next);
  };

  const writeOther = (text: string) => {
    setOther(prev => ({...prev, [current]: text}));
    if (text.trim()) {
      setPicked(prev => {
        if (!(current in prev)) return prev;
        const next = {...prev};
        delete next[current];
        return next;
      });
    }
  };

  const submitOwn = () => {
    const val = written.trim();
    if (!val) return;
    const nextMerged = {...merged, [current]: val};
    if (!several) {
      onChoose?.(val);
      return;
    }
    const next = nextUnansweredIndex(nextMerged, current);
    if (next !== null) setCurrent(next);
    else if (questions.every((_, i) => !!nextMerged[i])) submitAll(nextMerged);
  };

  return <View style={[styles.card, styles.inlineCard]}>
    {several ? <View style={styles.navBar}>
      <View style={styles.tabs}>
        {questions.map((item, index) => {
          const on = index === current;
          return <Hoverable key={index} accessibilityRole="tab" accessibilityLabel={`Question ${index + 1}: ${item.ask}`} accessibilityState={{selected: on}}
            hitSlop={{top: 3, bottom: 3, left: 2, right: 2}} onPress={() => setCurrent(index)}
            style={({hovered, pressed}) => [styles.pill, on ? {backgroundColor: colors.menuSelected} : hovered && {backgroundColor: colors.fill}, pressed && {opacity: 0.8}]}>
            {merged[index] ? <Icon name="check" color={on ? colors.text : colors.secondary} size={11} stroke={2.2} /> : null}
            <Text selectable={false} numberOfLines={1} style={[styles.pillText, {color: on ? colors.text : colors.muted}]}>{`Question ${index + 1}`}</Text>
          </Hoverable>;
        })}
      </View>
      <StepArrows current={current} total={questions.length} onStep={setCurrent} />
    </View> : null}
    <Text style={styles.asks}>{q.ask}</Text>
    <View style={styles.list}>
      {q.choices.map((option, index) => {
        const clean = cleanLabel(option.label);
        return <Choice key={`${current}-${index}`} number={index + 1} label={option.label} description={option.detail}
          question={q.ask} multi={false} selected={merged[current] === clean && !written.trim()} disabled={false}
          onPress={() => pickOption(option.label)} />;
      })}
      <Pressable focusable={false} tabIndex={-1} onPress={() => field.current?.focus()}
        style={[styles.row, styles.ownRow, written.trim() ? {backgroundColor: colors.menuSelected} : null]}>
        <Marker number={q.choices.length + 1} multi={false} selected={!!written.trim()} />
        <TextInput ref={field} {...noFocusRing} value={written} placeholder={'Type something\u2026'} placeholderTextColor={colors.faint}
          selectionColor={windows ? undefined : colors.selection} accessibilityLabel={`Your answer: ${q.ask}`}
          onChangeText={writeOther} onSubmitEditing={submitOwn} style={styles.input} />
        {several ? null : <SendAnswer question={q.ask} filled={!!written.trim()} disabled={false} onPress={submitOwn} />}
      </Pressable>
    </View>
    {several ? <View style={styles.foot}>
      <Button label={step.label} primary disabled={!step.on} onPress={goOn}
        accessibilityLabel={step.label === 'Next' ? 'Next unanswered question' : 'Send answers'} />
    </View> : null}
  </View>;
});

/**
 * Sends what was written for a question a click answers, which has no Send under it. It keeps its room while there is
 * nothing to send, so writing moves nothing.
 */
function SendAnswer({question, filled, disabled, onPress}: {question: string; filled: boolean; disabled: boolean; onPress: () => void}) {
  const {colors} = useTheme(); const styles = useStyles();
  const off = disabled || !filled;
  return <Hoverable accessibilityRole="button" accessibilityLabel={`Send answer: ${question}`} accessibilityState={{disabled: off}}
    accessibilityElementsHidden={!filled} importantForAccessibility={filled ? 'auto' : 'no-hide-descendants'}
    disabled={off} hitSlop={6} onPress={onPress}
    style={({pressed}) => [styles.sendAnswer, {backgroundColor: colors.ink}, !filled && styles.unseen, pressed && !off && {opacity: 0.72}]}>
    <Icon name="arrowUp" color={colors.onInk} size={12} stroke={2.2} />
  </Hoverable>;
}

/** The last row: the person's own answer, written or dictated. Enter goes on as Send does; `onSend`, for a question a
 * click answers, sends it from the row. */
function OwnAnswer({number, multi, value, question, disabled, field, dictation, onSend, onChange, onSubmit}: {
  number: number; multi: boolean; value: string; question: string; disabled: boolean; field: React.RefObject<TextInput | null>;
  dictation: ReturnType<typeof useFieldDictation>; onSend?: () => void; onChange: (text: string) => void; onSubmit: () => void;
}) {
  const {colors} = useTheme(); const styles = useStyles();
  const [over, setOver] = useState(false);
  useHoverCursor('field', over && !disabled);
  const filled = !!value.trim();
  const desktopKeys = desktop ? keyProps(['Escape'], () => pressEscape()) : {};
  const micTip = dictation.loading ? 'Loading dictation\u2026' : dictation.dictating ? 'Stop dictation' : 'Dictate';
  return <Pressable focusable={false} tabIndex={-1} disabled={disabled} onPress={() => field.current?.focus()}
    {...pressableHover(setOver)}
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
    {onSend ? <SendAnswer question={question} filled={filled} disabled={disabled} onPress={onSend} /> : null}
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
  inlineCard: {flex: 0, marginHorizontal: 0, marginTop: 8, width: '100%', maxWidth: 640},
  navBar: {flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', gap: 8},
  tabs: {flex: 1, minWidth: 0, flexDirection: 'row', flexWrap: 'wrap', gap: 4, paddingHorizontal: 2},
  // One question's label on a line of its own, as tall as the label: `tabs` grows along a row, not down a card.
  heading: {flexDirection: 'row', paddingHorizontal: 2},
  stepper: {flexDirection: 'row', alignItems: 'center', gap: 4, flexShrink: 0},
  arrowBtn: {width: 24, height: 24, borderRadius: 6, alignItems: 'center', justifyContent: 'center'},
  arrowDisabled: {opacity: 0.32},
  stepCount: {fontSize: 12, fontWeight: '500', color: colors.muted, fontVariant: ['tabular-nums'], minWidth: 28, textAlign: 'center'},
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
  labelRow: {flexDirection: 'row', alignItems: 'center', flexWrap: 'wrap', gap: 8},
  label: {fontSize: 14, lineHeight: 20, fontWeight: '500', color: colors.text, flexShrink: 1},
  recBadge: {borderRadius: 5, paddingHorizontal: 6, paddingVertical: 1.5},
  recText: {fontSize: 11, lineHeight: 15, fontWeight: '600'},
  description: {fontSize: 12.5, lineHeight: 17, color: colors.secondary},
  answeredRow: {gap: 4, paddingHorizontal: 2, paddingVertical: 2},
  answeredRule: {borderTopWidth: StyleSheet.hairlineWidth, borderColor: colors.hairline, paddingTop: 10},
  answeredAsk: {fontSize: 13.5, lineHeight: 19, fontWeight: '500', color: colors.secondary},
  answeredChoice: {flexDirection: 'row', alignItems: 'center', gap: 6},
  answeredText: {fontSize: 14, lineHeight: 20, fontWeight: '500', color: colors.text, flexShrink: 1},
  answeredSkipped: {fontSize: 13, lineHeight: 18, color: colors.muted},
  input: {flex: 1, minWidth: 0, height: macos ? 17 : 22, paddingVertical: 0, paddingHorizontal: 0, fontSize: 14, color: colors.text,
    backgroundColor: 'transparent', borderWidth: 0},
  disabled: {opacity: 0.5},
  foot: {flexDirection: 'row', justifyContent: 'flex-end'},
  sendAnswer: {width: 20, height: 20, borderRadius: 10, alignItems: 'center', justifyContent: 'center'},
  unseen: {opacity: 0},
  x: {position: 'absolute', top: 8, right: 8},
}));
