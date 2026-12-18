import { describe, expect, it } from "vitest";
import { createTestHarness, TOKEN_ADA, TOKEN_LIN, TOKEN_SOL } from "./helpers";

describe("Salvage & refinery", () => {
  it("refinery creation is idempotent and status update cannot recreate a deleted job", async () => {
    const h = createTestHarness();
    h.seedTokens([{ token: TOKEN_ADA, handle: "Ada" }]);

    const job = {
      id: "ref_1",
      ore_uuid: "gold",
      ore_name: "Gold (Ore)",
      refined_name: "Gold",
      scu: 12.5,
      deposited_at: "2026-12-01T10:00:00Z",
      min_per_scu: 5,
      yield_pct: 80,
      location: "ARC-L1",
      status: "running",
      created_at: "2026-12-01T10:00:00Z",
    };

    const c1 = await h.request("POST", "/v1/refinery", { token: TOKEN_ADA, body: job });
    expect(c1.status).toBe(201);
    const c2 = await h.request("POST", "/v1/refinery", {
      token: TOKEN_ADA,
      body: { ...job, scu: 99 },
    });
    expect(c2.status).toBe(200);
    expect(c2.json.scu).toBe(12.5);

    const done = await h.request("PATCH", "/v1/refinery/ref_1/status", {
      token: TOKEN_ADA,
      body: { status: "done" },
    });
    expect(done.status).toBe(200);
    expect(done.json.status).toBe("done");
    expect(done.json.scu).toBe(12.5);

    expect((await h.request("DELETE", "/v1/refinery/ref_1", { token: TOKEN_ADA })).status).toBe(204);
    expect(
      (
        await h.request("PATCH", "/v1/refinery/ref_1/status", {
          token: TOKEN_ADA,
          body: { status: "running" },
        })
      ).status
    ).toBe(404);
  });

  it("salvage retains created_at, enforces crew restrictions, and closes atomically into Tricount", async () => {
    const h = createTestHarness();
    h.seedTokens([
      { token: TOKEN_ADA, handle: "Ada" },
      { token: TOKEN_LIN, handle: "Lin" },
      { token: TOKEN_SOL, handle: "Sol" },
    ]);
    const ada = (await h.request("GET", "/v1/me", { token: TOKEN_ADA })).json;

    const create = await h.request("POST", "/v1/salvage", {
      token: TOKEN_ADA,
      body: {
        id: "sv_1",
        date: "2026-12-10",
        crew: ["Ada", "Comet-X"],
        crew_ids: { Ada: ada.id, "Comet-X": "guest:comet-x" },
        rmc_scu: 10,
        cm_scu: 20,
        cm_type: "Construction Pieces",
        price_rmc: 1000,
        price_cm: 500,
        costs: 200,
        status: "En cours",
        created_at: "2026-12-10T18:30:00Z",
      },
    });
    expect(create.status).toBe(201);
    expect(create.json.status).toBe("En vol");
    expect(create.json.revision).toMatch(/^[a-f0-9]{64}$/);

    // Non-crew Sol cannot change crew or status
    expect(
      (
        await h.request("PATCH", "/v1/salvage/sv_1", {
          token: TOKEN_SOL,
          body: { status: "Prêt pour vente" },
        })
      ).status
    ).toBe(403);

    // Ada updates status & attempts changing created_at -> created_at is preserved
    const updated = await h.request("PATCH", "/v1/salvage/sv_1", {
      token: TOKEN_ADA,
      body: { status: "Prêt pour vente", created_at: "1999-01-01T00:00:00Z" },
    });
    expect(updated.status).toBe(200);
    expect(updated.json.created_at).toBe("2026-12-10T18:30:00Z");

    // Stale revision cannot close
    expect(
      (
        await h.request("POST", "/v1/salvage/sv_1/close", {
          token: TOKEN_ADA,
          body: { revision: create.json.revision, sellerId: ada.id },
        })
      ).status
    ).toBe(409);

    // Close with current revision: RMC 10*1000=10000 + CM 20*20%=4*500=2000 - 200 = 11800
    const closed = await h.request("POST", "/v1/salvage/sv_1/close", {
      token: TOKEN_ADA,
      body: { revision: updated.json.revision, sellerId: ada.id },
    });
    expect(closed.status).toBe(200);
    expect(closed.json.status).toBe("Clôturé");
    expect(closed.json.seller).toBe("Ada");

    // Retry close is idempotent
    const retryClose = await h.request("POST", "/v1/salvage/sv_1/close", {
      token: TOKEN_ADA,
      body: { revision: updated.json.revision, sellerId: ada.id },
    });
    expect(retryClose.status).toBe(200);
    expect(retryClose.json.status).toBe("Clôturé");

    // Closed session cannot be edited or deleted
    expect(
      (
        await h.request("PATCH", "/v1/salvage/sv_1", {
          token: TOKEN_ADA,
          body: { costs: 0 },
        })
      ).status
    ).toBe(409);
    expect((await h.request("DELETE", "/v1/salvage/sv_1", { token: TOKEN_ADA })).status).toBe(409);

    // Tricount ledger now contains the frozen gain with guest_names and cannot be deleted via /v1/expenses
    const ledger = (await h.request("GET", "/v1/expenses", { token: TOKEN_ADA })).json;
    expect(ledger.entries).toHaveLength(1);
    const gain = ledger.entries[0];
    expect(gain.id).toMatch(/^salvage_gain_/);
    expect(gain.type).toBe("gain");
    expect(gain.amount).toBe(11800);
    expect(gain.label).toBe("Session salvage du 10/12/2026");
    expect(gain.guest_names).toEqual({ "guest:comet-x": "Comet-X" });
    expect((await h.request("DELETE", `/v1/expenses/${gain.id}`, { token: TOKEN_ADA })).status).toBe(
      403
    );
  });
});
