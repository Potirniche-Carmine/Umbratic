import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {join} from 'node:path';
import test from 'node:test';
import {repositoryRoot} from '../../scripts/release/version.mjs';

const read = path => readFileSync(join(repositoryRoot, path), 'utf8');

// Unlike Relua, the installed app keeps the local-networking allowance: its interface talks to its own
// engine at ws://127.0.0.1. Beyond that, plain connections go only to Tailscale (100.64.0.0/10 and ts.net names),
// where Environments reach another computer's engine; the link is end-to-end encrypted by Noise and by Tailscale.
// App Transport Security still requires HTTPS for every other host.
test('the app allows plain connections only to this Mac and to Tailscale', () => {
  const plist = read('macos/Umbratic-macOS/Info.plist');
  assert.doesNotMatch(plist, /NSAllowsArbitraryLoads/);
  const transport = /<key>NSAppTransportSecurity<\/key>\s*<dict>([\s\S]*?)\n\t<\/dict>/.exec(plist);
  assert.ok(transport, 'The interface needs the local-networking allowance to reach the engine.');
  assert.match(transport[1], /<key>NSAllowsLocalNetworking<\/key>\s*<true\/>/);
  const exceptions = [...transport[1].matchAll(/<key>([^<]+)<\/key>\s*<dict>/g)].map(match => match[1]).filter(key => key !== 'NSExceptionDomains');
  assert.deepEqual(exceptions.sort(), ['100.64.0.0/10', 'ts.net']);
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
