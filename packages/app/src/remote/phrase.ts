/**
 * 16-word pairing phrases (`docs/remote.md`, Pairing phrase): 16 common everyday English words from
 * a sorted 1,024-word list (10 bits each = 160 bits = 20 bytes), with an 8-bit SHA-256 check byte.
 */
import {hkdf} from '@noble/hashes/hkdf';
import {sha256} from '@noble/hashes/sha2';
import {concat, toBase64url, utf8} from './bytes';

export const WORD_COUNT = 16;
const TAILNET_BASE = 0x64400000; // 100.64.0.0
const TAILNET_SPAN = 1 << 22;    // 100.64.0.0/10

const KIND_TAILSCALE = 0;
const KIND_RELAY = 1;
const KIND_LOOPBACK = 2;

const CHECK_DOMAIN = utf8('umbratic-phrase-v1');
const SECRET_INFO = utf8('umbratic phrase secret');
const ID_INFO = utf8('umbratic phrase id');

export const WORDS: readonly string[] = [
  'acorn', 'actor', 'adult', 'after', 'again', 'agree', 'ahead', 'air', 'alarm', 'album',
  'alive', 'almond', 'alone', 'amber', 'anchor', 'angel', 'angle', 'animal', 'ankle', 'answer',
  'ant', 'apple', 'april', 'apron', 'arch', 'area', 'arm', 'army', 'around', 'arrow',
  'art', 'artist', 'ask', 'atom', 'attic', 'audio', 'august', 'author', 'autumn', 'awake',
  'baby', 'back', 'bacon', 'badge', 'bag', 'bagel', 'bake', 'ball', 'bamboo', 'banana',
  'band', 'bank', 'bark', 'barn', 'barrel', 'base', 'basket', 'bath', 'beach', 'bean',
  'bear', 'beard', 'bed', 'bee', 'bell', 'belt', 'bench', 'berry', 'best', 'bike',
  'bird', 'black', 'blank', 'block', 'bloom', 'blue', 'board', 'boat', 'body', 'bold',
  'bolt', 'bone', 'book', 'boot', 'bottle', 'bottom', 'bowl', 'box', 'boy', 'brain',
  'branch', 'brave', 'bread', 'breeze', 'brick', 'bridge', 'bright', 'brook', 'broom', 'brown',
  'brush', 'bubble', 'bucket', 'bug', 'bulb', 'bunny', 'burger', 'bus', 'butter', 'button',
  'cabin', 'cable', 'cactus', 'cafe', 'cage', 'cake', 'calm', 'camel', 'camera', 'camp',
  'candle', 'candy', 'canoe', 'canyon', 'cap', 'cape', 'car', 'card', 'carpet', 'carrot',
  'cart', 'castle', 'cat', 'cave', 'celery', 'center', 'cereal', 'chain', 'chair', 'chalk',
  'chance', 'change', 'chart', 'chat', 'check', 'cheek', 'cheese', 'chef', 'cherry', 'chest',
  'chick', 'child', 'chili', 'chin', 'chip', 'circle', 'circus', 'city', 'clam', 'class',
  'clay', 'clean', 'clear', 'cliff', 'climb', 'clock', 'closet', 'cloth', 'cloud', 'clover',
  'clown', 'club', 'coach', 'coast', 'coat', 'cocoa', 'coffee', 'coin', 'cold', 'color',
  'comet', 'cookie', 'copper', 'coral', 'corn', 'corner', 'cotton', 'couch', 'cow', 'crown',
  'dad', 'daily', 'dairy', 'daisy', 'dance', 'dark', 'dart', 'dash', 'data', 'date',
  'dawn', 'day', 'deck', 'deep', 'deer', 'degree', 'denim', 'desert', 'design', 'desk',
  'detail', 'device', 'dial', 'diary', 'dice', 'diet', 'dime', 'dinner', 'dish', 'disk',
  'dive', 'dock', 'doctor', 'dog', 'doll', 'dollar', 'dome', 'donkey', 'donut', 'door',
  'dot', 'double', 'dough', 'dove', 'dozen', 'dragon', 'drama', 'draw', 'drawer', 'dream',
  'dress', 'drink', 'drive', 'drum', 'duck', 'dune', 'eagle', 'ear', 'early', 'earth',
  'east', 'easy', 'eat', 'echo', 'edge', 'edit', 'egg', 'eight', 'elbow', 'eleven',
  'elf', 'elk', 'elm', 'email', 'empty', 'energy', 'engine', 'enjoy', 'enough', 'enter',
  'equal', 'event', 'extra', 'eye', 'fabric', 'face', 'fact', 'fair', 'fairy', 'faith',
  'fall', 'family', 'famous', 'fan', 'fancy', 'farm', 'farmer', 'fast', 'father', 'faucet',
  'feast', 'feel', 'feet', 'fence', 'fern', 'ferry', 'field', 'fifty', 'fig', 'file',
  'film', 'filter', 'final', 'fine', 'finger', 'fire', 'first', 'fish', 'five', 'flag',
  'flame', 'flash', 'flat', 'flavor', 'flight', 'float', 'floor', 'flower', 'flute', 'fly',
  'foam', 'focus', 'fog', 'folder', 'food', 'foot', 'forest', 'fork', 'fort', 'fossil',
  'four', 'fox', 'frame', 'fresh', 'gadget', 'galaxy', 'game', 'garage', 'garden', 'garlic',
  'gas', 'gate', 'gear', 'gecko', 'gem', 'gentle', 'ghost', 'giant', 'gift', 'giggle',
  'ginger', 'girl', 'glad', 'glass', 'glide', 'globe', 'glove', 'glow', 'glue', 'goal',
  'goat', 'gold', 'golden', 'golf', 'good', 'goose', 'grace', 'grade', 'grain', 'grand',
  'grape', 'graph', 'grass', 'gravel', 'gray', 'great', 'green', 'grill', 'ground', 'group',
  'grove', 'guitar', 'habit', 'hair', 'half', 'hall', 'ham', 'hammer', 'hand', 'handle',
  'happy', 'harbor', 'hard', 'harp', 'hat', 'hawk', 'hay', 'hazel', 'head', 'health',
  'heart', 'heat', 'heavy', 'hedge', 'hello', 'helmet', 'help', 'hen', 'herb', 'hero',
  'high', 'hike', 'hill', 'hippo', 'hobby', 'hockey', 'holly', 'home', 'honest', 'honey',
  'hood', 'hook', 'hope', 'horn', 'horse', 'hotel', 'hour', 'house', 'human', 'humor',
  'ice', 'icicle', 'icing', 'icon', 'idea', 'ideal', 'igloo', 'image', 'inch', 'index',
  'indoor', 'ink', 'inner', 'input', 'insect', 'inside', 'iron', 'island', 'jacket', 'jade',
  'jaguar', 'jam', 'jar', 'jaw', 'jazz', 'jeans', 'jeep', 'jelly', 'jersey', 'jet',
  'jewel', 'job', 'jog', 'join', 'joke', 'juice', 'kayak', 'keep', 'kettle', 'key',
  'kick', 'kid', 'kind', 'king', 'kiss', 'kit', 'kite', 'kitten', 'kiwi', 'knee',
  'knock', 'koala', 'label', 'lace', 'ladder', 'lady', 'lagoon', 'lake', 'lamb', 'lamp',
  'land', 'lane', 'laptop', 'large', 'laser', 'laugh', 'lava', 'lawn', 'layer', 'leaf',
  'league', 'learn', 'leash', 'left', 'leg', 'legend', 'lemon', 'lens', 'lesson', 'letter',
  'level', 'lid', 'life', 'light', 'lilac', 'lily', 'lime', 'line', 'lion', 'list',
  'little', 'lizard', 'llama', 'lock', 'lodge', 'log', 'lotus', 'lunch', 'magic', 'magnet',
  'mail', 'main', 'major', 'mall', 'mama', 'mango', 'map', 'maple', 'marble', 'march',
  'market', 'mask', 'master', 'mat', 'match', 'math', 'mayor', 'maze', 'meadow', 'meal',
  'medal', 'melon', 'memory', 'menu', 'merry', 'metal', 'meter', 'metro', 'middle', 'mile',
  'milk', 'mill', 'mind', 'mint', 'minute', 'mirror', 'mist', 'mitten', 'mixer', 'mobile',
  'mocha', 'model', 'modern', 'monday', 'money', 'monkey', 'month', 'moon', 'moose', 'moss',
  'mother', 'mouse', 'movie', 'music', 'nail', 'name', 'nap', 'napkin', 'narrow', 'nation',
  'nature', 'navy', 'near', 'neat', 'neck', 'needle', 'neon', 'nest', 'net', 'new',
  'next', 'nice', 'nickel', 'night', 'nine', 'noise', 'noodle', 'noon', 'north', 'nose',
  'number', 'nut', 'oak', 'oar', 'oasis', 'oat', 'object', 'ocean', 'odd', 'offer',
  'office', 'oil', 'okay', 'old', 'olive', 'once', 'one', 'onion', 'online', 'open',
  'opera', 'orange', 'orbit', 'orchid', 'order', 'otter', 'oven', 'owl', 'pack', 'paddle',
  'page', 'paint', 'palace', 'palm', 'pan', 'panda', 'panel', 'paper', 'parade', 'parent',
  'park', 'parrot', 'party', 'pasta', 'pastry', 'patch', 'path', 'patio', 'paw', 'pea',
  'peace', 'peach', 'peak', 'peanut', 'pear', 'pearl', 'pebble', 'pedal', 'pen', 'pencil',
  'penny', 'people', 'pepper', 'person', 'pet', 'petal', 'phone', 'photo', 'piano', 'pickle',
  'picnic', 'pie', 'pig', 'pigeon', 'pillow', 'pilot', 'pin', 'pine', 'pink', 'pipe',
  'pixel', 'pizza', 'place', 'plan', 'plane', 'planet', 'plant', 'plate', 'plum', 'pocket',
  'pond', 'pony', 'pool', 'porch', 'potato', 'puppy', 'purple', 'puzzle', 'quack', 'quake',
  'quart', 'quartz', 'queen', 'quest', 'quick', 'quiet', 'quilt', 'quiz', 'rabbit', 'race',
  'rack', 'radar', 'radio', 'radish', 'raft', 'rail', 'rain', 'raisin', 'rake', 'ramp',
  'ranch', 'range', 'rapid', 'raven', 'ray', 'razor', 'ready', 'real', 'recipe', 'record',
  'red', 'reef', 'region', 'relax', 'remote', 'repair', 'report', 'rescue', 'resort', 'rest',
  'reward', 'rhino', 'ribbon', 'rice', 'rich', 'riddle', 'ride', 'right', 'ring', 'river',
  'road', 'robin', 'robot', 'rock', 'rocket', 'roof', 'room', 'rope', 'rose', 'round',
  'safe', 'sail', 'sailor', 'salad', 'salmon', 'salt', 'sand', 'sauce', 'scarf', 'school',
  'score', 'scout', 'screen', 'sea', 'seal', 'search', 'season', 'seat', 'second', 'secret',
  'seed', 'seven', 'shade', 'shadow', 'shape', 'shark', 'sharp', 'sheep', 'sheet', 'shelf',
  'shell', 'shield', 'shine', 'ship', 'shirt', 'shoe', 'shop', 'shore', 'short', 'shovel',
  'shower', 'sign', 'signal', 'silent', 'silk', 'silver', 'simple', 'singer', 'sink', 'sister',
  'six', 'skate', 'ski', 'sky', 'sleep', 'slice', 'slide', 'slow', 'small', 'smart',
  'smile', 'smoke', 'smooth', 'snack', 'snail', 'snake', 'snow', 'soap', 'soccer', 'sock',
  'soda', 'sofa', 'soft', 'solar', 'song', 'sound', 'soup', 'south', 'space', 'spark',
  'spring', 'star', 'stone', 'storm', 'street', 'sugar', 'summer', 'sun', 'sweet', 'swing',
  'table', 'taco', 'tail', 'tailor', 'talk', 'tall', 'tank', 'tape', 'target', 'task',
  'taste', 'taxi', 'tea', 'team', 'teeth', 'temple', 'ten', 'tennis', 'tent', 'test',
  'text', 'theme', 'thick', 'thin', 'think', 'third', 'thirty', 'thread', 'three', 'throne',
  'thumb', 'ticket', 'tide', 'tie', 'tiger', 'tile', 'time', 'tiny', 'tire', 'title',
  'toad', 'toast', 'today', 'toe', 'tomato', 'tool', 'tooth', 'top', 'torch', 'towel',
  'tower', 'town', 'toy', 'track', 'trail', 'train', 'tree', 'truck', 'tulip', 'tunnel',
  'turkey', 'turtle', 'ultra', 'uncle', 'under', 'undo', 'unfold', 'union', 'unique', 'unit',
  'unite', 'unlock', 'unpack', 'until', 'update', 'upper', 'urban', 'useful', 'vacuum', 'valid',
  'valley', 'value', 'valve', 'van', 'vapor', 'vase', 'vast', 'vault', 'vegan', 'velvet',
  'vent', 'verb', 'verse', 'vest', 'video', 'view', 'vine', 'violet', 'waffle', 'wagon',
  'waist', 'wait', 'wake', 'walk', 'wall', 'wallet', 'walnut', 'wand', 'warm', 'wash',
  'wasp', 'watch', 'water', 'wave', 'wax', 'way', 'wealth', 'wear', 'web', 'wedge',
  'week', 'well', 'west', 'whale', 'wheat', 'wheel', 'white', 'whole', 'wide', 'wife',
  'wild', 'willow', 'win', 'wind', 'window', 'wine', 'wing', 'winter', 'wire', 'wise',
  'wish', 'wizard', 'wolf', 'woman', 'wood', 'world', 'yacht', 'yak', 'yam', 'yard',
  'yarn', 'year', 'yellow', 'yes', 'yoga', 'yogurt', 'zap', 'zebra', 'zero', 'zigzag',
  'zip', 'zipper', 'zone', 'zoo',
];

const WORD_INDEX = new Map<string, number>();
WORDS.forEach((word, i) => WORD_INDEX.set(word, i));

export type DecodedPhrase =
  | {kind: 'tailscale'; ip: string; port: number; relay: string; pairingId: string; secret: Uint8Array}
  | {kind: 'relay'; pairingId: string; secret: Uint8Array}
  | {kind: 'loopback'; port: number; relay: string; pairingId: string; secret: Uint8Array};

export type PhraseResult = {ok: true; value: DecodedPhrase} | {ok: false; error: string};

export function derivePhraseSecret(rawSecret: Uint8Array): Uint8Array {
  return hkdf(sha256, rawSecret, new Uint8Array(0), SECRET_INFO, 32);
}

export function derivePhrasePairingId(rawSecret: Uint8Array): string {
  return toBase64url(hkdf(sha256, rawSecret, new Uint8Array(0), ID_INFO, 16));
}

function checkByte(head: Uint8Array): number {
  const [first = 0] = sha256(concat(CHECK_DOMAIN, head));
  return first;
}

function packWords(bytes: Uint8Array): string {
  const out: string[] = [];
  for (let at = 0; at < 20; at += 5) {
    const b0 = bytes[at] ?? 0;
    const b1 = bytes[at + 1] ?? 0;
    const b2 = bytes[at + 2] ?? 0;
    const b3 = bytes[at + 3] ?? 0;
    const b4 = bytes[at + 4] ?? 0;
    out.push(
      WORDS[(b0 << 2) | (b1 >> 6)] ?? '',
      WORDS[((b1 & 0x3f) << 4) | (b2 >> 4)] ?? '',
      WORDS[((b2 & 0x0f) << 6) | (b3 >> 2)] ?? '',
      WORDS[((b3 & 0x03) << 8) | b4] ?? '',
    );
  }
  return out.join(' ');
}

/** Splits a user-typed phrase into normalized lowercase words. */
export function phraseWords(text: string): string[] {
  return text.toLowerCase().split(/[^a-z]+/).filter(Boolean);
}

/** Encodes a Tailscale direct pairing into 16 words (used in tests and vectors). */
export function encodeTailscalePhrase(ip: string, port: number, rawSecret: Uint8Array): string | null {
  if (rawSecret.length !== 14 || !Number.isInteger(port) || port < 1 || port > 65535) return null;
  const parts = /^(\d+)\.(\d+)\.(\d+)\.(\d+)$/.exec(ip);
  if (!parts) return null;
  const octets = parts.slice(1).map(Number);
  if (octets.some(o => o < 0 || o > 255)) return null;
  const [o0 = 0, o1 = 0, o2 = 0, o3 = 0] = octets;
  const ipv4 = (((o0 << 24) >>> 0) + (o1 << 16) + (o2 << 8) + o3) >>> 0;
  const offset = ipv4 - TAILNET_BASE;
  if (offset < 0 || offset >= TAILNET_SPAN) return null;
  const bytes = new Uint8Array(20);
  bytes[0] = (KIND_TAILSCALE << 6) | ((offset >>> 16) & 0x3f);
  bytes[1] = (offset >>> 8) & 0xff;
  bytes[2] = offset & 0xff;
  bytes[3] = (port >>> 8) & 0xff;
  bytes[4] = port & 0xff;
  bytes.set(rawSecret, 5);
  bytes[19] = checkByte(bytes.subarray(0, 19));
  return packWords(bytes);
}

/** Encodes a custom-relay pairing (with an 8-byte short pairing id) into 16 words. */
export function encodeRelayPhrase(pairingIdBytes: Uint8Array, rawSecret: Uint8Array): string | null {
  if (pairingIdBytes.length !== 8 || rawSecret.length !== 10) return null;
  const bytes = new Uint8Array(20);
  bytes[0] = KIND_RELAY << 6;
  bytes.set(pairingIdBytes, 1);
  bytes.set(rawSecret, 9);
  bytes[19] = checkByte(bytes.subarray(0, 19));
  return packWords(bytes);
}

/** Encodes a debug-only loopback (`127.0.0.1`) pairing into 16 words. */
export function encodeLoopbackPhrase(port: number, rawSecret: Uint8Array): string | null {
  if (rawSecret.length !== 14 || !Number.isInteger(port) || port < 1 || port > 65535) return null;
  const bytes = new Uint8Array(20);
  bytes[0] = KIND_LOOPBACK << 6;
  bytes[3] = (port >>> 8) & 0xff;
  bytes[4] = port & 0xff;
  bytes.set(rawSecret, 5);
  bytes[19] = checkByte(bytes.subarray(0, 19));
  return packWords(bytes);
}

/** Parses a 16-word pairing phrase with user-friendly typo and check-byte feedback. */
export function parsePhrase(text: string, debug: boolean): PhraseResult {
  const words = phraseWords(text);
  if (words.length === 0) return {ok: false, error: 'Enter a 16-word pairing phrase.'};
  const indices: number[] = [];
  for (const word of words) {
    const index = WORD_INDEX.get(word);
    if (index === undefined) return {ok: false, error: `Unknown word "${word}". Check the spelling.`};
    indices.push(index);
  }
  if (indices.length !== WORD_COUNT) {
    return {ok: false, error: `A pairing phrase has ${WORD_COUNT} words (${indices.length} entered).`};
  }
  const bytes = new Uint8Array(20);
  for (let group = 0; group < 4; group++) {
    const i = group * 4;
    const w0 = indices[i] ?? 0;
    const w1 = indices[i + 1] ?? 0;
    const w2 = indices[i + 2] ?? 0;
    const w3 = indices[i + 3] ?? 0;
    const at = group * 5;
    bytes[at] = (w0 >>> 2) & 0xff;
    bytes[at + 1] = (((w0 & 0x03) << 6) | (w1 >>> 4)) & 0xff;
    bytes[at + 2] = (((w1 & 0x0f) << 4) | (w2 >>> 6)) & 0xff;
    bytes[at + 3] = (((w2 & 0x3f) << 2) | (w3 >>> 8)) & 0xff;
    bytes[at + 4] = w3 & 0xff;
  }
  if (bytes[19] !== checkByte(bytes.subarray(0, 19))) {
    return {ok: false, error: 'That phrase does not check out. Make sure all 16 words are in order.'};
  }
  const [b0 = 0, b1 = 0, b2 = 0, b3 = 0, b4 = 0] = bytes;
  const kind = b0 >>> 6;
  if (kind === KIND_TAILSCALE) {
    const offset = (((b0 & 0x3f) << 16) | (b1 << 8) | b2) >>> 0;
    const ipv4 = (TAILNET_BASE + offset) >>> 0;
    const ip = `${(ipv4 >>> 24) & 0xff}.${(ipv4 >>> 16) & 0xff}.${(ipv4 >>> 8) & 0xff}.${ipv4 & 0xff}`;
    const port = (b3 << 8) | b4;
    if (port === 0) return {ok: false, error: 'That phrase does not check out.'};
    const raw = bytes.subarray(5, 19);
    return {
      ok: true,
      value: {
        kind: 'tailscale',
        ip,
        port,
        relay: `http://${ip}:${port}`,
        pairingId: derivePhrasePairingId(raw),
        secret: derivePhraseSecret(raw),
      },
    };
  }
  if (kind === KIND_RELAY) {
    if ((b0 & 0x3f) !== 0) return {ok: false, error: 'That phrase does not check out.'};
    const pairingId = toBase64url(bytes.subarray(1, 9));
    const secret = derivePhraseSecret(bytes.subarray(9, 19));
    return {ok: true, value: {kind: 'relay', pairingId, secret}};
  }
  if (kind === KIND_LOOPBACK && debug) {
    if ((b0 & 0x3f) !== 0 || b1 !== 0 || b2 !== 0) return {ok: false, error: 'That phrase does not check out.'};
    const port = (b3 << 8) | b4;
    if (port === 0) return {ok: false, error: 'That phrase does not check out.'};
    const raw = bytes.subarray(5, 19);
    return {
      ok: true,
      value: {
        kind: 'loopback',
        port,
        relay: `http://127.0.0.1:${port}`,
        pairingId: derivePhrasePairingId(raw),
        secret: derivePhraseSecret(raw),
      },
    };
  }
  return {ok: false, error: 'That phrase does not check out.'};
}
