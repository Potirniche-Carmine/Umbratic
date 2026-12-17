import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import {signingPlan, resolveSigner, signApp, requireDistributionSignature, appEntitlements} from '../../scripts/macos/sign-app.mjs';
import {notarizeApp} from '../../scripts/macos/notarize-app.mjs';

const fingerprint = '1234567890ABCDEF1234567890ABCDEF12345678';
const name = 'Developer ID Application: Example Developer (ABCDEFGHIJ)';
const identities = `  1) ${fingerprint} "${name}"\n  1 valid identities found\n`;
const metadata = `Authority=${name}\nTeamIdentifier=ABCDEFGHIJ\nCodeDirectory v=20500 flags=0x10000(runtime)\nTimestamp=Oct 19, 2026 at 1:00:00 PM\n`;
function fixture(t) {
  const directory = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'umbratic-signing-')));
  t.after(() => fs.rmSync(directory, {recursive: true, force: true}));
  const app = path.join(directory, 'With spaces', 'Umbratic.app');
  for (const relative of ['Contents/MacOS/Umbratic', 'Contents/MacOS/umbratic-engine', 'Contents/Helpers/UmbraticUpdateHelper', 'Contents/Frameworks/hermes.framework/Versions/0/hermes']) {
    const file = path.join(app, relative); fs.mkdirSync(path.dirname(file), {recursive: true}); fs.writeFileSync(file, Buffer.from('cffaedfe00000000', 'hex'));
  }
  fs.symlinkSync('0', path.join(app, 'Contents/Frameworks/hermes.framework/Versions/Current'));
  fs.mkdirSync(path.join(app, 'Contents/Resources/privacy.bundle'), {recursive: true});
  fs.writeFileSync(path.join(app, 'Contents/Resources/privacy.bundle/Info.plist'), 'resource-only');
  return {app, directory};
}

const posixOnly = process.platform === 'win32' ? {skip: 'POSIX symlinks required'} : {};

test('signing order handles framework versions, engine, helper, spaces and resource-only bundles', posixOnly, t => {
  const {app} = fixture(t), plan = signingPlan(app);
  assert.equal(plan.at(-1), app);
  assert.ok(plan.indexOf(path.join(app, 'Contents/Frameworks/hermes.framework/Versions/0/hermes')) < plan.indexOf(path.join(app, 'Contents/Frameworks/hermes.framework/Versions/0')));
  assert.ok(plan.indexOf(path.join(app, 'Contents/Frameworks/hermes.framework/Versions/0')) < plan.indexOf(path.join(app, 'Contents/Frameworks/hermes.framework')));
  assert.ok(plan.includes(path.join(app, 'Contents/Helpers/UmbraticUpdateHelper')));
  // The engine is signed on its own, before the app that contains it.
  assert.ok(plan.indexOf(path.join(app, 'Contents/MacOS/umbratic-engine')) < plan.indexOf(app));
  assert.ok(!plan.some(item => item.endsWith('privacy.bundle') || item.endsWith('Versions/Current')));
  assert.ok(!plan.includes(path.join(app, 'Contents/MacOS/Umbratic')));
});
test('signing rejects a missing helper or engine and links outside the bundle', posixOnly, t => {
  const {app, directory} = fixture(t);
  fs.symlinkSync(directory, path.join(app, 'Contents/escape'));
  assert.throws(() => signingPlan(app), /escapes/);
  fs.unlinkSync(path.join(app, 'Contents/escape'));
  fs.renameSync(path.join(app, 'Contents/MacOS/umbratic-engine'), path.join(directory, 'engine'));
  assert.throws(() => signingPlan(app), /engine or the trusted update helper is missing/);
  fs.renameSync(path.join(directory, 'engine'), path.join(app, 'Contents/MacOS/umbratic-engine'));
  fs.unlinkSync(path.join(app, 'Contents/Helpers/UmbraticUpdateHelper'));
  assert.throws(() => signingPlan(app), /helper is missing/);
});
test('only an exact, unambiguous Developer ID identity may sign distribution code', () => {
  const run = () => identities;
  assert.equal(resolveSigner(fingerprint.toLowerCase(), run).identity, fingerprint);
  assert.equal(resolveSigner(name, run).team, 'ABCDEFGHIJ');
  assert.throws(() => resolveSigner('Example Developer', run), /exactly identify/);
  assert.throws(() => resolveSigner('', run), /empty/);
  assert.throws(() => resolveSigner(fingerprint, () => identities + identities), /exactly identify/);
  assert.throws(() => resolveSigner(fingerprint, () => identities.replace('Developer ID Application:', 'Apple Development:')), /Developer ID Application/);
  assert.equal(resolveSigner(undefined, () => assert.fail('Development must not inspect the keychain')).identity, '-');
});
test('distribution signing timestamps every code object and grants entitlements only to the app and its engine', posixOnly, t => {
  const {app} = fixture(t), calls = [];
  signApp(app, {identity: fingerprint, run: (program, args) => {
    calls.push({program, args});
    return program.endsWith('security') ? identities : args.includes('--display') ? metadata : '';
  }});
  const signs = calls.filter(call => call.args.includes('--sign'));
  assert.equal(signs.length, signingPlan(app).length);
  for (const {args} of signs) {
    assert.ok(args.includes('--timestamp') && args.includes('runtime'));
    assert.equal(args.includes('--deep'), false);
    // The engine hears the microphone for dictation with a model; the update helper and the rest get nothing.
    assert.equal(args.includes('--entitlements'), args.at(-1) === app || args.at(-1) === path.join(app, 'Contents/MacOS/umbratic-engine'));
    assert.equal(args[args.indexOf('--sign') + 1], fingerprint);
  }
  const appSign = signs.at(-1).args;
  assert.equal(appSign.at(-1), app);
  assert.equal(appSign[appSign.indexOf('--entitlements') + 1], appEntitlements);
  assert.match(fs.readFileSync(appEntitlements, 'utf8'), /<key>com\.apple\.security\.device\.audio-input<\/key>\s*<true\/>/);
  const engineSign = signs.find(({args}) => args.at(-1) === path.join(app, 'Contents/MacOS/umbratic-engine')).args;
  assert.equal(engineSign[engineSign.indexOf('--entitlements') + 1], appEntitlements);
  assert.deepEqual(calls.at(-1).args, ['--verify', '--deep', '--strict', app]);
});
test('ad-hoc packaging refuses an existing Developer ID signature before modifying it', posixOnly, t => {
  const {app} = fixture(t), calls = [];
  assert.throws(() => signApp(app, {identity: '-', run: (_program, args) => { calls.push(args); return metadata; }}), /Refusing/);
  assert.equal(calls.some(args => args.includes('--sign')), false);
});
test('signing failure stops without any fallback identity', posixOnly, t => {
  const {app} = fixture(t), signs = [];
  assert.throws(() => signApp(app, {identity: fingerprint, run: (program, args) => {
    if (program.endsWith('security')) return identities;
    if (args.includes('--sign')) { signs.push(args); throw new Error('Keychain denied access'); }
    return metadata;
  }}), /Keychain denied/);
  assert.equal(signs.length, 1); assert.ok(!signs[0].includes('-'));
});
test('distribution verification requires runtime, timestamp and requested team', () => {
  requireDistributionSignature(metadata);
  for (const line of ['Authority=', 'TeamIdentifier=', 'CodeDirectory ', 'Timestamp='])
    assert.throws(() => requireDistributionSignature(metadata.split('\n').filter(value => !value.startsWith(line)).join('\n')), /requires/);
  assert.throws(() => requireDistributionSignature(metadata, {name, team: 'XXXXXXXXXX'}), /does not match/);
});
test('stapling retries transient failures without resubmitting, then gives up', posixOnly, t => {
  const {app, directory} = fixture(t);
  const submit = () => ({status: 0, stdout: JSON.stringify({id: '12345678-1234-1234-1234-123456789abc', status: 'Accepted'})});
  const attempt = (failures, name) => {
    let staples = 0, submissions = 0; const waits = [];
    const outcome = () => notarizeApp(app, {profile: 'release', outputDirectory: path.join(directory, name), wait: milliseconds => waits.push(milliseconds),
      submit: args => { submissions++; return submit(args); },
      run: (program, args) => { if (args.includes('staple') && ++staples <= failures) throw new Error('xcrun failed: The network connection was lost.'); return metadata; }});
    return {outcome, counts: () => ({staples, submissions, waits})};
  };
  const recovered = attempt(2, 'recovered');
  assert.equal(recovered.outcome().stapled, true);
  assert.deepEqual(recovered.counts(), {staples: 3, submissions: 1, waits: [15000, 30000]});
  const exhausted = attempt(Infinity, 'exhausted');
  assert.throws(exhausted.outcome, /network connection was lost/);
  assert.deepEqual(exhausted.counts(), {staples: 5, submissions: 1, waits: [15000, 30000, 45000, 60000]});
});
test('notarization refuses missing profile or ad-hoc app before upload', posixOnly, t => {
  const {app, directory} = fixture(t);
  const submit = () => assert.fail('Unexpected submission');
  assert.throws(() => notarizeApp(app, {profile: '', submit}), /keychain profile/);
  assert.throws(() => notarizeApp(app, {profile: 'release', run: () => 'Signature=adhoc', submit, outputDirectory: path.join(directory, 'notary')}), /Distribution requires/);
});
test('accepted notarization staples before verification and never re-signs', posixOnly, t => {
  const {app, directory} = fixture(t), calls = [];
  const receipt = notarizeApp(app, {profile: 'profile with spaces', outputDirectory: path.join(directory, 'notary'),
    run: (program, args) => { calls.push([program, ...args]); return metadata; },
    submit: args => {
      calls.push(['submit', ...args]);
      assert.equal(args[args.indexOf('--keychain-profile') + 1], 'profile with spaces');
      assert.ok(args.includes('--wait') && args.includes('--timeout'));
      return {status: 0, stdout: JSON.stringify({id: '12345678-1234-1234-1234-123456789abc', status: 'Accepted'})};
    },
  });
  assert.ok(fs.existsSync(receipt.receipt));
  assert.equal(calls.some(args => args.includes('--sign')), false);
  const staple = calls.findIndex(args => args.includes('staple'));
  assert.ok(staple > calls.findIndex(args => args[0] === 'submit'));
  assert.ok(calls.findIndex(args => args.includes('validate')) > staple);
  assert.equal(calls.at(-1)[0], '/usr/sbin/spctl');
});
test('notary rejection and timeouts preserve diagnostics without stapling or resubmitting', posixOnly, t => {
  const {app, directory} = fixture(t);
  for (const status of ['Invalid', 'In Progress']) {
    const calls = []; let submissions = 0;
    assert.throws(() => notarizeApp(app, {profile: 'release', outputDirectory: path.join(directory, status), run: (program, args) => { calls.push([program, ...args]); return metadata; },
      submit: () => { submissions++; return {status: status === 'Invalid' ? 0 : 1, stdout: JSON.stringify({id: '12345678-1234-1234-1234-123456789abc', status})}; },
    }), /was not accepted/);
    assert.equal(submissions, 1); assert.equal(calls.some(args => args.includes('staple')), false);
    assert.equal(calls.some(args => args.includes('log')), status === 'Invalid');
    assert.ok(fs.existsSync(path.join(directory, status, 'submission.json')));
  }
});
