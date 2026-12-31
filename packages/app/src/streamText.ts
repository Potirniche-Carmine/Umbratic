type Writer = {channelId: string; handle: string};
export type StreamText = Writer & {text: string};
/** A text so far whole, or what was added to it after its first `at` UTF-16 units. */
export type StreamWire = StreamText | Writer & {at: number; add: string};

/** Puts each agent's streamed text together again, kept until it is empty. */
export class StreamTexts {
  private held = new Map<string, string>();

  /** The whole text, or null when something before it was missed. */
  take(wire: StreamWire): StreamText | null {
    const {channelId, handle} = wire;
    const key = `${channelId}\0${handle}`;
    const before = this.held.get(key) ?? '';
    if ('at' in wire && before.length !== wire.at) return null;
    const text = 'at' in wire ? before + wire.add : wire.text;
    if (text) this.held.set(key, text); else this.held.delete(key);
    return {channelId, handle, text};
  }

  reset() { this.held.clear(); }
}
