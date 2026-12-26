import { networkOf } from "./network";
import { normaliseCode } from "./code";
import { ratingsLookup, ratingsRequest } from "./mdblist";
import { homePage, invitePage, notFoundPage, PAGE_CSP } from "./pages";
import { tmdbLookup, tmdbRequest } from "./tmdb";

export { InviteRegistry } from "./registry";

const MAX_BODY_BYTES = 2048;
const TICKET = /^[a-z0-9]{16,1024}$/;

export default {
  async fetch(request: Request, env: Env, ctx: ExecutionContext): Promise<Response> {
    const url = new URL(request.url);
    if (url.pathname.startsWith("/v1/tmdb/")) {
      return handleTmdb(request, env, ctx, url);
    }
    if (url.pathname.startsWith("/v1/ratings/")) {
      return handleRatings(request, env, ctx, url);
    }
    if (url.pathname === "/v1" || url.pathname.startsWith("/v1/")) {
      return handleApi(request, env, url.pathname);
    }
    return handlePage(request, url.pathname);
  },
} satisfies ExportedHandler<Env>;

// ---- Pages: never touch storage, so link previews have no effect. ----

function handlePage(request: Request, pathname: string): Response {
  if (request.method !== "GET" && request.method !== "HEAD") {
    return new Response(null, { status: 405, headers: { Allow: "GET, HEAD" } });
  }
  if (pathname === "/") return html(request, 200, homePage());

  const segment = pathname.slice(1).replace(/\/$/, "");
  const code = segment.includes("/") ? null : normaliseCode(segment);
  if (code) return html(request, 200, invitePage(code));
  return html(request, 404, notFoundPage());
}

function html(request: Request, status: number, body: string): Response {
  return new Response(request.method === "HEAD" ? null : body, {
    status,
    headers: {
      "Content-Type": "text/html; charset=utf-8",
      "Content-Security-Policy": PAGE_CSP,
      "Referrer-Policy": "no-referrer",
      "X-Robots-Tag": "noindex",
      "X-Content-Type-Options": "nosniff",
      "Cache-Control": "public, max-age=300",
    },
  });
}

// ---- API ----

async function handleApi(request: Request, env: Env, pathname: string): Promise<Response> {
  const parts = pathname.split("/").slice(2); // drop "" and "v1"
  if (parts[0] !== "invites" || parts.length > 2) return error(404, "not_found");

  const registry = registryOf(env);

  if (parts.length === 1) {
    if (request.method !== "POST") return methodNotAllowed("POST");
    const ticket = await readTicket(request);
    if (ticket === null) return error(400, "bad_request");
    const revoke = randomToken();
    const result = await registry.create(await clientKey(request), ticket, await sha256Hex(revoke));
    if (!result.ok) return failure(result);
    return json(201, { code: result.code, revoke, expires_at: result.expires_at });
  }

  if (request.method !== "GET" && request.method !== "DELETE") return methodNotAllowed("GET, DELETE");
  const code = normaliseCode(decodeSegment(parts[1] ?? ""));
  if (code === null) return error(400, "bad_request");

  if (request.method === "GET") {
    const result = await registry.resolve(await clientKey(request), code);
    if (!result.ok) return failure(result);
    return json(200, { ticket: result.ticket, expires_at: result.expires_at });
  }

  const token = bearerToken(request);
  const result = await registry.revoke(
    await clientKey(request),
    code,
    token === null ? null : await sha256Hex(token),
  );
  if (!result.ok) return failure(result);
  return new Response(null, { status: 204, headers: { "Cache-Control": "no-store" } });
}

async function handleTmdb(request: Request, env: Env, ctx: ExecutionContext, url: URL): Promise<Response> {
  if (request.method !== "GET") return methodNotAllowed("GET");
  const lookup = tmdbRequest(url.pathname.slice("/v1/tmdb/".length), url.searchParams);
  if (lookup === null) return error(400, "bad_request");
  const { success } = await env.TMDB_LIMIT.limit({ key: await clientKey(request) });
  if (!success) return error(429, "rate_limited", { "Retry-After": "60" });

  const result = await tmdbLookup(lookup, env.TMDB_KEY, ctx);
  if (result.ok) {
    return new Response(result.body, {
      headers: { "Content-Type": "application/json", "Cache-Control": "no-store", "X-Content-Type-Options": "nosniff" },
    });
  }
  switch (result.error) {
    case "rate_limited":
      return error(429, "rate_limited", { "Retry-After": String(result.retry_after ?? 10) });
    case "not_found":
      return error(404, "not_found");
    case "unavailable":
      return error(503, "unavailable");
  }
}

async function handleRatings(request: Request, env: Env, ctx: ExecutionContext, url: URL): Promise<Response> {
  if (request.method !== "GET") return methodNotAllowed("GET");
  const lookup = ratingsRequest(url.pathname.slice("/v1/ratings/".length), url.searchParams);
  if (lookup === null) return error(400, "bad_request");
  const client = await clientKey(request);
  const { success } = await env.RATINGS_LIMIT.limit({ key: client });
  if (!success) return error(429, "rate_limited", { "Retry-After": "60" });

  const result = await ratingsLookup(lookup, env.MDBLIST_KEY, ctx, (requests) =>
    registryOf(env).spendRatings(client, requests),
  );
  if (result.ok) return json(200, result.ratings);
  if (result.error === "rate_limited") {
    return error(429, "rate_limited", { "Retry-After": String(result.retry_after ?? 60) });
  }
  return error(503, "unavailable");
}

type Failure =
  | { error: "rate_limited"; retry_after: number }
  | { error: "busy" | "not_found" | "gone" | "forbidden" };

function failure(result: Failure): Response {
  switch (result.error) {
    case "rate_limited":
      return error(429, "rate_limited", { "Retry-After": String(result.retry_after) });
    case "busy":
      return error(503, "busy");
    case "not_found":
      return error(404, "not_found");
    case "gone":
      return error(410, "gone");
    case "forbidden":
      return error(403, "forbidden");
  }
}

async function readTicket(request: Request): Promise<string | null> {
  const type = request.headers.get("Content-Type") ?? "";
  if (type.split(";")[0]?.trim().toLowerCase() !== "application/json") return null;
  const declared = request.headers.get("Content-Length");
  if (declared !== null && !(Number(declared) <= MAX_BODY_BYTES)) return null;

  const raw = await readCapped(request, MAX_BODY_BYTES);
  if (raw === null) return null;
  let body: unknown;
  try {
    body = JSON.parse(new TextDecoder("utf-8", { fatal: true, ignoreBOM: false }).decode(raw));
  } catch {
    return null;
  }
  if (typeof body !== "object" || body === null || Array.isArray(body)) return null;
  const ticket = (body as Record<string, unknown>).ticket;
  return typeof ticket === "string" && TICKET.test(ticket) ? ticket : null;
}

/** The body, or null if it exceeds `limit` bytes. Stops reading as soon as it does. */
async function readCapped(request: Request, limit: number): Promise<Uint8Array | null> {
  if (!request.body) return new Uint8Array();
  const reader = request.body.getReader();
  const chunks: Uint8Array[] = [];
  let size = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    size += value.byteLength;
    if (size > limit) {
      await reader.cancel();
      return null;
    }
    chunks.push(value);
  }
  const out = new Uint8Array(size);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return out;
}

function decodeSegment(segment: string): string {
  try {
    return decodeURIComponent(segment);
  } catch {
    return "";
  }
}

function bearerToken(request: Request): string | null {
  const match = /^Bearer ([A-Za-z0-9_-]{1,128})$/.exec(request.headers.get("Authorization") ?? "");
  return match?.[1] ?? null;
}

/** A truncated SHA-256 of the client IP. The raw IP is never stored. */
function registryOf(env: Env) {
  return env.INVITES.get(env.INVITES.idFromName("global"));
}

async function clientKey(request: Request): Promise<string> {
  const ip = request.headers.get("CF-Connecting-IP") ?? "unknown";
  return (await sha256Hex(`panorama-invites:${networkOf(ip)}`)).slice(0, 16);
}

function randomToken(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(32));
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "");
}

async function sha256Hex(value: string): Promise<string> {
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(value)));
  return Array.from(digest, (b) => b.toString(16).padStart(2, "0")).join("");
}

function json(status: number, body: unknown, headers: Record<string, string> = {}): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: {
      "Content-Type": "application/json",
      "Cache-Control": "no-store",
      "X-Content-Type-Options": "nosniff",
      ...headers,
    },
  });
}

function error(status: number, code: string, headers: Record<string, string> = {}): Response {
  return json(status, { error: code }, headers);
}

function methodNotAllowed(allow: string): Response {
  return error(405, "method_not_allowed", { Allow: allow });
}
