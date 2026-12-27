import assert from 'node:assert/strict';
import test from 'node:test';
import {kindOffers, offersFor, offerText, rank, score, sectionOf} from '../../packages/app/src/lookup.ts';

test('a prefix beats a word start, which beats letters scattered through the text', () => {
  const prefix = score('comp', 'composer.tsx');
  const word = score('comp', 'src/composer');
  const inside = score('comp', 'xcomposer');
  const scattered = score('comp', 'CommandOutputMenuPanel');
  assert.ok(prefix > word && word > inside && inside > scattered, `${prefix} ${word} ${inside} ${scattered}`);
  assert.ok(score('comp', 'comp') > prefix);
  assert.equal(score('zz', 'composer'), null);
  assert.equal(score('', 'composer'), null);
  // A capital after a small letter starts a word.
  assert.ok(score('rev', 'codeReview') > score('rev', 'codereview'));
});

test('the name beats the description, and as good ones keep their order', () => {
  const skills = [
    {name: 'deploy', description: 'Ship a review build'},
    {name: 'review-pr', description: 'Review a pull request'},
    {name: 'pr-review', description: null},
    {name: 'lint', description: 'Fix style'},
  ];
  const named = skill => ({name: skill.name, more: [skill.description]});
  assert.deepEqual(rank('review', skills, named).map(skill => skill.name), ['review-pr', 'pr-review', 'deploy']);
  // A description counts only where one of its words starts with what is typed.
  assert.deepEqual(rank('eview', skills, named).map(skill => skill.name), ['review-pr', 'pr-review']);
  const twins = [{name: 'alpha'}, {name: 'alpine'}, {name: 'alps'}];
  assert.deepEqual(rank('al', twins, item => item).map(item => item.name), ['alpha', 'alpine', 'alps']);
  assert.deepEqual(rank('', twins, item => item), twins);
});

const mentions = [{handle: 'subagent-1', provider: 'codex', name: 'Codex', number: '1'}];
const skills = [
  ...Array.from({length: 8}, (_, i) => ({name: `skill-${i}`, description: null, kind: 'skill'})),
  {name: '/git:commit', description: 'Commit the changes', from: 'toolkit', kind: 'command'},
  {name: 'skill-0', description: 'A second copy', kind: 'skill'},
];
const connectors = [{name: 'github', target: 'https://api.github.com', status: null, enabled: true, removable: true},
  {name: 'off', target: 'x', status: null, enabled: false, removable: true}];

test('@ alone shows subagents at work above the kinds, and omits absent kinds', () => {
  const full = offersFor('', {mentions, skills, connectors, files: [{path: 'a.ts', folder: false}], goal: '/goal'});
  assert.deepEqual(full.map(offer => offer.key), [
    'subagent:subagent-1', 'category:file', 'category:folder', 'category:skill', 'category:subagent', 'category:connector',
  ]);
  const minimal = kindOffers({mentions: [], connectors: [{...connectors[1]}], hasFiles: false});
  assert.deepEqual(minimal.map(offer => offer.key), ['category:skill']);
});

test('narrowed search returns only the picked kind, with goal and commands under Skills', () => {
  const files = [{path: 'docs/goals.md', folder: false}, {path: 'docs', folder: true}];
  assert.deepEqual(offersFor('', {files, kind: 'file'}).map(offer => offer.key), ['file:docs/goals.md']);
  assert.deepEqual(offersFor('', {files, kind: 'folder'}).map(offer => offer.key), ['file:docs']);
  const skillList = offersFor('', {skills, goal: '/goal', kind: 'skill'});
  assert.ok(skillList.some(offer => offer.key === 'goal'));
  assert.ok(skillList.some(offer => offer.key === 'command:git:commit'));
  assert.ok(skillList.some(offer => offer.key === 'skill:skill-0'));
  assert.deepEqual(offersFor('go', {skills, goal: '/goal', kind: 'skill'}).map(offer => offer.key), ['goal', 'command:git:commit']);
  assert.deepEqual(offersFor('git', {mentions, connectors, kind: 'connector'}).map(offer => offer.key), ['connector:github']);
  assert.deepEqual(offersFor('1', {mentions, connectors, kind: 'subagent'}).map(offer => offer.key), ['subagent:subagent-1']);
});

test('sections come in their order when typing straight after @, and the goal sits with the commands', () => {
  const files = [{path: 'docs/goals.md', folder: false}, {path: 'docs', folder: true}];
  const offers = offersFor('go', {mentions, skills, connectors, files, goal: '/goal'});
  assert.deepEqual(offers.map(offer => offer.key), ['file:docs/goals.md', 'file:docs', 'goal', 'command:git:commit']);
  assert.deepEqual(offers.map(sectionOf), ['file', 'file', 'command', 'command']);
  assert.equal(offersFor('goal', {goal: null}).length, 0);
  assert.equal(offersFor('gx', {goal: '/goal'}).length, 0);
});

test('a pick writes what the CLI or the chat reads, including absolute extra folder paths', () => {
  const [goal] = offersFor('goal', {goal: '/goal'});
  assert.equal(offerText(goal), '/goal ');
  assert.equal(offerText({kind: 'file', key: 'f', found: {path: 'src/App.tsx', folder: false}}), '`src/App.tsx` ');
  assert.equal(offerText({kind: 'file', key: 'f', found: {path: 'src', folder: true}}), '`src/` ');
  assert.equal(offerText({kind: 'file', key: 'f', found: {path: '/other/docs/README.md', folder: false, root: 'docs'}}), '`/other/docs/README.md` ');
  assert.equal(offerText({kind: 'category', key: 'category:file', target: 'file', label: 'Files'}), '');
  const [command] = offersFor('commit', {skills});
  assert.equal(offerText(command), '/git:commit ');
  const [subagent] = offersFor('1', {mentions});
  assert.equal(offerText(subagent), '@subagent-1 ');
});
