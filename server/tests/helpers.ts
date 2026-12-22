import { DatabaseSync } from "node:sqlite";
import { createCorpoApp, type AppOptions } from "../src/app";
import { DbContext } from "../src/db/helpers";
import { upsertToken } from "../src/domain/admin";
import { memberTokenHash } from "../src/auth";
import type { SqlCursor, SqlRow, SqlRunner, SqlValue } from "../src/db/helpers";
import { applyMigrations } from "../src/db/schema";
import type {
  NotificationEvent,
  NotificationTargets,
  SyncInvalidation,
} from "../src/domain/notifications";

export const ADMIN_KEY = "test-admin-key-0123456789abcdef0123456789abcdef";
export const TOKEN_ADA = "ada-member-token-0123456789abcdef0123456789abcdef";
export const TOKEN_LIN = "lin-member-token-0123456789abcdef0123456789abcdef";
export const TOKEN_SOL = "sol-member-token-0123456789abcdef0123456789abcdef";

export function createSqliteRunner(through = Infinity): { db: DatabaseSync; runner: SqlRunner } {
  const db = new DatabaseSync(":memory:");
  let txDepth = 0;

  const runner: SqlRunner = {
    exec<T extends SqlRow = SqlRow>(query: string, ...bindings: SqlValue[]): SqlCursor<T> {
      // Mirror Cloudflare Durable Objects SQLite's 100 bound-parameter limit.
      if (bindings.length > 100) {
        throw new Error(`Too many SQL variables (${bindings.length} > 100)`);
      }
      const trimmed = query.trim();
      const stmt = db.prepare(trimmed);
      const isRead =
        /^SELECT\b/i.test(trimmed) || /^PRAGMA\b/i.test(trimmed) || /\bRETURNING\b/i.test(trimmed);
      const params = bindings as Array<string | number | null | Uint8Array>;
      if (isRead) {
        const rows = stmt.all(...params) as unknown as T[];
        return { toArray: () => rows };
      }
      stmt.run(...params);
      return { toArray: () => [] };
    },
    transactionSync<T>(closure: () => T): T {
      if (txDepth > 0) {
        return closure();
      }
      txDepth++;
      db.exec("BEGIN IMMEDIATE");
      try {
        const result = closure();
        db.exec("COMMIT");
        return result;
      } catch (err) {
        db.exec("ROLLBACK");
        throw err;
      } finally {
        txDepth--;
      }
    },
  };

  applyMigrations(runner, through);
  return { db, runner };
}

export interface EmittedNotification {
  targets: NotificationTargets;
  event: NotificationEvent;
}

export interface TestHarness {
  db: DatabaseSync;
  runner: SqlRunner;
  app: ReturnType<typeof createCorpoApp>;
  notifications: EmittedNotification[];
  invalidations: SyncInvalidation[];
  request: (
    method: string,
    path: string,
    options?: { token?: string | null; body?: unknown; headers?: Record<string, string> }
  ) => Promise<{ status: number; json: any; headers: Headers }>;
  seedTokens: (entries: Array<{ token: string; handle: string }>) => void;
}

export function createTestHarness(appOptions: Partial<AppOptions> = {}, through = Infinity): TestHarness {
  const { db, runner } = createSqliteRunner(through);
  const notifications: EmittedNotification[] = [];
  const invalidations: SyncInvalidation[] = [];
  let ticketCounter = 0;
  const app = createCorpoApp(runner, {
    adminApiKey: ADMIN_KEY,
    notify: (targets, event) => {
      notifications.push({ targets, event });
      return Array.isArray(targets) ? targets.length : 1;
    },
    onInvalidate: (event) => {
      invalidations.push(event);
    },
    issueWsTicket: (memberId) => `ticket_${++ticketCounter}_${memberId}`,
    ...appOptions,
  });

  const seedTokens = (entries: Array<{ token: string; handle: string }>) => {
    const now = new Date().toISOString();
    for (const { token, handle } of entries) {
      if (through >= 7) {
        upsertToken(new DbContext(runner), { hash: memberTokenHash(token), handle });
        continue;
      }
      runner.exec(
        "INSERT OR REPLACE INTO member_tokens (token_hash, handle, created_at, revoked_at) VALUES (?, ?, ?, NULL)",
        memberTokenHash(token),
        handle,
        now
      );
    }
  };

  const request: TestHarness["request"] = async (method, path, opts = {}) => {
    const headers: Record<string, string> = {
      Accept: "application/json",
      ...(opts.headers ?? {}),
    };
    if (opts.token) {
      headers["Authorization"] = `Bearer ${opts.token}`;
    }
    let body: string | undefined;
    if (opts.body !== undefined) {
      headers["Content-Type"] = "application/json";
      body = JSON.stringify(opts.body);
    }
    const res = await app.fetch(new Request(`https://corpo.test${path}`, { method, headers, body }));
    const text = await res.text();
    let json: any = null;
    if (text) {
      try {
        json = JSON.parse(text);
      } catch {
        json = text;
      }
    }
    return { status: res.status, json, headers: res.headers };
  };

  return { db, runner, app, notifications, invalidations, request, seedTokens };
}
