# panorama-invites

A Cloudflare Worker that turns watch-party room codes like `K7MP-4XQR` into the host's iroh endpoint ticket, and serves the short links at `https://panorama.pbilly.dev/K7MP4XQR`.

A code is a lookup key, not a credential. The Worker never sees the party secret. A guest who resolves a code still has to be let in by the host in the app.

## What it stores

One SQLite-backed Durable Object (`InviteRegistry`, a single instance named `global`) with two tables:

- `invites`: code, ticket, SHA-256 of the revoke token, created, expires and revoked times. The ticket is blanked as soon as an invite is revoked or expires. The row stays as a tombstone until 24 hours after the original expiry, so the app can say "expired" rather than "invalid", then is deleted.
- `invite_rate_windows`: per-client request counts. The client is a truncated SHA-256 of `CF-Connecting-IP`; the raw IP is never stored.

An hourly alarm deletes expired tombstones and old rate windows, and stops rescheduling itself once both tables are empty. Nothing logs request data, and Workers observability is off.

## Codes

8 characters of Crockford base32 (`0123456789ABCDEFGHJKMNPQRSTVWXYZ`), 40 random bits. Canonical form is uppercase with no hyphen; display form is `XXXX-XXXX`. Input is normalised by trimming, dropping `-`, uppercasing, and mapping `I`/`L` to `1` and `O` to `0`.

## API

All responses are JSON with `Cache-Control: no-store`. Errors look like `{"error":"<code>"}`.

| Request | Success | Errors |
| --- | --- | --- |
| `POST /v1/invites` with `Content-Type: application/json` and `{"ticket":"..."}` (body at most 2048 bytes; ticket 16 to 1024 chars of `[a-z0-9]`; other fields ignored) | `201 {"code","revoke","expires_at"}`. `revoke` is 32 random bytes, base64url without padding. Invites last 12 hours. | `400 bad_request`, `429 rate_limited`, `503 busy` (5000 active invites, or 600 creates this hour across all clients) |
| `GET /v1/invites/{code}` | `200 {"ticket","expires_at"}` | `400 bad_request` (malformed code), `404 not_found` (never issued), `410 gone` (expired or revoked), `429 rate_limited` |
| `DELETE /v1/invites/{code}` with `Authorization: Bearer <revoke>` | `204`, also when already revoked or expired | `400 bad_request`, `403 forbidden` (wrong or missing token, or a code never issued, so revoking can't probe for codes), `429 rate_limited` |

Other paths under `/v1/` return `404 not_found`. A wrong method returns `405 method_not_allowed` with an `Allow` header. `429` carries `Retry-After` in seconds. `expires_at` is Unix seconds.

Rate limits per client, in fixed windows: create 20 per hour, resolve 60 per 10 minutes, revoke 60 per 10 minutes. An IPv6 client counts by its /64 network. All clients together may create 600 per hour; past that, creates answer `503 busy`.

## TMDB lookups

`GET /v1/tmdb/{path}` answers the app's TMDB lookups with Panorama's key, so users need no key of their own. The key is the `TMDB_KEY` secret (a v3 key or v4 read token) and never leaves the Worker.

Only these pass, rebuilt from validated parts; anything else is `400 bad_request` before TMDB is asked:

| Path | Query |
| --- | --- |
| `find/tt{digits}` | `external_source=imdb_id` |
| `movie/{id}` | `language=en-US`, `append_to_response=alternative_titles` (both optional) |
| `movie/{id}/external_ids`, `tv/{id}/external_ids` | none |
| `search/person` | `query` of up to 100 characters, `include_adult=false` (optional) |
| `person/{id}` | `language=en-US`, `append_to_response=combined_credits` (both required) |
| `tv/{id}` | `language=en-US`, `append_to_response` of up to 20 of `alternative_titles`, `aggregate_credits`, `credits`, `season/{n}` |

TMDB's body passes through as `200`, less what the app never reads: in `credits` and `aggregate_credits`, the cast and every crew member who isn't a director, and in each `season/{n}`, the episodes' `crew` and `guest_stars`; of a person found by name and of each of their credits, every field but the ones it reads. A body with none of those passes byte for byte. A film TMDB doesn't know is `404 not_found`. TMDB's own limit is `429 rate_limited` with `Retry-After`; a refused key, an error or a timeout is `503 unavailable`.

Answers are kept in the edge cache by lookup, never by client: a week, a day for a show's seasons (so new episodes appear) and for a film TMDB doesn't know. Failures aren't cached. Each client network may make 300 lookups a minute (the `TMDB_LIMIT` rate-limit binding, counted by the same hashed client key as invites).

## Ratings

`GET /v1/ratings/{movie|show}?ids=tt0133093,tmdb:603` answers with `{"tt0133093":{"letterboxd":4.2,"imdb":8.7,"tomatoes":83}}` from MDBList with Panorama's key: Letterboxd's average out of five, IMDb's out of ten and Rotten Tomatoes' critics percentage. The key is the `MDBLIST_KEY` secret and never leaves the Worker. A score a title doesn't have is left out, and so is a title with none.

`ids` holds 1 to 20 IMDb (`tt{digits}`) or TMDB (`tmdb:{digits}`) ids and is the only parameter; anything else is `400 bad_request` before MDBList is asked. A spent MDBList allowance is `429 rate_limited` with `Retry-After`; a refused key, an error or a timeout is `503 unavailable`.

Each title is kept in the edge cache for three days, one without scores included, so MDBList is asked only for titles nobody nearby has looked at. Failures aren't cached. A free MDBList key allows 1,000 requests a day across everyone. Each client network may make 60 requests a minute (`RATINGS_LIMIT`). Of those, 200 a day may go on to MDBList, counted in the registry; past that, titles already kept still answer and the rest are `429 rate_limited`.

## Pages

- `GET /{code}`: the invite page, with an **Open Panorama** button (`panorama://join/{code}`) and a download link. It never touches storage, so a chat app fetching a link preview has no effect, and it shows any well-formed code whether or not it exists.
- `GET /`: a short page explaining what this address is.
- Anything else: a 404 page.

Pages have no JavaScript and make no third-party requests. They send a strict CSP, `Referrer-Policy: no-referrer` and `X-Robots-Tag: noindex`.

## Develop

```sh
npm install
npm test           # vitest inside the Workers runtime
npm run typecheck  # regenerates worker-configuration.d.ts, then tsc
npm run dev        # wrangler dev on http://localhost:8787
```

## Deploy

```sh
npx wrangler login
npx wrangler secret put TMDB_KEY   # once, and again to rotate the key
npx wrangler secret put MDBLIST_KEY
npm run deploy
```

Deploys serve `panorama.pbilly.dev` as a custom domain, which needs the `pbilly.dev` zone on the same Cloudflare account. SQLite-backed Durable Objects work on the free plan.
