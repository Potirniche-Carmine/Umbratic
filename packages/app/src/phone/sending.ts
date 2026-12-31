/** A phone's dictation as it goes to the computer: what the microphone heard is sent in pieces while it records
 * (`dictation.feed`), and each piece is answered with the words written so far. */
import type {Dictated} from '../protocol';

/** The most of the sound sent at once, as base64: a multiple of 8, so a piece holds whole 16-bit samples. A piece is
 * this long only when the link was slow and the sound waited. */
export const MOST_SENT = 1 << 20;

/** `audio` in pieces no longer than `most`, each of whole samples. */
export function pieces(audio: string, most = MOST_SENT): string[] {
  const out: string[] = [];
  for (let at = 0; at < audio.length; at += most) out.push(audio.slice(at, at + most));
  return out.length ? out : [''];
}

export type Sending = {
  /** Settles once it is over: with all the words, or why it ended. */
  done: Promise<string>;
  /** Closes the microphone and sends the last of the sound; `done` then has all the words. */
  finish: () => void;
  /** Ends it at once, the words dropped. */
  cancel: () => void;
};

/**
 * Sends what the microphone hears, every `every` ms, one request at a time: `take` gives the sound since it was last
 * asked, `rest` closes the microphone and gives the last of it. `heard` is given the words so far after each piece.
 */
export function sendDictation({take, rest, feed, heard, every = 600}: {
  take: () => Promise<string>;
  rest: () => Promise<string>;
  feed: (id: number | null, audio: string, end: boolean) => Promise<Dictated>;
  heard: (dictated: Dictated) => void;
  every?: number;
}): Sending {
  let id: number | null = null;
  let stopping = false;
  let cancelled = false;
  let wake: (() => void) | null = null;
  const pause = () => new Promise<void>(resolve => {
    const timer = setTimeout(() => { wake = null; resolve(); }, every);
    wake = () => { clearTimeout(timer); wake = null; resolve(); };
  });
  const send = async (audio: string, end: boolean): Promise<Dictated> => {
    const all = pieces(audio);
    let last: Dictated = {id: id ?? 0, text: '', done: false, loading: false, error: null};
    for (const [index, piece] of all.entries()) {
      last = await feed(id, piece, end && index === all.length - 1);
      id = last.id;
      if (isCancelled() || last.done) break;
    }
    return last;
  };
  const isCancelled = () => cancelled;
  const isStopping = () => stopping;
  const done = (async () => {
    for (;;) {
      if (!isStopping()) await pause();
      if (isCancelled()) return '';
      const end = isStopping();
      const said = await send(end ? await rest() : await take(), end);
      if (isCancelled()) return '';
      if (end || said.done) {
        // Ended by the computer (it went on too long): the microphone closes too.
        if (!end) await rest().catch(() => '');
        return said.text;
      }
      heard(said);
    }
  })();
  return {
    done,
    finish: () => { stopping = true; wake?.(); },
    cancel: () => { cancelled = true; wake?.(); },
  };
}
