import type {EngineLink} from './engine';
import type {Step} from './protocol';
import {remember} from './chatLog';

export type LogTarget = {channelId: string; runId: string; handle: string};
export type StepPage = {steps: Step[]; hasMore: boolean};

const MOST_LOGS = 48;
const keyOf = (log: LogTarget) => `${log.channelId}:${log.runId}:${log.handle}`;

/** The agents' logs as last read, kept current by `step` events, and which of them this window hears. */
export class StepLogs {
  private readonly pages = new Map<string, StepPage>();
  private readonly asked = new Map<string, Promise<Step[]>>();
  /** The logs on screen: the chat and the panel can show one at once. */
  private readonly watched: LogTarget[] = [];
  private telling = false;

  constructor(private readonly link: EngineLink) {}

  keep(log: LogTarget, page: StepPage) { remember(this.pages, keyOf(log), {...page, steps: [...page.steps]}, MOST_LOGS); }

  kept(log: LogTarget): StepPage | null {
    const page = this.pages.get(keyOf(log));
    if (!page) return null;
    this.keep(log, page);
    return page;
  }

  hear(step: Step) {
    const steps = this.pages.get(keyOf(step))?.steps;
    if (!steps || steps.some(known => known.id === step.id)) return;
    steps.push(step);
    steps.sort((a, b) => a.id - b.id);
  }

  /** A page of a log; two views that ask for the same one at once share the answer. */
  load(log: LogTarget, page: {limit?: number; beforeId?: number}): Promise<Step[]> {
    const key = `${keyOf(log)}:${page.limit ?? ''}:${page.beforeId ?? ''}`;
    const asked = this.asked.get(key) ?? this.link.call('steps', {...log, ...page}).finally(() => this.asked.delete(key));
    this.asked.set(key, asked);
    return asked;
  }

  /** Has the engine send one log's steps as they come, until what this returns is called. */
  watch(log: LogTarget): () => void {
    this.watched.push(log);
    this.tellSoon();
    return () => {
      const at = this.watched.indexOf(log);
      if (at < 0) return;
      this.watched.splice(at, 1);
      this.tellSoon();
    };
  }

  /** The link is new, or missed events: nothing kept can be trusted, and the engine has to hear again what is watched. */
  restart() {
    this.pages.clear();
    this.asked.clear();
    this.tell();
  }

  /** Once for all the logs that come and go in one draw. */
  private tellSoon() {
    if (this.telling) return;
    this.telling = true;
    queueMicrotask(() => { this.telling = false; this.tell(); });
  }

  private tell() {
    const targets = [...new Map(this.watched.map(log => [keyOf(log), log])).values()];
    this.link.call('steps.watch', {targets}).catch(() => undefined);
  }
}
