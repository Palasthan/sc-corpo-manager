import { describe, expect, it } from "vitest";
import { applyMigrations } from "../src/db/schema";
import { memberTokenHash } from "../src/auth";
import { sha256Hex } from "../src/crypto";
import { ADMIN_KEY, createTestHarness, TOKEN_ADA, TOKEN_LIN } from "./helpers";

describe("Auth, members & presence", () => {
  it("sync SHA-256 matches Web Crypto byte-for-byte", async () => {
    for (const sample of ["", "abc", TOKEN_ADA, "Accents éàü 🚀 Star Citizen"]) {
      const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(sample));
      const expected = [...new Uint8Array(digest)]
        .map((b) => b.toString(16).padStart(2, "0"))
        .join("");
      expect(sha256Hex(sample)).toBe(expected);
    }
  });

  it("exposes public /v1/health v4 and rejects missing/invalid/revoked tokens with 401", async () => {
    const h = createTestHarness();
    h.seedTokens([{ token: TOKEN_ADA, handle: "Ada" }]);

    const health = await h.request("GET", "/v1/health");
    expect(health.status).toBe(200);
    expect(health.json).toEqual({ ok: true, app: "Corpo Manager API", version: 4 });

    expect((await h.request("GET", "/v1/me")).status).toBe(401);
    expect((await h.request("GET", "/v1/me", { token: "short" })).status).toBe(401);
    expect((await h.request("GET", "/v1/me", { token: TOKEN_LIN })).status).toBe(401);

    const me = await h.request("GET", "/v1/me", { token: TOKEN_ADA });
    expect(me.status).toBe(200);
    expect(me.json.handle).toBe("Ada");

    // Revoke token via admin
    const del = await h.request(
      "DELETE",
      `/v1/admin/tokens/${encodeURIComponent(memberTokenHash(TOKEN_ADA))}`,
      { token: ADMIN_KEY }
    );
    expect(del.status).toBe(204);
    expect((await h.request("GET", "/v1/me", { token: TOKEN_ADA })).status).toBe(401);
  });

  it("reuses legacy_users ID without granting legacy roles and survives token rotation", async () => {
    const h = createTestHarness();
    h.runner.exec(
      "INSERT INTO legacy_users (id, handle_key, username, display_name) VALUES (?, ?, ?, ?)",
      "legacy-ada-42",
      "ada",
      "Ada",
      "Commandant Ada"
    );
    h.seedTokens([{ token: TOKEN_ADA, handle: "Ada" }]);

    const me1 = await h.request("GET", "/v1/me", { token: TOKEN_ADA });
    expect(me1.status).toBe(200);
    expect(me1.json.id).toBe("legacy-ada-42");
    expect(me1.json.display_name).toBe("Commandant Ada");
    expect(me1.json.role).toBeUndefined();

    // Rotate token for Ada
    const newToken = "rotated-ada-token-0123456789abcdef0123456789abcdef";
    await h.request("POST", "/v1/admin/tokens", {
      token: ADMIN_KEY,
      body: { hash: memberTokenHash(newToken), handle: "Ada" },
    });
    await h.request(
      "DELETE",
      `/v1/admin/tokens/${encodeURIComponent(memberTokenHash(TOKEN_ADA))}`,
      { token: ADMIN_KEY }
    );

    expect((await h.request("GET", "/v1/me", { token: TOKEN_ADA })).status).toBe(401);
    const me2 = await h.request("GET", "/v1/me", { token: newToken });
    expect(me2.status).toBe(200);
    expect(me2.json.id).toBe("legacy-ada-42");
  });

  it("updates own member profile, ships create-only retry, and bootstrap grouped read", async () => {
    const h = createTestHarness();
    h.seedTokens([
      { token: TOKEN_ADA, handle: "Ada" },
      { token: TOKEN_LIN, handle: "Lin" },
    ]);
    const ada = (await h.request("GET", "/v1/me", { token: TOKEN_ADA })).json;

    const patched = await h.request("PATCH", "/v1/members/me", {
      token: TOKEN_ADA,
      body: { status: "away", notes: "En pause" },
    });
    expect(patched.status).toBe(200);
    expect(patched.json.status).toBe("away");

    const shipBody = {
      id: "ship_1",
      name: "Boreal",
      model: "C2 Hercules",
      manufacturer: "Crusader",
      owner_id: ada.id,
      category: "Cargo",
      capacity_scu: 696,
      pledge: false,
      created_at: "2026-12-01T10:00:00Z",
    };
    const s1 = await h.request("POST", "/v1/ships", { token: TOKEN_ADA, body: shipBody });
    expect(s1.status).toBe(201);
    const s2 = await h.request("POST", "/v1/ships", {
      token: TOKEN_ADA,
      body: { ...shipBody, pledge: true },
    });
    expect(s2.status).toBe(200);
    expect(s2.json.pledge).toBe(false); // createOnly did not overwrite

    // Lin cannot patch or delete Ada's ship
    expect(
      (await h.request("PATCH", "/v1/ships/ship_1", { token: TOKEN_LIN, body: { pledge: true } }))
        .status
    ).toBe(403);
    expect((await h.request("DELETE", "/v1/ships/ship_1", { token: TOKEN_LIN })).status).toBe(403);

    // Ada toggles pledge
    const s3 = await h.request("PATCH", "/v1/ships/ship_1", {
      token: TOKEN_ADA,
      body: { pledge: true },
    });
    expect(s3.status).toBe(200);
    expect(s3.json.pledge).toBe(true);

    // Bootstrap reads members + ships in one call
    const boot = await h.request("GET", "/v1/bootstrap?resources=members,ships", {
      token: TOKEN_ADA,
    });
    expect(boot.status).toBe(200);
    expect(boot.json.members).toHaveLength(2);
    expect(boot.json.ships).toHaveLength(1);
  });

  it("presence uses authenticated member only, merges partial fields, and protects timestamps", async () => {
    const h = createTestHarness();
    h.runner.exec(
      "INSERT INTO legacy_users (id, handle_key, username, display_name) VALUES (?, ?, ?, ?)",
      "legacy-ada",
      "ada",
      "Ada",
      "Ada"
    );
    h.seedTokens([{ token: TOKEN_ADA, handle: "Ada" }]);

    const t1 = "2026-12-10T10:00:00.000Z";
    const t2 = "2026-12-10T11:00:00.000Z";
    const tOld = "2026-12-10T09:00:00.000Z";
    const tFuture = "2099-01-01T00:00:00.000Z";

    const p1 = await h.request("PUT", "/v1/presence", {
      token: TOKEN_ADA,
      body: { shard: "pub_eu_1", location: "Orison", presence_at: t1 },
    });
    expect(p1.status).toBe(200);
    expect(p1.json.id).toBe("legacy-ada");
    expect(p1.json.shard).toBe("pub_eu_1");

    // Partial update merges shard
    const p2 = await h.request("PUT", "/v1/presence", {
      token: TOKEN_ADA,
      body: { shard: "", location: "Seraphim Station", presence_at: t2 },
    });
    expect(p2.status).toBe(200);
    expect(p2.json.shard).toBe("pub_eu_1");
    expect(p2.json.location).toBe("Seraphim Station");

    // Older timestamp does not revert
    const pOld = await h.request("PUT", "/v1/presence", {
      token: TOKEN_ADA,
      body: { shard: "pub_us_9", location: "Lorville", presence_at: tOld },
    });
    expect(pOld.status).toBe(200);
    expect(pOld.json.location).toBe("Seraphim Station");

    // Future timestamp is clamped to <= now
    const before = Date.now();
    const pFut = await h.request("PUT", "/v1/presence", {
      token: TOKEN_ADA,
      body: { location: "Area18", presence_at: tFuture },
    });
    expect(pFut.status).toBe(200);
    expect(Date.parse(pFut.json.presence_at)).toBeLessThanOrEqual(Date.now() + 1000);
    expect(Date.parse(pFut.json.presence_at)).toBeGreaterThanOrEqual(before - 1000);

    const members = await h.request("GET", "/v1/members", { token: TOKEN_ADA });
    expect(members.json[0].location).toBe("Area18");
    expect(members.json[0].shard).toBe("pub_eu_1");
  });

  it("adds three named location levels to an existing v1 database without changing legacy reads or writes", async () => {
    const h = createTestHarness();
    h.seedTokens([{ token: TOKEN_ADA, handle: "Ada" }]);
    const token = TOKEN_ADA;
    const t1 = "2025-01-01T10:00:00.000Z";
    const t2 = "2025-01-01T11:00:00.000Z";
    h.db.exec("DROP TABLE member_presence_v2; DELETE FROM schema_migrations WHERE version>=2");
    const legacy = await h.request("PUT", "/v1/presence", {
      token, body: { shard: "old", location: "Orison", presence_at: t1 },
    });
    applyMigrations(h.runner);
    applyMigrations(h.runner);
    const members = async (suffix = "") =>
      (await h.request("GET", "/v1/members" + suffix, { token })).json[0];
    const v2 = () => members("?presence=v2");
    expect(await v2()).toMatchObject(legacy.json);
    const url = "/v1/presence/v2";
    const body = { system_name: "Pyro System", parent_name: "Pyro", location_name: "Échec et mat", presence_at: t2 };
    expect((await h.request("PUT", url, { token: null, body })).status).toBe(401);
    for (const invalid of [
      {},
      { ...body, location: "Checkmate" },
      { ...body, telemetry: "true" },
      { shard: "a", telemetry: true },
      { location_id: "RR_P2_L4", ...body },
      { parent_name: "bad\nname" },
      { location_name: "A".repeat(141) },
      { system_name: 42 },
      { system_id: "Pyro", shard: "abc" },
      { ...body, presence_at: "invalid" },
    ]) {
      expect((await h.request("PUT", url, { token, body: invalid })).status).toBe(422);
    }
    const put = async (body: object) => (await h.request("PUT", url, { token, body })).json;
    expect(await put({ shard: "first", presence_at: t1 })).toMatchObject({ location_name: "" });
    expect(await v2()).toMatchObject({ location: "Orison", shard: "first" });
    expect(await put({ ...body, id: "other", shard: "new" })).toEqual({
      ...body, id: legacy.json.id, shard: "new", telemetry: false,
    });
    expect(await put({ shard: "merged", presence_at: t2 })).toMatchObject(body);
    expect(await put({ location_name: "ignored", presence_at: t1 })).toMatchObject(body);
    expect(await members()).toMatchObject(legacy.json);
    expect(await members()).not.toHaveProperty("location_name");
    expect(await v2()).toMatchObject({ ...body, shard: "merged" });
    expect(await v2()).not.toHaveProperty("location");
    const boot = await h.request("GET", "/v1/bootstrap?resources=members&presence=v2", { token });
    expect(boot.json.members[0]).toEqual(await v2());
    await h.request("PUT", "/v1/presence", {
      token, body: { location: "Levski", presence_at: "2025-01-02T10:00:00Z" },
    });
    expect(await v2()).toEqual(await members());
    expect((await v2()).location).toBe("Levski");
  });

  it("upgrades existing V2 positions without losing their location or marking them as telemetry", async () => {
    const h = createTestHarness();
    h.seedTokens([{ token: TOKEN_ADA, handle: "Ada" }]);
    h.db.exec("ALTER TABLE member_presence_v2 DROP COLUMN telemetry; DELETE FROM schema_migrations WHERE version=3");
    h.runner.exec("INSERT INTO member_presence_v2(member_id,handle_key,location_name,presence_at) VALUES (?,?,?,?)",
      "test", "ada", "Orison", "2025-01-01T10:00:00.000Z");
    applyMigrations(h.runner);
    applyMigrations(h.runner);
    const res = await h.request("GET", "/v1/members?presence=v2", { token: TOKEN_ADA });
    expect(res.json[0]).toMatchObject({ location_name: "Orison", telemetry: false });
  });

  it("isolates v2-only positions by member and clears obsolete levels on a system-only update", async () => {
    const h = createTestHarness();
    h.seedTokens([{ token: TOKEN_ADA, handle: "Ada" }, { token: TOKEN_LIN, handle: "Lin" }]);
    const put = async (body: object) =>
      (await h.request("PUT", "/v1/presence/v2", { token: TOKEN_ADA, body })).json;
    await put({ shard: "a", system_name: "Stanton", parent_name: "Crusader", location_name: "Orison", handle: "Lin" });
    const stored = h.runner.exec("SELECT * FROM member_presence_v2").toArray()[0];
    expect(stored).toMatchObject({ system_name: "Stanton", parent_name: "Crusader", location_name: "Orison" });
    expect(stored).not.toHaveProperty("location_id");
    expect(stored).not.toHaveProperty("system_id");
    const latest = await put({ system_name: "Pyro", presence_at: "2099-01-01T00:00:00Z" });
    expect(Date.parse(latest.presence_at)).toBeLessThanOrEqual(Date.now());
    const res = await h.request("GET", "/v1/members?presence=v2", { token: TOKEN_LIN });
    expect(res.json.find((m: { handle: string }) => m.handle === "Ada")).toMatchObject({
      location_name: "", parent_name: "", system_name: "Pyro", shard: "a",
    });
    expect(res.json.find((m: { handle: string }) => m.handle === "Lin")).not.toHaveProperty("location_name");
    const old = await h.request("GET", "/v1/bootstrap?resources=members", { token: TOKEN_LIN });
    for (const row of old.json.members) expect(row).not.toHaveProperty("presence_at");
    expect(h.runner.exec("SELECT * FROM member_presence").toArray()).toHaveLength(0);
  });
});
