import { describe, expect, it } from "vitest";
import { memberTokenHash } from "../src/auth";
import { sha256Hex } from "../src/crypto";
import { applyMigrations } from "../src/db/schema";
import { ADMIN_KEY, createTestHarness, TOKEN_ADA, TOKEN_LIN, TOKEN_SOL } from "./helpers";

const uuid = /^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/;

// Reproduce a database created by the original schema, before migration 8.
function historicalDatabase(version: 6 | 7) {
  const h = createTestHarness({}, version);
  h.db.exec(`CREATE TABLE legacy_users (
    id TEXT PRIMARY KEY, handle_key TEXT NOT NULL UNIQUE,
    username TEXT NOT NULL, display_name TEXT NOT NULL DEFAULT ''
  )`);
  return h;
}

describe("Permanent member IDs", () => {
  it("removes unused V8 profile fields without changing identity, permissions or token history", async () => {
    const h = createTestHarness({}, 8);
    h.seedTokens([{ token: TOKEN_ADA, handle: "Ada" }]);
    h.db.exec(`UPDATE members SET rank='Pilot', joined_at='2025-01-01', notes='old', created_at='2024-12-01',
               display_name='Captain', role='moderator', status='away'`);
    const tokens = () => h.db.prepare("SELECT * FROM member_tokens").all();
    const before = tokens();
    applyMigrations(h.runner);
    applyMigrations(h.runner);
    expect(tokens()).toEqual(before);
    const me = await h.request("GET", "/v1/me", {token:TOKEN_ADA});
    expect(me.json).toMatchObject({
      id: before[0].member_id, handle: "Ada", display_name: "Captain", role: "moderator", status: "away"
    });
    const columns = h.db.prepare("PRAGMA table_info(members)").all().map(row => row.name);
    for (const field of ["rank", "joined_at", "notes", "created_at"]) {
      expect(columns).not.toContain(field);
      expect(me.json).not.toHaveProperty(field);
    }
    expect(h.db.prepare("PRAGMA foreign_key_check").all()).toEqual([]);
  });

  it("drops the obsolete table on V7 upgrades without changing accounts or tokens", async () => {
    const h = historicalDatabase(7);
    h.seedTokens([{ token: TOKEN_ADA, handle: "Ada" }]);
    const me = () => h.request("GET", "/v1/me", { token: TOKEN_ADA });
    const before = await me();
    expect(before.status).toBe(200);
    applyMigrations(h.runner);
    applyMigrations(h.runner);
    expect(h.db.prepare("PRAGMA table_info(legacy_users)").all()).toEqual([]);
    expect(h.db.prepare("SELECT version FROM schema_migrations WHERE version = 8").all()).toHaveLength(1);
    expect((await me()).json).toEqual(before.json);
    expect(h.db.prepare("PRAGMA foreign_key_check").all()).toEqual([]);
  });

  it("preserves V6 IDs, roles, duplicate tokens, revocations and historical ownership", async () => {
    const h = historicalDatabase(6);
    h.seedTokens([
      { token: TOKEN_ADA, handle: "Ada" },
      { token: TOKEN_LIN, handle: "Lin" },
      { token: TOKEN_SOL, handle: "Sol" },
      { token: "second-" + TOKEN_SOL, handle: "SOL" },
      { token: "expired-" + TOKEN_SOL, handle: "Sol" },
    ]);
    const sol = "m_" + sha256Hex("sol");
    h.runner.exec("UPDATE member_tokens SET revoked_at = 'expired' WHERE token_hash = ?", memberTokenHash("expired-" + TOKEN_SOL));
    h.db.exec(`
      INSERT INTO members(id,handle,handle_key,display_name,role) VALUES ('fixed','Ada','ada','Captain','moderator');
      INSERT INTO legacy_users VALUES ('old-ada','ada','Ada','Old'), ('old-lin','lin','Lin','Pilot');
      INSERT INTO blueprints VALUES ('scan','Scan','Radar');
      INSERT INTO blueprint_holders VALUES ('scan','sol','Sol'), ('scan','unknown','Unknown');
      INSERT INTO stock_lots(id,owner,owner_key,commodity_uuid,name,location,location_key,qty_milli,unit,deposited_at,created_at)
        VALUES ('lot','Sol','sol','gold','Gold','A','a',1000,'scu','','');
      INSERT INTO stock_deposit_receipts VALUES ('req','Sol','lot',NULL,'');
      INSERT INTO refinery_jobs VALUES ('job','gold','Gold','Gold',1,'',2,80,'','running','Sol','');
      INSERT INTO component_stock (id,owner_id,owner) VALUES ('component','','Sol');
      INSERT INTO salvage_sessions(id,date,crew_json,crew_ids_json,rmc_scu,cm_scu,price_rmc,price_cm,costs,status,created_at)
        VALUES ('trip','','["Sol","Lin","Guest"]','{"Lin":"guest:lin"}',1,1,1,1,0,'En vol','');
      INSERT INTO member_presence_v2(member_id,handle_key,location_name,presence_at)
        VALUES ('historic','sol','Orison','2026-01-01T00:00:00Z');
    `);
    h.runner.exec("INSERT INTO ships(id,model,owner_id) VALUES ('ship','Avenger',?)", sol);
    h.runner.exec("INSERT INTO operations(id,title,created_by) VALUES ('op','Test',?)", sol);
    h.runner.exec("INSERT INTO participants(operation_id,member_id) VALUES ('op',?)", sol);
    h.runner.exec("INSERT INTO expenses(id,label,amount,payer_id,participant_ids_json) VALUES ('pay','test',2,?,?)",
      sol, JSON.stringify([sol, "old-lin"]));
    applyMigrations(h.runner);
    applyMigrations(h.runner);
    expect(h.db.prepare("PRAGMA table_info(legacy_users)").all()).toEqual([]);
    const me = async (token: string) => (await h.request("GET", "/v1/me", {token})).json;
    expect(await me(TOKEN_ADA)).toMatchObject({id: "fixed", role: "moderator", display_name: "Captain"});
    expect(await me(TOKEN_LIN)).toMatchObject({id: "old-lin", display_name: "Pilot"});
    expect((await me(TOKEN_SOL)).id).toBe(sol);
    expect((await me("second-" + TOKEN_SOL)).id).toBe(sol);
    expect((await h.request("GET", "/v1/me", {token: "expired-" + TOKEN_SOL})).status).toBe(401);
    expect(h.db.prepare("SELECT id FROM members").all()).toHaveLength(3);
    expect(h.db.prepare("PRAGMA foreign_key_check").all()).toEqual([]);
    for (const table of ["stock_lots", "stock_deposit_receipts", "refinery_jobs", "component_stock", "ships"]) {
      expect(h.db.prepare("SELECT owner_id FROM " + table).get()?.owner_id).toBe(sol);
    }
    for (const table of ["participants", "member_presence_v2", "blueprint_holders"]) {
      expect(h.db.prepare("SELECT member_id FROM " + table + " WHERE member_id IS NOT NULL").get()?.member_id).toBe(sol);
    }
    expect(h.db.prepare("SELECT payer_id FROM expenses").get()?.payer_id).toBe(sol);
    const sessions = await h.request("GET", "/v1/salvage", {token: TOKEN_SOL});
    expect(sessions.json[0].crew_ids).toEqual({Sol: sol, Lin: "guest:lin", Guest: "guest:guest"});

    // Simulate a later handle edit, followed by a different member taking the old name.
    h.runner.exec("UPDATE members SET handle = 'Orion', handle_key = 'orion' WHERE id = ?", sol);
    const create = async (handle: string) => (await h.request("POST", "/v1/moderation/members", {
      token: TOKEN_ADA, body: { handle }
    })).json;
    const replacement = await create("Sol");
    expect(replacement.member.id).toMatch(uuid);
    expect(replacement.member.id).not.toBe(sol);
    expect(await me(TOKEN_SOL)).toMatchObject({ id: sol, handle: "Orion" });
    const token = replacement.token;
    const rotated = "rotated-" + TOKEN_SOL;
    const rotate = (fields: object) => h.request("POST", "/v1/admin/tokens", {
      token: ADMIN_KEY, body: { hash: memberTokenHash(rotated), ...fields }
    });
    expect((await rotate({ member_id: sol, handle: "Sol" })).status).toBe(409);
    expect((await rotate({ member_id: "missing" })).status).toBe(404);
    expect((await rotate({ member_id: sol })).json).toMatchObject({ member_id: sol, handle: "Orion" });
    expect((await me(rotated)).id).toBe(sol);
    expect((await h.request("DELETE", "/v1/stock/lot", { token })).status).toBe(403);
    expect((await h.request("PATCH", "/v1/salvage/trip", { token, body: {status:"Prêt pour vente"} })).status).toBe(403);
    const members = (await h.request("GET", "/v1/members?presence=v2", {token})).json;
    expect(members).toContainEqual(expect.objectContaining({id: sol, location_name: "Orison"}));
    expect(members.find((m: {id:string}) => m.id === replacement.member.id)).not.toHaveProperty("location_name");
    const unknown = await create("Unknown");
    const catalog = async () => (await h.request("GET", "/v1/blueprints", {token})).json;
    expect((await catalog())[0]).toMatchObject({ holders: "Orion, Unknown", holder_ids: [sol] });
    const input = {version: 2, blueprints: [{name:"Scan"}]};
    for (const [auth, added] of [[TOKEN_SOL, 0], [token, 1], [unknown.token, 1]] as const) {
      expect((await h.request("POST", "/v1/blueprints/import", {token:auth, body:input})).json.added).toBe(added);
    }
    expect((await catalog())[0].holder_ids).toHaveLength(3);
    expect((await h.request("GET", "/v1/refinery", {token})).json[0]).toMatchObject({owner:"Orion", owner_id:sol});
    expect((await h.request("GET", "/v1/stock", {token})).json[0]).toMatchObject({owner:"Orion", owner_id:sol});
  });

  it("does not reassign existing tokens or recycle a revoked member's ID through moderation", async () => {
    const h = createTestHarness();
    h.seedTokens([{token:TOKEN_ADA, handle:"Ada"}, {token:TOKEN_LIN, handle:"Lin"}]);
    const me = (await h.request("GET", "/v1/me", {token:TOKEN_LIN})).json;
    expect(me.id).toMatch(uuid);
    const hash = memberTokenHash(TOKEN_LIN);
    const assign = (handle: string) => h.request("POST", "/v1/admin/tokens", {token: ADMIN_KEY, body: {hash, handle}});
    expect((await assign("NewOwner")).status).toBe(409);
    expect(h.db.prepare("SELECT id FROM members WHERE handle='NewOwner'").get()).toBeUndefined();
    await h.request("PATCH", "/v1/admin/members/Ada/role", { token: ADMIN_KEY, body: { role: "moderator" } });
    await h.request("DELETE", "/v1/admin/tokens/" + encodeURIComponent(hash), { token: ADMIN_KEY });
    expect((await h.request("POST", "/v1/moderation/members", {token:TOKEN_ADA, body:{handle:"LIN"}})).status).toBe(409);
    expect((await assign("Ada")).status).toBe(409);
    expect((await assign("Lin")).status).toBe(201);
    expect((await h.request("GET", "/v1/me", {token:TOKEN_LIN})).json.id).toBe(me.id);
  });

  it("rolls the whole upgrade back if a historical identity cannot be linked", () => {
    const h = historicalDatabase(6);
    h.seedTokens([{token:TOKEN_ADA, handle:"Ada"}]);
    h.db.exec("INSERT INTO members(id, handle, handle_key, display_name) VALUES ('existing','Lin','lin','Lin')");
    h.db.exec("INSERT INTO legacy_users VALUES ('existing','ada','Ada','Ada')");
    expect(() => applyMigrations(h.runner)).toThrow();
    expect(h.db.prepare("SELECT handle FROM member_tokens").get()?.handle).toBe("Ada");
    expect(h.db.prepare("SELECT max(version) AS version FROM schema_migrations").get()?.version).toBe(6);
    expect(h.db.prepare("PRAGMA table_info(members)").all().some(col => col.name === "directory_requires_token")).toBe(false);
  });
});
