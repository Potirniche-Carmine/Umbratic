import type {Landing, LandingAction} from './protocol';

export type LandingOption = {
  action?: LandingAction;
  label: string;
  detail: string;
  recommended?: boolean;
  taken?: boolean;
};

export type LandingView = {
  heading: string | null;
  summary: string;
  error: string | null;
  options: LandingOption[];
  /** Whether the card asks, so the person may answer in their own words instead: what they write goes to the lead. */
  other: boolean;
};

export function formatDiffSummary(filesChanged: number, insertions: number, deletions: number): string {
  const filePart = `${filesChanged} ${filesChanged === 1 ? 'file' : 'files'}`;
  const counts: string[] = [];
  if (insertions > 0) counts.push(`+${insertions}`);
  if (deletions > 0) counts.push(`\u2212${deletions}`);
  return counts.length > 0 ? `${filePart} \u00b7 ${counts.join(' ')}` : filePart;
}

export function landingView(landing: Landing): LandingView {
  const summary = formatDiffSummary(landing.filesChanged, landing.insertions, landing.deletions);
  const host = landing.remoteLabel ?? 'online';

  switch (landing.status) {
    case 'ready': {
      const options: LandingOption[] = [
        {
          action: 'apply',
          label: 'Apply to your folder',
          detail: `Update ${landing.baseBranch} in your project folder`,
          recommended: true,
        },
      ];
      if (landing.remoteLabel) {
        options.push({
          action: 'applyAndPush',
          label: 'Apply and upload',
          detail: `Update ${landing.baseBranch} and upload to ${landing.remoteLabel}`,
        });
      }
      options.push({
        action: 'keep',
        label: 'Keep separate',
        detail: `Leave your project folder unchanged on branch ${landing.branch}`,
      });
      return {heading: 'Where should these changes go?', summary, error: landing.error, options, other: true};
    }

    case 'appliedLocal': {
      const options: LandingOption[] = [
        {
          label: 'Apply to your folder',
          detail: `Updated ${landing.baseBranch} in your project folder`,
          taken: true,
        },
      ];
      if (landing.remoteLabel) {
        options.push({
          action: 'push',
          label: `Upload to ${landing.remoteLabel}`,
          detail: `Upload ${landing.baseBranch} to ${landing.remoteLabel}`,
        });
      }
      return {heading: null, summary, error: null, options, other: false};
    }

    case 'appliedPushed':
      return {
        heading: null,
        summary,
        error: null,
        other: false,
        options: [
          {
            label: 'Applied and uploaded',
            detail: `Updated ${landing.baseBranch} and uploaded to ${host}`,
            taken: true,
          },
        ],
      };

    case 'branchPushed':
      return {
        heading: null,
        summary,
        error: null,
        other: false,
        options: [
          {
            label: 'Uploaded separate branch',
            detail: `Uploaded ${landing.branch} to ${host}`,
            taken: true,
          },
        ],
      };

    case 'keptSeparate': {
      const options: LandingOption[] = [
        {
          label: 'Keep separate',
          detail: `Saved on branch ${landing.branch}`,
          taken: true,
        },
        {
          action: 'apply',
          label: 'Apply to your folder',
          detail: `Update ${landing.baseBranch} in your project folder`,
        },
      ];
      if (landing.remoteLabel) {
        options.push({
          action: 'pushBranch',
          label: 'Upload separate branch',
          detail: `Upload ${landing.branch} to ${landing.remoteLabel}`,
        });
      }
      return {heading: null, summary, error: null, options, other: false};
    }

    case 'conflict': {
      const localFolderIssue = /unsaved changes|not on a branch|local files/i.test(landing.error ?? '');
      const options: LandingOption[] = localFolderIssue
        ? [
            {
              action: 'apply',
              label: 'Try apply again',
              detail: `Update ${landing.baseBranch} in your project folder`,
              recommended: true,
            },
            {
              action: 'keep',
              label: 'Keep separate',
              detail: `Leave your project folder unchanged on branch ${landing.branch}`,
            },
          ]
        : [
            {
              action: 'resolveConflicts',
              label: 'Have team resolve conflicts',
              detail: `Update changes to match ${landing.baseBranch}`,
              recommended: true,
            },
            {
              action: 'apply',
              label: 'Try apply again',
              detail: `Update ${landing.baseBranch} in your project folder`,
            },
            {
              action: 'keep',
              label: 'Keep separate',
              detail: `Leave your project folder unchanged on branch ${landing.branch}`,
            },
          ];
      return {heading: null, summary, error: landing.error, options, other: true};
    }

    case 'pushBlocked':
      return {
        heading: null,
        summary,
        error: landing.error,
        other: true,
        options: [
          {
            action: 'pushBranch',
            label: 'Upload on separate branch',
            detail: `Upload ${landing.branch} to ${host}`,
            recommended: true,
          },
          {
            action: 'push',
            label: 'Try upload again',
            detail: `Upload ${landing.baseBranch} to ${host}`,
          },
          {
            action: 'keep',
            label: 'Keep local',
            detail: `Keep changes applied to ${landing.baseBranch} on this computer`,
          },
        ],
      };
  }
}
