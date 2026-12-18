// The relay's two pages, `/` (sign in, the paired phones, sign out, delete the account) and `/device` (approve or deny
// a computer's sign-in). Both are static files in public/; they pass through here only to go out with their security
// headers and, when Turnstile is on, its site key in a meta tag, as Relua's account page does it.
import type { Env } from "./env";
import { CSP, HSTS, PERMISSIONS_POLICY, TURNSTILE_CSP } from "./http";

export async function page(request: Request, env: Env): Promise<Response> {
  const siteKey = env.TURNSTILE_SITE_KEY?.trim() ?? "";
  const headers = new Headers(request.headers);
  headers.delete("if-none-match");
  headers.delete("if-modified-since");
  let res = await env.ASSETS.fetch(new Request(request.url, { method: "GET", headers }));
  if (res.status === 200 && siteKey && (res.headers.get("content-type") ?? "").includes("text/html")) {
    res = new HTMLRewriter()
      .on('meta[name="turnstile-site-key"]', {
        element(meta) {
          meta.setAttribute("content", siteKey);
        },
      })
      .transform(res);
  }
  const out = new Headers(res.headers);
  out.set("Content-Security-Policy", siteKey ? TURNSTILE_CSP : CSP);
  out.set("X-Content-Type-Options", "nosniff");
  out.set("Referrer-Policy", "no-referrer");
  out.set("Permissions-Policy", PERMISSIONS_POLICY);
  out.set("Strict-Transport-Security", HSTS);
  out.set("X-Frame-Options", "DENY");
  // no-transform: Cloudflare adds nothing of its own to the page on the way out (its analytics script, for one).
  out.set("Cache-Control", "no-store, no-transform");
  out.delete("ETag");
  out.delete("Last-Modified");
  return new Response(res.body, { status: res.status, headers: out });
}
