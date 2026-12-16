import type {Channel, GitState, LandingStatus} from './protocol';

/** A button over the message box: what it says, what its tip says, and what a click sends the model as the person's message. */
export type GitAction = {label: string; tip: string; message: string};

/** What of a chat decides whether the buttons may show. */
export type GitChat = Pick<Channel, 'folder' | 'working' | 'pausedUntil' | 'waiting' | 'landing' | 'repliedAt'>;

/** A landing card that asks already offers applying and pushing. */
const ASKING: LandingStatus[] = ['ready', 'conflict', 'pushBlocked'];

/** Whether a chat could show the buttons now: it has a folder of the person's, its model has replied in it and is
 * neither working nor paused, nothing waits on the person's answer, and no landing card asks. A chat nothing was done
 * in yet has nothing of its own to commit, whatever its folder holds. Its git state is asked for only then. */
export function gitActionsReady(chat: GitChat): boolean {
  return !!chat.folder && chat.repliedAt != null && !chat.working && !chat.pausedUntil && chat.waiting !== 'question'
    && !(chat.landing && ASKING.includes(chat.landing.status));
}

/** The buttons that apply to a chat on the branch `git` describes, in the order shown. */
export function gitActions(git: GitState | null, chat: GitChat): GitAction[] {
  if (!git || !gitActionsReady(chat) || !git.remote) return [];
  const {branch, base} = git;
  const actions: GitAction[] = [];
  if (git.dirty || git.ahead > 0) {
    actions.push({
      label: 'Commit and push',
      tip: git.dirty ? `Commits your changes and pushes ${branch}` : `Pushes the commits on ${branch}`,
      message: `Commit any uncommitted changes on \`${branch}\` and push \`${branch}\`.`,
    });
  }
  if (base && git.unmerged > 0) {
    actions.push({
      label: 'Create PR',
      tip: `Opens a pull request from ${branch} into ${base}`,
      message: `Push \`${branch}\` if needed, then create a pull request from \`${branch}\` into \`${base}\`.`,
    });
    actions.push({
      label: 'Merge and push',
      tip: `Merges ${branch} into ${base} and pushes ${base}`,
      message: `Merge \`${branch}\` into \`${base}\` and push \`${base}\`.`,
    });
  }
  return actions;
}
