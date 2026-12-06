import {Platform} from 'react-native';

export type RoleTone = {accent: string; text: string; tint: string; border: string};

/** Every colour the interface draws with, light and dark side by side. The light one is taken from the design's
 * screenshot: a white window, warm light grays for fills, near-black text. */
export const lightColors = {
  bg: '#ffffff',
  /** A grounded side panel or composer footer surface, slightly stepped from `bg`. */
  panel: '#f7f7f5',
  /** What sits on the window: the composer, a dialog, the threads panel, a field. White on white in light. */
  raised: '#ffffff',
  text: '#1d1d1b',
  secondary: '#4a4a46',
  muted: '#8a8a85',
  faint: '#b4b4ae',
  placeholder: '#9a9a95',
  /** The folder's and the workstream's names in the title bar. */
  title: '#2c2c2a',
  hairline: '#e2e2df',
  /** A pressed or open title bar name, the team pill, a hovered row. */
  fill: '#e9e9e5',
  /** A tag beside a name, a count badge. */
  tag: '#efefec',
  tagText: '#6b6b66',
  /** A title bar menu: a light gray panel, as macOS draws one. */
  menu: '#f3f3f0',
  menuField: '#e6e6e2',
  menuSelected: '#dcdbd7',
  menuBorder: '#d9d9d5',
  /** The pill under an answer that opens the sub-agent threads. */
  pill: '#f5f4f0',
  pillBorder: '#e8e8e4',
  inputBorder: '#dedede',
  /** The send button and every primary button. */
  ink: '#1f1f1d',
  onInk: '#ffffff',
  user: '#2b2b2b',
  working: '#e9a23b',
  mention: '#e9eefb',
  mentionText: '#2c55c9',
  code: '#f4f4f1',
  danger: '#c2372c',
  dangerTint: '#fdf0ee',
  pass: '#2f8a4a',
  fail: '#b26b12',
  shadow: '#000000',
  backdrop: '#00000033',
  /** A switch that is off. */
  track: '#d9d9d5',
  knob: '#ffffff',
  /** The edge of a white face (Antigravity's, Grok's) on the window. */
  faceBorder: '#d4d4d0',
  /** The logo is drawn in this colour. */
  logo: '#1d1d1b',
  /** Colorblind-safe (Okabe-Ito-inspired, WCAG AA) role accents paired with explicit labels/icons. */
  roles: {
    orchestrator: {accent: '#2563eb', text: '#1d4ed8', tint: '#ebf2fe', border: '#bfdbfe'} as RoleTone,
    qa: {accent: '#4f46e5', text: '#4338ca', tint: '#eef0fe', border: '#c7d2fe'} as RoleTone,
    workers: [
      {accent: '#0d9488', text: '#0f766e', tint: '#e6f7f5', border: '#99f6e4'},
      {accent: '#c26d0a', text: '#9a5406', tint: '#fef3e2', border: '#fcd9a4'},
      {accent: '#9333ea', text: '#7e22ce', tint: '#f5ecfe', border: '#ddd6fe'},
      {accent: '#0284c7', text: '#0369a1', tint: '#e6f4fc', border: '#bae6fd'},
    ] as RoleTone[],
  },
  /** Colorblind-safe QA verdicts (bluish-green vs vermilion-amber, always paired with an icon and word). */
  verdict: {
    pass: {accent: '#15803d', text: '#166534', tint: '#e7f6ec', border: '#bbf7d0'} as RoleTone,
    fail: {accent: '#c2410c', text: '#9a3412', tint: '#fff1e8', border: '#fed7aa'} as RoleTone,
  },
};

export type Colors = typeof lightColors;

/** The same, at night: the window as macOS draws a dark one, raised surfaces a step lighter, faint hairlines, and the
 * send button and the logo in white. */
export const darkColors: Colors = {
  bg: '#1c1c1e',
  panel: '#222224',
  raised: '#2c2c2e',
  text: '#ececea',
  secondary: '#c4c4c0',
  muted: '#8e8e8a',
  faint: '#5f5f5c',
  placeholder: '#7a7a77',
  title: '#e4e4e1',
  hairline: '#ffffff1a',
  fill: '#ffffff17',
  tag: '#ffffff14',
  tagText: '#a9a9a5',
  menu: '#2a2a2c',
  menuField: '#ffffff12',
  menuSelected: '#ffffff21',
  menuBorder: '#ffffff1f',
  pill: '#252527',
  pillBorder: '#ffffff17',
  inputBorder: '#ffffff24',
  ink: '#f2f2f0',
  onInk: '#1c1c1e',
  user: '#4a4a4c',
  working: '#e9a23b',
  mention: '#2b3550',
  mentionText: '#9db6ff',
  code: '#ffffff0f',
  danger: '#ff6f61',
  dangerTint: '#ff6f611f',
  pass: '#5cc27a',
  fail: '#e3a54e',
  shadow: '#000000',
  backdrop: '#00000080',
  track: '#ffffff29',
  knob: '#ffffff',
  faceBorder: '#ffffff24',
  logo: '#ffffff',
  roles: {
    orchestrator: {accent: '#60a5fa', text: '#93c5fd', tint: '#1e3a5f66', border: '#60a5fa44'},
    qa: {accent: '#818cf8', text: '#a5b4fc', tint: '#312e8166', border: '#818cf844'},
    workers: [
      {accent: '#2dd4bf', text: '#5eead4', tint: '#134e4a66', border: '#2dd4bf44'},
      {accent: '#f5b041', text: '#fcd34d', tint: '#78350f55', border: '#f5b04144'},
      {accent: '#c084fc', text: '#d8b4fe', tint: '#581c8755', border: '#c084fc44'},
      {accent: '#38bdf8', text: '#7dd3fc', tint: '#0c4a6e66', border: '#38bdf844'},
    ],
  },
  verdict: {
    pass: {accent: '#4ade80', text: '#86efac', tint: '#14532d66', border: '#4ade8044'},
    fail: {accent: '#fb923c', text: '#fdba74', tint: '#7c2d1266', border: '#fb923c44'},
  },
};

/** Returns the colorblind-safe role tone for a known team handle, or null for unrecognized handles. */
export function roleToneOrNull(handle: string, colors: Colors): RoleTone | null {
  const key = handle.toLowerCase();
  if (key === 'orchestrator') return colors.roles.orchestrator;
  if (key === 'qa') return colors.roles.qa;
  const worker = /^worker-(\d+)$/.exec(key);
  if (worker) {
    const index = Math.max(0, Number(worker[1]) - 1);
    return colors.roles.workers[index % colors.roles.workers.length];
  }
  return null;
}

/** Returns the colorblind-safe role tone for any agent handle (falling back to orchestrator blue). */
export function roleTone(handle: string, colors: Colors): RoleTone {
  return roleToneOrNull(handle, colors) ?? colors.roles.orchestrator;
}

/** Code and commands. A browser takes the first it has; React Native wants one name. */
export const mono = Platform.select({web: 'ui-monospace, SFMono-Regular, Menlo, Consolas, monospace', windows: 'Consolas', default: 'Menlo'});
