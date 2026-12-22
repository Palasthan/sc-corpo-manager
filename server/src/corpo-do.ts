import { RECEIPT_TTL_MS } from "./domain/player-alerts";
import { DurableObject } from "cloudflare:workers";
import { PresenceSockets, type SocketIdentity } from "./domain/presence-sockets";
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

const WS_TICKET_TTL_MS = 30_000;

export class CorpoDatabase extends DurableObject<Env> {
  private readonly app: ReturnType<typeof createCorpoApp>;
  private readonly presence: PresenceSockets;
  private readonly wsTickets = new Map<string, SocketIdentity & { expiresAt: number }>();

  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    const runner: SqlRunner = {
      exec: <T extends SqlRow = SqlRow>(query: string, ...bindings: SqlValue[]): SqlCursor<T> =>
        this.ctx.storage.sql.exec<T>(query, ...bindings),
      transactionSync: <T>(closure: () => T): T => this.ctx.storage.transactionSync(closure),
    };
    ctx.blockConcurrencyWhile(async () => {
      applyMigrations(runner);
    });
    // Handle keepalive pings without waking the hibernated Durable Object.
    ctx.setWebSocketAutoResponse(new WebSocketRequestResponsePair("ping", "pong"));
    this.presence = new PresenceSockets(
      new DbContext(runner), () => ctx.getWebSockets("presence-v2"),
      (targets, event) => this.broadcastNotification(targets, event)
    );
    this.app = createCorpoApp(runner, {
      adminApiKey: env.ADMIN_API_KEY,
      notify: (targets, event) => this.broadcastNotification(targets, event),
      issueWsTicket: (memberId, tokenHash) => this.issueWsTicket(memberId, tokenHash),
      onPosition: position => this.presence.publish(position),
      onDirectoryChange: () => this.presence.directoryChanged(),
      onInvalidate: (event) => this.broadcastInvalidation(event),
    });
  }

  async fetch(request: Request): Promise<Response> {
    const url = new URL(request.url);
    if (url.pathname === "/v1/ws") {
      return this.handleWebSocketUpgrade(request, url);
    }
    return this.app.fetch(request);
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
    const now = Date.now();
    for (const [key, entry] of this.wsTickets) {
      if (entry.expiresAt <= now) this.wsTickets.delete(key);
    }
    const bytes = new Uint8Array(24);
    crypto.getRandomValues(bytes);
    const ticket = [...bytes].map((b) => b.toString(16).padStart(2, "0")).join("");
    this.wsTickets.set(ticket, { memberId, tokenHash, expiresAt: now + WS_TICKET_TTL_MS });
    return ticket;
  }

  private handleWebSocketUpgrade(request: Request, url: URL): Response {
    if (request.headers.get("Upgrade")?.toLowerCase() !== "websocket") {
      return new Response(
        JSON.stringify({
          error: { code: "upgrade_required", message: "Connexion WebSocket attendue." },
        }),
        { status: 426, headers: { "Content-Type": "application/json" } }
      );
    }

    const ticket = url.searchParams.get("ticket") ?? "";
    const entry = this.wsTickets.get(ticket);
    if (!entry || entry.expiresAt <= Date.now()) {
      this.wsTickets.delete(ticket);
      return new Response(
        JSON.stringify({
          error: { code: "invalid_token", message: "Ticket WebSocket invalide ou expiré." },
        }),
        { status: 401, headers: { "Content-Type": "application/json" } }
      );
    }
    this.wsTickets.delete(ticket);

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
    if (presence) this.presence.connect(server, { memberId: entry.memberId, tokenHash: entry.tokenHash });
    return new Response(null, { status: 101, webSocket: client });
  }

  async alarm(): Promise<void> {
    const sql = this.ctx.storage.sql;
    sql.exec("DELETE FROM player_alert_receipts WHERE received_at <= ?", Date.now() - RECEIPT_TTL_MS);
    const next = sql.exec<{ earliest: number | null }>(
      "SELECT MIN(received_at) AS earliest FROM player_alert_receipts"
    ).one().earliest;
    if (next !== null) await this.ctx.storage.setAlarm(next + RECEIPT_TTL_MS);
  }

  private broadcastNotification(targets: NotificationTargets, event: NotificationEvent): number {
    const sockets = new Set<WebSocket>();
    if (!Array.isArray(targets)) {
      const excluded = new Set<WebSocket>();
      if (targets !== "all") {
        for (const ws of this.ctx.getWebSockets(`member:${targets.exceptMemberId}`)) excluded.add(ws);
        this.ctx.waitUntil(this.ctx.storage.getAlarm().then(async alarm => {
          if (alarm === null) await this.ctx.storage.setAlarm(Date.now() + RECEIPT_TTL_MS);
        }));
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
      try {
        ws.send(payload);
      } catch {
        // Ignore broken sockets; Hibernation runtime cleans them up.
      }
    }
  }
}
