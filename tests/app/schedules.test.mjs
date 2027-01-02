import assert from 'node:assert/strict';
import test from 'node:test';
import {automationRun, byNextRun, deletingWords, formSchedule, nextRunWords, queuedMessagePreview, readTime, scheduledBy, scheduledLine, scheduleForm, scheduleWords, timeWords, withDay, withWindow} from '../../packages/app/src/schedules.ts';
import {automationRunnerLabel} from '../../packages/app/src/team.ts';

// Local times, so the words are the same in any time zone the tests run in. Tuesday 15 December 2026, 10:00.
const at = (month, day, hours, minutes = 0, year = 2026) => new Date(year, month - 1, day, hours, minutes).getTime();
const NOW = at(12, 15, 10);

test('the editors switch days and a window', () => {
  const form = scheduleForm({kind: 'weekly', days: ['fri'], time: '09:00'}, NOW);
  assert.deepEqual(withDay(form, 'mon'), {days: ['fri', 'mon']});
  assert.deepEqual(withDay(form, 'fri'), {days: []});
  assert.deepEqual(withWindow({...form, until: '9:00 AM'}), {window: true, until: '10:00 AM'});
  assert.deepEqual(withWindow({...form, until: '11:30 AM'}), {window: true, until: '11:30 AM'});
  assert.deepEqual(withWindow({...form, window: true}), {window: false});
});

test('a schedule is said in words', () => {
  assert.equal(scheduleWords({kind: 'weekly', days: ['fri'], time: '09:00'}), 'Fridays at 9:00 AM');
  assert.equal(scheduleWords({kind: 'weekly', days: ['mon', 'wed'], time: '13:05'}), 'Mondays and Wednesdays at 1:05 PM');
  assert.equal(scheduleWords({kind: 'weekly', days: ['mon', 'wed', 'fri'], time: '09:00'}), 'Mondays, Wednesdays and Fridays at 9:00 AM');
  assert.equal(scheduleWords({kind: 'weekly', days: ['mon', 'tue', 'wed', 'thu', 'fri'], time: '00:15'}), 'Weekdays at 12:15 AM');
  assert.equal(scheduleWords({kind: 'weekly', days: ['sat', 'sun'], time: '12:00'}), 'Weekends at 12:00 PM');
  assert.equal(scheduleWords({kind: 'daily', time: '08:30'}), 'Every day at 8:30 AM');
  assert.equal(scheduleWords({kind: 'daily', time: '07:00', until: '08:00'}), 'Every day between 7:00 and 8:00 AM');
  assert.equal(scheduleWords({kind: 'weekly', days: ['fri'], time: '11:30', until: '13:00'}), 'Fridays between 11:30 AM and 1:00 PM');
  assert.equal(scheduleWords({kind: 'daily', time: '23:00', until: '01:00'}), 'Every day between 11:00 PM and 1:00 AM');
  assert.equal(scheduleWords({kind: 'every', minutes: 120}), 'Every 2 hours');
  assert.equal(scheduleWords({kind: 'every', minutes: 60}), 'Every hour');
  assert.equal(scheduleWords({kind: 'every', minutes: 90}), 'Every 90 minutes');
  assert.equal(scheduleWords({kind: 'once', at: at(12, 19, 15)}), 'Once, Dec 19 at 3:00 PM');
  assert.equal(scheduleWords({kind: 'once', at: at(12, 19, 15), until: at(12, 19, 16)}), 'Once, Dec 19 between 3:00 and 4:00 PM');
  assert.equal(timeWords('23:59'), '11:59 PM');
});

test('a card says when it runs next, or that it is paused', () => {
  assert.equal(nextRunWords({nextRun: at(12, 18, 9), paused: false}, NOW), 'Next: Fri 9:00 AM');
  assert.equal(nextRunWords({nextRun: at(12, 15, 15), paused: false}, NOW), 'Next: Today 3:00 PM');
  assert.equal(nextRunWords({nextRun: at(12, 21, 9), paused: false}, NOW), 'Next: Mon 9:00 AM');
  assert.equal(nextRunWords({nextRun: at(12, 22, 9), paused: false}, NOW), 'Next: Dec 22 9:00 AM');
  assert.equal(nextRunWords({nextRun: at(12, 18, 9), paused: true}, NOW), 'Paused');
});

test('the editor reads what is typed back into a schedule', () => {
  for (const [typed, kept] of [['9:00 AM', '09:00'], ['9am', '09:00'], ['12:15 am', '00:15'], ['5:30 PM', '17:30'], ['17:30', '17:30'], ['0:05', '00:05']]) {
    assert.equal(readTime(typed), kept, typed);
  }
  for (const typed of ['9', '25:00', '13:00 PM', '9:60', 'noon', '']) assert.equal(readTime(typed), null, typed);

  const weekly = {kind: 'weekly', days: ['fri'], time: '09:00'};
  assert.deepEqual(formSchedule(scheduleForm(weekly, NOW), NOW), weekly);
  assert.deepEqual(formSchedule({...scheduleForm(weekly, NOW), days: ['sun', 'mon']}, NOW), {kind: 'weekly', days: ['mon', 'sun'], time: '09:00'});
  assert.equal(formSchedule({...scheduleForm(weekly, NOW), days: []}, NOW), 'Pick at least one day.');
  assert.equal(formSchedule({...scheduleForm(weekly, NOW), time: 'soon'}, NOW), 'Write the time as 9:00 AM.');
  assert.deepEqual(formSchedule({...scheduleForm(weekly, NOW), kind: 'daily', time: '8:30 AM'}, NOW), {kind: 'daily', time: '08:30'});
  assert.deepEqual(formSchedule({...scheduleForm({kind: 'every', minutes: 180}, NOW), kind: 'every'}, NOW), {kind: 'every', minutes: 180});
  assert.equal(scheduleForm({kind: 'every', minutes: 180}, NOW).hours, '3');
  assert.equal(formSchedule({...scheduleForm(weekly, NOW), kind: 'every', hours: '0.5'}, NOW), 'Run it every hour at the most often.');

  // A one-time run's day is the next such date: Dec 19 this year, Jan 8 the next.
  const once = {...scheduleForm({kind: 'once', at: at(12, 19, 15)}, NOW)};
  assert.deepEqual([once.date, once.time], ['Dec 19', '3:00 PM']);
  assert.deepEqual(formSchedule(once, NOW), {kind: 'once', at: at(12, 19, 15)});
  assert.deepEqual(formSchedule({...once, date: 'Jan 8'}, NOW), {kind: 'once', at: at(1, 8, 15, 0, 2027)});
  assert.deepEqual(formSchedule({...once, date: '2026-12-20', time: '7:00'}, NOW), {kind: 'once', at: at(12, 20, 7)});
  assert.equal(formSchedule({...once, date: 'Dec 15', time: '9:00 AM'}, NOW), 'That time has passed.');
  assert.equal(formSchedule({...once, date: 'someday'}, NOW), 'Write the day as Dec 19.');

  // Windowed schedules open as between, round-trip, drop equal ends, and reject bad end times with the same message.
  const dailyWindow = {kind: 'daily', time: '07:00', until: '08:00'};
  const dailyWindowForm = scheduleForm(dailyWindow, NOW);
  assert.deepEqual([dailyWindowForm.window, dailyWindowForm.time, dailyWindowForm.until], [true, '7:00 AM', '8:00 AM']);
  assert.deepEqual(formSchedule(dailyWindowForm, NOW), dailyWindow);
  assert.deepEqual(formSchedule({...dailyWindowForm, until: '7:00 AM'}, NOW), {kind: 'daily', time: '07:00'});
  assert.equal(formSchedule({...dailyWindowForm, until: 'later'}, NOW), 'Write the time as 9:00 AM.');

  const weeklyWindow = {kind: 'weekly', days: ['fri'], time: '11:30', until: '13:00'};
  assert.deepEqual(formSchedule(scheduleForm(weeklyWindow, NOW), NOW), weeklyWindow);

  const onceWindow = {kind: 'once', at: at(12, 19, 15), until: at(12, 19, 16)};
  const onceWindowForm = scheduleForm(onceWindow, NOW);
  assert.deepEqual([onceWindowForm.window, onceWindowForm.time, onceWindowForm.until], [true, '3:00 PM', '4:00 PM']);
  assert.deepEqual(formSchedule(onceWindowForm, NOW), onceWindow);
  // Once window already started at 9:30 AM is still valid while `until` (10:30 AM) is ahead of NOW (10:00 AM).
  assert.deepEqual(
    formSchedule({...onceWindowForm, date: 'Dec 15', time: '9:30 AM', until: '10:30 AM'}, NOW),
    {kind: 'once', at: at(12, 15, 9, 30), until: at(12, 15, 10, 30)},
  );
  // Once window crossing midnight lands on the next day.
  assert.deepEqual(
    formSchedule({...onceWindowForm, date: 'Dec 19', time: '11:00 PM', until: '1:00 AM'}, NOW),
    {kind: 'once', at: at(12, 19, 23), until: at(12, 20, 1)},
  );
});

test('an automation’s run is read from its message, and the Board puts the soonest first', () => {
  const body = JSON.stringify({id: 'a1', title: 'Weekly update', prompt: 'Draft it.', skills: ['weekly-update']});
  assert.deepEqual(automationRun({kind: 'automation', body}), {id: 'a1', title: 'Weekly update', prompt: 'Draft it.', skills: ['weekly-update'], model: null});
  const withModel = JSON.stringify({id: 'a2', title: 'Check', prompt: 'Go.', skills: [], model: {provider: 'claude', model: 'claude-sonnet-4-5', effort: 'high'}});
  assert.deepEqual(automationRun({kind: 'automation', body: withModel})?.model, {provider: 'claude', model: 'claude-sonnet-4-5', effort: 'high'});
  assert.equal(automationRun({kind: 'message', body}), null);
  assert.equal(automationRun({kind: 'automation', body: 'not json'}).title, 'Automation');
  const automation = (id, nextRun, paused = false) => ({id, nextRun, paused, createdAt: 0});
  assert.deepEqual(byNextRun([automation('a', 3), automation('b', 1, true), automation('c', 2)]).map(item => item.id), ['c', 'a', 'b']);
});

test('automationRunnerLabel returns Team or the model name with effort', () => {
  const providers = [{id: 'claude', name: 'Claude', models: [{id: 'claude-sonnet-4-5', label: 'Sonnet 4.5', efforts: ['low', 'medium', 'high'], fast: false, default: true, local: false}]}];
  assert.equal(automationRunnerLabel(null, providers), 'Team');
  assert.equal(automationRunnerLabel(undefined, providers), 'Team');
  assert.equal(automationRunnerLabel({provider: 'claude', model: 'claude-sonnet-4-5', effort: 'default', fast: false}, providers), 'Claude Sonnet 4.5');
  assert.equal(automationRunnerLabel({provider: 'claude', model: 'claude-sonnet-4-5', effort: 'high', fast: false}, providers), 'Claude Sonnet 4.5 · High');
});

test('the line saying the lead made an automation names it and when it runs, and only its title once it is gone', () => {
  const made = scheduledBy({kind: 'scheduled', body: '{"id":"a1","title":"Weekly update"}'});
  assert.deepEqual(made, {id: 'a1', title: 'Weekly update'});
  assert.equal(scheduledBy({kind: 'message', body: '{}'}), null);
  const automation = {id: 'a1', channelId: 'c', title: 'Weekly update', prompt: 'Write it.', skills: [], schedule: {kind: 'weekly', days: ['fri'], time: '19:00'},
    nextRun: NOW, lastRun: null, paused: false, createdAt: NOW};
  assert.equal(scheduledLine(made.title, automation), 'Scheduled Weekly update · Fridays at 7:00 PM');
  assert.equal(scheduledLine(made.title, undefined), 'Scheduled Weekly update');
});

test('queuedMessagePreview shows automation titles read-only and user messages editable', () => {
  const autoBody = JSON.stringify({id: 'a1', title: 'Daily feedback brief', prompt: 'Summarize feedback.', skills: []});
  assert.deepEqual(queuedMessagePreview('m1', {kind: 'automation', body: autoBody, images: []}), {
    id: 'm1', preview: 'Daily feedback brief', readOnly: true,
  });
  assert.deepEqual(queuedMessagePreview('m2', {kind: 'message', body: '  Fix the\n  header  ', images: []}), {
    id: 'm2', preview: 'Fix the header',
  });
  assert.deepEqual(queuedMessagePreview('m3', {kind: 'message', body: '', images: ['a.png']}), {
    id: 'm3', preview: 'Image',
  });
  assert.deepEqual(queuedMessagePreview('m4', {kind: 'message', body: ' ', images: ['a.png', 'b.png']}), {
    id: 'm4', preview: '2 images',
  });
  assert.deepEqual(queuedMessagePreview('m5', undefined), {id: 'm5', preview: ''});
});

test('deleting an automation says which skills go with it', () => {
  const first = {id: 'a', skills: ['own', 'shared', 'gone']};
  const all = [first, {id: 'b', skills: ['shared']}];
  const saved = [{name: 'own'}, {name: 'shared'}];
  assert.equal(deletingWords(first, all, saved), 'It will no longer run. Its skill own will be deleted too.');
  assert.equal(deletingWords(all[1], all, saved), 'It will no longer run.');
  assert.equal(deletingWords(first, [first], saved), 'It will no longer run. Its skills own, shared will be deleted too.');
});
