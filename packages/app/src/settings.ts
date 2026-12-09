import type {LandingMode, ReviewCadence, Settings, Team, Workstream} from './protocol';
import {teamMode} from './team';

export const REVIEW_CADENCES: {id: ReviewCadence; label: string; means: string}[] = [
  {id: 'completion', label: 'Completion', means: 'The reviewer checks the combined diff once before the lead answers when files change.'},
  {id: 'perWorker', label: 'Per worker', means: 'The reviewer checks each worker task before merging its changes.'},
  {id: 'off', label: 'Off', means: 'Skip automatic code review.'},
];

export const LANDING_MODES: {id: LandingMode; label: string; means: string}[] = [
  {id: 'ask', label: 'Ask', means: 'Ask where changed files should go once the team finishes.'},
  {id: 'applyLocal', label: 'Apply', means: 'Apply finished changes to your project folder automatically.'},
  {id: 'applyAndPush', label: 'Apply & upload', means: 'Apply finished changes locally and upload them to the connected remote.'},
];

export function parseCopyIgnored(raw: string): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const part of raw.split(/[,\n]/)) {
    const trimmed = part.trim();
    if (!trimmed || seen.has(trimmed)) continue;
    seen.add(trimmed);
    out.push(trimmed);
  }
  return out;
}

export function formatCopyIgnored(list: string[]): string {
  return list.join(', ');
}

export function effectiveIsolation(workstream: Pick<Workstream, 'isolated'>, settings: Pick<Settings, 'worktrees'>): boolean {
  return workstream.isolated ?? settings.worktrees;
}

export function isolationOverride(next: boolean, defaultIsolated: boolean): boolean | null {
  return next === defaultIsolated ? null : next;
}

export function showContextRing(
  settings: Pick<Settings, 'expert' | 'showContext'>,
  team?: Pick<Team, 'auto' | 'mode'> | null,
): boolean {
  if (team && teamMode(team) === 'direct') return true;
  return settings.expert && settings.showContext;
}

export function teamEditorCapabilities(
  expert: boolean,
  team: Pick<Team, 'auto' | 'mode'>,
): {showModeSwitch: boolean; showAccess: boolean; showIsolation: boolean} {
  return {
    showModeSwitch: expert || teamMode(team) !== 'auto',
    showAccess: expert,
    showIsolation: expert,
  };
}
