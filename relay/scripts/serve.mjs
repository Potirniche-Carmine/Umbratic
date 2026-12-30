// Runs the relay on a computer or server of your own, with Cloudflare's open-source runtime, for a web server in front
// of it to give HTTPS (README.md "On your own server"):
//
//   npm start -- --owner <key>[,<key>] [--port 8787] [--state ./state]
//
// It serves src/relay.js, the same file Cloudflare would run, on 127.0.0.1 only. `--owner` is the key Settings › Phone & remote
// shows; `--state` is the folder its pairings are kept in, ./state unless another is named.
import { spawn } from "node:child_process";
import { mkdirSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const WRANGLER = join(ROOT, "node_modules", "wrangler", "bin", "wrangler.js");

function arg(name) {
  const i = process.argv.indexOf(`--${name}`);
  return i >= 0 ? process.argv[i + 1] : undefined;
}
const owner = arg("owner") ?? "";
const keys = owner.split(/[\s,]+/).filter(Boolean);
if (keys.length === 0 || !keys.every((key) => /^[A-Za-z0-9_-]{43}$/.test(key))) {
  console.error("--owner must be the key Settings › Phone & remote shows (43 letters and digits), or several separated by commas.");
  process.exit(2);
}
const port = Number(arg("port") ?? process.env.PORT ?? 8787);
if (!Number.isInteger(port) || port <= 0 || port > 65535) {
  console.error("--port must be a port number");
  process.exit(2);
}
const state = resolve(arg("state") ?? join(ROOT, "state"));
mkdirSync(state, { recursive: true });

const server = spawn(
  process.execPath,
  [
    WRANGLER, "dev", "--config", join(ROOT, "wrangler.jsonc"), "--ip", "127.0.0.1", "--port", String(port), "--persist-to", state,
    "--var", `OWNER:${keys.join(" ")}`, "--show-interactive-dev-session=false", "--log-level", process.env.RELAY_LOG_LEVEL ?? "warn",
  ],
  {
    cwd: ROOT,
    // Nothing of Cloudflare's is asked or told: it runs here alone.
    env: { ...process.env, WRANGLER_SEND_METRICS: "false", WRANGLER_LOG_PATH: join(state, "logs"), CLOUDFLARE_API_TOKEN: "", CLOUDFLARE_ACCOUNT_ID: "" },
    stdio: ["ignore", "inherit", "inherit"],
  },
);
console.log(`The relay is at http://127.0.0.1:${port}, for this computer only. Put a web server with HTTPS in front of it.`);
const stop = () => server.kill("SIGTERM");
process.on("SIGINT", stop);
process.on("SIGTERM", stop);
server.on("exit", (code) => process.exit(code ?? 0));
