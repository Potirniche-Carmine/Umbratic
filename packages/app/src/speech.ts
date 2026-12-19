// What dictation puts in the message box: the words said, after what the box held.

/** `spoken` after `base`, with a space between them where `base` does not end in one. */
export function joinSpeech(base: string, spoken: string): string {
  const trimmed = spoken.replace(/^\s+/, '');
  if (!trimmed) return base;
  return `${base}${base && !/\s$/.test(base) ? ' ' : ''}${trimmed}`;
}

/** A dictation's words as they are compared: without case, and without the punctuation the model adds and takes back. */
function words(text: string): string[] {
  return text.toLowerCase().split(/\s+/).map(word => word.replace(/[^\p{L}\p{N}]+/gu, '')).filter(Boolean);
}

/**
 * What the message box shows of a dictation still being written, when the model has `heard` all of this so far and
 * the box shows `shown`. The model writes the whole recording anew each time, and now and then writes less of it for
 * a moment (nothing, or the same words with the last of them missing) before they come back, or the same words with
 * other punctuation: the words shown stay then, so they do not blink out and in. More words, or other ones, are
 * shown. A dictation's last words are shown as they are.
 */
export function steadySpeech(shown: string, heard: string): string {
  const now = words(heard);
  const before = words(shown);
  return now.length <= before.length && now.every((word, index) => word === before[index]) ? shown : heard;
}

/** What a field shows while a browser dictates into it: what it held, then the words heard for good, then those it
 * may still change. */
export function spokenAfter(base: string, heard: string, interim: string): string {
  return joinSpeech(base, joinSpeech(heard, interim));
}
