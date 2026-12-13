import { env, exports } from "cloudflare:workers";
import { reset, runDurableObjectAlarm, runInDurableObject } from "cloudflare:test";
import { afterEach, describe, expect, it } from "vitest";
import { ALPHABET, generateCode, normaliseCode } from "../src/code";
import { networkOf } from "../src/network";
import { CLEANUP_INTERVAL, INVITE_TTL, InviteRegistry, TOMBSTONE_GRACE } from "../src/registry";

const BASE = "https://panorama.pbilly.dev";
const TICKET = "endpointabc123" + "x".repeat(40);
const T0 = 1_800_000_000;

let ipCounter = 0;
function freshIp(): string {
  ipCounter += 1;
  return `203.0.113.${ipCounter}`;
}

function registry() {
  return env.INVITES.get(env.INVITES.idFromName("global"));
}

async function setNow(seconds: number): Promise<void> {
  await runInDurableObject(registry(), (instance: InviteRegistry) => {
    instance.clock = () => seconds;
  });
}

async function rowCount(): Promise<{ invites: number; windows: number }> {
  return runInDurableObject(registry(), (_instance: InviteRegistry, state) => ({
    invites: state.storage.sql.exec<{ n: number }>("SELECT COUNT(*) AS n FROM invites").one().n,
    windows: state.storage.sql
      .exec<{ n: number }>("SELECT COUNT(*) AS n FROM invite_rate_windows")
      .one().n,
  }));
}

function call(path: string, init: RequestInit & { ip?: string } = {}): Promise<Response> {
  const headers = new Headers(init.headers);
  headers.set("CF-Connecting-IP", init.ip ?? "198.51.100.1");
  return exports.default.fetch(new Request(BASE + path, { ...init, headers }));
}

function create(ticket: unknown = TICKET, ip?: string): Promise<Response> {
  return call("/v1/invites", {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ ticket }),
    ip,
  });
}

async function created(ip?: string): Promise<{ code: string; revoke: string; expires_at: number }> {
  const response = await create(TICKET, ip);
  expect(response.status).toBe(201);
  return response.json();
}

function resolve(code: string, ip?: string): Promise<Response> {
  return call(`/v1/invites/${code}`, { ip });
}

function revoke(code: string, token?: string, ip?: string): Promise<Response> {
  return call(`/v1/invites/${code}`, {
    method: "DELETE",
    headers: token === undefined ? {} : { Authorization: `Bearer ${token}` },
    ip,
  });
}

afterEach(async () => {
  await reset();
});

describe("clients", () => {
  it("counts IPv6 by /64 and IPv4 by address", () => {
    expect(networkOf("203.0.113.9")).toBe("203.0.113.9");
    expect(networkOf("::ffff:203.0.113.9")).toBe("203.0.113.9");
    expect(networkOf("2001:db8:1:2:3:4:5:6")).toBe("2001:db8:1:2::/64");
    expect(networkOf("2001:DB8:0001:0002::9")).toBe("2001:db8:1:2::/64");
    expect(networkOf("2001:db8::1")).toBe("2001:db8:0:0::/64");
    expect(networkOf("::1")).toBe("0:0:0:0::/64");
    expect(networkOf("fe80::1:2:3:4")).toBe("fe80:0:0:0::/64");
  });
});

describe("codes", () => {
  it("normalises case, hyphens and look-alike letters", () => {
    expect(normaliseCode(" k7mp-4xqr ")).toBe("K7MP4XQR");
    expect(normaliseCode("K7MP4XQR")).toBe("K7MP4XQR");
    expect(normaliseCode("iLoO-1100")).toBe("11001100");
    expect(normaliseCode("K7MP4XQ")).toBeNull();
    expect(normaliseCode("K7MP4XQRS")).toBeNull();
    expect(normaliseCode("K7MP4XQU")).toBeNull();
    expect(normaliseCode("K7MP 4XQR")).toBeNull();
  });

  it("generates canonical 8-character codes", () => {
    for (let i = 0; i < 200; i++) {
      const code = generateCode();
      expect(code).toHaveLength(8);
      expect([...code].every((c) => ALPHABET.includes(c))).toBe(true);
      expect(normaliseCode(code)).toBe(code);
    }
  });
});

describe("API", () => {
  it("creates, resolves and revokes an invite", async () => {
    await setNow(T0);
    const response = await create();
    expect(response.status).toBe(201);
    expect(response.headers.get("Cache-Control")).toBe("no-store");
    expect(response.headers.get("Content-Type")).toBe("application/json");
    const invite = (await response.json()) as { code: string; revoke: string; expires_at: number };
    expect(Object.keys(invite).sort()).toEqual(["code", "expires_at", "revoke"]);
    expect(invite.code).toMatch(/^[0-9A-HJKMNP-TV-Z]{8}$/);
    expect(invite.revoke).toMatch(/^[A-Za-z0-9_-]{43}$/);
    expect(invite.expires_at).toBe(T0 + INVITE_TTL);

    const resolved = await resolve(invite.code);
    expect(resolved.status).toBe(200);
    expect(resolved.headers.get("Cache-Control")).toBe("no-store");
    expect(await resolved.json()).toEqual({ ticket: TICKET, expires_at: T0 + INVITE_TTL });

    const revoked = await revoke(invite.code, invite.revoke);
    expect(revoked.status).toBe(204);
    expect(await revoked.text()).toBe("");

    const after = await resolve(invite.code);
    expect(after.status).toBe(410);
    expect(await after.json()).toEqual({ error: "gone" });
  });

  it("stores only a hash of the revoke token and keeps no ticket after revoking", async () => {
    const invite = await created();
    const row = await runInDurableObject(registry(), (_i: InviteRegistry, state) =>
      state.storage.sql.exec<{ revoke_hash: string }>("SELECT revoke_hash FROM invites").one(),
    );
    expect(row.revoke_hash).toMatch(/^[0-9a-f]{64}$/);
    expect(row.revoke_hash).not.toContain(invite.revoke);

    await revoke(invite.code, invite.revoke);
    const ticket = await runInDurableObject(registry(), (_i: InviteRegistry, state) =>
      state.storage.sql.exec<{ ticket: string }>("SELECT ticket FROM invites").one().ticket,
    );
    expect(ticket).toBe("");
  });

  it("resolves lowercase, hyphenated and look-alike spellings", async () => {
    const { code } = await created();
    const spelled = `${code.slice(0, 4)}-${code.slice(4)}`
      .toLowerCase()
      .replaceAll("1", "l")
      .replaceAll("0", "o");
    const response = await resolve(spelled);
    expect(response.status).toBe(200);
  });

  it("rejects a malformed code with 400", async () => {
    for (const bad of ["K7MP4XQ", "K7MP4XQRS", "K7MP4XQU", "%E2%9C%93"]) {
      const response = await resolve(bad);
      expect(response.status).toBe(400);
      expect(await response.json()).toEqual({ error: "bad_request" });
    }
    expect((await revoke("nope", "x")).status).toBe(400);
  });

  it("answers 404 for a code that was never issued", async () => {
    const response = await resolve("K7MP4XQR");
    expect(response.status).toBe(404);
    expect(await response.json()).toEqual({ error: "not_found" });
    // Revoking can't tell a code never issued from a wrong token.
    expect((await revoke("K7MP4XQR", "token")).status).toBe(403);
  });

  it("answers 410 once an invite expires, until its tombstone is cleaned up", async () => {
    await setNow(T0);
    const invite = await created();
    await setNow(T0 + INVITE_TTL - 1);
    expect((await resolve(invite.code)).status).toBe(200);
    await setNow(T0 + INVITE_TTL);
    const response = await resolve(invite.code);
    expect(response.status).toBe(410);
    expect(await response.json()).toEqual({ error: "gone" });
    // Revoking an expired invite with the right token still succeeds.
    expect((await revoke(invite.code, invite.revoke)).status).toBe(204);
  });

  it("rejects a wrong or missing revoke token with 403", async () => {
    const invite = await created();
    for (const token of [undefined, "wrong", invite.revoke.slice(1)]) {
      const response = await revoke(invite.code, token);
      expect(response.status).toBe(403);
      expect(await response.json()).toEqual({ error: "forbidden" });
    }
    const basic = await call(`/v1/invites/${invite.code}`, {
      method: "DELETE",
      headers: { Authorization: `Basic ${invite.revoke}` },
    });
    expect(basic.status).toBe(403);
    expect((await resolve(invite.code)).status).toBe(200);
  });

  it("revokes idempotently", async () => {
    const invite = await created();
    expect((await revoke(invite.code, invite.revoke)).status).toBe(204);
    expect((await revoke(invite.code, invite.revoke)).status).toBe(204);
    expect((await revoke(invite.code, "wrong")).status).toBe(403);
  });

  it("validates the ticket", async () => {
    const bad: unknown[] = [
      "short",
      "a".repeat(15),
      "a".repeat(1025),
      "UPPERCASE" + "a".repeat(20),
      "has-dash" + "a".repeat(20),
      "has space" + "a".repeat(20),
      12345678901234567890,
      null,
    ];
    for (const ticket of bad) {
      const response = await create(ticket);
      expect(response.status).toBe(400);
      expect(await response.json()).toEqual({ error: "bad_request" });
    }
    expect((await create("a".repeat(16))).status).toBe(201);
    expect((await create("a".repeat(1000))).status).toBe(201);

    const extra = await call("/v1/invites", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ ticket: TICKET, name: "ignored" }),
    });
    expect(extra.status).toBe(201);

    for (const [type, body] of [
      ["text/plain", JSON.stringify({ ticket: TICKET })],
      ["application/json", "not json"],
      ["application/json", JSON.stringify([TICKET])],
      ["application/json", JSON.stringify({})],
    ] as const) {
      const response = await call("/v1/invites", { method: "POST", headers: { "Content-Type": type }, body });
      expect(response.status).toBe(400);
    }
  });

  it("rejects bodies over 2048 bytes", async () => {
    const padded = JSON.stringify({ ticket: "a".repeat(1024), pad: "x".repeat(1100) });
    expect(new TextEncoder().encode(padded).byteLength).toBeGreaterThan(2048);
    const response = await call("/v1/invites", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: padded,
    });
    expect(response.status).toBe(400);
    expect(await response.json()).toEqual({ error: "bad_request" });

    const streamed = await call("/v1/invites", {
      method: "POST",
      headers: { "Content-Type": "application/json; charset=utf-8" },
      body: new Blob([padded]).stream(),
      duplex: "half",
    } as RequestInit);
    expect(streamed.status).toBe(400);
  });

  it("rate limits creates per client with Retry-After", async () => {
    await setNow(T0);
    const ip = freshIp();
    for (let i = 0; i < 20; i++) expect((await create(TICKET, ip)).status).toBe(201);
    const limited = await create(TICKET, ip);
    expect(limited.status).toBe(429);
    expect(await limited.json()).toEqual({ error: "rate_limited" });
    const retryAfter = Number(limited.headers.get("Retry-After"));
    expect(retryAfter).toBeGreaterThan(0);
    expect(retryAfter).toBeLessThanOrEqual(3600);
    expect(retryAfter).toBe(3600 - (T0 % 3600));

    // Another client is unaffected, and the window resets.
    expect((await create(TICKET, freshIp())).status).toBe(201);
    await setNow(T0 + retryAfter);
    expect((await create(TICKET, ip)).status).toBe(201);
  });

  it("counts an IPv6 client by its /64 network", async () => {
    await setNow(T0);
    for (let i = 0; i < 20; i++) {
      expect((await create(TICKET, `2001:db8:1:2::${(i + 1).toString(16)}`)).status).toBe(201);
    }
    expect((await create(TICKET, "2001:db8:1:2:ffff:ffff:ffff:ffff")).status).toBe(429);
    expect((await create(TICKET, "2001:db8:1:3::1")).status).toBe(201);
  });

  it("caps creates across every client", async () => {
    await setNow(T0);
    let made = 0;
    for (let client = 0; made < 600; client++) {
      const ip = `2001:db8:${client.toString(16)}::1`;
      for (let i = 0; i < 20 && made < 600; i++, made++) {
        expect((await create(TICKET, ip)).status).toBe(201);
      }
    }
    const busy = await create(TICKET, "2001:db8:ffff::1");
    expect(busy.status).toBe(503);
    expect(await busy.json()).toEqual({ error: "busy" });
    await setNow(T0 + 3600);
    expect((await create(TICKET, "2001:db8:ffff::1")).status).toBe(201);
  });

  it("rate limits resolves per client", async () => {
    await setNow(T0);
    const ip = freshIp();
    for (let i = 0; i < 60; i++) expect((await resolve("K7MP4XQR", ip)).status).toBe(404);
    const limited = await resolve("K7MP4XQR", ip);
    expect(limited.status).toBe(429);
    expect(Number(limited.headers.get("Retry-After"))).toBeGreaterThan(0);
  });

  it("never stores the client IP", async () => {
    const ip = "192.0.2.77";
    await created(ip);
    const clients = await runInDurableObject(registry(), (_i: InviteRegistry, state) =>
      state.storage.sql
        .exec<{ client: string }>("SELECT client FROM invite_rate_windows WHERE bucket = 'create'")
        .toArray()
        .map((r) => r.client),
    );
    expect(clients).toHaveLength(1);
    expect(clients[0]).toMatch(/^[0-9a-f]{16}$/);
    expect(clients[0]).not.toContain(ip);
  });

  it("answers 404 and 405 for other API routes", async () => {
    for (const path of ["/v1", "/v1/", "/v1/other", "/v1/invites/K7MP4XQR/extra"]) {
      const response = await call(path);
      expect(response.status).toBe(404);
      expect(await response.json()).toEqual({ error: "not_found" });
    }
    const list = await call("/v1/invites");
    expect(list.status).toBe(405);
    expect(list.headers.get("Allow")).toBe("POST");
    const put = await call("/v1/invites/K7MP4XQR", { method: "PUT" });
    expect(put.status).toBe(405);
    expect(put.headers.get("Allow")).toBe("GET, DELETE");
  });
});

describe("pages", () => {
  it("serves the landing page without touching storage", async () => {
    const invite = await created();
    const before = await rowCount();

    for (const path of [`/${invite.code}`, "/K7MP-4XQR", "/k7mp4xqr", "/K7MP4XQR/"]) {
      const response = await call(path);
      expect(response.status).toBe(200);
      const body = await response.text();
      expect(body).not.toContain("<script");
      expect(body).toContain("Join the watch party");
      expect(body).toContain("Open Panorama");
      expect(body).toContain("https://github.com/PaulusBilly/panorama/releases/latest");
    }
    const page = await (await call("/k7mp-4xqr")).text();
    expect(page).toContain(">K7MP-4XQR<");
    expect(page).toContain('href="panorama://join/K7MP4XQR"');
    expect(page).not.toContain(TICKET);

    const head = await call("/K7MP4XQR", { method: "HEAD" });
    expect(head.status).toBe(200);

    expect(await rowCount()).toEqual(before);
    // The never-issued code above still resolves to 404 through the API.
    expect((await resolve("K7MP4XQR")).status).toBe(404);
  });

  it("never calls the registry for a landing page visit", async () => {
    // Every registry method reads the clock first, so counting clock reads counts calls.
    let calls = 0;
    await runInDurableObject(registry(), (instance: InviteRegistry) => {
      instance.clock = () => {
        calls += 1;
        return T0;
      };
    });
    expect((await call("/K7MP4XQR")).status).toBe(200);
    expect((await call("/K7MP4XQR", { method: "HEAD" })).status).toBe(200);
    expect(calls).toBe(0);
    // Sanity check: the API path does reach it.
    expect((await resolve("K7MP4XQR")).status).toBe(404);
    expect(calls).toBe(1);
  });

  it("sends strict headers on pages", async () => {
    const response = await call("/K7MP4XQR");
    expect(response.headers.get("Content-Type")).toBe("text/html; charset=utf-8");
    expect(response.headers.get("Referrer-Policy")).toBe("no-referrer");
    expect(response.headers.get("X-Robots-Tag")).toBe("noindex");
    expect(response.headers.get("Cache-Control")).toBe("public, max-age=300");
    expect(response.headers.get("Content-Security-Policy")).toBe(
      "default-src 'none'; style-src 'unsafe-inline'; img-src data:; font-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
    );
  });

  it("serves the home page", async () => {
    const response = await call("/");
    expect(response.status).toBe(200);
    const body = await response.text();
    expect(body).toContain("Download Panorama");
    expect(body).not.toContain("<script");
  });

  it("serves the 404 page for bad paths", async () => {
    for (const path of ["/K7MP4XQ", "/K7MP4XQU", "/a/b", "/favicon.ico", "/K7MP4XQR/extra"]) {
      const response = await call(path);
      expect(response.status).toBe(404);
      expect(response.headers.get("Content-Type")).toBe("text/html; charset=utf-8");
      const body = await response.text();
      expect(body).toContain("This invite link isn’t valid. Check the code with whoever invited you.");
      expect(body).not.toContain("<script");
    }
    expect((await call("/K7MP4XQR", { method: "POST" })).status).toBe(405);
  });
});

describe("cleanup alarm", () => {
  it("removes rows past their tombstone and old rate windows", async () => {
    await setNow(T0);
    const old = await created(freshIp());
    await setNow(T0 + INVITE_TTL);
    const fresh = await created(freshIp());

    // The old invite has expired: its ticket is dropped but the tombstone stays.
    await setNow(T0 + INVITE_TTL + CLEANUP_INTERVAL);
    expect(await runDurableObjectAlarm(registry())).toBe(true);
    expect((await resolve(old.code)).status).toBe(410);
    const oldTicket = await runInDurableObject(registry(), (_i: InviteRegistry, state) =>
      state.storage.sql
        .exec<{ ticket: string }>("SELECT ticket FROM invites WHERE code = ?", old.code)
        .one().ticket,
    );
    expect(oldTicket).toBe("");

    // Past the grace period the tombstone goes, and the code reads as never issued.
    await setNow(T0 + INVITE_TTL + TOMBSTONE_GRACE);
    expect(await runDurableObjectAlarm(registry())).toBe(true);
    expect((await resolve(old.code)).status).toBe(404);
    expect((await resolve(fresh.code)).status).toBe(410);

    // Once everything has aged out, the tables are empty and no alarm is left.
    await setNow(T0 + 2 * INVITE_TTL + TOMBSTONE_GRACE + CLEANUP_INTERVAL);
    expect(await runDurableObjectAlarm(registry())).toBe(true);
    expect(await rowCount()).toEqual({ invites: 0, windows: 0 });
    expect(await runDurableObjectAlarm(registry())).toBe(false);
  });
});
