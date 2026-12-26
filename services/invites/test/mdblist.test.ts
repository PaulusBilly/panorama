import { env, exports } from "cloudflare:workers";
import { afterEach, describe, expect, it, vi } from "vitest";
import { MAX_IDS, MDBLIST_API, ratingsRequest } from "../src/mdblist";
import { RATE_LIMITS } from "../src/registry";

const BASE = "https://panorama.pbilly.dev/v1/ratings/";
const KEY = "test-mdblist-key";

let counter = 0;
/** A fresh id per use, so the shared edge cache never answers from another test. */
function freshId(): number {
  counter += 1;
  return 5000 + counter;
}

function call(path: string, init: RequestInit & { ip?: string } = {}): Promise<Response> {
  const headers = new Headers(init.headers);
  headers.set("CF-Connecting-IP", init.ip ?? "198.51.100.20");
  return exports.default.fetch(new Request(BASE + path, { ...init, headers }));
}

type Asked = { path: string; key: string | null; ids: (string | number)[] };

/** Stands in for MDBList, answering with `respond` and recording what was asked. */
function mdblist(respond: (asked: Asked) => Response | Promise<Response>) {
  const asked: Asked[] = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const url = new URL(input instanceof Request ? input.url : String(input));
    if (!url.href.startsWith(MDBLIST_API)) throw new Error(`unexpected fetch ${url}`);
    const { ids } = JSON.parse(String(init?.body)) as { ids: Asked["ids"] };
    const request = { path: url.pathname, key: url.searchParams.get("apikey"), ids };
    asked.push(request);
    return respond(request);
  });
  return asked;
}

const rated = (imdb: string, score: number) => ({
  ids: { imdb },
  ratings: [
    { source: "imdb", value: 8.7, score: 87 },
    { source: "letterboxd", value: score / 10, score },
    { source: "tomatoes", value: 83, score: 83 },
  ],
});

/** Cache writes run after the response; give them a turn to land. */
const landed = () => new Promise((resolve) => setTimeout(resolve, 50));

afterEach(() => {
  vi.restoreAllMocks();
});

describe("ratingsRequest", () => {
  const q = (s: string) => new URLSearchParams(s);

  it("allows IMDb and TMDB ids of one kind, without repeats", () => {
    expect(ratingsRequest("movie", q("ids=tt0133093,tmdb:603,tt0133093"))).toEqual({
      kind: "movie",
      ids: ["tt0133093", "tmdb:603"],
    });
    expect(ratingsRequest("show", q("ids=tt0903747"))?.kind).toBe("show");
  });

  it("refuses everything else", () => {
    const tooMany = Array.from({ length: MAX_IDS + 1 }, (_, i) => `tt${i + 1}`).join(",");
    for (const [path, query] of [
      ["movie", ""],
      ["movie", "ids="],
      ["movie", "ids=tt1,"],
      ["movie", "ids=kitsu:1"],
      ["movie", "ids=tt1/../user"],
      ["movie", "ids=tmdb:0"],
      ["movie", "ids=tt1&apikey=x"],
      ["movie", "ids=tt1&ids=tt2"],
      ["movie", `ids=${tooMany}`],
      ["series", "ids=tt1"],
      ["movie/tt1", "ids=tt1"],
      ["user", "ids=tt1"],
    ] as const) {
      expect(ratingsRequest(path, q(query)), `${path}?${query}`).toBeNull();
    }
  });
});

describe("GET /v1/ratings/...", () => {
  it("answers with scores by the id asked, keeping the key upstream", async () => {
    const [imdb, bare, tmdb] = [`tt${freshId()}`, `tt${freshId()}`, freshId()];
    const asked = mdblist(({ path }) =>
      Response.json(
        path.startsWith("/imdb")
          ? [rated(imdb, 84), { ids: { imdb: bare }, ratings: [{ source: "letterboxd", value: null, score: null }] }, null]
          : [{ ids: { tmdb }, ratings: [{ source: "tomatoes", value: 96, score: 96 }, { source: "popcorn", value: 97, score: 97 }] }],
      ),
    );
    const response = await call(`movie?ids=${imdb},${bare},tmdb:${tmdb}`);
    expect(response.status).toBe(200);
    const body = await response.text();
    expect(JSON.parse(body)).toEqual({ [imdb]: { letterboxd: 4.2, imdb: 8.7, tomatoes: 83 }, [`tmdb:${tmdb}`]: { tomatoes: 96 } });
    expect(body).not.toContain(KEY);
    expect(asked.map(({ path, key }) => [path, key])).toEqual([
      ["/imdb/movie/", KEY],
      ["/tmdb/movie/", KEY],
    ]);
    expect(asked[0]!.ids.toSorted()).toEqual([imdb, bare].toSorted());
    expect(asked[1]!.ids).toEqual([tmdb]);
  });

  it("asks only for titles nobody has asked about, unrated ones included", async () => {
    const [first, unrated, later] = [`tt${freshId()}`, `tt${freshId()}`, `tt${freshId()}`];
    const asked = mdblist(({ ids }) => Response.json(ids.filter((id) => id !== unrated).map((id) => rated(String(id), 80))));
    await call(`movie?ids=${first},${unrated}`);
    await landed();
    const again = await call(`movie?ids=${first},${unrated},${later}`, { ip: "198.51.100.21" });
    expect(await again.json()).toEqual({ [first]: { letterboxd: 4, imdb: 8.7, tomatoes: 83 }, [later]: { letterboxd: 4, imdb: 8.7, tomatoes: 83 } });
    expect(asked).toHaveLength(2);
    expect(asked[1]!.ids).toEqual([later]);
    // A film and a show never share an answer.
    await call(`show?ids=${first}`);
    expect(asked).toHaveLength(3);
  });

  it("says unavailable when MDBList refuses the key or fails, without keeping it", async () => {
    for (const respond of [
      () => Response.json({ error: "Invalid API key" }, { status: 401 }),
      () => new Response("", { status: 500 }),
      () => Response.json({ error: "limit" }),
      () => new Response("<html>"),
    ]) {
      const asked = mdblist(respond);
      const path = `movie?ids=tt${freshId()}`;
      const response = await call(path);
      expect(response.status).toBe(503);
      expect(await response.json()).toEqual({ error: "unavailable" });
      await landed();
      await call(path);
      expect(asked).toHaveLength(2);
      vi.restoreAllMocks();
    }
  });

  it("passes a spent allowance on as 429", async () => {
    mdblist(() => new Response("", { status: 429, headers: { "Retry-After": "40000" } }));
    const response = await call(`movie?ids=tt${freshId()}`);
    expect(response.status).toBe(429);
    expect(response.headers.get("Retry-After")).toBe("600");
  });

  it("asks for IMDb and TMDB titles at the same time", async () => {
    const [imdb, tmdb] = [`tt${freshId()}`, freshId()];
    let open = () => {};
    const gate = new Promise<void>((resolve) => (open = resolve));
    // Neither is answered until both have been sent.
    const asked: Asked[] = mdblist(async () => {
      if (asked.length === 2) open();
      await gate;
      return Response.json([]);
    });
    expect((await call(`movie?ids=tmdb:${tmdb},${imdb}`)).status).toBe(200);
    expect(asked.map(({ path }) => path)).toEqual(["/imdb/movie/", "/tmdb/movie/"]);
  });

  it("keeps what one provider answered when the other fails", async () => {
    for (const failing of ["imdb", "tmdb"]) {
      const [imdb, tmdb] = [`tt${freshId()}`, freshId()];
      const ids = { imdb, tmdb: `tmdb:${tmdb}` };
      const [kept, lost] = failing === "imdb" ? [ids.tmdb, ids.imdb] : [ids.imdb, ids.tmdb];
      const asked = mdblist(({ path }) =>
        path.startsWith(`/${failing}`)
          ? new Response("", { status: 500 })
          : Response.json([{ ids: { imdb, tmdb }, ratings: [{ source: "tomatoes", score: 96 }] }]),
      );
      expect((await call(`movie?ids=${ids.imdb},${ids.tmdb}`)).status).toBe(503);
      await landed();
      const cached = await call(`movie?ids=${kept}`);
      expect(await cached.json()).toEqual({ [kept]: { tomatoes: 96 } });
      expect(asked).toHaveLength(2);
      expect((await call(`movie?ids=${ids.imdb},${ids.tmdb}`)).status).toBe(503);
      expect(asked).toHaveLength(3);
      expect(asked[2]!.ids).toEqual([lost === ids.imdb ? imdb : tmdb]);
      vi.restoreAllMocks();
    }
  });

  it("reports a spent allowance over an error when both fail, with the longer wait", async () => {
    const limited = (seconds: number) => () => new Response("", { status: 429, headers: { "Retry-After": String(seconds) } });
    const broken = () => new Response("", { status: 500 });
    for (const [imdb, tmdb, status, retry] of [
      [broken, limited(30), 429, "30"],
      [limited(30), broken, 429, "30"],
      [limited(30), limited(90), 429, "90"],
      [limited(90), limited(30), 429, "90"],
      [broken, broken, 503, null],
    ] as const) {
      mdblist(({ path }) => (path.startsWith("/imdb") ? imdb() : tmdb()));
      const response = await call(`movie?ids=tt${freshId()},tmdb:${freshId()}`);
      expect(response.status).toBe(status);
      expect(response.headers.get("Retry-After")).toBe(retry);
      vi.restoreAllMocks();
    }
  });

  it("refuses other lookups and methods before reaching MDBList", async () => {
    const asked = mdblist(() => Response.json([]));
    expect((await call("user?ids=tt1")).status).toBe(400);
    expect((await call("movie?ids=nm1")).status).toBe(400);
    const post = await call("movie?ids=tt1", { method: "POST" });
    expect(post.status).toBe(405);
    expect(post.headers.get("Allow")).toBe("GET");
    expect(asked).toHaveLength(0);
  });

  it("limits each client network", async () => {
    mdblist(() => Response.json([]));
    const path = `movie?ids=tt${freshId()}`;
    const statuses: number[] = [];
    for (let i = 0; i < 70; i++) statuses.push((await call(path, { ip: "203.0.113.90" })).status);
    expect(statuses[0]).toBe(200);
    expect(statuses.at(-1)).toBe(429);
    expect((await call(path, { ip: "203.0.113.91" })).status).toBe(200);
  });

  it("stops one network from spending everyone's allowance on titles nobody has", async () => {
    const asked = mdblist(() => Response.json([]));
    const ip = "203.0.113.92";
    const kept = `movie?ids=tt${freshId()}`;
    expect((await call(kept, { ip })).status).toBe(200);
    await landed();

    // The app's requests are counted by the client's hashed network, as `clientKey` does.
    const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(`panorama-invites:${ip}`));
    const client = [...new Uint8Array(digest)].map((byte) => byte.toString(16).padStart(2, "0")).join("").slice(0, 16);
    const registry = env.INVITES.get(env.INVITES.idFromName("global"));
    const { limit } = RATE_LIMITS.ratings;
    expect(await registry.spendRatings(client, limit - 2)).toBeNull();

    // One request is left, and a mixed lookup needs two.
    const mixed = await call(`movie?ids=tt${freshId()},tmdb:${freshId()}`, { ip });
    expect(mixed.status).toBe(429);
    expect(Number(mixed.headers.get("Retry-After"))).toBeLessThanOrEqual(600);
    expect((await call(`movie?ids=tt${freshId()}`, { ip })).status).toBe(200);
    expect((await call(`movie?ids=tt${freshId()}`, { ip })).status).toBe(429);
    expect(asked).toHaveLength(2);

    // Titles already kept still answer, and nobody else is held back.
    expect((await call(kept, { ip })).status).toBe(200);
    expect((await call(`movie?ids=tt${freshId()}`, { ip: "203.0.113.93" })).status).toBe(200);
  });
});
