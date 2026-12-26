import { DurableObject } from "cloudflare:workers";
import { generateCode } from "./code";

export const INVITE_TTL = 12 * 60 * 60;
/** Expired or revoked invites stay as tombstones this long past expiry, so clients can say "expired". */
export const TOMBSTONE_GRACE = 24 * 60 * 60;
export const MAX_ACTIVE_INVITES = 5000;
export const CLEANUP_INTERVAL = 60 * 60;
const CODE_ATTEMPTS = 5;

export const RATE_LIMITS = {
  create: { limit: 20, window: 60 * 60 },
  /** Every client together, so many addresses can't fill the registry between them. */
  create_all: { limit: 600, window: 60 * 60 },
  resolve: { limit: 60, window: 10 * 60 },
  revoke: { limit: 60, window: 10 * 60 },
  /** Requests sent on to MDBList, a fifth of the daily allowance everyone shares. */
  ratings: { limit: 200, window: 24 * 60 * 60 },
} as const;
export type RateBucket = keyof typeof RATE_LIMITS;

export type CreateResult =
  | { ok: true; code: string; expires_at: number }
  | { ok: false; error: "rate_limited"; retry_after: number }
  | { ok: false; error: "busy" };

export type ResolveResult =
  | { ok: true; ticket: string; expires_at: number }
  | { ok: false; error: "rate_limited"; retry_after: number }
  | { ok: false; error: "not_found" | "gone" };

export type RevokeResult =
  | { ok: true }
  | { ok: false; error: "rate_limited"; retry_after: number }
  | { ok: false; error: "forbidden" };

export type RateLimited = { ok: false; error: "rate_limited"; retry_after: number };

type InviteRow = {
  ticket: string;
  revoke_hash: string;
  expires_at: number;
  revoked_at: number | null;
};

/**
 * The single registry of room codes. All state changes run synchronously against
 * SQLite inside one method call, so each request is atomic within the object.
 *
 * Callers pass `client`, a truncated hash of the client IP, never the IP itself.
 */
export class InviteRegistry extends DurableObject<Env> {
  /** Unix seconds. Replaced in tests to move time forward. */
  clock: () => number = () => Math.floor(Date.now() / 1000);
  private alarmScheduled = false;
  private sql: SqlStorage;

  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    this.sql = ctx.storage.sql;
    this.sql.exec(`
      CREATE TABLE IF NOT EXISTS invites (
        code TEXT PRIMARY KEY,
        ticket TEXT NOT NULL,
        revoke_hash TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        expires_at INTEGER NOT NULL,
        revoked_at INTEGER
      ) WITHOUT ROWID;
      CREATE INDEX IF NOT EXISTS invites_expires_at ON invites (expires_at);
      CREATE TABLE IF NOT EXISTS invite_rate_windows (
        bucket TEXT NOT NULL,
        client TEXT NOT NULL,
        window_start INTEGER NOT NULL,
        window_end INTEGER NOT NULL,
        count INTEGER NOT NULL,
        PRIMARY KEY (bucket, client, window_start)
      ) WITHOUT ROWID;
      CREATE INDEX IF NOT EXISTS invite_rate_windows_end ON invite_rate_windows (window_end);
    `);
    ctx.blockConcurrencyWhile(async () => {
      this.alarmScheduled = (await ctx.storage.getAlarm()) !== null;
    });
  }

  async create(client: string, ticket: string, revokeHash: string): Promise<CreateResult> {
    const now = this.clock();
    const result = this.createNow(now, client, ticket, revokeHash);
    await this.ensureAlarm(now);
    return result;
  }

  private createNow(now: number, client: string, ticket: string, revokeHash: string): CreateResult {
    const limited = this.hit("create", client, now);
    if (limited) return limited;
    if (this.hit("create_all", "*", now)) return { ok: false, error: "busy" };

    const active = this.sql
      .exec<{ n: number }>(
        "SELECT COUNT(*) AS n FROM invites WHERE revoked_at IS NULL AND expires_at > ?",
        now,
      )
      .one().n;
    if (active >= MAX_ACTIVE_INVITES) return { ok: false, error: "busy" };

    const expiresAt = now + INVITE_TTL;
    for (let attempt = 0; attempt < CODE_ATTEMPTS; attempt++) {
      const code = generateCode();
      const taken = this.sql.exec("SELECT 1 FROM invites WHERE code = ?", code).toArray().length > 0;
      if (taken) continue;
      this.sql.exec(
        "INSERT INTO invites (code, ticket, revoke_hash, created_at, expires_at, revoked_at) VALUES (?, ?, ?, ?, ?, NULL)",
        code,
        ticket,
        revokeHash,
        now,
        expiresAt,
      );
      return { ok: true, code, expires_at: expiresAt };
    }
    return { ok: false, error: "busy" };
  }

  async resolve(client: string, code: string): Promise<ResolveResult> {
    const now = this.clock();
    const result = this.resolveNow(now, client, code);
    await this.ensureAlarm(now);
    return result;
  }

  private resolveNow(now: number, client: string, code: string): ResolveResult {
    const limited = this.hit("resolve", client, now);
    if (limited) return limited;

    const row = this.find(code);
    if (!row) return { ok: false, error: "not_found" };
    if (row.revoked_at !== null || row.expires_at <= now) return { ok: false, error: "gone" };
    return { ok: true, ticket: row.ticket, expires_at: row.expires_at };
  }

  /** `revokeHash` is the hex SHA-256 of the presented token, or null when none was sent. */
  async revoke(client: string, code: string, revokeHash: string | null): Promise<RevokeResult> {
    const now = this.clock();
    const result = this.revokeNow(now, client, code, revokeHash);
    await this.ensureAlarm(now);
    return result;
  }

  private revokeNow(now: number, client: string, code: string, revokeHash: string | null): RevokeResult {
    const limited = this.hit("revoke", client, now);
    if (limited) return limited;

    // An unknown code answers the same as a wrong token, so revoking can't probe for codes.
    const row = this.find(code);
    if (!row || revokeHash === null || !hashesEqual(revokeHash, row.revoke_hash)) {
      return { ok: false, error: "forbidden" };
    }
    // Drop the ticket as soon as the invite is dead; the tombstone only needs its state.
    this.sql.exec(
      "UPDATE invites SET revoked_at = COALESCE(revoked_at, ?), ticket = '' WHERE code = ?",
      now,
      code,
    );
    return { ok: true };
  }

  /** Counts `requests` about to go to MDBList for this client, or refuses them all. */
  async spendRatings(client: string, requests: number): Promise<RateLimited | null> {
    const now = this.clock();
    const limited = this.hit("ratings", client, now, requests);
    await this.ensureAlarm(now);
    return limited;
  }

  override async alarm(): Promise<void> {
    const now = this.clock();
    this.cleanup(now);
    const remaining =
      this.sql.exec("SELECT 1 FROM invites LIMIT 1").toArray().length +
      this.sql.exec("SELECT 1 FROM invite_rate_windows LIMIT 1").toArray().length;
    if (remaining > 0) {
      await this.ctx.storage.setAlarm((now + CLEANUP_INTERVAL) * 1000);
      this.alarmScheduled = true;
    } else {
      this.alarmScheduled = false;
    }
  }

  private cleanup(now: number): void {
    this.sql.exec("DELETE FROM invites WHERE expires_at + ? <= ?", TOMBSTONE_GRACE, now);
    this.sql.exec("UPDATE invites SET ticket = '' WHERE expires_at <= ? AND ticket != ''", now);
    this.sql.exec("DELETE FROM invite_rate_windows WHERE window_end <= ?", now);
  }

  private find(code: string): InviteRow | null {
    const rows = this.sql
      .exec<InviteRow>(
        "SELECT ticket, revoke_hash, expires_at, revoked_at FROM invites WHERE code = ?",
        code,
      )
      .toArray();
    return rows[0] ?? null;
  }

  /** Fixed-window counter. Adds `cost`, or reports how long until the window resets. */
  private hit(bucket: RateBucket, client: string, now: number, cost = 1): RateLimited | null {
    const { limit, window } = RATE_LIMITS[bucket];
    const windowStart = now - (now % window);
    const windowEnd = windowStart + window;
    const current =
      this.sql
        .exec<{ count: number }>(
          "SELECT count FROM invite_rate_windows WHERE bucket = ? AND client = ? AND window_start = ?",
          bucket,
          client,
          windowStart,
        )
        .toArray()[0]?.count ?? 0;
    if (current + cost > limit) {
      return { ok: false, error: "rate_limited", retry_after: Math.max(1, windowEnd - now) };
    }
    this.sql.exec(
      `INSERT INTO invite_rate_windows (bucket, client, window_start, window_end, count) VALUES (?, ?, ?, ?, ?)
       ON CONFLICT (bucket, client, window_start) DO UPDATE SET count = count + excluded.count`,
      bucket,
      client,
      windowStart,
      windowEnd,
      cost,
    );
    return null;
  }

  private async ensureAlarm(now: number): Promise<void> {
    if (this.alarmScheduled) return;
    this.alarmScheduled = true;
    await this.ctx.storage.setAlarm((now + CLEANUP_INTERVAL) * 1000);
  }
}

function hashesEqual(a: string, b: string): boolean {
  const encoder = new TextEncoder();
  const left = encoder.encode(a);
  const right = encoder.encode(b);
  if (left.byteLength !== right.byteLength) return false;
  return crypto.subtle.timingSafeEqual(left, right);
}
