import type {Settings} from './protocol';

/** What an engine that has not said otherwise is taken to hold. */
export const DEFAULT_SETTINGS: Settings = {
  theme: 'system', sendWithEnter: true, checkUpdates: true, shortcuts: {}, userName: '', composerWidth: null, panelWidth: null,
  sidebarWidth: null, keepAwake: 'off', suggestReplies: true, boardWorkers: true, boardHours: 24, autoArchiveHours: 48, browser: {claude: false, codex: false, antigravity: false, grok: false, opencode: false, chosen: null},
  computer: {claude: false, codex: false, antigravity: false, grok: false, opencode: false},
  copyIgnored: ['.env', '.env.local', '.env.development'], queueMessages: false, bigJobs: 'workers', efforts: {}, lastChats: {}, dmModels: [], localInternet: false, localModels: {},
  dictationEngine: 'local', dictationDevice: null, notifications: {questions: true, tasks: true, automations: true, sound: true},
};
