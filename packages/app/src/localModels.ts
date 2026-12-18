import type {DictationModel, LocalEngine, LocalModel, LocalModels, LocalSupport} from './protocol';

/** Sizes on disk and downloads count in thousands, as the computer's own file browser does; memory in 1024s. */
const GB = 1e9;
const MB = 1e6;
const GIB = 2 ** 30;

/** Each engine by the name it has on screen. */
export const ENGINE_NAMES: Record<LocalEngine, string> = {splash: 'Splash', llamacpp: 'llama.cpp', strata: 'Strata'};

/** A size as the page says it: "36 GB" from 10 GB up, "2.1 GB" under it, "142 MB" under 1 GB. */
export function sizeLabel(bytes: number): string {
  if (bytes >= 10 * GB) return `${Math.round(bytes / GB)} GB`;
  if (bytes >= GB) return `${(bytes / GB).toFixed(1)} GB`;
  return `${Math.max(1, Math.round(bytes / MB))} MB`;
}

/** How much of a download is here, in whole percent, never 100 until it is. */
export function percent(model: Pick<LocalModel, 'done' | 'total'>): number {
  if (model.total <= 0) return 0;
  return Math.max(0, Math.min(99, Math.floor((model.done / model.total) * 100)));
}

/** A context length as it is offered: "64K", "1M"; K is 1024 tokens. */
export function contextLabel(tokens: number): string {
  if (tokens >= 1_048_576 && tokens % 1_048_576 === 0) return `${tokens / 1_048_576}M`;
  if (tokens % 1024 === 0) return `${tokens / 1024}K`;
  return `${Math.round(tokens / 1024)}K`;
}

/** A KV cache precision as it is offered: "8-bit". */
export function kvLabel(bits: number): string {
  return `${bits}-bit`;
}

/** What this computer makes of a model with its settings: the mark beside its name, green when it is recommended
 * here, and for one that is not, the line that says what to expect of it. */
export type LocalVerdict = {recommended: boolean; label: string; note: string | null};

/**
 * Whether a model with its settings is recommended for this computer: one that runs where it runs fast, a Mac's
 * memory, or on Windows the graphics card with what the card has no room for of a model's experts in main memory.
 * One that runs slowly is not, and may not load; one too large is not downloaded. Null when this computer's memory
 * could not be told.
 */
export function verdict(model: Pick<LocalModel, 'fit'>, support: Pick<LocalSupport, 'engine' | 'memory'>): LocalVerdict | null {
  if (!support.memory) return null;
  const here = support.engine === 'splash' ? 'this Mac' : 'this computer';
  if (model.fit === 'good') return {recommended: true, label: 'Recommended', note: null};
  if (model.fit === 'slow') return {recommended: false, label: 'Not recommended', note: `It may run slowly on ${here}, or not load at all.`};
  return {recommended: false, label: 'Too large', note: `It needs more memory than ${here} has.`};
}

/** The memory a model needs with its settings, as its settings say it while they change: "Needs about 26 GB of
 * memory". Memory counts in 1024s, rounded up. */
export function needsWords(model: Pick<LocalModel, 'needs'>): string {
  return `Needs about ${Math.ceil(model.needs / GIB)} GB of memory`;
}

/** The local model in memory now, as a chat on it marks it: which it is, and whether a turn is using it. */
/** How fast a local model wrote, as said under its answer: "205 tok/s", and "8.4 tok/s" for a slow one. */
export function speedWords(speed: number): string {
  return `${speed < 10 ? Math.round(speed * 10) / 10 : Math.round(speed)} tok/s`;
}

export type LoadedLocal = Pick<LocalModel, 'id' | 'model' | 'name' | 'inUse'>;

/** The model in memory among those listed, or none: one is at a time. The same object as `before` when nothing of
 * it changed, so that what shows it is not drawn again as a download goes. */
export function loadedLocal(local: Pick<LocalModels, 'models'>, before: LoadedLocal | null = null): LoadedLocal | null {
  const found = local.models.find(model => model.loaded);
  if (!found) return null;
  if (before && before.id === found.id && before.model === found.model && before.name === found.name && before.inUse === found.inUse) return before;
  return {id: found.id, model: found.model, name: found.name, inUse: found.inUse};
}

/** Who wrote something, as far as telling which model it was. */
type Wrote = {author?: {provider: string; model: string} | null};

/**
 * The model in memory, when this chat is on it: one of its seats is, and it has written here. A channel can have the
 * model on its team without ever using it, as every channel that was left on the shared team has; its header then
 * says nothing of it. A DM is with its one model alone.
 */
export function loadedIn(loaded: LoadedLocal | null, chat: {direct: boolean; agents: {provider: string; model: string}[]; messages: Wrote[]; tasks: Wrote[]}): LoadedLocal | null {
  if (!loaded) return null;
  const on = (seat?: {provider: string; model: string} | null) => seat?.provider === 'opencode' && seat.model === loaded.model;
  if (!chat.agents.some(on)) return null;
  return chat.direct || chat.messages.some(({author}) => on(author)) || chat.tasks.some(({author}) => on(author)) ? loaded : null;
}

/** What a model's row offers at its right. */
export type LocalAction = 'download' | 'resume' | 'cancel' | 'delete' | null;

/** What a download, or a file being brought in, says at the right of its row. */
function doing(model: LocalModel): string {
  if (model.step === 'checking') return 'Checking…';
  if (model.step === 'importing') return `Importing… ${percent(model)}%`;
  return model.total > 0 ? `Downloading… ${percent(model)}%` : 'Downloading…';
}

/**
 * A model's row in words: what it says at the right while it downloads, the line under its name (a failure in the
 * danger colour, else what to expect of one that is not recommended), and its button. One that does not fit is not
 * downloaded; a file brought in that failed can be deleted.
 */
export function localRow(model: LocalModel, support: LocalSupport): {status: string | null; reason: string | null; danger: boolean; action: LocalAction} {
  const fit = verdict(model, support)?.note ?? null;
  if (model.state === 'downloading') return {status: doing(model), reason: fit, danger: false, action: 'cancel'};
  if (model.state === 'ready') return {status: null, reason: fit, danger: false, action: 'delete'};
  if (model.state === 'failed') {
    const reason = model.error ?? (model.imported ? 'It could not be brought in.' : 'The download failed.');
    if (model.imported) return {status: null, reason, danger: true, action: 'delete'};
    if (model.fit === 'none') return {status: null, reason: fit, danger: false, action: null};
    return {status: null, reason, danger: true, action: 'download'};
  }
  if (model.fit === 'none' && !model.imported) return {status: null, reason: fit, danger: false, action: null};
  return {status: null, reason: fit, danger: false, action: model.done > 0 ? 'resume' : 'download'};
}

/**
 * The engine's row in words: its name and version, what it says at the right while its makers are asked or it is
 * brought up to date, and its buttons: Update to the newest once that is later, else Check for updates, and after an
 * update the way back to the version Umbratic comes with.
 */
export function engineRow(local: Pick<LocalModels, 'support' | 'engine'>): {name: string; status: string | null; update: string | null; back: string | null; check: boolean} | null {
  const engine = local.engine;
  if (!engine || !local.support.engine) return null;
  const name = `${ENGINE_NAMES[local.support.engine]} ${engine.version}`;
  if (engine.updating) return {name, status: engine.total > 0 ? `Updating… ${percent(engine)}%` : 'Updating…', update: null, back: null, check: false};
  if (engine.checking) return {name, status: 'Checking…', update: null, back: null, check: false};
  const back = engine.version !== engine.tested ? `Use ${engine.tested} again` : null;
  if (engine.newer && engine.latest) return {name, status: null, update: `Update to ${engine.latest}`, back, check: false};
  return {name, status: engine.latest && !engine.error ? 'Up to date' : null, update: null, back, check: true};
}

/** Whether pressing Download asks first: only when nothing of the model is here yet. Resume, or trying again after a
 * failure, goes at once. */
export function asksFirst(model: LocalModel): boolean {
  return model.state === 'absent' && model.done === 0;
}

/** What the dialog before a download says: its size, and the engine's when the engine comes with it. A model brought
 * in downloads only what runs it: the engine, or on a Mac its draft model. One that is not recommended here says what
 * to expect of it, as its row does, before any of it is fetched. */
export function downloadConfirm(model: LocalModel, local: Pick<LocalModels, 'support' | 'engineReady' | 'engineSize'>): {title: string; body: string} {
  const engine = local.support.engine ? ENGINE_NAMES[local.support.engine] : null;
  const note = verdict(model, local.support)?.note;
  const warned = (body: string) => (note ? `${body} ${note}` : body);
  if (model.imported) {
    const body = !local.engineReady && engine
      ? `OpenCode runs it on this computer with ${engine}, a ${sizeLabel(local.engineSize)} download.`
      : 'Splash runs it with a small draft model of its family, a download from Hugging Face.';
    return {title: `Download what ${model.name} needs?`, body: warned(body)};
  }
  // Strata fetches the engine for the graphics card beside its own files, of a size its makers' feed says per card.
  const engineDownload = local.support.engine === 'strata' ? 'up to 2 GB for Strata and the engine for your graphics card' : `${sizeLabel(local.engineSize)} for ${engine}`;
  const body = !local.engineReady && engine
    ? `OpenCode runs it on this computer with ${engine}. It is a ${sizeLabel(model.size)} download, and ${engineDownload}.`
    : `OpenCode runs it on this computer. It is a ${sizeLabel(model.size)} download.`;
  return {title: `Download ${model.name}?`, body: warned(body)};
}

/** Whether Delete asks first: always, but for a file that never came into the folder, which only leaves the list. */
export function deleteAsksFirst(model: LocalModel): boolean {
  return !(model.imported && model.state === 'failed' && model.done === 0);
}

/** What the dialog before deleting a model says: how much room it gives back, and for a file brought in, that the
 * file goes. */
export function deleteConfirm(model: LocalModel): {title: string; body: string} {
  return {
    title: `Delete ${model.name}?`,
    body: model.imported ? `Its file leaves the models folder, which frees ${sizeLabel(model.size)}.` : `This frees ${sizeLabel(model.size)} on this computer.`,
  };
}

/** Settings › Dictate with Cohere Transcribe: whether its switch is on, and what the row says under its name. The
 * switch is on from the moment the model is asked for, while it still downloads; a download that failed turns it off
 * and says why. */
export function dictationRow(model: DictationModel): {on: boolean; caption: string; danger: boolean} {
  const what = 'Writes what you say on this computer, in place of the system\u2019s dictation.';
  if (model.state === 'downloading') return {on: true, caption: `Downloading\u2026 ${percent(model)}%`, danger: false};
  if (model.state === 'ready') return {on: true, caption: what, danger: false};
  if (model.state === 'failed' && model.error) return {on: false, caption: model.error, danger: true};
  return {on: false, caption: `${what} A ${sizeLabel(model.size)} download.`, danger: false};
}
