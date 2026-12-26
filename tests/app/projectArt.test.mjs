import assert from 'node:assert/strict';
import Module from 'node:module';
import test from 'node:test';

// colors.ts picks a font by platform; the palettes need nothing from React Native.
const load = Module._load;
Module._load = (name, ...rest) => (name === 'react-native' ? {Platform: {select: options => options.default}} : load(name, ...rest));
const {projectPalettes} = await import('../../packages/app/src/colors.js');
const {newSeed, projectArt} = await import('../../packages/app/src/projectArt.js');

const seeds = Array.from({length: 300}, (_, index) => `seed-${index}`);

test('a seed always draws the same picture', () => {
  for (const seed of seeds.slice(0, 40)) assert.deepEqual(projectArt(seed), projectArt(seed));
});

test('different seeds draw different pictures', () => {
  assert.equal(new Set(seeds.map(seed => JSON.stringify(projectArt(seed)))).size, seeds.length);
});

test('a picture uses one palette, and only finite numbers', () => {
  const used = new Set();
  for (const seed of seeds) {
    const {ground, shapes} = projectArt(seed);
    const palette = projectPalettes.findIndex(colors => [ground.from, ground.to, ...shapes.map(shape => shape.fill)].every(color => colors.includes(color)));
    assert.notEqual(palette, -1, seed);
    used.add(palette);
    assert.ok(shapes.length > 0, seed);
    for (const shape of shapes) {
      assert.doesNotMatch(shape.d, /NaN|Infinity|undefined/, seed);
      assert.ok(shape.opacity > 0 && shape.opacity <= 1, seed);
    }
  }
  assert.equal(used.size, projectPalettes.length);
});

test('new seeds are 16 hex digits and do not repeat', () => {
  const made = Array.from({length: 200}, newSeed);
  assert.ok(made.every(seed => /^[0-9a-f]{16}$/.test(seed)));
  assert.equal(new Set(made).size, made.length);
});
