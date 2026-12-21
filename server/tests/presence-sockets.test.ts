import { expect, it } from "vitest";
import { memberTokenHash } from "../src/auth";
import { DbContext } from "../src/db/helpers";
import { resolveMemberByHandle } from "../src/domain/members";
import { PresenceSockets } from "../src/domain/presence-sockets";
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
  const wake = () => new PresenceSockets(db, () => peers);
  const hub = wake();
  h.seedTokens([{ handle: "Ada", token: TOKEN_ADA }, { handle: "Lin", token: TOKEN_LIN }]);
  function connect(handle: string, token: string) {
    const peer = new Peer();
    peers.push(peer);
    const id = resolveMemberByHandle(db, handle).id;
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
  h.runner.exec("UPDATE member_tokens SET revoked_at = 'revoked' WHERE handle = 'Ada'");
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
