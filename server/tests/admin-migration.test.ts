import { describe, expect, it } from "vitest";
import { memberTokenHash } from "../src/auth";
import { ADMIN_KEY, createTestHarness, TOKEN_ADA, TOKEN_LIN } from "./helpers";

describe("Admin endpoints & Google Sheets migration import/export", () => {
  it("protects /v1/admin/* with ADMIN_API_KEY and imports a complete Sheet snapshot cleanly", async () => {
    const h = createTestHarness();

    expect((await h.request("GET", "/v1/admin/tokens")).status).toBe(403);
    expect((await h.request("GET", "/v1/admin/tokens", { token: TOKEN_ADA })).status).toBe(403);

    const snapshot = {
      schemaVersion: 1,
      exportedAt: "2026-12-18T19:00:00Z",
      tokens: {
        [memberTokenHash(TOKEN_ADA)]: "Ada",
        [memberTokenHash(TOKEN_LIN)]: "Lin",
      },
      corpoRows: [
        { table: "users", id: "legacy-ada", data: { username: "Ada", display_name: "Ada Prime", role: "admin" } },
        { table: "users", id: "old-lin", data: { username: "LIN", display_name: "Old" } },
        { table: "members", id: "profile-lin", data: { handle: "Lin", display_name: "Pilot" } },
        {
          table: "ships",
          id: "ship_old",
          data: { name: "Starfarer", model: "Starfarer", owner_id: "legacy-ada", pledge: true },
        },
        {
          table: "operations",
          id: "op_old",
          data: {
            title: "Op Historique",
            location: "Stanton",
            description: "Desc",
            start_time: "2026-12-25T20:00:00Z",
            status: "planned",
            created_by: "legacy-ada",
          },
        },
        {
          table: "participants",
          id: "op_old__legacy-ada",
          data: { operation_id: "op_old", member_id: "legacy-ada", status: "confirmed", role: "Lead" },
        },
        {
          table: "participants",
          id: "op_ghost__legacy-ada",
          data: { operation_id: "op_ghost", member_id: "legacy-ada", status: "confirmed", role: "" },
        },
        {
          table: "stock",
          id: "lot_1",
          data: {
            owner_id: "legacy-ada",
            owner: "Ada",
            commodity_uuid: "quant",
            name: "Quantanium",
            location: "ARC-L1",
            qty: 12.25,
            unit: "scu",
            deposited_at: "2026-12-10T10:00:00Z",
            created_at: "2026-12-10T10:00:00Z",
            _deposits: ["st_00000000-0000-4000-8000-000000000099"],
          },
        },
        {
          table: "stock_receipts",
          id: "lot_deleted",
          data: {
            owner_id: "legacy-ada",
            _deposits: ["st_00000000-0000-4000-8000-000000000098"],
          },
        },
        {
          table: "expenses",
          id: "exp_old",
          data: {
            label: "Fret",
            amount: 500,
            type: "depense",
            payer_id: "legacy-ada",
            participant_ids: ["legacy-ada", "guest:ext"],
            created_by: "legacy-ada",
            created_at: "2026-12-10T12:00:00Z",
          },
        },
      ],
      blueprints: [{ category: "Radar", name: "Surveyor", holders: ["Ada", "Lin"] }],
      presence: [
        {
          member_id: "legacy-ada",
          handle: "Ada",
          shard: "pub_eu_2",
          location: "New Babbage",
          updated_at: "2026-12-18T18:00:00Z",
        },
      ],
      operationMessages: [
        {
          operation_id: "op_old",
          visible: true,
          message_id: "msg_00000000-0000-4000-8000-000000000001",
          data: {
            id: "msg_00000000-0000-4000-8000-000000000001",
            author: "legacy-ada",
            name: "Ada Prime",
            text: "Premier message",
            created_at: "2026-12-18T17:00:00Z",
            revision: 1,
          },
        },
      ],
    };

    const imp = await h.request("POST", "/v1/admin/import", {
      token: ADMIN_KEY,
      body: snapshot,
    });
    expect(imp.status).toBe(200);
    expect(imp.json.ok).toBe(true);
    expect(imp.json.counts.tokens).toBe(2);
    expect(imp.json.counts).not.toHaveProperty("legacy_users");
    expect(imp.json.counts.members).toBe(2);
    expect(imp.json.counts.stock).toBe(1);
    expect(imp.json.counts.stock_receipts).toBe(2);
    expect(imp.json.counts.operation_messages).toBe(1);
    expect(imp.json.skipped).toEqual(["participant:op_ghost__legacy-ada"]);

    // Second import without force=true is rejected with 409
    expect(
      (await h.request("POST", "/v1/admin/import", { token: ADMIN_KEY, body: snapshot })).status
    ).toBe(409);

    // Verify migrated member authenticates with legacy ID & presence
    const me = await h.request("GET", "/v1/me", { token: TOKEN_ADA });
    expect(me.status).toBe(200);
    expect(me.json).toMatchObject({ id: "legacy-ada", display_name: "Ada Prime", role: "member" });
    const lin = await h.request("GET", "/v1/me", { token: TOKEN_LIN });
    expect(lin.json).toMatchObject({ id: "profile-lin", display_name: "Pilot" });

    // Verify deleted stock receipt still prevents duplicate deposit on retry
    const retryDeleted = await h.request("POST", "/v1/stock/deposits", {
      token: TOKEN_ADA,
      body: {
        deposits: [
          {
            requestId: "st_00000000-0000-4000-8000-000000000098",
            data: { commodity_uuid: "quant", name: "Quantanium", location: "ARC-L1", qty: 1, unit: "scu" },
          },
        ],
      },
    });
    expect(retryDeleted.json.results[0]).toEqual({
      requestId: "st_00000000-0000-4000-8000-000000000098",
      ok: true,
      item: null,
      removedId: "lot_deleted",
    });

    // Verify full export works
    const exp = await h.request("GET", "/v1/admin/export", { token: ADMIN_KEY });
    expect(exp.status).toBe(200);
    expect(exp.json.schemaVersion).toBe(1);
    expect(exp.json.tables).not.toHaveProperty("legacy_users");
    expect(h.db.prepare("PRAGMA table_info(legacy_users)").all()).toEqual([]);
    expect(exp.json.tables.stock_lots).toHaveLength(1);
    expect(exp.json.tables.blueprints).toHaveLength(1);
    expect(exp.json.tables.members).toHaveLength(2);
    expect(exp.json.tables.blueprint_holders).toContainEqual(
      expect.objectContaining({ member_id: "legacy-ada", holder_name: "Ada" })
    );
    const forced = await h.request("POST", "/v1/admin/import?force=true", {
      token: ADMIN_KEY, body: snapshot,
    });
    expect(forced.status).toBe(200);
    expect((await h.request("GET", "/v1/me", {token: TOKEN_ADA})).json.id).toBe("legacy-ada");
    expect(h.db.prepare("PRAGMA foreign_key_check").all()).toEqual([]);
  });

  it("rejects importing legacy unmigrated 'scu' stock rows or plaintext tokens", async () => {
    const h = createTestHarness();

    const badToken = await h.request("POST", "/v1/admin/import", {
      token: ADMIN_KEY,
      body: { tokens: { "plaintext-token-not-hashed": "Ada" } },
    });
    expect(badToken.status).toBe(422);

    const badStock = await h.request("POST", "/v1/admin/import", {
      token: ADMIN_KEY,
      body: {
        corpoRows: [
          { table: "stock", id: "lot_scu", data: { owner: "Ada", scu: 12, location: "Orison" } },
        ],
      },
    });
    expect(badStock.status).toBe(422);
  });
});
