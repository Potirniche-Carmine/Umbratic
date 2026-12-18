// Serves the relay on this computer for tests: `npm run dev:test -- --port 8799 [--owner <keys>] [--state <folder>]`.
//
// It runs wrangler.test.jsonc (src/test-entry.js) in a folder of its own: a new empty one each time unless --state
// names one to keep. --owner sets OWNER, the keys separated by commas; a test may also set it with `POST /test/owner`
// (README.md "Local relay for tests"). Prints `ready http://127.0.0.1:<port>` once it answers, and stops the server
// when it is stopped.
import { spawn } from "node:child_process";
import { mkdtempSync, mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const WRANGLER = join(ROOT, "node_modules", "wrangler", "bin", "wrangler.js");
const CONFIG = join(ROOT, "wrangler.test.jsonc");

function arg(name) {
  const i = process.argv.indexOf(`--${name}`);
  return i >= 0 ? process.argv[i + 1] : undefined;
}
const port = Number(arg("port") ?? process.env.PORT ?? 8799);
if (!Number.isInteger(port) || port <= 0 || port > 65535) {
  console.error("--port must be a port number");
  process.exit(2);
}
const owner = arg("owner");
if (owner !== undefined && !/^[A-Za-z0-9_,-]+$/.test(owner)) {
  console.error("--owner must be keys in base64url, separated by commas");
  process.exit(2);
}
const state = arg("state") ? resolve(arg("state")) : mkdtempSync(join(tmpdir(), "umbratic-relay-"));
mkdirSync(state, { recursive: true });
const origin = `http://127.0.0.1:${port}`;

// Wrangler writes its own logs and settings under the home folder; here they stay beside the state.
const env = {
  ...process.env,
  WRANGLER_LOG_PATH: join(state, "logs"),
  WRANGLER_SEND_METRICS: "false",
  CLOUDFLARE_API_TOKEN: "",
  CLOUDFLARE_ACCOUNT_ID: "",
};

const server = spawn(
  process.execPath,
  [
    WRANGLER, "dev", "--config", CONFIG, "--ip", "127.0.0.1", "--port", String(port), "--persist-to", state,
    ...(owner ? ["--var", `OWNER:${owner}`] : []),
    "--show-interactive-dev-session=false", "--log-level", process.env.RELAY_LOG_LEVEL ?? "warn",
  ],
  { cwd: ROOT, env, stdio: ["ignore", "pipe", "pipe"] },
);
const quiet = process.argv.includes("--quiet");
server.stdout.on("data", (d) => quiet || process.stdout.write(d));
server.stderr.on("data", (d) => quiet || process.stderr.write(d));
const stop = () => server.kill("SIGTERM");
process.on("SIGINT", stop);
process.on("SIGTERM", stop);
process.on("exit", stop);
server.on("exit", (code) => process.exit(code ?? 0));

for (let i = 0; i < 600; i++) {
  try {
    const r = await fetch(`${origin}/test/stats`);
    if (r.ok) {
      console.log(`ready ${origin}`);
      console.log(`state ${state}`);
      break;
    }
  } catch {
    // Not up yet.
  }
  await new Promise((r) => setTimeout(r, 100));
  if (i === 599) {
    console.error("the relay did not start");
    stop();
    process.exit(1);
  }
}
