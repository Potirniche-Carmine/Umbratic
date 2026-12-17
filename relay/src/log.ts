// The relay's log: one JSON object a line on the console, which Workers Logs keeps for seven days (wrangler.jsonc
// "observability"). Every line the Worker and the rooms write goes through `log`. No network, no database, no state.
//
// Never in any field, in any failure path: an IP address or anything made from one (the country is the one exception);
// an email address or any part or hash of one; a user, session, device or pairing id or any other identifier; a key, a
// claim, a code or a token; a device's name; a request, response or frame body; a query string; a full User-Agent
// (README.md "The log"). A field holds a fixed word, a count, a status or a time.

export type Fields = Record<string, string | number | boolean | null | undefined>;

/** Writes one line: `{"event": …, …fields}`. */
export function log(event: string, fields: Fields = {}): void {
  console.log(JSON.stringify({ event, ...fields }));
}

/**
 * What may be logged of a thrown value: its kind (`TypeError`), a provider's error code when it has one in the shape of
 * a code, and where it was thrown, as function names and line numbers. Never its message, which could quote an address,
 * a key or a body.
 */
export function errorFields(e: unknown): Fields {
  const out: Fields = {};
  if (e instanceof Error && /^[A-Za-z]{1,40}$/.test(e.name)) out.error = e.name;
  const code = typeof e === "object" && e !== null ? (e as { code?: unknown }).code : undefined;
  if ((typeof code === "string" && /^[A-Za-z0-9_.:-]{1,64}$/.test(code)) || (typeof code === "number" && Number.isFinite(code))) {
    out.code = code;
  }
  if (e instanceof Error && typeof e.stack === "string") {
    const frames = e.stack
      .split("\n")
      .map((line) => line.trim())
      .filter((line) => /^at [\w$.<>\[\] ]*\(?[\w./:-]+:\d+:\d+\)?$/.test(line))
      .slice(0, 6)
      // A file by its name only: a local build's path names the folder it was built in.
      .map((line) => line.replace(/[^\s()]*\//g, ""));
    if (frames.length > 0) out.at = frames.join(" | ");
  }
  return out;
}
