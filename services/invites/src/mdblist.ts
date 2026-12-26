/**
 * `GET /v1/ratings/{movie|show}?ids=...`: Letterboxd, IMDb and Rotten Tomatoes scores from MDBList, asked
 * with Panorama's own key so users need none. Each title is kept at the edge on its own, so any mix of
 * cards reuses what is there and MDBList is asked once for the rest.
 */

export const MDBLIST_API = "https://api.mdblist.com";
const TIMEOUT_MS = 8000;
/** MDBList asks that a title be refreshed no more than every two days. */
const TTL = 3 * 24 * 3600;
/**
 * Titles in one request. Each costs a cache read and a write, and the free plan allows a request
 * fifty such calls.
 */
export const MAX_IDS = 20;

/** A spent daily allowance can name hours; an app may ask again sooner than that. */
const MAX_RETRY_AFTER = 600;

export type Kind = "movie" | "show";
export type RatingsFailure = "rate_limited" | "unavailable";
type Provider = "imdb" | "tmdb";
/** Letterboxd's average out of five, IMDb's out of ten and the critics' Tomatometer percentage, each when it exists. */
export type Scores = { letterboxd?: number; imdb?: number; tomatoes?: number };

/** The titles asked about, validated and without repeats; `null` for anything else. */
export function ratingsRequest(path: string, query: URLSearchParams): { kind: Kind; ids: string[] } | null {
  if (path !== "movie" && path !== "show") return null;
  const params = [...query];
  if (params.length !== 1 || params[0]![0] !== "ids") return null;
  const ids = [...new Set(params[0]![1].split(","))];
  if (ids.length > MAX_IDS || !ids.every((id) => /^(tt\d{1,12}|tmdb:[1-9]\d{0,9})$/.test(id))) return null;
  return { kind: path, ids };
}

/**
 * Scores by the id asked with; a title without any is left out. `spend` counts the requests about to go
 * to MDBList against the client and may refuse them; titles already kept cost nothing.
 */
export async function ratingsLookup(
  { kind, ids }: { kind: Kind; ids: string[] },
  key: string | undefined,
  ctx: ExecutionContext,
  spend: (requests: number) => Promise<{ retry_after: number } | null>,
): Promise<{ ok: true; ratings: Record<string, Scores> } | { ok: false; error: RatingsFailure; retry_after?: number }> {
  const cache = caches.default;
  // Never carries the key, so the cache holds nothing that could reveal it.
  const cacheKey = (id: string) => new Request(`https://mdblist.cache.panorama.internal/scores2/${kind}/${id}`);
  const ratings: Record<string, Scores> = {};
  const missing: string[] = [];
  await Promise.all(
    ids.map(async (id) => {
      const hit = await cache.match(cacheKey(id));
      if (!hit) {
        missing.push(id);
        return;
      }
      const scores = (await hit.json()) as Scores | null;
      if (scores !== null) ratings[id] = scores;
    }),
  );
  if (missing.length === 0) return { ok: true, ratings };

  key = key?.trim();
  if (!key) return { ok: false, error: "unavailable" };
  const asks = (["imdb", "tmdb"] as const)
    .map((provider) => ({ provider, asked: missing.filter((id) => id.startsWith("tmdb:") === (provider === "tmdb")) }))
    .filter(({ asked }) => asked.length > 0);
  const limited = await spend(asks.length);
  if (limited) return { ok: false, error: "rate_limited", retry_after: Math.min(limited.retry_after, MAX_RETRY_AFTER) };
  // Both providers at once, so a mixed request waits for one round trip.
  const failures = await Promise.all(
    asks.map(async ({ provider, asked }) => {
      const answer = await ask(provider, kind, asked, key);
      if (!answer.ok) return answer;
      // Kept even if the other provider fails, so a retry asks only for what is missing.
      for (const id of asked) {
        const scores = answer.scores.get(id) ?? null;
        if (scores !== null) ratings[id] = scores;
        ctx.waitUntil(
          cache.put(cacheKey(id), Response.json(scores, { headers: { "Cache-Control": `public, max-age=${TTL}` } })),
        );
      }
      return null;
    }),
  );
  // Either failure fails the whole answer. With two, a rate limit outranks unavailable, the longer wait first.
  const [failure] = failures.filter((f) => f !== null).sort((a, b) => (b.retry_after ?? 0) - (a.retry_after ?? 0));
  return failure ?? { ok: true, ratings };
}

async function ask(
  provider: Provider,
  kind: Kind,
  ids: string[],
  key: string,
): Promise<{ ok: true; scores: Map<string, Scores> } | { ok: false; error: RatingsFailure; retry_after?: number }> {
  const url = new URL(`${MDBLIST_API}/${provider}/${kind}/`);
  url.searchParams.set("apikey", key);
  let response: Response;
  try {
    response = await fetch(url, {
      method: "POST",
      headers: { Accept: "application/json", "Content-Type": "application/json" },
      body: JSON.stringify({ ids: provider === "tmdb" ? ids.map((id) => Number(id.slice(5))) : ids }),
      redirect: "manual",
      signal: AbortSignal.timeout(TIMEOUT_MS),
    });
  } catch {
    return { ok: false, error: "unavailable" };
  }
  if (response.status !== 200) {
    await response.body?.cancel();
    if (response.status !== 429) return { ok: false, error: "unavailable" };
    const seconds = Number(response.headers.get("Retry-After"));
    const retry_after = Number.isInteger(seconds) && seconds > 0 ? Math.min(seconds, MAX_RETRY_AFTER) : 60;
    return { ok: false, error: "rate_limited", retry_after };
  }
  let titles: unknown;
  try {
    titles = await response.json();
  } catch {
    return { ok: false, error: "unavailable" };
  }
  // Anything but a list is an error in disguise, not "no ratings", so it must not be kept.
  if (!Array.isArray(titles)) return { ok: false, error: "unavailable" };
  return { ok: true, scores: scoresOf(titles as Title[], provider) };
}

type Title = {
  imdb_id?: unknown;
  ids?: { imdb?: unknown; tmdb?: unknown } | null;
  ratings?: ({ source?: unknown; score?: unknown } | null)[] | null;
} | null;

function scoresOf(titles: Title[], provider: Provider): Map<string, Scores> {
  const found = new Map<string, Scores>();
  for (const title of titles) {
    const id = provider === "imdb" ? (title?.ids?.imdb ?? title?.imdb_id) : title?.ids?.tmdb;
    if (id === undefined || id === null || !Array.isArray(title?.ratings)) continue;
    // `score` is out of 100 for every source; `value` is Letterboxd's doubled, out of ten.
    const score = (source: string) => {
      const value = title.ratings?.find((rating) => rating?.source === source)?.score;
      return typeof value === "number" && value > 0 && value <= 100 ? value : undefined;
    };
    const [letterboxd, imdb, tomatoes] = [score("letterboxd"), score("imdb"), score("tomatoes")];
    if (letterboxd === undefined && imdb === undefined && tomatoes === undefined) continue;
    found.set(provider === "imdb" ? String(id) : `tmdb:${id}`, {
      ...(letterboxd !== undefined && { letterboxd: letterboxd / 20 }),
      ...(imdb !== undefined && { imdb: imdb / 10 }),
      ...(tomatoes !== undefined && { tomatoes: Math.round(tomatoes) }),
    });
  }
  return found;
}
