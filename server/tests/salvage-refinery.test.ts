import { describe, expect, it } from "vitest";
import { ADMIN_KEY, createTestHarness, TOKEN_ADA, TOKEN_LIN, TOKEN_SOL } from "./helpers";

describe("Salvage & refinery", () => {
  it("refinery creation is idempotent, enforces ownership and moderator access, and status update cannot recreate a deleted job", async () => {
    const h = createTestHarness();
    h.seedTokens([
      { token: TOKEN_ADA, handle: "Ada" },
      { token: TOKEN_LIN, handle: "Lin" },
      { token: TOKEN_SOL, handle: "Sol" },
    ]);
    await h.request("PATCH", "/v1/admin/members/Sol/role", {
      token: ADMIN_KEY,
      body: { role: "moderator" },
    });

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

    // Another regular member (Lin) cannot hijack ID, toggle status, or delete Ada's job
    expect((await h.request("POST", "/v1/refinery", { token: TOKEN_LIN, body: job })).status).toBe(
      403
    );
    expect(
      (
        await h.request("PATCH", "/v1/refinery/ref_1/status", {
          token: TOKEN_LIN,
          body: { status: "done" },
        })
      ).status
    ).toBe(403);
    expect((await h.request("DELETE", "/v1/refinery/ref_1", { token: TOKEN_LIN })).status).toBe(
      403
    );

    // Moderator (Sol) can manage status of Ada's job
    const modDone = await h.request("PATCH", "/v1/refinery/ref_1/status", {
      token: TOKEN_SOL,
      body: { status: "done" },
    });
    expect(modDone.status).toBe(200);
    expect(modDone.json.status).toBe("done");

    const done = await h.request("PATCH", "/v1/refinery/ref_1/status", {
      token: TOKEN_ADA,
      body: { status: "running" },
    });
    expect(done.status).toBe(200);
    expect(done.json.status).toBe("running");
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

    // Moderator can also delete another member's job
    const c3 = await h.request("POST", "/v1/refinery", {
      token: TOKEN_ADA,
      body: { ...job, id: "ref_2" },
    });
    expect(c3.status).toBe(201);
    expect((await h.request("DELETE", "/v1/refinery/ref_2", { token: TOKEN_SOL })).status).toBe(204);
  });

  it("keeps historical deposits without an owner ID under moderation even for a namesake", async () => {
    const h = createTestHarness();
    h.seedTokens([{ token: TOKEN_ADA, handle: "Ada" }, { token: TOKEN_LIN, handle: "Lin" }]);
    h.db.exec(`INSERT INTO refinery_jobs
      (id, ore_uuid, ore_name, refined_name, scu, deposited_at, min_per_scu, yield_pct, status, owner)
      VALUES ('old_job','gold','Gold','Gold',1,'2026-01-01',5,80,'running','Ada')`);
    const path = "/v1/refinery/old_job";
    expect((await h.request("DELETE", path, { token: TOKEN_ADA })).status).toBe(403);
    await h.request("PATCH", "/v1/admin/members/Lin/role", { token: ADMIN_KEY, body: { role: "admin" } });
    const update = await h.request("PATCH", path + "/status", { token: TOKEN_LIN, body: { status: "done" } });
    expect(update.status).toBe(200);
    expect(update.json).toMatchObject({ status: "done", owner_id: null });
    expect((await h.request("DELETE", path, { token: TOKEN_LIN })).status).toBe(204);
    expect((await h.request("DELETE", path, { token: TOKEN_LIN })).status).toBe(204);
  });

  it("allows moderation to close without joining the crew or changing its gain", async () => {
    const h = createTestHarness();
    h.seedTokens([{ token: TOKEN_ADA, handle: "Ada" }, { token: TOKEN_LIN, handle: "Lin" }]);
    await h.request("PATCH", "/v1/admin/members/Lin/role", { token: ADMIN_KEY, body: { role: "moderator" } });
    const ada = (await h.request("GET", "/v1/me", {token:TOKEN_ADA})).json;
    const lin = (await h.request("GET", "/v1/me", {token:TOKEN_LIN})).json;
    const created = await h.request("POST", "/v1/salvage", {
      token: TOKEN_ADA, body: { id: "sv_mod", crew: ["Ada"], rmc_scu: 2, price_rmc: 250 }
    });
    const close = (sellerId: string) => h.request("POST", "/v1/salvage/sv_mod/close", {
      token: TOKEN_LIN, body: { revision: created.json.revision, sellerId }
    });
    expect((await close(lin.id)).status).toBe(422);
    const count = h.notifications.length;
    expect((await close(ada.id)).json).toMatchObject({ closed_by: lin.id, seller: "Ada" });
    expect((await close(ada.id)).status).toBe(200);
    expect(h.notifications.slice(count).map(n => n.targets)).toEqual([[ada.id]]);
    const ledger = await h.request("GET", "/v1/expenses", { token: TOKEN_ADA });
    expect(ledger.json.entries).toEqual([
      expect.objectContaining({ amount: 500, payer_id: ada.id, participant_ids: [ada.id] })
    ]);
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

    // Non-crew Sol cannot change crew, status, cargo/prices, close, or delete the session
    expect(
      (
        await h.request("PATCH", "/v1/salvage/sv_1", {
          token: TOKEN_SOL,
          body: { status: "Prêt pour vente" },
        })
      ).status
    ).toBe(403);
    expect(
      (
        await h.request("PATCH", "/v1/salvage/sv_1", {
          token: TOKEN_SOL,
          body: { rmc_scu: 999, costs: 0 },
        })
      ).status
    ).toBe(403);
    expect(
      (
        await h.request("POST", "/v1/salvage/sv_1/close", {
          token: TOKEN_SOL,
          body: { revision: create.json.revision, sellerId: ada.id },
        })
      ).status
    ).toBe(403);
    expect((await h.request("DELETE", "/v1/salvage/sv_1", { token: TOKEN_SOL })).status).toBe(403);

    // Promote Lin to moderator: Lin can edit and delete another crew's open session
    await h.request("PATCH", "/v1/admin/members/Lin/role", {
      token: ADMIN_KEY,
      body: { role: "moderator" },
    });
    const modPatch = await h.request("PATCH", "/v1/salvage/sv_1", {
      token: TOKEN_LIN,
      body: { costs: 200 },
    });
    expect(modPatch.status).toBe(200);

    const openForDelete = await h.request("POST", "/v1/salvage", {
      token: TOKEN_ADA,
      body: {
        id: "sv_del",
        date: "2026-12-11",
        crew: ["Ada"],
        crew_ids: { Ada: ada.id },
      },
    });
    expect(openForDelete.status).toBe(201);
    expect((await h.request("DELETE", "/v1/salvage/sv_del", { token: TOKEN_SOL })).status).toBe(403);
    expect((await h.request("DELETE", "/v1/salvage/sv_del", { token: TOKEN_LIN })).status).toBe(204);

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
