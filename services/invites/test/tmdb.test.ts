import { exports } from "cloudflare:workers";
import { afterEach, describe, expect, it, vi } from "vitest";
import { TMDB_API, tmdbRequest } from "../src/tmdb";

const BASE = "https://panorama.pbilly.dev/v1/tmdb/";
const KEY = "0123456789abcdef0123456789abcdef";

let counter = 0;
/** A fresh id per test, so the shared edge cache never answers from another test. */
function freshId(): number {
  counter += 1;
  return 1000 + counter;
}

function call(path: string, init: RequestInit & { ip?: string } = {}): Promise<Response> {
  const headers = new Headers(init.headers);
  headers.set("CF-Connecting-IP", init.ip ?? "198.51.100.7");
  return exports.default.fetch(new Request(BASE + path, { ...init, headers }));
}

/** Stands in for TMDB, answering every call with `respond` and recording what was asked. */
function tmdb(respond: () => Response = () => Response.json({ id: 1, title: "Stalker" })) {
  return vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
    const url = new URL(input instanceof Request ? input.url : String(input));
    if (!url.href.startsWith(TMDB_API)) throw new Error(`unexpected fetch ${url}`);
    return respond();
  });
}

afterEach(() => {
  vi.restoreAllMocks();
});

describe("tmdbRequest", () => {
  const q = (s: string) => new URLSearchParams(s);

  it("allows the app's lookups, in one canonical form", () => {
    expect(tmdbRequest("find/tt0079944", q("external_source=imdb_id"))?.path).toBe(
      "find/tt0079944?external_source=imdb_id",
    );
    expect(tmdbRequest("movie/1398", q("append_to_response=alternative_titles&language=en-US"))?.path).toBe(
      "movie/1398?language=en-US&append_to_response=alternative_titles",
    );
    expect(
      tmdbRequest("tv/1396", q("language=en-US&append_to_response=alternative_titles,aggregate_credits,credits"))?.path,
    ).toBe("tv/1396?language=en-US&append_to_response=alternative_titles%2Caggregate_credits%2Ccredits");
    const seasons = Array.from({ length: 20 }, (_, i) => `season/${i + 1}`).join(",");
    expect(tmdbRequest("tv/1396", q(`language=en-US&append_to_response=${seasons}`))).not.toBeNull();
  });

  it("caches episodes for a day and the rest for a week", () => {
    expect(tmdbRequest("tv/1", q("append_to_response=season/1"))?.ttl).toBe(24 * 3600);
    expect(tmdbRequest("tv/1", q("append_to_response=credits"))?.ttl).toBe(7 * 24 * 3600);
  });

  it("refuses everything else", () => {
    for (const [path, query] of [
      ["configuration", ""],
      ["search/movie", "query=x"],
      ["account", ""],
      ["find/tt1", "external_source=tvdb_id"],
      ["find/tt1", "external_source=imdb_id&api_key=x"],
      ["find/nm123", "external_source=imdb_id"],
      ["movie/0", ""],
      ["movie/12/videos", ""],
      ["movie/12", "append_to_response=season/1"],
      ["movie/12", "language=fr-FR"],
      ["tv/12", "append_to_response=images"],
      ["tv/12", "append_to_response=credits,credits"],
      ["tv/12", "language=en-US&language=en-US"],
      ["tv/12", "page=2"],
      ["tv/../movie/12", ""],
    ] as const) {
      expect(tmdbRequest(path, q(query)), `${path}?${query}`).toBeNull();
    }
    const tooMany = Array.from({ length: 21 }, (_, i) => `season/${i + 1}`).join(",");
    expect(tmdbRequest("tv/1", q(`append_to_response=${tooMany}`))).toBeNull();
  });
});

describe("GET /v1/tmdb/...", () => {
  it("answers with TMDB's body and puts the key on the upstream request only", async () => {
    const fetch = tmdb();
    const id = freshId();
    const response = await call(`movie/${id}?language=en-US&append_to_response=alternative_titles`);
    expect(response.status).toBe(200);
    expect(response.headers.get("Content-Type")).toBe("application/json");
    expect(await response.json()).toEqual({ id: 1, title: "Stalker" });
    expect(fetch).toHaveBeenCalledTimes(1);
    const upstream = new URL(String(fetch.mock.calls[0]![0]));
    expect(upstream.pathname).toBe(`/3/movie/${id}`);
    expect(upstream.searchParams.get("api_key")).toBe(KEY);
    expect(upstream.searchParams.get("append_to_response")).toBe("alternative_titles");
  });

  it("asks TMDB once and serves repeats from the edge cache", async () => {
    const fetch = tmdb();
    const path = `tv/${freshId()}?language=en-US&append_to_response=season/1`;
    expect((await call(path)).status).toBe(200);
    // The cache write runs after the response; give it a turn to land.
    await new Promise((resolve) => setTimeout(resolve, 50));
    const again = await call(path, { ip: "198.51.100.8" });
    expect(again.status).toBe(200);
    expect(await again.json()).toEqual({ id: 1, title: "Stalker" });
    expect(fetch).toHaveBeenCalledTimes(1);
  });

  it("passes a missing film on as 404 and remembers it", async () => {
    const fetch = tmdb(() => new Response("{}", { status: 404 }));
    const path = `movie/${freshId()}`;
    expect((await call(path)).status).toBe(404);
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect((await call(path)).status).toBe(404);
    expect(fetch).toHaveBeenCalledTimes(1);
  });

  it("says unavailable when TMDB refuses the key or fails, without caching it", async () => {
    for (const status of [401, 500]) {
      const fetch = tmdb(() => new Response("{}", { status }));
      const path = `movie/${freshId()}`;
      const response = await call(path);
      expect(response.status).toBe(503);
      expect(await response.json()).toEqual({ error: "unavailable" });
      await call(path);
      expect(fetch).toHaveBeenCalledTimes(2);
      vi.restoreAllMocks();
    }
  });

  it("passes TMDB's own rate limit on as 429", async () => {
    tmdb(() => new Response("{}", { status: 429, headers: { "Retry-After": "3" } }));
    const response = await call(`movie/${freshId()}`);
    expect(response.status).toBe(429);
    expect(response.headers.get("Retry-After")).toBe("3");
  });

  it("refuses other lookups and methods before reaching TMDB", async () => {
    const fetch = tmdb();
    expect((await call("search/movie?query=stalker")).status).toBe(400);
    expect((await call("configuration")).status).toBe(400);
    const post = await call(`movie/${freshId()}`, { method: "POST" });
    expect(post.status).toBe(405);
    expect(post.headers.get("Allow")).toBe("GET");
    expect(fetch).not.toHaveBeenCalled();
  });

  it("limits each client network", async () => {
    tmdb();
    const path = `movie/${freshId()}`;
    const ip = "192.0.2.50";
    let status = 200;
    for (let i = 0; i < 301 && status === 200; i += 1) status = (await call(path, { ip })).status;
    expect(status).toBe(429);
    expect((await call(path, { ip: "192.0.2.51" })).status).toBe(200);
  });
});
