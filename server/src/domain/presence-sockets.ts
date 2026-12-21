import { reportPlayerAlert } from "./player-alerts";
import type { NotificationSink } from "./notifications";
import type { DbContext } from "../db/helpers";
import {
  listMembers,
  resolveMemberByHandle,
  updateMemberPresenceV2,
  type PositionUpdate,
  type SavedPresence,
} from "./members";
import { normalizeKey } from "./text";

type Socket = Pick<WebSocket, "serializeAttachment" | "deserializeAttachment" | "send" | "close" | "readyState">;
export type SocketIdentity = { memberId: string; tokenHash: string };

function session(ws: Socket): SocketIdentity | undefined {
  return ws.deserializeAttachment() as SocketIdentity | undefined;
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
    const row = this.db.one<{ handle: string }>(
      "SELECT handle FROM member_tokens WHERE token_hash = ? AND revoked_at IS NULL",
      identity.tokenHash
    );
    if (!row) return;
    const member = resolveMemberByHandle(this.db, row.handle);
    return member.id === identity.memberId ? member : undefined;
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

  connect(ws: Socket, identity: SocketIdentity) {
    if (!this.member(identity)) {
      ws.close(4001, "unauthorized");
      return;
    }
    ws.serializeAttachment(identity);
    send(ws, this.snapshot());
  }

  directoryChanged() {
    const sockets = this.sockets();
    if (!sockets.length) return;
    for (const ws of sockets) {
      const s = session(ws);
      if (s && !this.member(s)) {
        ws.serializeAttachment(null);
        ws.close(4001, "unauthorized");
      }
    }
    this.broadcast(this.snapshot());
  }

  publish(position: PositionUpdate | SavedPresence, sender?: Socket) {
    if ("handle" in position) {
      // As in listMembers, V2 wins a timestamp tie with a legacy write.
      const current = this.db.one<{ presence_at: string }>(
        "SELECT presence_at FROM member_presence_v2 WHERE member_id = ? OR handle_key = ? ORDER BY presence_at DESC LIMIT 1",
        position.id, normalizeKey(position.handle)
      );
      if (current && Date.parse(current.presence_at) >= Date.parse(position.presence_at)) return;
    }
    this.broadcast(JSON.stringify({ type: "presence_update", position }), sender);
  }

  message(ws: Socket, message: string | ArrayBuffer) {
    const s = session(ws);
    if (!s || typeof message !== "string" || message.length > 4096) return;
    let body: Record<string, unknown>;
    try {
      body = JSON.parse(message);
    } catch { return; }
    if (!body || typeof body !== "object") return;
    const member = this.member(s);
    if (!member) {
      ws.close(4001, "unauthorized");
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
