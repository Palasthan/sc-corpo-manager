import { reportPlayerAlert } from "./player-alerts";
import type { NotificationSink } from "./notifications";
import type { DbContext } from "../db/helpers";
import {
  listMembers,
  memberForToken,
  updateMemberPresenceV2,
  type PositionUpdate,
  type SavedPresence,
} from "./members";

export type Socket = Pick<
  WebSocket,
  "serializeAttachment" | "deserializeAttachment" | "send" | "close" | "readyState"
>;
export type SocketIdentity = { memberId: string; tokenHash: string };
// Before notification-only connections carried an identity, only V2 sockets
// had an attachment. Keep those existing V2 sessions working after a wake.
type SocketSession = SocketIdentity & { notificationsOnly?: true };

const DEFAULT_WS_TICKET_TTL_MS = 30_000;

export function isAuthorizedSocketIdentity(db: DbContext, identity: SocketIdentity): boolean {
  const member = memberForToken(db, identity.tokenHash);
  return member?.id === identity.memberId;
}

export class WsTicketStore {
  private readonly tickets = new Map<string, SocketIdentity & { expiresAt: number }>();

  constructor(private readonly ttlMs = DEFAULT_WS_TICKET_TTL_MS) {}

  issue(memberId: string, tokenHash: string, now = Date.now()): string {
    for (const [key, entry] of this.tickets) {
      if (entry.expiresAt <= now) this.tickets.delete(key);
    }
    const bytes = new Uint8Array(24);
    crypto.getRandomValues(bytes);
    const ticket = [...bytes].map((b) => b.toString(16).padStart(2, "0")).join("");
    this.tickets.set(ticket, { memberId, tokenHash, expiresAt: now + this.ttlMs });
    return ticket;
  }

  consumeValid(db: DbContext, ticket: string, now = Date.now()): SocketIdentity | null {
    const entry = this.tickets.get(ticket);
    if (!entry) return null;
    this.tickets.delete(ticket);
    if (entry.expiresAt <= now) return null;
    const identity: SocketIdentity = { memberId: entry.memberId, tokenHash: entry.tokenHash };
    return isAuthorizedSocketIdentity(db, identity) ? identity : null;
  }

  pruneRevoked(db: DbContext, now = Date.now()): void {
    for (const [key, entry] of this.tickets) {
      if (entry.expiresAt <= now || !isAuthorizedSocketIdentity(db, entry)) {
        this.tickets.delete(key);
      }
    }
  }
}

function disconnect(ws: Socket) {
  try { ws.serializeAttachment(null); } catch { /* already disconnected */ }
  try { ws.close(4001, "unauthorized"); } catch { /* already closed */ }
}

export function revokeUnauthorizedSockets(db: DbContext, sockets: Socket[]): number {
  let closed = 0;
  for (const ws of sockets) {
    if (ws.readyState !== 1) continue;
    const s = session(ws);
    if (!s || !isAuthorizedSocketIdentity(db, s)) {
      disconnect(ws);
      closed++;
    }
  }
  return closed;
}

function session(ws: Socket): SocketSession | undefined {
  const value = ws.deserializeAttachment() as Partial<SocketSession> | null;
  if (typeof value?.memberId !== "string" || typeof value.tokenHash !== "string") return;
  return value as SocketSession;
}

export function canReceive(ws: Socket): boolean {
  if (ws.readyState !== 1) return false;
  if (session(ws)) return true;
  // Pre-upgrade notification sockets have no token identity. Reconnect them
  // instead of leaving a client listening forever on an unusable connection.
  disconnect(ws);
  return false;
}

function send(ws: Socket, payload: string) {
  try {
    ws.send(payload);
  } catch {
    // Let the client reconnect and resync if a delta could not be delivered.
    try { ws.close(1011, "resync"); } catch { /* already closed */ }
  }
}

// The socket attachment survives Durable Object hibernation, but not disconnects.
export class PresenceSockets {
  constructor(
    private readonly db: DbContext,
    private readonly sockets: () => Socket[],
    private readonly notify: NotificationSink
  ) {}

  private member(identity: SocketIdentity) {
    const member = memberForToken(this.db, identity.tokenHash);
    return member?.id === identity.memberId ? member : undefined;
  }

  private snapshot() {
    return JSON.stringify({
      type: "presence_sync",
      members: listMembers(this.db, true),
    });
  }

  private broadcast(payload: string, exclude?: Socket) {
    for (const ws of this.sockets()) {
      if (ws !== exclude && ws.readyState === 1 && session(ws)) send(ws, payload);
    }
  }

  connect(ws: Socket, identity: SocketIdentity, presence = true) {
    if (!this.member(identity)) {
      disconnect(ws);
      return;
    }
    const attachment: SocketSession = presence ? identity : { ...identity, notificationsOnly: true };
    ws.serializeAttachment(attachment);
    if (presence) send(ws, this.snapshot());
  }

  directoryChanged(allSockets = this.sockets()) {
    revokeUnauthorizedSockets(this.db, allSockets);
    if (!this.sockets().length) return;
    this.broadcast(this.snapshot());
  }

  publish(position: PositionUpdate | SavedPresence, sender?: Socket) {
    if ("handle" in position) {
      // As in listMembers, V2 wins a timestamp tie with a legacy write.
      const current = this.db.one<{ presence_at: string }>(
        "SELECT presence_at FROM member_presence_v2 WHERE member_id = ?",
        position.id
      );
      if (current && Date.parse(current.presence_at) >= Date.parse(position.presence_at)) return;
    }
    this.broadcast(JSON.stringify({ type: "presence_update", position }), sender);
  }

  message(ws: Socket, message: string | ArrayBuffer) {
    const s = session(ws);
    if (!s || s.notificationsOnly || typeof message !== "string" || message.length > 4096) return;
    let body: Record<string, unknown>;
    try {
      body = JSON.parse(message);
    } catch { return; }
    if (!body || typeof body !== "object") return;
    const member = this.member(s);
    if (!member) {
      disconnect(ws);
      return;
    }
    if (body.type === "incapacitation" || body.type === "death") {
      const type = `${body.type}_ack`;
      const request_id = body.request_id;
      if (typeof request_id !== "string" || request_id.length > 64) return;
      try {
        reportPlayerAlert(this.db, member, body.type, body, this.notify);
        send(ws, JSON.stringify({ type, request_id, ok: true }));
      } catch {
        send(ws, JSON.stringify({ type, request_id, ok: false }));
      }
      return;
    }
    if (body.type === "presence" && typeof body.request_id === "string" && body.request_id.length <= 64) {
      const request_id = body.request_id;
      try {
        const position = updateMemberPresenceV2(this.db, member, body, p => this.publish(p, ws));
        send(ws, JSON.stringify({ type: "presence_ack", request_id, position }));
      } catch {
        send(ws, JSON.stringify({ type: "presence_ack", request_id, position: null }));
      }
    }
  }
}
