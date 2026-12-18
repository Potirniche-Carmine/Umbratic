// `npm test`: checks that what is deployed holds none of the test routes, then serves the relay locally
// (scripts/dev-test.mjs, fresh storage) and runs test/e2e.mjs against it.
import { spawn, spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const WRANGLER = join(ROOT, "node_modules", "wrangler", "bin", "wrangler.js");
const scratch = mkdtempSync(join(tmpdir(), "umbratic-relay-test-"));
const env = { ...process.env, WRANGLER_LOG_PATH: join(scratch, "logs"), WRANGLER_SEND_METRICS: "false", WRANGLER_HIDE_BANNER: "true" };

// 1. What is deployed is src/relay.js as it is written (wrangler.jsonc, and the engine uploads the same file): it imports
// nothing but cloudflare:workers and has no way to move a clock or set a count. wrangler.jsonc must also build.
const source = readFileSync(join(ROOT, "src", "relay.js"), "utf8");
const imports = [...source.matchAll(/^\s*import\b[^;]*?from\s+"([^"]+)"/gm)].map((m) => m[1]);
const leaks = ["/test/", "testClock", "testFrames", "testCount", "test:clock"].filter((s) => source.includes(s));
if (leaks.length > 0 || imports.some((i) => i !== "cloudflare:workers") || !source.includes("umbratic-relay-v1")) {
  console.log(`FAIL  src/relay.js holds test routes or imports: ${[...leaks, ...imports.filter((i) => i !== "cloudflare:workers")].join(", ")}`);
  process.exit(1);
}
const dry = spawnSync(process.execPath, [WRANGLER, "deploy", "--dry-run", "--outdir", join(scratch, "bundle"), "--config", join(ROOT, "wrangler.jsonc")], {
  cwd: ROOT,
  env,
  encoding: "utf8",
});
if (dry.status !== 0) {
  console.log(dry.stdout, dry.stderr);
  console.log("FAIL  wrangler.jsonc builds");
  process.exit(1);
}
console.log("PASS  what is deployed holds none of the test routes, and imports only cloudflare:workers");

// 2. The relay on a free port, then the tests.
const port = await new Promise((resolve) => {
  const s = createServer();
  s.listen(0, "127.0.0.1", () => {
    const p = s.address().port;
    s.close(() => resolve(p));
  });
});
const server = spawn(process.execPath, [join(ROOT, "scripts", "dev-test.mjs"), "--port", String(port), "--state", join(scratch, "state"), "--quiet"], {
  cwd: ROOT,
  env,
  stdio: ["ignore", "pipe", "inherit"],
});
const stop = () => server.kill("SIGTERM");
process.on("exit", stop);
const ready = await new Promise((resolve) => {
  let text = "";
  server.stdout.on("data", (d) => {
    text += d;
    if (text.includes("ready ")) resolve(true);
  });
  server.on("exit", () => resolve(false));
});
if (!ready) {
  console.log("FAIL  the local relay started");
  process.exit(1);
}
const tests = spawnSync(process.execPath, [join(ROOT, "test", "e2e.mjs")], {
  cwd: ROOT,
  env: { ...env, BASE_URL: `http://127.0.0.1:${port}` },
  stdio: "inherit",
});
stop();
rmSync(scratch, { recursive: true, force: true });
process.exit(tests.status ?? 1);
