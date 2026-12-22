import { DEATH_MESSAGES, INCAPACITATION_MESSAGES } from "../src/domain/player-alerts";
import { applyMigrations } from "../src/db/schema";
import { expect, it } from "vitest";
import { memberTokenHash } from "../src/auth";
import { DbContext } from "../src/db/helpers";
import { resolveMemberByHandle } from "../src/domain/members";
import {
  PresenceSockets,
  WsTicketStore,
  canReceive,
  revokeUnauthorizedSockets,
} from "../src/domain/presence-sockets";
import { createTestHarness, TOKEN_ADA, TOKEN_LIN } from "./helpers";

class Peer {
  readyState = 1;
  inbox: Record<string, unknown>[] = [];
  private attachment: unknown;
  serializeAttachment(value: unknown) { this.attachment = structuredClone(value); }
  deserializeAttachment() { return structuredClone(this.attachment); }
  send(data: string) { this.inbox.push(JSON.parse(data)); }
  close() { this.readyState = 3; }
}

function setup() {
  const peers: Peer[] = [];
  const h = createTestHarness({
    onPosition: p => hub.publish(p),
    onDirectoryChange: () => hub.directoryChanged(),
  });
  const db = new DbContext(h.runner);
  const wake = () => new PresenceSockets(db, () => peers, (targets, event) => {
    h.notifications.push({ targets, event });
    return 1;
  });
  const hub = wake();
  h.seedTokens([{ handle: "Ada", token: TOKEN_ADA }, { handle: "Lin", token: TOKEN_LIN }]);
  function connect(handle: string, token: string) {
    const peer = new Peer();
    peers.push(peer);
    const id = resolveMemberByHandle(db, handle)!.id;
    hub.connect(peer, { memberId: id, tokenHash: memberTokenHash(token) });
    return { peer, id };
  }
  const ada = connect("Ada", TOKEN_ADA);
  const lin = connect("Lin", TOKEN_LIN);
  return { h, wake, hub, connect, ada, lin };
}

it("persists the position source across disconnects and broadcasts a source-only change", async () => {
  const { h, wake, connect, ada, lin } = setup();
  const hub = wake();
  const position = {
    type: "presence", request_id: "1", system_name: "Nyx", parent_name: "Nyx I",
    location_name: "Rayari Embleton Hub", telemetry: true, presence_at: "2025-01-02T00:00:00Z",
  };
  hub.message(ada.peer, JSON.stringify(position));
  expect(ada.peer.inbox.at(-1)?.position).toMatchObject({ telemetry: true });
  expect(lin.peer.inbox.at(-1)?.position).toMatchObject({ telemetry: true });
  ada.peer.close();
  expect(h.db.prepare("SELECT telemetry FROM member_presence_v2").get()?.telemetry).toBe(1);
  const second = connect("Lin", TOKEN_LIN);
  expect(second.peer.inbox[0].members).toContainEqual(expect.objectContaining({
    id: ada.id, telemetry: true, location_name: position.location_name,
  }));
  const put = async (body: object) =>
    (await h.request("PUT", "/v1/presence/v2", { token: TOKEN_ADA, body })).json;
  expect(await put({ shard: "a", presence_at: "2025-01-03T00:00:00Z" })).toMatchObject({ telemetry: true });
  expect(await put({ ...position, telemetry: false })).toMatchObject({ telemetry: true });
  await put({ ...position, telemetry: false, presence_at: "2025-01-04T00:00:00Z" });
  expect(lin.peer.inbox.at(-1)?.position).toMatchObject({ telemetry: false, location_name: position.location_name });
  expect(h.db.prepare("SELECT telemetry FROM member_presence_v2").get()?.telemetry).toBe(0);
});

it("uses the authenticated identity, acknowledges retries and only publishes real changes", () => {
  const { h, hub, ada, lin } = setup();
  const update = {
    type: "presence", request_id: "req", id: lin.id, shard: "a", location_name: "Orison",
    presence_at: "2025-01-02T00:00:00.000Z",
  };
  hub.message(ada.peer, JSON.stringify(update));
  const ack = ada.peer.inbox.at(-1);
  expect(ack).toMatchObject({ type: "presence_ack", request_id: "req", position: { id: ada.id, location_name: "Orison" } });
  expect(lin.peer.inbox.at(-1)).toEqual({ type: "presence_update", position: ack!.position });
  const before = h.db.prepare("SELECT total_changes() AS n").get();
  const count = lin.peer.inbox.length;
  hub.message(ada.peer, JSON.stringify({ ...update, presence_at: "2025-01-03T00:00:00Z" }));
  hub.message(ada.peer, JSON.stringify({ ...update, shard: "b", presence_at: "2025-01-01T00:00:00Z" }));
  expect(ada.peer.inbox.slice(-2)).toEqual([ack, ack]);
  hub.message(ada.peer, JSON.stringify({ ...update, location_id: "unsupported" }));
  expect(ada.peer.inbox.at(-1)).toMatchObject({ type: "presence_ack", position: null });
  expect(lin.peer.inbox).toHaveLength(count);
  expect(h.db.prepare("SELECT total_changes() AS n").get()).toEqual(before);
});

it("keeps a hibernated socket attached to the original ID after handle reuse", () => {
  const { h, wake, ada } = setup();
  h.runner.exec("UPDATE members SET handle = 'Orion', handle_key = 'orion' WHERE id = ?", ada.id);
  h.seedTokens([{ token: "replacement-" + TOKEN_ADA, handle: "Ada" }]);
  const resumed = wake();
  resumed.directoryChanged();
  resumed.message(ada.peer, JSON.stringify({
    type: "death", request_id: "renamed", occurred_at: new Date().toISOString(), telemetry: true,
  }));
  expect(h.notifications[0].targets).toEqual({ exceptMemberId: ada.id });
  expect(h.notifications[0].event.body).toMatch(/^Orion /);
  expect(ada.peer.readyState).toBe(1);
});

it("relays HTTP fallback and legacy changes and removes revoked sessions before resync", async () => {
  const { h, hub, ada, lin } = setup();
  for (const [path, body] of [
    ["/v1/presence", { location: "Daymar" }],
    ["/v1/presence/v2", { system_name: "Nyx" }],
  ] as const) {
    const response = await h.request("PUT", path, { token: TOKEN_ADA, body });
    expect(response.status).toBe(200);
    expect(lin.peer.inbox.at(-1)).toMatchObject({ type: "presence_update", position: { id: ada.id, ...body } });
  }
  const count = ada.peer.inbox.length;
  h.runner.exec("UPDATE member_tokens SET revoked_at = 'revoked' WHERE member_id = (SELECT id FROM members WHERE handle_key = 'ada')");
  hub.directoryChanged();
  expect(ada.peer.readyState).toBe(3);
  expect(ada.peer.inbox).toHaveLength(count);
  expect(lin.peer.inbox.at(-1)).toMatchObject({ type: "presence_sync" });
  expect(lin.peer.inbox.at(-1)?.members).not.toContainEqual(expect.objectContaining({ id: ada.id }));
});

it("keeps live and reconnected clients in sync when the same member alternates versions", async () => {
  const { h, lin, ada } = setup();
  const write = (route: string, day: number, body: Record<string, string>) =>
    h.request("PUT", route, { token: TOKEN_ADA, body: { ...body, presence_at: `2025-01-0${day}T00:00:00Z` } });
  await write("/v1/presence/v2", 1, { location_name: "Orison" });
  await write("/v1/presence", 2, { location: "Daymar" });
  await write("/v1/presence/v2", 3, { location_name: "Orison" });
  await write("/v1/presence", 3, { location: "Yela" });
  const updates = lin.peer.inbox.filter(m => m.type === "presence_update");
  expect(updates).toHaveLength(3);
  expect(updates.at(-1)?.position).toMatchObject({ location_name: "Orison" });
  const result = await h.request("GET", "/v1/members?presence=v2", { token: TOKEN_LIN });
  expect(result.json).toContainEqual(expect.objectContaining({ id: ada.id, location_name: "Orison" }));
});

it("shares one authenticated downing across WS, wake and HTTP retries, with a separate log cooldown", async () => {
  const { h, wake, hub, ada, lin } = setup();
  const report = {
    type: "incapacitation", request_id: "one", occurred_at: new Date().toISOString(),
    telemetry: true, id: lin.id, handle: "Lin", body: "spoofed",
  };
  hub.message(ada.peer, JSON.stringify(report));
  expect(ada.peer.inbox.at(-1)).toEqual({ type: "incapacitation_ack", request_id: "one", ok: true });
  const first = h.notifications[0];
  expect(first.targets).toEqual({ exceptMemberId: ada.id });
  expect(first.event).toMatchObject({
    category: "member_incapacitated", badge: "Incapacité", title: "", color: "#ff5d6c",
    icon: "briefcase-medical", sound_name: "incapacitated", image_url: null,
  });
  expect(new Set(INCAPACITATION_MESSAGES).size).toBe(18);
  expect(INCAPACITATION_MESSAGES.map(s => "Ada " + s)).toContain(first.event.body);

  const fallback = (body: object, token = TOKEN_ADA) =>
    h.request("POST", "/v1/incapacitation", { token, body });
  expect((await fallback(report)).status).toBe(204);
  expect((await fallback(report, "invalid")).status).toBe(401);
  expect((await fallback({ ...report, occurred_at: new Date(Date.now() - 16000).toISOString() })).status).toBe(422);
  h.db.exec("UPDATE player_alert_receipts SET received_at = received_at - 122000");
  wake().message(ada.peer, JSON.stringify(report));
  await fallback({ ...report, request_id: "echo", telemetry: false });
  expect(h.notifications).toHaveLength(1);
  await fallback({ ...report, request_id: "two" });
  expect(h.notifications).toHaveLength(2);
  h.db.exec("UPDATE player_alert_receipts SET received_at = received_at - 181000");
  await fallback({ ...report, request_id: "three", telemetry: false });
  expect(h.notifications).toHaveLength(3);
});

it("migrates existing receipts and keeps death and incapacitation independent", async () => {
  const { h, wake, ada } = setup();
  h.db.exec(`DROP TABLE player_alert_receipts;
    DELETE FROM schema_migrations WHERE version = 5;
    CREATE TABLE incapacitation_receipts (
      member_id TEXT NOT NULL, request_id TEXT NOT NULL, received_at INTEGER NOT NULL,
      PRIMARY KEY (member_id, request_id)
    )`);
  h.db.prepare("INSERT INTO incapacitation_receipts VALUES (?, ?, ?)").run(ada.id, "same", Date.now());
  applyMigrations(h.runner);
  applyMigrations(h.runner);
  const report = { request_id: "same", telemetry: true, occurred_at: new Date().toISOString() };
  const hub = wake();
  hub.message(ada.peer, JSON.stringify({ ...report, type: "incapacitation" }));
  expect(h.notifications).toHaveLength(0);
  hub.message(ada.peer, JSON.stringify({ ...report, type: "death", handle: "Lin" }));
  expect(ada.peer.inbox.at(-1)).toEqual({ type: "death_ack", request_id: "same", ok: true });
  const first = h.notifications[0];
  expect(first.targets).toEqual({ exceptMemberId: ada.id });
  expect(first.event).toMatchObject({
    category: "member_dead", badge: "Mort", icon: "ghost", title: "", color: "#ff5d6c",
    sound_name: "dead", image_url: null,
  });
  expect(new Set(DEATH_MESSAGES).size).toBe(6);
  expect(DEATH_MESSAGES.map(s => "Ada " + s)).toContain(first.event.body);

  const fallback = (body: object, token = TOKEN_ADA) => h.request("POST", "/v1/death", { token, body });
  expect((await fallback(report)).status).toBe(204);
  expect((await fallback(report, "invalid")).status).toBe(401);
  expect((await fallback({ ...report, occurred_at: new Date(Date.now() - 16000).toISOString() })).status).toBe(422);
  await fallback({ ...report, request_id: "echo", telemetry: false });
  expect(h.notifications).toHaveLength(1);
  h.db.exec("UPDATE player_alert_receipts SET received_at = received_at - 124000");
  await fallback({ ...report, request_id: "second", telemetry: false, type: "incapacitation" });
  expect(h.notifications.map(n => n.event.category)).toEqual(["member_dead", "member_dead"]);
});

it("broadcasts both consecutive events and ignores retries made after a wake", () => {
  const { h, wake, ada } = setup();
  for (const type of ["incapacitation", "death", "incapacitation", "death"]) {
    wake().message(ada.peer, JSON.stringify({
      type, request_id: type, telemetry: false, occurred_at: new Date().toISOString(),
    }));
  }
  expect(h.notifications.map(n => n.event.category)).toEqual(["member_incapacitated", "member_dead"]);
});

it("keeps notification-only sockets read-only after hibernation", () => {
  const { h, wake, hub, ada, lin } = setup();
  const peer = new Peer();
  hub.connect(peer, { memberId: ada.id, tokenHash: memberTokenHash(TOKEN_ADA) }, false);
  expect(canReceive(peer)).toBe(true);
  const resumed = wake();
  resumed.message(peer, JSON.stringify({
    type: "presence", request_id: "1", location_name: "Orison",
  }));
  resumed.message(peer, JSON.stringify({
    type: "death", request_id: "2", occurred_at: new Date().toISOString(), telemetry: true,
  }));
  expect(peer.inbox).toEqual([]);
  expect(lin.peer.inbox).toHaveLength(1);
  expect(h.notifications).toEqual([]);
  expect(h.db.prepare("SELECT COUNT(*) AS n FROM member_presence_v2").get()?.n).toBe(0);
});

it("reconnects notification sockets from before identities were attached", () => {
  const peer = new Peer();
  expect(canReceive(peer)).toBe(false);
  expect(peer.readyState).toBe(3);
});

it("rejects expired, reused and mismatched tickets", () => {
  const { h, ada, lin } = setup();
  const db = new DbContext(h.runner);
  const tickets = new WsTicketStore(100);
  const hash = memberTokenHash(TOKEN_ADA);
  const expired = tickets.issue(ada.id, hash, 0);
  expect(tickets.consumeValid(db, expired, 100)).toBeNull();
  expect(tickets.consumeValid(db, tickets.issue(lin.id, hash, 100), 101)).toBeNull();
  const valid = tickets.issue(ada.id, hash, 200);
  expect(tickets.consumeValid(db, valid, 201)?.memberId).toBe(ada.id);
  expect(tickets.consumeValid(db, valid, 202)).toBeNull();
});

it("rejects revoked WS tickets before upgrade and disconnects non-presence sockets on revocation", () => {
  const { h, ada, lin } = setup();
  const db = new DbContext(h.runner);
  const tickets = new WsTicketStore();

  const adaTicket = tickets.issue(ada.id, memberTokenHash(TOKEN_ADA));
  const linTicket = tickets.issue(lin.id, memberTokenHash(TOKEN_LIN));

  // Non-presence notification socket (not tagged presence-v2) still carries SocketIdentity attachment
  const adaNotifyOnly = new Peer();
  adaNotifyOnly.serializeAttachment({ memberId: ada.id, tokenHash: memberTokenHash(TOKEN_ADA) });
  const linNotifyOnly = new Peer();
  linNotifyOnly.serializeAttachment({ memberId: lin.id, tokenHash: memberTokenHash(TOKEN_LIN) });

  // Revoke Ada's token
  h.runner.exec(
    "UPDATE member_tokens SET revoked_at = 'revoked' WHERE member_id = ?",
    ada.id
  );

  // Consuming Ada's previously issued ticket fails before any WebSocket upgrade
  expect(tickets.consumeValid(db, adaTicket)).toBeNull();

  // Re-issue a ticket to verify pruneRevoked removes revoked tickets while keeping valid ones
  const adaTicket2 = tickets.issue(ada.id, memberTokenHash(TOKEN_ADA));
  tickets.pruneRevoked(db);
  expect(tickets.consumeValid(db, adaTicket2)).toBeNull();
  expect(tickets.consumeValid(db, linTicket)).toEqual({
    memberId: lin.id,
    tokenHash: memberTokenHash(TOKEN_LIN),
  });

  // Revoking unauthorized sockets closes non-presence sockets too and clears their attachment
  expect(revokeUnauthorizedSockets(db, [adaNotifyOnly, linNotifyOnly])).toBe(1);
  expect(adaNotifyOnly.readyState).toBe(3);
  expect(adaNotifyOnly.deserializeAttachment()).toBeNull();
  expect(linNotifyOnly.readyState).toBe(1);
});
