import {Platform} from 'react-native';

/** Every colour the interface draws with, light and dark side by side. The light one is taken from the design's
 * screenshot: a white window, warm light grays for fills, near-black text. Everything is a gray but what has to be
 * told at a glance: a channel that waits on the person, an answer not yet read, a verdict, a danger, a name in a text that stands for
 * something (a file, a teammate, you), and each CLI's own face. */
export const lightColors = {
  bg: '#ffffff',
  /** A grounded side panel or composer footer surface, slightly stepped from `bg`. */
  panel: '#f7f7f5',
  /** What sits on the window: the composer, a dialog, the threads panel, a field. White on white in light. */
  raised: '#ffffff',
  /** The composer prompt box itself: pure white in light, sleek subtle lift over `bg` in dark. */
  composer: '#ffffff',
  text: '#1d1d1b',
  secondary: '#4a4a46',
  muted: '#8a8a85',
  faint: '#b4b4ae',
  placeholder: '#9a9a95',
  /** The names in the title bar. */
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
  inputBorder: '#dedede',
  /** The send button and every primary button. */
  ink: '#1f1f1d',
  onInk: '#ffffff',
  user: '#2b2b2b',
  onUser: '#ffffff',
  closeHover: '#c42b1c',
  onCloseHover: '#ffffff',
  /** The dot of a team at work. */
  working: '#adada7',
  /** The dot of a channel with an answer not yet read: the blue of a link. */
  unread: '#1f6dc4',
  /** The dot of a channel that waits on the person: a question to answer, or a run that stopped. */
  waiting: '#e6ad1a',
  code: '#f4f4f1',
  /** A name in a text that stands for something: a file, a teammate, the person an answer is for. */
  link: '#1f6dc4',
  /** The ground under a teammate's handle and under `@You`, which stand out from a file's name. */
  mention: '#1f6dc41f',
  danger: '#c2372c',
  dangerTint: '#fdf0ee',
  pass: '#2f8a4a',
  passTint: '#2f8a4a1a',
  fail: '#b26b12',
  failTint: '#b26b121c',
  shadow: '#000000',
  backdrop: '#00000033',
  /** Behind an image opened to its full size: darker than a dialog's backdrop, so the image is what is seen. */
  scrim: '#000000c7',
  /** A switch that is off. */
  track: '#d9d9d5',
  knob: '#ffffff',
  /** The edge of a white face (Antigravity's, Grok's) on the window. */
  faceBorder: '#d4d4d0',
  /** Text selection highlight in fields and selectable text: a soft faded light blue. */
  selection: '#5b9fe344',
  /** IDE syntax highlighting palette for the in-app file viewer and code blocks. */
  synKeyword: '#8b3fb0',
  synString: '#267844',
  synComment: '#8a8a85',
  synNumber: '#b55c17',
  synType: '#1c6b8c',
  synFunction: '#215eb0',
  synProperty: '#7a4b24',
  synOperator: '#5c5c57',
  synTag: '#b8322a',
  /** Highlighted target line in the in-app file viewer. */
  lineHighlight: '#5b9fe31f',
  lineHighlightBorder: '#3b82d6',
  /** The logo is drawn in this colour. */
  logo: '#1d1d1b',
  /** Discord-style role colours for member names in the Team panel, readable on `panel`. */
  roleUser: '#1f6dc4',
  roleLead: '#a85a0a',
  roleWorker: '#237a42',
  roleReviewer: '#8338a8',
};

export type Colors = typeof lightColors;

/** The same, at night: the window as macOS draws a dark one, raised surfaces a step lighter, faint hairlines, and the
 * send button and the logo in white. */
export const darkColors: Colors = {
  bg: '#1c1c1e',
  panel: '#222224',
  raised: '#2c2c2e',
  composer: '#222224',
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
  inputBorder: '#ffffff24',
  ink: '#f2f2f0',
  onInk: '#1c1c1e',
  user: '#4a4a4c',
  onUser: '#ffffff',
  closeHover: '#c42b1c',
  onCloseHover: '#ffffff',
  working: '#7d7d7a',
  unread: '#7db9f2',
  waiting: '#f0c33c',
  code: '#ffffff0f',
  link: '#7db9f2',
  mention: '#7db9f233',
  danger: '#ff6f61',
  dangerTint: '#ff6f611f',
  pass: '#5cc27a',
  passTint: '#5cc27a1f',
  fail: '#e3a54e',
  failTint: '#e3a54e24',
  shadow: '#000000',
  backdrop: '#00000080',
  scrim: '#000000c7',
  track: '#ffffff29',
  knob: '#ffffff',
  faceBorder: '#ffffff38',
  selection: '#62a8ee59',
  synKeyword: '#c892f0',
  synString: '#7ec993',
  synComment: '#7b7b76',
  synNumber: '#e5a96c',
  synType: '#6ec8d4',
  synFunction: '#7cb5f2',
  synProperty: '#d9b589',
  synOperator: '#a8a8a3',
  synTag: '#eb7d75',
  lineHighlight: '#62a8ee24',
  lineHighlightBorder: '#62a8ee',
  logo: '#ffffff',
  roleUser: '#73b3f2',
  roleLead: '#eab354',
  roleWorker: '#62c983',
  roleReviewer: '#c993f2',
};

/** Fixed official brand colours for each CLI's mark, badge, and limit ring (unchanged across light and dark). */
export const brandColors = {
  claude: '#D97757',
  antigravityRing: '#4285F4',
  antigravityBase: '#3B82F6',
  antigravityGreen: '#26C260',
  antigravityYellow: '#FFDC2A',
  antigravityRed: '#F54336',
  /** Codex's mark is monochrome: near-black on its white badge. */
  codex: '#0d0d0d',
  /** No longer drawn (Codex is a solid fill now); kept for anything still importing them. */
  codexStop0: '#4A4E62',
  codexStop55: '#232531',
  codexStop100: '#141620',
  grok: '#000000',
  /** OpenCode's own favicon: a white frame on this ground, its inner block in `opencodeInner`. */
  opencode: '#131010',
  opencodeInner: '#5A5858',
  /** Cloudflare's two oranges: the large cloud, and the small one beside it. */
  cloudflare: '#F38020',
  cloudflareLight: '#FAAE40',
  badgeLight: '#ffffff',
  badgeDark: '#000000',
  onBrand: '#ffffff',
  /** Behind a video, and the button on its still: the same in both themes, as the picture is. */
  videoGround: '#000000', playGround: '#000000a8', playEdge: '#ffffff66', playMark: '#ffffff',
  /** A document's page, white in both themes, and words on it. */
  paper: '#ffffff',
  paperInk: '#6e6e73',
} as const;

/** What words are set in, for where it has to be named inside code. */
export const sans = Platform.select({web: 'system-ui, -apple-system, sans-serif', windows: 'Segoe UI', default: 'System'});

/** Code and commands. A browser takes the first it has; React Native wants one name. */
export const mono = Platform.select({web: 'ui-monospace, SFMono-Regular, Menlo, Consolas, monospace', windows: 'Consolas', default: 'Menlo'});

/** What the generated pictures of projects are painted with (`projectArt.ts`): in each, the darkest first, the light
 * that stands out last. The same in light and dark, as a picture is. */
export const projectPalettes: string[][] = [
  ['#1b1f3b', '#3d3a7c', '#7b5ea7', '#e8788a', '#ffd6a5'],
  ['#0b3037', '#0f5c5c', '#2a9d8f', '#f4a261', '#f9e2ae'],
  ['#2d1e2f', '#6b2d5c', '#c0416d', '#f0866a', '#ffe0b5'],
  ['#12263a', '#1d4e89', '#3f88c5', '#8ecae6', '#ffb703'],
  ['#1f2a1d', '#3a5a40', '#6a994e', '#a7c957', '#f2e8cf'],
  ['#3a1510', '#8c2f1b', '#d1495b', '#edae49', '#fff1d0'],
  ['#1c1b2e', '#40376e', '#5f6caf', '#9ad0c2', '#f6f1d1'],
  ['#22223b', '#4a4e69', '#9a8c98', '#e5b8a5', '#f9ede3'],
  ['#062b3f', '#0a6373', '#12a4a0', '#8edcc4', '#ff7f6a'],
  ['#2b193d', '#4b3b8f', '#8b6fe8', '#f2a6d8', '#fdf0ff'],
];
