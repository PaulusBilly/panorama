/**
 * `GET /v1/tmdb/...`: the few TMDB lookups the app makes, answered with Panorama's own key so
 * users need none. Only those lookups pass, rebuilt from validated parts, and answers are cached
 * at the edge, so the key can't be borrowed for anything else and TMDB sees few requests.
 * The parts of an answer the app never reads are cut before it is cached.
 */

export const TMDB_API = "https://api.themoviedb.org/3";
const TIMEOUT_MS = 8000;
/** Titles and credits barely change. */
const LONG_TTL = 7 * 24 * 3600;
/** A show's details carry its episodes, so a newly aired one shows within a day. */
const SHOW_TTL = 24 * 3600;
/** TMDB may add a film it doesn't know yet. */
const MISSING_TTL = 24 * 3600;
/** TMDB appends at most twenty extras to one request. */
const MAX_APPEND = 20;

/** Longest name asked for, as the app cuts it. */
const MAX_NAME = 100;

const FILM_APPEND = /^(alternative_titles|credits)$/;
const SHOW_APPEND = /^(alternative_titles|aggregate_credits|credits|season\/\d{1,4})$/;

export type TmdbFailure = "rate_limited" | "not_found" | "unavailable";

/** A lookup the app makes, rebuilt from validated parts; `null` for anything else. */
export function tmdbRequest(path: string, query: URLSearchParams): { path: string; ttl: number } | null {
  const params = new Map<string, string>();
  for (const [name, value] of query) {
    if (params.has(name)) return null;
    params.set(name, value);
  }
  const only = (...allowed: string[]) => [...params.keys()].every((name) => allowed.includes(name));

  const find = /^find\/(tt\d{1,10})$/.exec(path);
  if (find) {
    if (!only("external_source") || params.get("external_source") !== "imdb_id") return null;
    return { path: `find/${find[1]}?external_source=imdb_id`, ttl: LONG_TTL };
  }

  if (path === "search/person") {
    if (!only("query", "include_adult") || (params.get("include_adult") ?? "false") !== "false") return null;
    // One form per name, so "Clint Eastwood" and "clint eastwood" share a cached answer.
    const name = (params.get("query") ?? "").normalize("NFC").trim().toLowerCase();
    if (!name || [...name].length > MAX_NAME || /\p{Cc}/u.test(name)) return null;
    return { path: `search/person?${new URLSearchParams({ query: name, include_adult: "false" })}`, ttl: LONG_TTL };
  }

  const person = /^person\/([1-9]\d{0,9})$/.exec(path);
  if (person) {
    if (!only("language", "append_to_response")) return null;
    if (params.get("language") !== "en-US" || params.get("append_to_response") !== "combined_credits") return null;
    return { path: `person/${person[1]}?language=en-US&append_to_response=combined_credits`, ttl: LONG_TTL };
  }

  const ids = /^(movie|tv)\/([1-9]\d{0,9})\/external_ids$/.exec(path);
  if (ids) return only() ? { path: `${ids[1]}/${ids[2]}/external_ids`, ttl: LONG_TTL } : null;

  const details = /^(movie|tv)\/([1-9]\d{0,9})$/.exec(path);
  if (!details) return null;
  const [, kind, id] = details;
  if (!only("language", "append_to_response")) return null;
  if ((params.get("language") ?? "en-US") !== "en-US") return null;
  const append = params.get("append_to_response");
  const extras = append === undefined ? [] : append.split(",");
  if (extras.length > MAX_APPEND || new Set(extras).size !== extras.length) return null;
  const allowed = kind === "movie" ? FILM_APPEND : SHOW_APPEND;
  if (!extras.every((extra) => allowed.test(extra))) return null;

  const search = new URLSearchParams({ language: "en-US" });
  if (extras.length) search.set("append_to_response", extras.join(","));
  const seasons = extras.some((extra) => extra.startsWith("season/"));
  return { path: `${kind}/${id}?${search}`, ttl: seasons ? SHOW_TTL : LONG_TTL };
}

/**
 * TMDB's answer to a lookup: from the edge cache when it holds one, otherwise from TMDB, kept
 * for next time. Only TMDB's body, trimmed, passes through.
 */
export async function tmdbLookup(
  lookup: { path: string; ttl: number },
  key: string | undefined,
  ctx: ExecutionContext,
): Promise<{ ok: true; body: string } | { ok: false; error: TmdbFailure; retry_after?: number }> {
  const cache = caches.default;
  // Never carries the key, so the cache holds nothing that could reveal it.
  const cacheKey = new Request(`https://tmdb.cache.panorama.internal/${lookup.path}`);
  const hit = await cache.match(cacheKey);
  if (hit) {
    return hit.status === 404 ? { ok: false, error: "not_found" } : { ok: true, body: await hit.text() };
  }

  key = key?.trim();
  if (!key) return { ok: false, error: "unavailable" };
  const url = new URL(`${TMDB_API}/${lookup.path}`);
  const headers = new Headers({ Accept: "application/json" });
  // A v3 key (32 hex characters) goes in the query; anything else is a v4 read token.
  if (/^[0-9a-f]{32}$/i.test(key)) url.searchParams.set("api_key", key);
  else headers.set("Authorization", `Bearer ${key}`);

  let response: Response;
  try {
    response = await fetch(url, { headers, redirect: "manual", signal: AbortSignal.timeout(TIMEOUT_MS) });
  } catch {
    return { ok: false, error: "unavailable" };
  }

  if (response.status === 404) {
    await response.body?.cancel();
    ctx.waitUntil(cache.put(cacheKey, new Response(null, { status: 404, headers: cached(MISSING_TTL) })));
    return { ok: false, error: "not_found" };
  }
  if (response.status === 429) {
    await response.body?.cancel();
    return { ok: false, error: "rate_limited", retry_after: retryAfter(response) };
  }
  if (response.status !== 200) {
    await response.body?.cancel();
    return { ok: false, error: "unavailable" };
  }
  let body = await response.text();
  let parsed: unknown;
  try {
    parsed = JSON.parse(body);
  } catch {
    return { ok: false, error: "unavailable" };
  }
  // An answer with nothing to cut keeps TMDB's own bytes.
  if (trim(parsed)) body = JSON.stringify(parsed);
  ctx.waitUntil(
    cache.put(cacheKey, new Response(body, { headers: { "Content-Type": "application/json", ...cached(lookup.ttl) } })),
  );
  return { ok: true, body };
}

/** What `panorama-core`'s `tmdb/person.rs` reads from a person found by name, and from a credit. */
const FOUND_PERSON = new Set(["id", "name", "original_name", "adult", "known_for_department", "profile_path"]);
const CREDIT = new Set([
  "id",
  "media_type",
  "title",
  "name",
  "release_date",
  "first_air_date",
  "vote_count",
  "adult",
  "overview",
  "backdrop_path",
  "poster_path",
  "character",
  "job",
]);

/**
 * Cuts, in place, what `panorama-core`'s `tmdb.rs` never reads: from a title's details, the cast
 * and the crew other than directors in its credits, and each episode's crew and guest stars;
 * from a person, every field of a search result or a credit it has no use for.
 * Whether anything went.
 */
function trim(details: unknown): boolean {
  if (!isObject(details)) return false;
  let trimmed = false;
  const drop = (from: Record<string, unknown>, field: string) => {
    if (!Array.isArray(from[field])) return;
    delete from[field];
    trimmed = true;
  };
  const keep = (items: unknown, fields: Set<string>) => {
    if (!Array.isArray(items)) return;
    for (const item of items) {
      if (!isObject(item)) continue;
      for (const field of Object.keys(item)) {
        if (fields.has(field)) continue;
        delete item[field];
        trimmed = true;
      }
    }
  };
  // Only a search answers with a list of its own.
  keep(details.results, FOUND_PERSON);
  for (const [name, part] of Object.entries(details)) {
    if (!isObject(part)) continue;
    if (name === "combined_credits") {
      keep(part.cast, CREDIT);
      keep(part.crew, CREDIT);
      continue;
    }
    if (name === "credits" || name === "aggregate_credits") {
      drop(part, "cast");
      const crew = part.crew;
      if (!Array.isArray(crew)) continue;
      const directors = crew.filter(directed);
      if (directors.length === crew.length) continue;
      part.crew = directors;
      trimmed = true;
    } else if (name.startsWith("season/") && Array.isArray(part.episodes)) {
      for (const episode of part.episodes) {
        if (!isObject(episode)) continue;
        drop(episode, "crew");
        drop(episode, "guest_stars");
      }
    }
  }
  return trimmed;
}

/** A film's credits name one `job`; a show's aggregate credits list `jobs`. */
function directed(member: unknown): boolean {
  if (!isObject(member)) return false;
  const director = (job: unknown) => isObject(job) && job.job === "Director";
  return director(member) || (Array.isArray(member.jobs) && member.jobs.some(director));
}

function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function cached(seconds: number): Record<string, string> {
  return { "Cache-Control": `public, max-age=${seconds}` };
}

function retryAfter(response: Response): number {
  const seconds = Number(response.headers.get("Retry-After"));
  return Number.isInteger(seconds) && seconds > 0 && seconds <= 600 ? seconds : 10;
}
