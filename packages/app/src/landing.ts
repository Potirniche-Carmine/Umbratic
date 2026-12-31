import type {Landing, LandingAction} from './protocol';

export type LandingOption = {
  action?: LandingAction; label: string; detail: string; recommended?: boolean; taken?: boolean;
};

export type LandingView = {
  heading: string | null; summary: string; error: string | null; options: LandingOption[]; other: boolean;
};

export function formatDiffSummary(filesChanged: number, insertions: number, deletions: number): string {
  const filePart = `${filesChanged} ${filesChanged === 1 ? 'file' : 'files'}`;
  const counts: string[] = [];
  if (insertions > 0) counts.push(`+${insertions}`);
  if (deletions > 0) counts.push(`\u2212${deletions}`);
  return counts.length > 0 ? `${filePart} \u00b7 ${counts.join(' ')}` : filePart;
}

function applyOption(baseBranch: string, label = 'Apply to your folder', recommended = false): LandingOption {
  return {action: 'apply', label, detail: `Update ${baseBranch} in your project folder`, ...(recommended ? {recommended: true} : {})};
}

function conflictOptions(landing: Landing, keepOpt: LandingOption): LandingOption[] {
  const {baseBranch, error} = landing;
  if (/unsaved changes|not on a branch|local files/i.test(error ?? '')) return [applyOption(baseBranch, 'Try apply again', true), keepOpt];
  return [
    {action: 'resolveConflicts', label: 'Have team resolve conflicts', detail: `Update changes to match ${baseBranch}`, recommended: true},
    applyOption(baseBranch, 'Try apply again'),
    keepOpt,
  ];
}

export function landingView(landing: Landing): LandingView {
  const summary = formatDiffSummary(landing.filesChanged, landing.insertions, landing.deletions);
  const {baseBranch, branch, remoteLabel, error} = landing;
  const host = remoteLabel ?? 'online';
  const keepOpt: LandingOption = {action: 'keep', label: 'Keep separate', detail: `Leave your project folder unchanged on branch ${branch}`};

  switch (landing.status) {
    case 'ready':
      return {
        heading: 'Where should these changes go?', summary, error, other: true,
        options: [
          applyOption(baseBranch, 'Apply to your folder', true),
          ...(remoteLabel ? [{action: 'applyAndPush' as const, label: 'Apply and upload', detail: `Update ${baseBranch} and upload to ${remoteLabel}`}] : []),
          keepOpt,
        ],
      };
    case 'appliedLocal':
      return {
        heading: null, summary, error: null, other: false,
        options: [
          {label: 'Apply to your folder', detail: `Updated ${baseBranch} in your project folder`, taken: true},
          ...(remoteLabel ? [{action: 'push' as const, label: `Upload to ${remoteLabel}`, detail: `Upload ${baseBranch} to ${remoteLabel}`}] : []),
        ],
      };
    case 'appliedPushed':
      return {heading: null, summary, error: null, other: false, options: [{label: 'Applied and uploaded',
        detail: `Updated ${baseBranch} and uploaded to ${host}`, taken: true}]};
    case 'branchPushed':
      return {heading: null, summary, error: null, other: false, options: [{label: 'Uploaded separate branch', detail: `Uploaded ${branch} to ${host}`,
        taken: true}]};
    case 'keptSeparate':
      return {
        heading: null, summary, error: null, other: false,
        options: [
          {label: 'Keep separate', detail: `Saved on branch ${branch}`, taken: true},
          applyOption(baseBranch),
          ...(remoteLabel ? [{action: 'pushBranch' as const, label: 'Upload separate branch', detail: `Upload ${branch} to ${remoteLabel}`}] : []),
        ],
      };
    case 'conflict':
      return {heading: null, summary, error, other: true, options: conflictOptions(landing, keepOpt)};
    case 'pushBlocked':
      return {
        heading: null, summary, error, other: true,
        options: [
          {action: 'pushBranch', label: 'Upload on separate branch', detail: `Upload ${branch} to ${host}`, recommended: true},
          {action: 'push', label: 'Try upload again', detail: `Upload ${baseBranch} to ${host}`},
          {action: 'keep', label: 'Keep local', detail: `Keep changes applied to ${baseBranch} on this computer`},
        ],
      };
  }
}
