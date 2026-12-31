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

type Choices = Partial<Record<number, string[]>>;
type Others = Partial<Record<number, string>>;
type TabItem = {label: string; accessibilityLabel: string; done: boolean};
type ChoiceItem = {key: string; label: string; description: string; selected: boolean; onPress: () => void};

function without(others: Others, index: number): Others {
  const next = {...others};
  delete next[index];
  return next;
}

function QuestionNavBar({tabs, current, onStep, clearsX}: {tabs: TabItem[]; current: number; onStep: (index: number) => void; clearsX?: boolean}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const arrows = [
    {label: 'Previous question', icon: 'chevronLeft' as const, disabled: current <= 0, target: current - 1},
    {label: 'Next question', icon: 'chevronRight' as const, disabled: current >= tabs.length - 1, target: current + 1},
  ];
  return <View style={[styles.navBar, clearsX && styles.clearsX]}>
    <View style={styles.tabs}>
      {tabs.map((tab, index) => {
        const on = index === current;
        return <Hoverable key={index} accessibilityRole="tab" accessibilityLabel={tab.accessibilityLabel} accessibilityState={{selected: on}}
          hitSlop={{top: 3, bottom: 3, left: 2, right: 2}} onPress={() => onStep(index)}
          style={({hovered, pressed}) => [styles.pill, on ? {backgroundColor: colors.menuSelected} : (hovered && {backgroundColor: colors.fill}), pressed && {opacity: 0.8}]}>
          {tab.done ? <Icon name="check" color={on ? colors.text : colors.secondary} size={11} stroke={2.2} /> : null}
          <Text selectable={false} numberOfLines={1} style={[styles.pillText, {color: on ? colors.text : colors.muted}]}>{tab.label}</Text>
        </Hoverable>;
      })}
    </View>
    <View style={styles.stepper}>
      {arrows.map((arrow, i) => <React.Fragment key={arrow.label}>
        {i === 1 ? <Text selectable={false} style={styles.stepCount}>{`${current + 1} / ${tabs.length}`}</Text> : null}
        <Hoverable accessibilityRole="button" accessibilityLabel={arrow.label} accessibilityState={{disabled: arrow.disabled}}
          disabled={arrow.disabled} hitSlop={4} onPress={() => onStep(arrow.target)}
          style={({hovered, pressed}) => [styles.arrowBtn, hovered && !arrow.disabled && {backgroundColor: colors.fill},
            arrow.disabled && styles.arrowDisabled, pressed && !arrow.disabled && {opacity: 0.72}]}>
          <Icon name={arrow.icon} color={colors.secondary} size={14} stroke={2} />
        </Hoverable>
      </React.Fragment>)}
    </View>
  </View>;
}

/** The number a row is picked by, or for a question of several answers the box that is ticked. */
function Marker({number, multi, selected}: {number: number; multi: boolean; selected: boolean}) {
  const {colors} = useTheme();
  const styles = useStyles();
  return <View style={styles.marker}>
    {multi ? <View style={[styles.box, selected ? {backgroundColor: colors.ink, borderColor: colors.ink} : {borderColor: colors.secondary}]}>
      {selected ? <Icon name="check" color={colors.onInk} size={11} stroke={2.6} /> : null}
    </View> : <View style={[styles.badge, {backgroundColor: selected ? colors.ink : colors.tag}]}>
      <Text selectable={false} style={[styles.badgeText, {color: selected ? colors.onInk : colors.tagText}]}>{number}</Text>
    </View>}
  </View>;
}

/** An option: its number, its label, optional Recommended badge, and what it means under it; chosen, it is filled. */
function Choice({number, item, question, multi, disabled}: {number: number; item: ChoiceItem; question: string; multi: boolean; disabled: boolean}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const shown = cleanLabel(item.label);
  const rec = isRecommendedLabel(item.label);
  return <Hoverable accessibilityRole={multi ? 'checkbox' : 'button'} accessibilityLabel={`${shown}: ${question}`}
    accessibilityState={multi ? {checked: item.selected, disabled} : {selected: item.selected, disabled}} disabled={disabled} onPress={item.onPress}
    style={({hovered, pressed}) => [styles.row, item.selected ? {backgroundColor: colors.menuSelected} : (hovered && !disabled && {backgroundColor: colors.fill}),
      pressed && !disabled && {opacity: 0.8}]}>
    <Marker number={number} multi={multi} selected={item.selected} />
    <View style={styles.words}>
      <View style={styles.labelRow}>
        <Text selectable={false} style={styles.label}>{shown}</Text>
        {rec ? <View style={[styles.recBadge, {backgroundColor: colors.mention}]}>
          <Text selectable={false} style={[styles.recText, {color: colors.link}]}>Recommended</Text>
        </View> : null}
      </View>
      {item.description ? <Text selectable={false} numberOfLines={2} style={styles.description}>{item.description}</Text> : null}
    </View>
    {item.selected && !multi ? <View style={styles.marker}><Icon name="check" color={colors.text} size={15} stroke={2} /></View> : null}
  </Hoverable>;
}

/** The last row: the person's own answer, written or dictated. Enter goes on as Send does; `onSend`, for a question a
 * click answers, sends it from the row. */
function OwnAnswer({number, multi, value, question, disabled, field, dictation, onSend, onChange, onSubmit}: {
  number: number; multi: boolean; value: string; question: string; disabled: boolean; field: React.RefObject<TextInput | null>;
  dictation?: ReturnType<typeof useFieldDictation>; onSend?: () => void; onChange: (text: string) => void; onSubmit: () => void;
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const [over, setOver] = useState(false);
  useHoverCursor('field', over && !disabled);
  const filled = Boolean(value.trim());
  const desktopKeys = desktop && dictation ? keyProps(['Escape'], () => pressEscape()) : {};
  let micTip = '';
  if (dictation) {
    if (dictation.loading) micTip = 'Loading dictation\u2026';
    else micTip = dictation.dictating ? 'Stop dictation' : 'Dictate';
  }
  let rowBg = null;
  if (filled) rowBg = {backgroundColor: colors.menuSelected};
  else if (over && !disabled) rowBg = {backgroundColor: colors.fill};
  const sendOff = disabled || !filled;
  return <Pressable focusable={false} tabIndex={-1} disabled={disabled} onPress={() => field.current?.focus()}
    {...pressableHover(setOver)} style={[styles.row, styles.ownRow, rowBg]}>
    <Marker number={number} multi={multi} selected={filled} />
    <TextInput ref={field} {...noFocusRing} editable={!disabled} value={value} placeholder={'Type something\u2026'} placeholderTextColor={colors.faint}
      selectionColor={windows ? undefined : colors.selection} accessibilityLabel={`Your answer: ${question}`}
      onChangeText={onChange} onSubmitEditing={onSubmit} onBlur={dictation?.blurred} {...desktopKeys}
      onKeyPress={dictation ? event => { if (!desktop && pressedKey(event).key === 'Escape') pressEscape(); } : undefined}
      style={styles.input} />
    {dictation?.available ? <Tip text={micTip}>
      <Hoverable accessibilityRole="button" focusable={false} accessibilityLabel={micTip} accessibilityState={{selected: dictation.dictating, disabled}}
        disabled={disabled} hitSlop={6} onPress={dictation.toggle} style={({pressed}) => [pressed && {opacity: 0.72}]}>
        {({hovered}) => <DictateGlyph active={dictation.dictating} loading={dictation.loading} hovered={hovered} available />}
      </Hoverable>
    </Tip> : null}
    {onSend ? <Hoverable accessibilityRole="button" accessibilityLabel={`Send answer: ${question}`} accessibilityState={{disabled: sendOff}}
      accessibilityElementsHidden={!filled} importantForAccessibility={filled ? 'auto' : 'no-hide-descendants'}
      disabled={sendOff} hitSlop={6} onPress={onSend}
      style={({pressed}) => [styles.sendAnswer, {backgroundColor: colors.ink}, !filled && styles.unseen, pressed && !sendOff && {opacity: 0.72}]}>
      <Icon name="arrowUp" color={colors.onInk} size={12} stroke={2.2} />
    </Hoverable> : null}
  </Pressable>;
}

/** Shared card body for both live tool questions (`QuestionCard`) and inline markdown questions (`InlineQuestionCard`). */
function QuestionDeck(props: {
  inline?: boolean; tabs?: TabItem[]; header?: string; current: number; onStep: (i: number) => void;
  question: string; choices: ChoiceItem[]; multi: boolean; busy: boolean; field: React.RefObject<TextInput | null>;
  written: string; dictation?: ReturnType<typeof useFieldDictation>; onOwnChange: (t: string) => void; onOwnSubmit: () => void;
  onOwnSend?: () => void; step?: {label: 'Next' | 'Send'; on: boolean; accessibilityLabel: string; onPress: () => void};
  onDismiss?: {label: string; onPress: () => void};
}) {
  const {colors} = useTheme();
  const styles = useStyles();
  const hasTabs = Boolean(props.tabs && props.tabs.length > 1);
  const clearsX = Boolean(props.onDismiss);
  return <View accessibilityRole={props.inline ? undefined : 'alert'} style={[styles.card, props.inline && styles.inlineCard]}>
    {hasTabs && props.tabs ? <QuestionNavBar tabs={props.tabs} current={props.current} onStep={props.onStep} clearsX={clearsX} /> : null}
    {!hasTabs && props.header ? <View style={[styles.heading, clearsX && styles.clearsX]}>
      <View style={[styles.pill, {backgroundColor: colors.tag}]}>
        <Text selectable={false} numberOfLines={1} style={[styles.pillText, {color: colors.tagText}]}>{props.header}</Text>
      </View>
    </View> : null}
    <Text style={[styles.asks, clearsX && !hasTabs && !props.header && styles.clearsX]}>{props.question}</Text>
    <View style={[styles.list, props.busy && styles.disabled]}>
      {props.choices.map((item, index) => <Choice key={item.key} number={index + 1} item={item} question={props.question} multi={props.multi} disabled={props.busy} />)}
      <OwnAnswer key={props.inline ? undefined : props.current} number={props.choices.length + 1} multi={props.multi} value={props.written}
        question={props.question} disabled={props.busy} field={props.field} dictation={props.dictation}
        onSend={props.onOwnSend} onChange={props.onOwnChange} onSubmit={props.onOwnSubmit} />
    </View>
    {props.step ? <View style={styles.foot}>
      <Button label={props.step.label} primary disabled={props.busy || !props.step.on} onPress={props.step.onPress} accessibilityLabel={props.step.accessibilityLabel} />
    </View> : null}
    {props.onDismiss ? <Tip text="Dismiss" style={styles.x}>
      <IconButton icon="close" label={props.onDismiss.label} size={14} disabled={props.busy} onPress={props.onDismiss.onPress} />
    </Tip> : null}
  </View>;
}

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
  const [chosen, setChosen] = useState<Choices>({});
  // What the person wrote for each question: a single choice's answer when not empty, or one more of several.
  const [other, setOther] = useState<Others>({});
  const [current, setCurrent] = useState(0);
  const [busy, setBusy] = useState(false);
  const field = useRef<TextInput>(null);
  /**
   * A question an agent ends its answer with, read as it wrote it: a line that ends in a question mark, or that starts
   * with `QUESTION:`, and two choices or more under it as a list, with nothing after them. `before` is what the answer
   * says above the question: why it is asked. Null for an answer that ends any other way, which is drawn as it was
   * written. The engine reads the same, for the channel's yellow dot.
   */
  const question = questions.at(current) ?? questions.at(0);
  const written = other[current] ?? '';
  const write = (index: number, text: string) => {
    setOther(others => ({...others, [index]: text}));
    if (!questions.at(index)?.multiSelect && text.trim()) setChosen(picked => ({...picked, [index]: []}));
  };
  const dictation = useFieldDictation({speech, text: written, setText: text => write(current, text), focus: () => field.current?.focus()});
  if (!question) return null;

  const atOnce = answersAtOnce(questions);
  const several = questions.length > 1;
  const answers = answersOf(questions, chosen, other);
  const firstQuestion = questions.at(0)?.question ?? question.question;
  const send = (picked: Choices, own: Others) => {
    if (busy || !ready(questions, picked, own)) return;
    // A single choice takes the place of what was written.
    dictation.stop();
    setBusy(true);
    onAnswer(asking.id, answersOf(questions, picked, own));
  };
  const dismiss = () => {
    if (busy) return;
    dictation.stop();
    setBusy(true);
    onDismiss(asking.id);
  };
  const show = (index: number) => {
    if (index === current) return;
    dictation.stop();
    setCurrent(index);
  };
  const pick = (label: string) => {
    if (busy) return;
    if (question.multiSelect) {
      const mine = chosen[current] ?? [];
      setChosen({...chosen, [current]: mine.includes(label) ? mine.filter(item => item !== label) : [...mine, label]});
      return;
    }
    dictation.stop();
    const picked = {...chosen, [current]: [label]};
    const own = without(other, current);
    setChosen(picked);
    setOther(own);
    if (atOnce) {
      send(picked, own);
      return;
    }
    const next = nextUnanswered(questions, picked, own, current);
    if (next !== null) show(next);
  };
  const submit = () => {
    const next = several ? nextUnanswered(questions, chosen, other, current) : null;
    if (next !== null && next !== current) show(next);
    else send(chosen, other);
  };
  const step = stepOf(questions.map(item => item.question in answers), current);
  const tabs = several ? questions.map((item, i) => ({
    label: item.header || `Question ${i + 1}`,
    accessibilityLabel: `${item.header || `Question ${i + 1}`}: ${item.question}`,
    done: item.question in answers,
  })) : undefined;
  const choices = question.options.map(o => ({
    key: o.label, label: o.label, description: o.description, selected: Boolean(chosen[current]?.includes(o.label)), onPress: () => pick(o.label),
  }));

  return <QuestionDeck tabs={tabs} header={question.header} current={current} onStep={show} question={question.question}
    choices={choices} multi={question.multiSelect} busy={busy} field={field} written={written} dictation={dictation}
    onOwnChange={text => { dictation.typed(text); write(current, text); }} onOwnSubmit={submit}
    onOwnSend={atOnce ? () => send(chosen, other) : undefined}
    step={atOnce ? undefined : {...step, accessibilityLabel: step.label === 'Next' ? 'Next unanswered question' : `Send answers: ${firstQuestion}`, onPress: submit}}
    onDismiss={{label: `Dismiss: ${firstQuestion}`, onPress: dismiss}} />;
});

/** Questions once answered, as the chat keeps them: each question with what was chosen or written for it. */
export const AnsweredQuestions = memo(function AnsweredQuestions({answered}: {answered: {question: string; answer: string}[]}) {
  const {colors} = useTheme();
  const styles = useStyles();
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

function nextMissing(length: number, merged: Partial<Record<number, string>>, from: number): number | null {
  for (let step = 1; step < length; step++) {
    const idx = (from + step) % length;
    if (!merged[idx]) return idx;
  }
  return null;
}

/**
 * Inline multi-question card rendered inside chat messages when any CLI (Antigravity, Codex, Grok, OpenCode, or Claude
 * in Markdown) asks one or more questions with options. Uses the exact same numbered-badge, Recommended-pill, and
 * arrow-stepped card UI as live tool questions, and collapses to a quiet answered summary once submitted.
 */
export const InlineQuestionCard = memo(function InlineQuestionCard({questions, answer, onChoose}: {
  questions: ParsedQuestion[]; answer: string | null; onChoose?: (reply: string) => void;
}) {
  const [picked, setPicked] = useState<Others>({});
  const [other, setOther] = useState<Others>({});
  const [current, setCurrent] = useState(0);
  const field = useRef<TextInput>(null);
  const several = questions.length > 1;

  if (answer !== null || !onChoose) {
    const matched = answer ? matchQuestionAnswers(answer, questions).answers : {};
    return <AnsweredQuestions answered={questions.map((item, index) => ({question: item.ask, answer: matched[index] ?? ''}))} />;
  }

  const q = questions.at(current) ?? questions.at(0);
  if (!q) return null;
  const written = other[current] ?? '';
  const merged: Record<number, string> = {};
  for (let i = 0; i < questions.length; i++) {
    const own = other[i]?.trim() ?? '';
    const value = own.length > 0 ? own : (picked[i]?.trim() ?? '');
    if (value) merged[i] = value;
  }
  const step = stepOf(questions.map((_, i) => Boolean(merged[i])), current);
  const advance = (nextMerged: Record<number, string>, submitIfDone: boolean) => {
    const next = nextMissing(questions.length, nextMerged, current);
    if (next !== null) setCurrent(next);
    else if (submitIfDone) {
      const reply = formatQuestionAnswers(questions, nextMerged);
      if (reply) onChoose(reply);
    }
  };
  const pickOption = (rawLabel: string) => {
    const clean = cleanLabel(rawLabel);
    if (!several) {
      onChoose(clean);
      return;
    }
    setPicked({...picked, [current]: clean});
    setOther(without(other, current));
    advance({...merged, [current]: clean}, false);
  };
  const writeOther = (text: string) => {
    setOther(prev => ({...prev, [current]: text}));
    if (text.trim()) setPicked(prev => (current in prev ? without(prev, current) : prev));
  };
  const submitOwn = () => {
    const val = written.trim();
    if (!val) return;
    if (!several) {
      onChoose(val);
      return;
    }
    const nextMerged = {...merged, [current]: val};
    advance(nextMerged, questions.every((_, i) => Boolean(nextMerged[i])));
  };
  const tabs = several ? questions.map((item, i) => ({
    label: `Question ${i + 1}`, accessibilityLabel: `Question ${i + 1}: ${item.ask}`, done: Boolean(merged[i]),
  })) : undefined;
  const choices = q.choices.map((o, index) => ({
    key: `${current}-${index}`, label: o.label, description: o.detail,
    selected: merged[current] === cleanLabel(o.label) && !written.trim(), onPress: () => pickOption(o.label),
  }));

  return <QuestionDeck inline tabs={tabs} current={current} onStep={setCurrent} question={q.ask}
    choices={choices} multi={false} busy={false} field={field} written={written}
    onOwnChange={writeOther} onOwnSubmit={submitOwn} onOwnSend={several ? undefined : submitOwn}
    step={several ? {...step, accessibilityLabel: step.label === 'Next' ? 'Next unanswered question' : 'Send answers', onPress: () => advance(merged, true)} : undefined} />;
});

const useStyles = themed(colors => StyleSheet.create({
  // Folded, it is as wide as its heading; open, as wide as its rows need.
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
