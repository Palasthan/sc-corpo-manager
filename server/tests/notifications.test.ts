import { describe, expect, it } from "vitest";
import { ADMIN_KEY, createTestHarness, TOKEN_ADA, TOKEN_LIN, TOKEN_SOL } from "./helpers";

describe("Real-time notifications & catalog", () => {
  it("lists server notification types, issues WS tickets, and supports /v1/admin/notify", async () => {
    const h = createTestHarness();
    h.seedTokens([
      { token: TOKEN_ADA, handle: "Ada" },
      { token: TOKEN_LIN, handle: "Lin" },
    ]);
    const ada = (await h.request("GET", "/v1/me", { token: TOKEN_ADA })).json;

    const typesRes = await h.request("GET", "/v1/notifications/types", { token: TOKEN_ADA });
    expect(typesRes.status).toBe(200);
    const ids = typesRes.json.types.map((t: any) => t.id);
    expect(ids).toEqual([
      "planning_invite",
      "planning_message",
      "tricount_entry",
      "tricount_settlement",
      "blueprint_acquired",
      "blueprint_wishlist_unlocked",
      "member_incapacitated",
      "member_dead",
      "announcement",
    ]);

    const ticket = await h.request("POST", "/v1/ws-ticket", { token: TOKEN_ADA });
    expect(ticket.status).toBe(200);
    expect(ticket.json.ticket).toContain(ada.id);

    const adminBroadcast = await h.request("POST", "/v1/admin/notify", {
      token: ADMIN_KEY,
      body: {
        badge: "Annonce · Officier",
        title: "Rassemblement immédiat",
        body: "Rendez-vous sur Pyro !",
        color: "#ff5d6c",
        sound: true,
      },
    });
    expect(adminBroadcast.status).toBe(200);
    expect(h.notifications).toHaveLength(1);
    expect(h.notifications[0].targets).toBe("all");
    expect(h.notifications[0].event.category).toBe("announcement");
    expect(h.notifications[0].event.color).toBe("#ff5d6c");
    expect(h.notifications[0].event.sound).toBe(true);
    expect(h.notifications[0].event.sound_name).toBe("03-balise");

    // Admin can pick a specific sound (with or without .wav) and an optional HTTPS image_url, or mute it
    const customSound = await h.request("POST", "/v1/admin/notify", {
      token: ADMIN_KEY,
      body: {
        title: "Alerte spéciale",
        icon: "briefcase-medical",
        sound: "06-Aurore.wav",
        image_url: "https://media.starcitizen.tools/thumb.png",
      },
    });
    expect(customSound.status).toBe(200);
    expect(h.notifications[1].event.icon).toBe("briefcase-medical");
    expect((await h.request("POST", "/v1/admin/notify", {
      token: ADMIN_KEY, body: { title: "Test", icon: "../bad.svg" },
    })).status).toBe(422);
    expect(h.notifications[1].event.sound).toBe(true);
    expect(h.notifications[1].event.sound_name).toBe("06-aurore");
    expect(h.notifications[1].event.image_url).toBe("https://media.starcitizen.tools/thumb.png");

    const silent = await h.request("POST", "/v1/admin/notify", {
      token: ADMIN_KEY,
      body: { title: "Silencieux", sound: false },
    });
    expect(silent.status).toBe(200);
    expect(h.notifications[2].event.sound).toBe(false);
    expect(h.notifications[2].event.sound_name).toBeNull();

    // Reject invalid hex color
    expect(
      (
        await h.request("POST", "/v1/admin/notify", {
          token: ADMIN_KEY,
          body: { title: "Bad", color: "red" },
        })
      ).status
    ).toBe(422);
  });

  it("notifies invited members on operation creation and later invitations, without duplicating retries", async () => {
    const h = createTestHarness();
    h.seedTokens([
      { token: TOKEN_ADA, handle: "Ada" },
      { token: TOKEN_LIN, handle: "Lin" },
      { token: TOKEN_SOL, handle: "Sol" },
    ]);
    const lin = (await h.request("GET", "/v1/me", { token: TOKEN_LIN })).json;
    const sol = (await h.request("GET", "/v1/me", { token: TOKEN_SOL })).json;

    const opPayload = {
      id: "op_notif-1",
      invitees: [lin.id],
      data: {
        title: "Raid Xenothreat",
        location: "Pyro",
        description: "Briefing",
        start_time: "2026-12-22T20:00:00Z",
      },
    };
    expect((await h.request("POST", "/v1/operations", { token: TOKEN_ADA, body: opPayload })).status).toBe(
      201
    );
    expect(h.notifications).toHaveLength(1);
    expect(h.notifications[0].targets).toEqual([lin.id]);
    expect(h.notifications[0].event.category).toBe("planning_invite");
    expect(h.notifications[0].event.title).toBe("Raid Xenothreat");
    expect(h.notifications[0].event.sound_name).toBe("05-pulsar");

    // Idempotent retry must NOT re-notify
    expect((await h.request("POST", "/v1/operations", { token: TOKEN_ADA, body: opPayload })).status).toBe(
      200
    );
    expect(h.notifications).toHaveLength(1);

    // Later invitation of Sol notifies Sol once
    expect(
      (
        await h.request("PUT", `/v1/operations/op_notif-1/participants/${sol.id}`, {
          token: TOKEN_ADA,
          body: { status: "registered", expected: null },
        })
      ).status
    ).toBe(200);
    expect(h.notifications).toHaveLength(2);
    expect(h.notifications[1].targets).toEqual([sol.id]);
    expect(h.notifications[1].event.category).toBe("planning_invite");

    // Repeating same invitation does NOT re-notify
    expect(
      (
        await h.request("PUT", `/v1/operations/op_notif-1/participants/${sol.id}`, {
          token: TOKEN_ADA,
          body: { status: "registered", expected: "registered" },
        })
      ).status
    ).toBe(200);
    expect(h.notifications).toHaveLength(2);
  });

  it("notifies only Invited, Maybe, or Confirmed participants (excluding author) on planning messages", async () => {
    const h = createTestHarness();
    h.seedTokens([
      { token: TOKEN_ADA, handle: "Ada" },
      { token: TOKEN_LIN, handle: "Lin" },
      { token: TOKEN_SOL, handle: "Sol" },
    ]);
    const ada = (await h.request("GET", "/v1/me", { token: TOKEN_ADA })).json;
    const lin = (await h.request("GET", "/v1/me", { token: TOKEN_LIN })).json;
    const sol = (await h.request("GET", "/v1/me", { token: TOKEN_SOL })).json;

    await h.request("POST", "/v1/operations", {
      token: TOKEN_ADA,
      body: {
        id: "op_msg-1",
        invitees: [lin.id, sol.id],
        data: { title: "Minage", location: "Lyria", description: "", start_time: "2026-12-22T20:00:00Z" },
      },
    });
    // Lin confirms, Sol stays Invited, Ada self-registers as Maybe
    await h.request("PUT", `/v1/operations/op_msg-1/participants/${lin.id}`, {
      token: TOKEN_LIN,
      body: { status: "confirmed", expected: "registered" },
    });
    await h.request("PUT", `/v1/operations/op_msg-1/participants/${ada.id}`, {
      token: TOKEN_ADA,
      body: { status: "bench", expected: null },
    });
    h.notifications.length = 0;

    // Lin posts a message -> Ada (bench) and Sol (registered) get notified, Lin does not
    const msgId = "msg_00000000-0000-4000-8000-000000000101";
    expect(
      (
        await h.request("POST", "/v1/operations/op_msg-1/messages", {
          token: TOKEN_LIN,
          body: { id: msgId, text: "Prêt au décollage !" },
        })
      ).status
    ).toBe(201);
    expect(h.notifications).toHaveLength(1);
    expect(h.notifications[0].event.category).toBe("planning_message");
    expect(h.notifications[0].event.sound_name).toBe("02-echo");
    expect([...(h.notifications[0].targets as string[])].sort()).toEqual([ada.id, sol.id].sort());

    // Retry of same message ID does NOT re-notify
    expect(
      (
        await h.request("POST", "/v1/operations/op_msg-1/messages", {
          token: TOKEN_LIN,
          body: { id: msgId, text: "Prêt au décollage !" },
        })
      ).status
    ).toBe(200);
    expect(h.notifications).toHaveLength(1);
  });

  it("notifies non-guest participants (excluding creator) on Tricount expense/gain and salvage close", async () => {
    const h = createTestHarness();
    h.seedTokens([
      { token: TOKEN_ADA, handle: "Ada" },
      { token: TOKEN_LIN, handle: "Lin" },
      { token: TOKEN_SOL, handle: "Sol" },
    ]);
    const ada = (await h.request("GET", "/v1/me", { token: TOKEN_ADA })).json;
    const lin = (await h.request("GET", "/v1/me", { token: TOKEN_LIN })).json;

    const exp = {
      id: "exp_n1",
      label: "Carburant",
      amount: 120000,
      type: "depense",
      payer_id: ada.id,
      participant_ids: [ada.id, lin.id, "guest:comet"],
      created_at: "2026-12-21T10:00:00Z",
    };
    expect((await h.request("POST", "/v1/expenses", { token: TOKEN_ADA, body: exp })).status).toBe(
      201
    );
    expect(h.notifications).toHaveLength(1);
    expect(h.notifications[0].targets).toEqual([lin.id]);
    expect(h.notifications[0].event.category).toBe("tricount_entry");
    expect(h.notifications[0].event.color).toBe("#ffb020");
    expect(h.notifications[0].event.sound_name).toBe("04-cascade");

    // Retry does NOT re-notify
    expect((await h.request("POST", "/v1/expenses", { token: TOKEN_ADA, body: exp })).status).toBe(
      200
    );
    expect(h.notifications).toHaveLength(1);

    // Salvage close creates a gain and notifies crew member Lin (not closer Ada, not guest)
    const sv = await h.request("POST", "/v1/salvage", {
      token: TOKEN_ADA,
      body: {
        id: "sv_n1",
        date: "2026-12-21",
        crew: ["Ada", "Lin", "Comet"],
        crew_ids: { Ada: ada.id, Lin: lin.id, Comet: "guest:comet" },
        rmc_scu: 10,
        cm_scu: 0,
        price_rmc: 10000,
        price_cm: 0,
        costs: 0,
        status: "Prêt pour vente",
        created_at: "2026-12-21T10:00:00Z",
      },
    });
    expect(
      (
        await h.request("POST", "/v1/salvage/sv_n1/close", {
          token: TOKEN_ADA,
          body: { revision: sv.json.revision, sellerId: ada.id },
        })
      ).status
    ).toBe(200);
    expect(h.notifications).toHaveLength(2);
    expect(h.notifications[1].targets).toEqual([lin.id]);
    expect(h.notifications[1].event.category).toBe("tricount_entry");
    expect(h.notifications[1].event.color).toBe("#3ddc97");
    expect(h.notifications[1].event.sound_name).toBe("04-cascade");
  });

  it("notifies members when another member unlocks blueprints on their wishlist (grouped, no retry spam)", async () => {
    const h = createTestHarness();
    h.seedTokens([
      { token: TOKEN_ADA, handle: "Ada" },
      { token: TOKEN_LIN, handle: "Lin" },
      { token: TOKEN_SOL, handle: "Sol" },
    ]);
    const lin = (await h.request("GET", "/v1/me", { token: TOKEN_LIN })).json;
    const sol = (await h.request("GET", "/v1/me", { token: TOKEN_SOL })).json;

    // Lin wishes for Surveyor and Beacon; Sol wishes for Surveyor; Ada also wishes for Surveyor
    await h.request("POST", "/v1/blueprints/wishlist", {
      token: TOKEN_LIN,
      body: { blueprint_uuid: "47f1994d-373b-4ade-b03e-c62f1eaa3538", name: "Surveyor", category: "Radar" },
    });
    await h.request("POST", "/v1/blueprints/wishlist", {
      token: TOKEN_LIN,
      body: { blueprint_uuid: "57f1994d-373b-4ade-b03e-c62f1eaa3539", name: "Beacon", category: "Radar" },
    });
    await h.request("POST", "/v1/blueprints/wishlist", {
      token: TOKEN_SOL,
      body: { blueprint_uuid: "47f1994d-373b-4ade-b03e-c62f1eaa3538", name: "Surveyor", category: "Radar" },
    });
    await h.request("POST", "/v1/blueprints/wishlist", {
      token: TOKEN_ADA,
      body: { blueprint_uuid: "47f1994d-373b-4ade-b03e-c62f1eaa3538", name: "Surveyor", category: "Radar" },
    });

    // Ada imports both Surveyor and Beacon -> 1 grouped notif for Lin, 1 specific notif for Sol, 0 for Ada
    const imp = await h.request("POST", "/v1/blueprints/import", {
      token: TOKEN_ADA,
      body: {
        version: 2,
        blueprints: [
          { name: "Surveyor [BP]", category: "Radar" },
          { name: "Beacon", category: "Radar" },
        ],
      },
    });
    expect(imp.status).toBe(200);
    expect(h.notifications).toHaveLength(2);

    const forLin = h.notifications.find((n) => (n.targets as string[]).includes(lin.id));
    const forSol = h.notifications.find((n) => (n.targets as string[]).includes(sol.id));
    expect(forLin?.event.category).toBe("blueprint_wishlist_unlocked");
    expect(forLin?.event.sound_name).toBe("06-aurore");
    expect(forLin?.event.title).toContain("2 blueprints");
    expect(forLin?.event.body).toContain("Surveyor");
    expect(forLin?.event.body).toContain("Beacon");
    expect(forSol?.event.sound_name).toBe("06-aurore");
    expect(forSol?.event.title).toContain("Surveyor");

    // Re-importing same blueprints does NOT re-notify
    await h.request("POST", "/v1/blueprints/import", {
      token: TOKEN_ADA,
      body: { version: 2, blueprints: [{ name: "Surveyor", category: "Radar" }] },
    });
    expect(h.notifications).toHaveLength(2);
  });

  it("notifies the payer on Tricount settlement confirmation and broadcasts live invalidations", async () => {
    const h = createTestHarness();
    h.seedTokens([
      { token: TOKEN_ADA, handle: "Ada" },
      { token: TOKEN_LIN, handle: "Lin" },
    ]);
    const ada = (await h.request("GET", "/v1/me", { token: TOKEN_ADA })).json;
    const lin = (await h.request("GET", "/v1/me", { token: TOKEN_LIN })).json;

    // Ada pays 100 000 aUEC for Ada & Lin -> Lin owes Ada 50 000 aUEC
    await h.request("POST", "/v1/expenses", {
      token: TOKEN_ADA,
      body: {
        id: "exp_settle_1",
        label: "Munitions",
        amount: 100000,
        type: "depense",
        payer_id: ada.id,
        participant_ids: [ada.id, lin.id],
        created_at: "2026-12-21T10:00:00Z",
      },
    });
    const ledger = (await h.request("GET", "/v1/expenses", { token: TOKEN_ADA })).json;
    h.notifications.length = 0;
    h.invalidations.length = 0;

    // Ada confirms receipt of Lin's 50 000 aUEC settlement
    const receiptBody = {
      from_id: lin.id,
      to_id: ada.id,
      amount: 50000,
      revision: ledger.revision,
    };
    const r1 = await h.request("POST", "/v1/expenses/receipts", {
      token: TOKEN_ADA,
      body: receiptBody,
    });
    expect(r1.status).toBe(201);
    expect(h.notifications).toHaveLength(1);
    expect(h.notifications[0].targets).toEqual([lin.id]);
    expect(h.notifications[0].event.category).toBe("tricount_settlement");
    expect(h.notifications[0].event.sound_name).toBe("04-cascade");
    expect(h.notifications[0].event.icon).toBe("circle-check");
    expect(h.notifications[0].event.body).toContain("Ada");
    expect(h.invalidations).toContainEqual({
      resources: ["expenses"],
      actor_id: ada.id,
    });

    // Idempotent retry does NOT re-notify or re-invalidate
    const r2 = await h.request("POST", "/v1/expenses/receipts", {
      token: TOKEN_ADA,
      body: receiptBody,
    });
    expect(r2.status).toBe(200);
    expect(h.notifications).toHaveLength(1);
    expect(h.invalidations).toHaveLength(1);

    // Operation message emits operation_id invalidation for live chat sync
    await h.request("POST", "/v1/operations", {
      token: TOKEN_ADA,
      body: {
        id: "op_sync-1",
        invitees: [lin.id],
        data: { title: "Sync op", location: "Pyro", description: "", start_time: "2026-12-25T20:00:00Z" },
      },
    });
    h.invalidations.length = 0;
    await h.request("POST", "/v1/operations/op_sync-1/messages", {
      token: TOKEN_ADA,
      body: { id: "msg_00000000-0000-4000-8000-000000000201", text: "Hello live!" },
    });
    expect(h.invalidations).toContainEqual({
      resources: ["operation_messages"],
      actor_id: ada.id,
      operation_id: "op_sync-1",
    });
  });
});
