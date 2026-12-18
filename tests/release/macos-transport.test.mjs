import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {join} from 'node:path';
import test from 'node:test';
import {repositoryRoot} from '../../scripts/release/version.mjs';

const read = path => readFileSync(join(repositoryRoot, path), 'utf8');

// Unlike Relua, the installed app keeps the local-networking allowance: its interface talks to its own
// engine at ws://127.0.0.1. App Transport Security still requires HTTPS for every other host.
test('the app allows plain connections only to this Mac', () => {
  const plist = read('macos/Umbratic-macOS/Info.plist');
  const transport = /<key>NSAppTransportSecurity<\/key>\s*<dict>([\s\S]*?)<\/dict>/.exec(plist);
  assert.ok(transport, 'The interface needs the local-networking allowance to reach the engine.');
  assert.deepEqual([...transport[1].matchAll(/<key>([^<]+)<\/key>/g)].map(match => match[1]), ['NSAllowsLocalNetworking']);
  assert.doesNotMatch(plist, /NSAllowsArbitraryLoads|NSExceptionDomains/);
});

test('the updater never requests plain HTTP', () => {
  for (const path of ['native/macos/UMUpdater.mm', 'native/macos/UMUpdateSupport.mm', 'native/macos/UmbraticUpdate.mm', 'native/shared/UpdateRelease.h'])
    assert.doesNotMatch(read(path), /["'`]http:\/\//, `${path} must use HTTPS.`);
});

test('the engine picks a free port, kept for an engine started again, and the host keeps nothing in user defaults or HTTP storage', () => {
  const delegate = read('macos/Umbratic-macOS/AppDelegate.mm');
  // 0 until the first engine answers, then the port it took, so the interface's reconnect finds an engine started again.
  assert.match(delegate, /@\[@"--owned", @"--port", \[NSString stringWithFormat:@"%lu", \(unsigned long\)_enginePort\]\]/);
  assert.doesNotMatch(delegate, /NSUserDefaults|setFrameAutosaveName/);
  assert.match(delegate, /RCTSetCustomNSURLSessionConfigurationProvider/);
  assert.match(delegate, /ephemeralSessionConfiguration/);
});
