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

const WRITER = { name: "Writer", jobs: [{ job: "Writer", episode_count: 8 }] };
const ROTATING = {
  name: "Rotating",
  jobs: [
    { job: "Writer", episode_count: 2 },
    { job: "Director", episode_count: 3 },
  ],
};
const SECOND = { name: "Second", jobs: [{ job: "Director", episode_count: 1 }] };
/** Who `credits` names, for a show whose episodes carry no credits yet. */
const FALLBACK = { name: "Fallback", job: "Director", department: "Directing" };

const EPISODE = {
  season_number: 1,
  episode_number: 1,
  name: "Pilot",
  overview: "It begins.",
  still_path: "/still.jpg",
  air_date: "2008-01-20",
  runtime: 58,
};

/** Every field `panorama-core` reads from a show, among the parts it doesn't. */
const SHOW = {
  id: 1396,
  name: "Show",
  original_name: "Шоу",
  original_language: "ru",
  origin_country: ["RU"],
  production_countries: [{ iso_3166_1: "RU" }],
  backdrop_path: "/backdrop.jpg",
  poster_path: "/poster.jpg",
  alternative_titles: { results: [{ iso_3166_1: "RU", title: "Shou", type: "transliterated title" }] },
  aggregate_credits: {
    cast: [{ name: "Actor" }],
    crew: [WRITER, ROTATING, { name: "Gaffer", jobs: [] }, SECOND],
  },
  credits: {
    cast: [{ name: "Actor" }],
    crew: [{ name: "Producer", job: "Executive Producer" }, FALLBACK],
  },
  "season/1": {
    name: "Season 1",
    episodes: [
      { ...EPISODE, crew: [FALLBACK], guest_stars: [{ name: "Guest" }] },
      { ...EPISODE, episode_number: 2, crew: [], guest_stars: [] },
    ],
  },
  "season/2": { episodes: [] },
};

const TRIMMED = {
  ...SHOW,
  aggregate_credits: { crew: [ROTATING, SECOND] },
  credits: { crew: [FALLBACK] },
  "season/1": { name: "Season 1", episodes: [EPISODE, { ...EPISODE, episode_number: 2 }] },
};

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
    expect(tmdbRequest("movie/1398", q("language=en-US&append_to_response=credits"))?.path).toBe(
      "movie/1398?language=en-US&append_to_response=credits",
    );
    const seasons = Array.from({ length: 20 }, (_, i) => `season/${i + 1}`).join(",");
    expect(tmdbRequest("tv/1396", q(`language=en-US&append_to_response=${seasons}`))).not.toBeNull();
  });

  it("allows a person by name, their credits, and a title's other ids", () => {
    const eastwood = "search/person?query=clint+eastwood&include_adult=false";
    expect(tmdbRequest("search/person", q("query=Clint+Eastwood&include_adult=false"))?.path).toBe(eastwood);
    expect(tmdbRequest("search/person", q("query=+clint%20eastwood+"))?.path).toBe(eastwood);
    // An accent typed as two characters is the same name.
    expect(tmdbRequest("search/person", q("query=Agne%CC%80s"))).toEqual(tmdbRequest("search/person", q("query=agn%C3%A8s")));
    // Nothing in a name can add a parameter.
    expect(tmdbRequest("search/person", q("query=a%26api_key%3Dx"))?.path).toBe(
      "search/person?query=a%26api_key%3Dx&include_adult=false",
    );
    expect(tmdbRequest("person/190", q("language=en-US&append_to_response=combined_credits"))?.path).toBe(
      "person/190?language=en-US&append_to_response=combined_credits",
    );
    expect(tmdbRequest("movie/70", q(""))?.path).toBe("movie/70?language=en-US");
    expect(tmdbRequest("movie/70/external_ids", q(""))?.path).toBe("movie/70/external_ids");
    expect(tmdbRequest("tv/70/external_ids", q(""))?.path).toBe("tv/70/external_ids");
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
      ["search/person", ""],
      ["search/person", "query=+"],
      ["search/person", "query=x&page=2"],
      ["search/person", "query=x&include_adult=true"],
      ["search/person", "query=a%0Ab"],
      ["search/person", `query=${"x".repeat(101)}`],
      ["person/popular", ""],
      ["person/190", ""],
      ["person/190", "language=en-US&append_to_response=combined_credits,images"],
      ["person/190/images", ""],
      ["movie/70/external_ids", "language=en-US"],
      ["find/tt1", "external_source=tvdb_id"],
      ["find/tt1", "external_source=imdb_id&api_key=x"],
      ["find/nm123", "external_source=imdb_id"],
      ["movie/0", ""],
      ["movie/12/videos", ""],
      ["movie/12", "append_to_response=season/1"],
      ["movie/12", "append_to_response=aggregate_credits"],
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

  it("cuts what the app never reads, on the first answer and the cached one", async () => {
    const fetch = tmdb(() => Response.json(SHOW));
    const path = `tv/${freshId()}?language=en-US&append_to_response=alternative_titles,aggregate_credits,credits,season/1,season/2`;
    const first = await call(path);
    expect(await first.text()).toBe(JSON.stringify(TRIMMED));
    await new Promise((resolve) => setTimeout(resolve, 50));
    const again = await call(path);
    expect(await again.text()).toBe(JSON.stringify(TRIMMED));
    expect(fetch).toHaveBeenCalledTimes(1);
  });

  it("keeps only the directors of a film's credits", async () => {
    const director = { id: 1, name: "Andrei Tarkovsky", job: "Director" };
    const crew = [{ id: 2, name: "Eduard Artemyev", job: "Original Music Composer" }, director];
    tmdb(() => Response.json({ id: 1398, imdb_id: "tt0079944", credits: { cast: [{ id: 3 }], crew } }));
    const film = await call(`movie/${freshId()}?language=en-US&append_to_response=credits`);
    expect(await film.json()).toEqual({ id: 1398, imdb_id: "tt0079944", credits: { crew: [director] } });
  });

  it("keeps only what the app reads of a person", async () => {
    const person = {
      id: 190,
      name: "Clint Eastwood",
      original_name: "Clint Eastwood",
      adult: false,
      known_for_department: "Directing",
      profile_path: "/c.jpg",
    };
    tmdb(() => Response.json({ page: 1, results: [{ ...person, popularity: 9, known_for: [{ id: 1 }] }] }));
    const found = await call(`search/person?query=person${freshId()}`);
    expect(await found.json()).toEqual({ page: 1, results: [person] });
    vi.restoreAllMocks();

    const film = {
      id: 70,
      media_type: "movie",
      title: "Million Dollar Baby",
      release_date: "2004-12-15",
      vote_count: 9000,
      adult: false,
      overview: "A trainer.",
      backdrop_path: "/b.jpg",
      poster_path: "/p.jpg",
    };
    const extra = { genre_ids: [18], popularity: 3, credit_id: "x", original_language: "en", video: false };
    tmdb(() =>
      Response.json({
        id: 190,
        biography: "An American actor.",
        combined_credits: {
          cast: [{ ...film, ...extra, character: "Frankie" }],
          crew: [{ ...film, ...extra, job: "Director", department: "Directing" }],
        },
      }),
    );
    const details = await call(`person/${freshId()}?language=en-US&append_to_response=combined_credits`);
    expect(await details.json()).toEqual({
      id: 190,
      biography: "An American actor.",
      combined_credits: { cast: [{ ...film, character: "Frankie" }], crew: [{ ...film, job: "Director" }] },
    });
  });

  it("passes a body with nothing to cut byte for byte", async () => {
    // Spacing and `8.0` would not survive being written out again.
    const film = `{ "id": 1, "vote_average": 8.0, "cast": [1], "crew": [{ "job": "Writer" }] }`;
    tmdb(() => new Response(film));
    const response = await call(`movie/${freshId()}?language=en-US&append_to_response=alternative_titles`);
    expect(await response.text()).toBe(film);
  });

  it("passes odd shapes through", async () => {
    for (const body of [
      `null`,
      `[{ "credits": { "cast": [] } }]`,
      `"text"`,
      `{ "credits": null, "aggregate_credits": [], "season/1": null, "season/2": [] }`,
      `{ "credits": { "cast": null, "crew": {} }, "season/1": { "episodes": {} } }`,
      `{ "season/1": { "episodes": [null, 1, []] }, "season/2": {} }`,
    ]) {
      tmdb(() => new Response(body));
      const response = await call(`tv/${freshId()}?append_to_response=credits,season/1`);
      expect(response.status).toBe(200);
      expect(await response.text()).toBe(body);
      vi.restoreAllMocks();
    }
    tmdb(() => new Response(`{"credits":{"crew":[null,{"jobs":{}},{"jobs":[null]},{"job":"Director"}]}}`));
    const response = await call(`tv/${freshId()}?append_to_response=credits`);
    expect(await response.text()).toBe(`{"credits":{"crew":[{"job":"Director"}]}}`);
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
