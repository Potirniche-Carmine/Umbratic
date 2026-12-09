/**
 * Which version of Umbratic is out, read from the GitHub releases of its public release repository and nothing else:
 * the source is private, and the downloads live apart from it. The desktop host
 * downloads and checks the archive itself (`UmbraticUpdate`): it is handed a release's tag, never a URL from GitHub.
 */
export type AppBuild = {version: string; platform: 'macos' | 'windows'; architecture: 'arm64' | 'x64'};
export type UpdateResult =
  | {kind: 'current'}
  | {kind: 'unpublished'}
  | {kind: 'available'; version: string; tag: string; asset: string | null};

type Version = {core: string[]; prerelease: string[]};
const repository = 'Potirniche-Carmine/umbratic-releases';
/**
 * Every release, a hundred to a page. The app reads the list and picks the highest version itself. GitHub's own
 * "latest" is the release whose tagged commit is the most recent, and every release of that repository is tagged on the
 * same commit, so that answer rests on a tie; a list cannot be wrong about which version is highest.
 */
export const releasesEndpoint = `https://api.github.com/repos/${repository}/releases?per_page=100`;
const RELEASES_PER_PAGE = 100;
/** A check reads at most this many pages (a thousand releases). */
const MAX_RELEASE_PAGES = 10;

// Keep numeric identifiers as strings: SemVer does not impose a safe-integer limit.
export function parseVersion(value: unknown): Version | null {
  if (typeof value !== 'string' || value.length > 256) return null;
  const match = /^(?:v)?(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?(?:\+([0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$/.exec(value);
  if (!match || match[0] !== value) return null;
  const prerelease = match[4]?.split('.') ?? [];
  if (prerelease.some(part => /^\d+$/.test(part) && part.length > 1 && part[0] === '0')) return null;
  return {core: match.slice(1, 4), prerelease};
}

function compareNumber(left: string, right: string): number {
  return left.length === right.length ? (left === right ? 0 : left > right ? 1 : -1) : left.length > right.length ? 1 : -1;
}

export function compareVersions(left: string, right: string): number | null {
  const a = parseVersion(left), b = parseVersion(right);
  if (!a || !b) return null;
  for (let index = 0; index < 3; index++) {
    const order = compareNumber(a.core[index], b.core[index]);
    if (order) return order;
  }
  if (!a.prerelease.length || !b.prerelease.length) return a.prerelease.length ? -1 : b.prerelease.length ? 1 : 0;
  for (let index = 0; index < Math.max(a.prerelease.length, b.prerelease.length); index++) {
    const x = a.prerelease[index], y = b.prerelease[index];
    if (x === undefined || y === undefined) return x === undefined ? -1 : 1;
    if (x === y) continue;
    const xn = /^\d+$/.test(x), yn = /^\d+$/.test(y);
    return xn && yn ? compareNumber(x, y) : xn !== yn ? xn ? -1 : 1 : x > y ? 1 : -1;
  }
  return 0;
}

/** The archive a release carries for this computer: `.tar.gz` on macOS and `.zip` on Windows. */
export function updateAssetName(build: AppBuild): string {
  if ((build.platform !== 'macos' && build.platform !== 'windows') || (build.architecture !== 'arm64' && build.architecture !== 'x64'))
    throw new Error('Updates are not available for this computer.');
  return `Umbratic-${build.platform}-${build.architecture}.${build.platform === 'macos' ? 'tar.gz' : 'zip'}`;
}

function record(value: unknown): value is Record<string, unknown> { return typeof value === 'object' && value !== null && !Array.isArray(value); }

/**
 * The published release with the highest version in a list of releases, in whatever order they come: drafts,
 * prereleases and tags that are not a release version are passed over. Null when there is none.
 */
export function newestRelease(list: readonly unknown[]): Record<string, unknown> | null {
  let newest: Record<string, unknown> | null = null;
  for (const item of list) {
    if (!record(item) || item.draft !== false || item.prerelease !== false) continue;
    const version = parseVersion(item.tag_name);
    if (!version || version.prerelease.length) continue;
    if (!newest || compareVersions(item.tag_name as string, newest.tag_name as string)! > 0) newest = item;
  }
  return newest;
}

export function evaluateRelease(value: unknown, build: AppBuild): UpdateResult {
  if (!parseVersion(build.version)) throw new Error('The installed version could not be read. Reinstall Umbratic to check for updates.');
  const assetName = updateAssetName(build);
  if (!record(value)) throw new Error('GitHub returned invalid release information. Try again later.');
  if (value.draft === true || value.prerelease === true) return {kind: 'unpublished'};
  const version = parseVersion(value.tag_name);
  if (!version || value.draft !== false || value.prerelease !== false || typeof value.published_at !== 'string' || !Number.isFinite(Date.parse(value.published_at)))
    throw new Error('GitHub returned invalid release information. Try again later.');
  if (version.prerelease.length) return {kind: 'unpublished'};
  const tag = value.tag_name as string;
  if (compareVersions(tag, build.version)! <= 0) return {kind: 'current'};
  if (!Array.isArray(value.assets)) throw new Error('GitHub returned invalid release information. Try again later.');
  const matching = value.assets.filter(asset => record(asset) && asset.name === assetName);
  const uploaded = (asset: unknown): asset is Record<string, unknown> => record(asset) && asset.state === 'uploaded' && typeof asset.size === 'number' && Number.isSafeInteger(asset.size) && asset.size > 0;
  const archive = matching.length === 1 && uploaded(matching[0]) ? matching[0] : null;
  const checksums = value.assets.filter(asset => record(asset) && asset.name === `${assetName}.sha256`);
  const digest = archive && typeof archive.digest === 'string' && archive.digest.length === 71 && /^sha256:[a-fA-F0-9]{64}$/.test(archive.digest);
  const checksum = checksums.length === 1 && uploaded(checksums[0]);
  const asset = archive && (digest || checksum) ? assetName : null;
  // Never follow URLs supplied by the API. The native bridge constructs the
  // release/download URL from a validated tag and its own platform information.
  return {kind: 'available', version: tag.replace(/^v/, ''), tag, asset};
}

/** In-memory ETag cache keyed by fetch implementation so repeated checks reuse GitHub 304 responses without spending rate limit. */
const etagCache = new WeakMap<typeof fetch, {etag: string; releases: unknown[]}>();

export async function checkForUpdates(build: AppBuild, options: {fetch?: typeof fetch; signal?: AbortSignal; timeoutMs?: number} = {}): Promise<UpdateResult> {
  if (!parseVersion(build.version)) throw new Error('The installed version could not be read. Reinstall Umbratic to check for updates.');
  updateAssetName(build);
  const fetchFn = options.fetch ?? fetch;
  const controller = new AbortController();
  let timedOut = false;
  const abort = () => controller.abort();
  if (options.signal?.aborted) abort();
  options.signal?.addEventListener('abort', abort);
  const timer = setTimeout(() => { timedOut = true; controller.abort(); }, options.timeoutMs ?? 15000);
  try {
    const releases: unknown[] = [];
    const cached = etagCache.get(fetchFn);
    let page1Etag: string | null = null;
    for (let page = 1; page <= MAX_RELEASE_PAGES; page++) {
      let response: Response;
      const headers: Record<string, string> = {
        Accept: 'application/vnd.github+json',
        'X-GitHub-Api-Version': '2022-11-28',
        'User-Agent': 'Umbratic',
        'Cache-Control': 'no-cache',
      };
      if (page === 1 && cached) headers['If-None-Match'] = cached.etag;
      try {
        response = await fetchFn(page === 1 ? releasesEndpoint : `${releasesEndpoint}&page=${page}`, {
          headers,
          signal: controller.signal,
        });
      } catch {
        if (options.signal?.aborted) throw new Error('Update check cancelled.');
        throw new Error(timedOut ? 'The update check timed out. Try again.' : 'Could not reach GitHub. Check your connection and try again.');
      }
      if (page === 1 && response.status === 304 && cached) {
        releases.push(...cached.releases);
        break;
      }
      if (response.status === 404) return {kind: 'unpublished'};
      if (response.status === 429 || (response.status === 403 && (response.headers.get('x-ratelimit-remaining') === '0' || response.headers.get('retry-after') !== null)))
        throw new Error('GitHub’s request limit was reached. Try again later.');
      if (!response.ok) throw new Error('GitHub could not check for updates. Try again later.');
      let payload: unknown;
      try { payload = await response.json(); }
      catch { throw new Error(timedOut ? 'The update check timed out. Try again.' : 'GitHub returned invalid release information. Try again later.'); }
      if (!Array.isArray(payload)) throw new Error('GitHub returned invalid release information. Try again later.');
      if (page === 1) page1Etag = response.headers.get('etag');
      releases.push(...payload);
      // A page that is not full is the last one.
      if (payload.length < RELEASES_PER_PAGE) {
        if (page === 1 && page1Etag) etagCache.set(fetchFn, {etag: page1Etag, releases: [...releases]});
        else etagCache.delete(fetchFn);
        break;
      }
    }
    const newest = newestRelease(releases);
    return newest ? evaluateRelease(newest, build) : {kind: 'unpublished'};
  } finally {
    clearTimeout(timer);
    options.signal?.removeEventListener('abort', abort);
  }
}
