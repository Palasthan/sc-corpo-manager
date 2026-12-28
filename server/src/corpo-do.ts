import { RECEIPT_TTL_MS } from "./domain/player-alerts";
import { DurableObject } from "cloudflare:workers";
import { PresenceSockets, WsTicketStore, canReceive } from "./domain/presence-sockets";
import { DbContext } from "./db/helpers";
import { createCorpoApp } from "./app";
import type { SqlCursor, SqlRow, SqlRunner, SqlValue } from "./db/helpers";
import { applyMigrations } from "./db/schema";
import {
  NOTIFICATION_TYPES,
  type NotificationEvent,
  type NotificationTargets,
  type SyncInvalidation,
} from "./domain/notifications";
import type { Env } from "./index";
import { advance, discover, nextJob, nextRefresh } from "./domain/reputation-catalog";
import { rebuild } from "./domain/reputations";
import { discoverScmdb } from "./domain/scmdb";

export class CorpoDatabase extends DurableObject<Env> {
  private readonly db: DbContext;
  private readonly app: ReturnType<typeof createCorpoApp>;
  private readonly presence: PresenceSockets;
  private readonly wsTickets = new WsTicketStore();

  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    const runner: SqlRunner = {
      exec: <T extends SqlRow = SqlRow>(query: string, ...bindings: SqlValue[]): SqlCursor<T> =>
        this.ctx.storage.sql.exec<T>(query, ...bindings),
      transactionSync: <T>(closure: () => T): T => this.ctx.storage.transactionSync(closure),
    };
    ctx.blockConcurrencyWhile(async () => {
      applyMigrations(runner);
      const bootstrap =
        !runner.exec("SELECT 1 FROM reputation_scmdb_versions LIMIT 1").toArray().length &&
        !(await ctx.storage.get("scmdbInitialCheck"));
      // A migration can queue profile rebuilds even with all catalogues already published.
      const wake = Math.min(nextRefresh(new DbContext(runner)), bootstrap ? Date.now() + 3000 : Infinity);
      if (((await ctx.storage.getAlarm()) ?? Infinity) > wake) await ctx.storage.setAlarm(wake);
    });
    // Handle keepalive pings without waking the hibernated Durable Object.
    ctx.setWebSocketAutoResponse(new WebSocketRequestResponsePair("ping", "pong"));
    this.db = new DbContext(runner);
    this.presence = new PresenceSockets(
      this.db,
      () => ctx.getWebSockets("presence-v2"),
      (targets, event) => this.broadcastNotification(targets, event),
    );
    this.app = createCorpoApp(runner, {
      adminApiKey: env.ADMIN_API_KEY,
      notify: (targets, event) => this.broadcastNotification(targets, event),
      issueWsTicket: (memberId, tokenHash) => this.issueWsTicket(memberId, tokenHash),
      onPosition: (position) => this.presence.publish(position),
      onDirectoryChange: () => this.handleDirectoryChange(),
      onInvalidate: (event) => this.broadcastInvalidation(event),
    });
  }

  async fetch(request: Request): Promise<Response> {
    const url = new URL(request.url);
    // Only the scheduled Worker calls this route. The public router forwards /v1/* only.
    if (url.pathname === "/catalog-refresh" && request.method === "POST") {
      const results = await Promise.allSettled([discover(this.db), discoverScmdb(this.db)]);
      if (results.some((r) => r.status === "rejected"))
        console.warn("Index de réputation partiellement indisponible");
      const wake = nextRefresh(this.db);
      if (((await this.ctx.storage.getAlarm()) ?? Infinity) > wake) await this.ctx.storage.setAlarm(wake);
      return new Response(null, { status: results.every((r) => r.status === "rejected") ? 503 : 204 });
    }
    if (url.pathname === "/v1/ws") {
      return this.handleWebSocketUpgrade(request, url);
    }
    return this.app.fetch(request);
  }

  private async refreshCatalog(): Promise<void> {
    // Recompute one profile per wake so the entire corporation need not fit one CPU slice.
    const pending = this.db.one<{ member_id: string }>(
      "SELECT member_id FROM member_reputations WHERE needs_rebuild=1 LIMIT 1",
    );
    if (pending) {
      rebuild(this.db, pending.member_id);
      if (!this.db.one("SELECT 1 FROM member_reputations WHERE needs_rebuild=1 LIMIT 1"))
        this.broadcastInvalidation({ resources: ["reputations"] });
      return;
    }
    // Bootstrap an existing installation once. A failed manifest must not be
    // requested again on every Wiki page or player alert alarm.
    if (
      !this.db.one("SELECT 1 FROM reputation_scmdb_versions LIMIT 1") &&
      !(await this.ctx.storage.get("scmdbInitialCheck"))
    ) {
      await this.ctx.storage.put("scmdbInitialCheck", true);
      try {
        await discoverScmdb(this.db);
      } catch {
        console.warn("Index SCMDB indisponible");
      }
    }
    const job = nextJob(this.db);
    if (!job) return;
    try {
      await advance(this.db, job);
    } catch {
      const table = job.phase === "scmdb" ? "reputation_scmdb_versions" : "reputation_catalog_versions";
      this.db.run(`UPDATE ${table} SET retry_at=? WHERE version=?`, Date.now() + 30 * 60 * 1000, job.version);
      console.warn(
        "Catalogue de réputation indisponible, reprise différée.",
        job.version,
        job.phase,
        job.page,
      );
    }
  }

  webSocketMessage(ws: WebSocket, message: string | ArrayBuffer): void {
    this.presence.message(ws, message);
  }

  webSocketClose(ws: WebSocket, code: number, reason: string): void {
    try {
      ws.close(code, reason);
    } catch {
      // Ignore already closed sockets.
    }
  }

  webSocketError(ws: WebSocket): void {
    try {
      ws.close(1011, "error");
    } catch {
      // Ignore already closed sockets.
    }
  }

  private issueWsTicket(memberId: string, tokenHash: string): string {
    return this.wsTickets.issue(memberId, tokenHash);
  }

  private handleDirectoryChange(): void {
    this.wsTickets.pruneRevoked(this.db);
    this.presence.directoryChanged(this.ctx.getWebSockets());
  }

  private handleWebSocketUpgrade(request: Request, url: URL): Response {
    if (request.headers.get("Upgrade")?.toLowerCase() !== "websocket") {
      return new Response(
        JSON.stringify({
          error: { code: "upgrade_required", message: "Connexion WebSocket attendue." },
        }),
        { status: 426, headers: { "Content-Type": "application/json" } },
      );
    }

    const ticket = url.searchParams.get("ticket") ?? "";
    const entry = this.wsTickets.consumeValid(this.db, ticket);
    if (!entry) {
      return new Response(
        JSON.stringify({
          error: { code: "invalid_token", message: "Ticket WebSocket invalide ou expiré." },
        }),
        { status: 401, headers: { "Content-Type": "application/json" } },
      );
    }

    const pair = new WebSocketPair();
    const [client, server] = Object.values(pair);
    const presence = url.searchParams.get("presence") === "v2";
    const tags = [`member:${entry.memberId}`];
    if (presence) tags.push("presence-v2");
    this.ctx.acceptWebSocket(server, tags);
    try {
      server.send(JSON.stringify({ type: "hello", types: NOTIFICATION_TYPES }));
    } catch {
      // Ignore immediate disconnect.
    }
    this.presence.connect(server, entry, presence);
    return new Response(null, { status: 101, webSocket: client });
  }

  async alarm(): Promise<void> {
    await this.refreshCatalog();
    const sql = this.ctx.storage.sql;
    sql.exec("DELETE FROM player_alert_receipts WHERE received_at <= ?", Date.now() - RECEIPT_TTL_MS);
    const next = sql
      .exec<{ earliest: number | null }>("SELECT MIN(received_at) AS earliest FROM player_alert_receipts")
      .one().earliest;
    const wake = Math.min(next !== null ? next + RECEIPT_TTL_MS : Infinity, nextRefresh(this.db));
    if (Number.isFinite(wake)) await this.ctx.storage.setAlarm(wake);
  }

  private broadcastNotification(targets: NotificationTargets, event: NotificationEvent): number {
    const sockets = new Set<WebSocket>();
    if (!Array.isArray(targets)) {
      const excluded = new Set<WebSocket>();
      if (targets !== "all") {
        for (const ws of this.ctx.getWebSockets(`member:${targets.exceptMemberId}`)) excluded.add(ws);
        this.ctx.waitUntil(
          this.ctx.storage.getAlarm().then(async (alarm) => {
            if (alarm === null) await this.ctx.storage.setAlarm(Date.now() + RECEIPT_TTL_MS);
          }),
        );
      }
      for (const ws of this.ctx.getWebSockets()) {
        if (!excluded.has(ws)) sockets.add(ws);
      }
    } else {
      for (const memberId of new Set(targets)) {
        for (const ws of this.ctx.getWebSockets(`member:${memberId}`)) {
          sockets.add(ws);
        }
      }
    }

    const payload = JSON.stringify(event);
    let delivered = 0;
    for (const ws of sockets) {
      if (!canReceive(ws)) continue;
      try {
        ws.send(payload);
        delivered++;
      } catch {
        // Ignore broken sockets; Hibernation runtime cleans them up.
      }
    }
    return delivered;
  }

  private broadcastInvalidation(event: SyncInvalidation): void {
    const sockets = this.ctx.getWebSockets();
    if (!sockets.length) return;
    const payload = JSON.stringify({ type: "invalidate", ...event });
    for (const ws of sockets) {
      if (!canReceive(ws)) continue;
      try {
        ws.send(payload);
      } catch {
        // Ignore broken sockets; Hibernation runtime cleans them up.
      }
    }
  }
}
