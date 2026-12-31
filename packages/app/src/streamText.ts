/** Rebuilds whole `stream` texts from whole-text or UTF-16 delta wire events, kept per `(channelId, handle)`. */

export type StreamWire =
  | {channelId: string; handle: string; text: string}
  | {channelId: string; handle: string; at: number; add: string};

export type StreamText = {channelId: string; handle: string; text: string};

export type StreamStep =
  | {ok: true; event: StreamText}
  | {ok: false; channelId: string};

export class StreamTexts {
  private held = new Map<string, string>();

  take(data: unknown): StreamStep | null {
    if (!data || typeof data !== 'object') return null;
    const item = data as {channelId?: unknown; handle?: unknown; text?: unknown; at?: unknown; add?: unknown};
    if (typeof item.channelId !== 'string' || typeof item.handle !== 'string') return null;
    const key = `${item.channelId}\0${item.handle}`;
    if (typeof item.text === 'string') {
      if (item.text === '') this.held.delete(key);
      else this.held.set(key, item.text);
      return {ok: true, event: {channelId: item.channelId, handle: item.handle, text: item.text}};
    }
    if (typeof item.at === 'number' && typeof item.add === 'string') {
      const current = this.held.get(key) ?? '';
      if (current.length !== item.at) return {ok: false, channelId: item.channelId};
      const next = current + item.add;
      if (next === '') this.held.delete(key);
      else this.held.set(key, next);
      return {ok: true, event: {channelId: item.channelId, handle: item.handle, text: next}};
    }
    return null;
  }

  reset() {
    this.held.clear();
  }
}
