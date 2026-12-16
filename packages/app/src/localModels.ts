import type {LocalEngine, LocalModel, LocalModels} from './protocol';

/** Sizes on disk and downloads count in thousands, as the computer's own file browser does; memory in 1024s. */
const GB = 1e9;
const MB = 1e6;
const GIB = 2 ** 30;

/** Each engine by the name it has on screen. */
export const ENGINE_NAMES: Record<LocalEngine, string> = {splash: 'Splash', llamacpp: 'llama.cpp'};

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

/** What a model's row offers at its right. */
export type LocalAction = 'download' | 'resume' | 'cancel' | 'delete' | null;

/**
 * A model's row in words: what it says at the right while it downloads, the line under its name (a failure in the
 * danger colour, or why this computer cannot run it), and its button.
 */
export function localRow(model: LocalModel): {status: string | null; reason: string | null; danger: boolean; action: LocalAction} {
  if (model.state === 'downloading') {
    return {status: model.step === 'checking' ? 'Checking…' : `Downloading… ${percent(model)}%`, reason: null, danger: false, action: 'cancel'};
  }
  if (model.state === 'ready') return {status: null, reason: null, danger: false, action: 'delete'};
  if (!model.fits) return {status: null, reason: `Needs ${Math.round(model.memory / GIB)} GB of memory`, danger: false, action: null};
  if (model.state === 'failed') return {status: null, reason: model.error ?? 'The download failed.', danger: true, action: 'download'};
  return {status: null, reason: null, danger: false, action: model.done > 0 ? 'resume' : 'download'};
}

/** Whether pressing Download asks first: only when nothing of the model is here yet. Resume, or trying again after a
 * failure, goes at once. */
export function asksFirst(model: LocalModel): boolean {
  return model.state === 'absent' && model.done === 0;
}

/** What the dialog before a download says: its size, and the engine's when the engine comes with it. */
export function downloadConfirm(model: LocalModel, local: Pick<LocalModels, 'support' | 'engineReady' | 'engineSize'>): {title: string; body: string} {
  const engine = local.support.engine ? ENGINE_NAMES[local.support.engine] : null;
  const body = !local.engineReady && engine
    ? `OpenCode runs it on this computer with ${engine}. It is a ${sizeLabel(model.size)} download, and ${sizeLabel(local.engineSize)} for ${engine}.`
    : `OpenCode runs it on this computer. It is a ${sizeLabel(model.size)} download.`;
  return {title: `Download ${model.name}?`, body};
}

/** What the dialog before deleting a model says: how much room it gives back. */
export function deleteConfirm(model: LocalModel): {title: string; body: string} {
  return {title: `Delete ${model.name}?`, body: `This frees ${sizeLabel(model.size)} on this computer.`};
}
