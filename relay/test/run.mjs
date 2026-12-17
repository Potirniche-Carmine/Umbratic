// `npm test`: checks that the deployed bundle holds none of the test routes, then serves the relay locally
// (scripts/dev-test.mjs, a fresh database) and runs test/e2e.mjs against it.
import { spawn, spawnSync } from "node:child_process";
import { mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const WRANGLER = join(ROOT, "node_modules", "wrangler", "bin", "wrangler.js");
const scratch = mkdtempSync(join(tmpdir(), "umbratic-relay-test-"));
const env = { ...process.env, WRANGLER_LOG_PATH: join(scratch, "logs"), WRANGLER_SEND_METRICS: "false", WRANGLER_HIDE_BANNER: "true" };

// 1. What `wrangler deploy` would upload (wrangler.jsonc) has no way to read codes, run SQL or move a clock.
const out = join(scratch, "bundle");
const dry = spawnSync(process.execPath, [WRANGLER, "deploy", "--dry-run", "--outdir", out, "--config", join(ROOT, "wrangler.jsonc")], {
  cwd: ROOT,
  env,
  encoding: "utf8",
});
if (dry.status !== 0) {
  console.log(dry.stdout, dry.stderr);
  console.log("FAIL  the production bundle builds");
  process.exit(1);
}
const bundle = readdirSync(out)
  .filter((f) => f.endsWith(".js"))
  .map((f) => readFileSync(join(out, f), "utf8"))
  .join("\n");
const leaks = ["/test/code", "/test/sql", "advanceClock", "test:clock", "/test/cron"].filter((s) => bundle.includes(s));
if (leaks.length > 0 || !bundle.includes("umbratic-relay-v1")) {
  console.log(`FAIL  the production bundle holds test routes: ${leaks.join(", ")}`);
  process.exit(1);
}
console.log("PASS  the production bundle holds none of the test routes");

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
