// The canned state of scripts/remote/mock-computer.mjs: two projects with a chat each, and two direct chats, shaped as
// packages/app/src/protocol.ts says. Times are relative to when it starts.
const MIN = 60_000;

function model(id, label, efforts, isDefault, contextWindow) {
  return {id, label, efforts, contextWindow, fast: false, default: isDefault};
}

function provider(id, name, agent, cli, models, account) {
  return {
    id, name, agent, cli, installed: true, version: id === 'claude' ? '2.1.337' : '0.98.0', newer: null, signedIn: true,
    freeOnly: false, wasConnected: true, models, install: `npm install -g ${cli}`, signIn: `${cli} login`, canSignIn: true,
    canSignOut: true, account, planLink: null, busy: null, link: null, needsCode: false, signInCode: null, error: null,
    limits: [{minutes: 300, used: 34, resetsAt: null}], tellsLimits: true, goal: null, limitedUntil: null,
  };
}

export function mockState(now = Date.now()) {
  const providers = [
    provider('claude', 'Claude Code', 'Claude', 'claude', [
      model('claude-opus-5-5', 'Opus 5.5', ['low', 'medium', 'high', 'max'], true, 1_000_000),
      model('claude-sonnet-5', 'Sonnet 5', ['low', 'medium', 'high'], false, 1_000_000),
    ], {name: 'you@example.com', plan: 'Max'}),
    provider('codex', 'Codex', 'Codex', 'codex', [
      model('gpt-5.5', 'GPT-5.5', ['low', 'medium', 'high'], true, 400_000),
      model('gpt-5.5-mini', 'GPT-5.5 mini', ['low', 'medium'], false, 400_000),
    ], {name: 'you@example.com', plan: 'Plus'}),
  ];
  const opus = {provider: 'claude', model: 'claude-opus-5-5', effort: 'high', fast: false};
  const gpt = {provider: 'codex', model: 'gpt-5.5', effort: 'medium', fast: false};
  const agent = (seat, handle, role, name) => ({...seat, handle, role, name});
  const team = {
    agents: [
      agent(opus, 'lead', 'lead', 'Claude'),
      agent(gpt, 'worker-1', 'worker', 'Codex'),
      agent({...opus, model: 'claude-sonnet-5', effort: 'medium'}, 'worker-2', 'worker', 'Claude'),
      agent(gpt, 'reviewer', 'reviewer', 'Codex'),
    ],
    access: 'auto',
  };
  const author = (seat, name, role) => ({name, role, provider: seat.provider, model: seat.model, effort: seat.effort});
  const lead = author(opus, 'Claude', 'lead');
  const worker1 = author(gpt, 'Codex', 'worker');
  const worker2 = author({...opus, model: 'claude-sonnet-5', effort: 'medium'}, 'Claude', 'worker');

  const project = (id, name, seed) => ({
    id, name, folder: `/Users/you/Projects/${name.toLowerCase()}`, extraFolders: [], seed, picture: null, notes: id === 'p-website' ? '## Website\n\n- Plain words, short sentences.\n- Check every page on a phone.' : '', createdAt: now - 3 * 24 * 60 * MIN,
  });
  const projects = [project('p-umbratic', 'Umbratic', '3f1c9a5e7b2d4860'), project('p-website', 'Website', 'a94b27d10c6e8f35')];

  const channel = (id, projectId, kind, name, extra) => ({
    id, projectId, kind, name, folder: projects.find(item => item.id === projectId).folder, extraFolders: [],
    model: null, worktree: kind === 'channel', working: false, queued: [], sent: [], read: [], sendNow: true, unread: 0,
    waiting: null, question: null, asking: null, repliedAt: null, context: null, landing: null,
    pausedUntil: null, pausedBy: [], autoContinue: true, suggestion: null, archived: false, createdAt: now - 3 * 24 * 60 * MIN, ...extra,
  });
  const channels = [
    channel('c-umbratic', 'p-umbratic', 'channel', 'Hide workers on the Board', {team, repliedAt: now - 12 * MIN,
      context: {used: 182_000, window: 1_000_000, cached: 150_000, compacting: false, hasSession: true}}),
    channel('c-website', 'p-website', 'channel', 'Privacy page', {team, unread: 1, repliedAt: now - 95 * MIN, pausedUntil: now + 38 * MIN, pausedBy: ['claude']}),
    channel('d-opus', 'p-umbratic', 'dm', 'Noise IK over TLS', {model: opus, suggestion: 'Show me the handshake code', repliedAt: now - 30 * MIN, worktree: false}),
    channel('d-gpt', 'p-umbratic', 'dm', 'New chat', {model: gpt, repliedAt: null, worktree: false}),
  ];

  let seq = 0;
  const message = (channelId, runId, from, to, body, at, extra = {}) => ({
    id: `m${++seq}`, channelId, runId, seq, from, to, kind: 'message', main: true, body, verdict: null,
    author: from === 'user' ? null : (extra.author ?? lead), thread: null, at, ...extra,
  });
  const messages = {
    'c-umbratic': [
      message('c-umbratic', 'r1', 'user', ['lead'], 'The Board should let me hide the workers\' cards. Can the team add a toggle?', now - 50 * MIN),
      message('c-umbratic', 'r1', 'lead', ['user'], 'On it. I split it in two:\n\n1. **Worker 1** adds `boardWorkers` to the settings and the engine.\n2. **Worker 2** adds the toggle to the Board\'s header.\n\nThe reviewer checks both when they report.', now - 48 * MIN),
      message('c-umbratic', 'r1', 'worker-1', ['lead'], 'Added `boardWorkers: bool` to `Settings`, defaulting to true.', now - 30 * MIN, {kind: 'report', main: false, author: worker1, thread: '1'}),
      message('c-umbratic', 'r1', 'lead', ['user'], 'Done. The Board now has a **Workers** toggle in its header:\n\n```ts\nconst shown = settings.boardWorkers ? cards : cards.filter(card => card.needsYou);\n```\n\n- Off, it shows only what needs you.\n- The choice is kept with your settings.\n\nTask 3 is still waiting on a question about the icon.', now - 12 * MIN),
    ],
    'c-website': [
      message('c-website', 'r2', 'user', ['lead'], 'Check the privacy page still says no account is needed.', now - 100 * MIN),
      message('c-website', 'r2', 'lead', ['user'], 'It does, but it should mention that remote control is optional and needs an account. I left a draft in `privacy.md`. This is how it looks:\n\n![The privacy page](/Users/you/Projects/website/privacy.png)', now - 95 * MIN,
        {images: [{path: 'mock/privacy.png', mediaType: 'image/png', source: '/Users/you/Projects/website/privacy.png'}]}),
      message('c-website', 'r4', 'user', ['lead'], 'Good. Put it on the page.', now - 4 * MIN),
    ],
    'd-opus': [
      message('d-opus', 'r3', 'user', [], 'What does Noise IK give us over a plain TLS link through the relay?', now - 32 * MIN, {to: ['lead']}),
      message('d-opus', 'r3', 'lead', ['user'], 'End to end keys the relay never holds. The phone already knows the computer\'s static key from the QR, so **IK** finishes in one round trip and hides the phone\'s identity from anyone watching.', now - 30 * MIN, {author: {name: 'Claude', role: 'lead', provider: 'claude', model: 'claude-opus-5-5', effort: 'high'}}),
    ],
    'd-gpt': [],
  };

  const task = (id, handle, title, status, by, extra = {}) => ({
    id, channelId: 'c-umbratic', handle, title, status, writes: true, request: title, author: by, replies: 2, rootSeq: 2,
    landing: null, resumesAt: null, createdAt: now - 47 * MIN, updatedAt: now - 20 * MIN, ...extra,
  });
  const tasks = {
    'c-umbratic': [
      task('1', 'worker-1', 'Add boardWorkers to the settings', 'done', worker1, {landing: {
        status: 'applied', branch: 'main', commit: 'a1b2c3d', filesChanged: 3, insertions: 24, deletions: 2,
        files: ['crates/umbratic-engine/src/model.rs', 'packages/app/src/protocol.ts', 'packages/app/src/useEngine.ts'],
        remoteLabel: 'github.com/you/umbratic', prUrl: null, error: null}}),
      task('2', 'worker-2', 'Workers toggle in the Board header', 'working', worker2),
      task('3', 'worker-2', 'Pick a sharper Board icon', 'waiting', worker2, {writes: false}),
    ],
    'c-website': [],
    'd-opus': [],
    'd-gpt': [],
  };

  const settings = {
    theme: 'system', sendWithEnter: true, checkUpdates: true, shortcuts: {}, userName: '', composerWidth: null, panelWidth: null,
    sidebarWidth: null, keepAwake: false, suggestReplies: true, boardWorkers: true,
    browser: {claude: false, codex: false, antigravity: false, grok: false, opencode: false, chosen: null},
    copyIgnored: ['.env'], queueMessages: false, bigJobs: 'workers', efforts: {}, localInternet: false, localModels: {},
  };

  const automations = [{
    id: 'a1', channelId: 'c-umbratic', title: 'Morning test run', prompt: 'Run the tests and tell me what fails.',
    schedule: {kind: 'daily', time: '09:00'}, skills: [], nextRun: now + 10 * 60 * MIN, lastRun: now - 14 * 60 * MIN,
    paused: false, createdAt: now - 3 * 24 * 60 * MIN,
  }];

  const steps = (channelId, runId, handle) => [
    {id: 1, channelId, runId, handle, after: 1, kind: 'text', body: 'Looking at how the Board reads its cards.', detail: null, at: now - 47 * MIN, call: null, within: null, act: null},
    {id: 2, channelId, runId, handle, after: 1, kind: 'tool', body: 'Reading Board.tsx', detail: 'packages/app/src/Board.tsx', at: now - 46 * MIN, call: null, within: null, act: 'read'},
    {id: 3, channelId, runId, handle, after: 1, kind: 'tool', body: 'Running npm test', detail: 'npm run test:ui', at: now - 40 * MIN, call: null, within: null, act: 'run'},
    {id: 4, channelId, runId, handle, after: 1, kind: 'output', body: '# pass 251\n# fail 0', detail: null, at: now - 39 * MIN, call: null, within: null, act: null},
  ];

  return {
    providers, team, projects, channels, messages, tasks, settings, automations, steps, seq: () => ++seq,
    snapshot: () => ({
      providers, looked: true, projects, channels, team, current: 'c-umbratic', settings,
      browser: {current: 'chromium', installed: [], downloaded: false, download: {progress: null, error: null}, megabytes: 150},
      drafts: {}, draftImages: [], recovered: false, home: '/Users/you', data: '/Users/you/Library/Application Support/Umbratic-Dev', version: '0.3.0',
    }),
    lead, worker2,
  };
}
