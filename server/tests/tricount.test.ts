import { describe, expect, it } from "vitest";
import { createTestHarness, TOKEN_ADA, TOKEN_LIN, TOKEN_SOL } from "./helpers";

describe("Tricount expenses & receipts", () => {
  it("enforces declarant deletion, protects legacy rows, and validates member/guest receipts", async () => {
    const h = createTestHarness();
    h.seedTokens([
      { token: TOKEN_ADA, handle: "Ada" },
      { token: TOKEN_LIN, handle: "Lin" },
      { token: TOKEN_SOL, handle: "Sol" },
    ]);
    const ada = (await h.request("GET", "/v1/me", { token: TOKEN_ADA })).json;
    const lin = (await h.request("GET", "/v1/me", { token: TOKEN_LIN })).json;

    // Legacy expense without created_by stays readable and cannot be deleted
    h.runner.exec(
      `INSERT INTO expenses (id, label, amount, type, payer_id, participant_ids_json, guest_names_json, created_by, created_at)
       VALUES ('exp_legacy', 'Ancien achat', 100, 'depense', ?, ?, '{}', NULL, '2025-01-01T00:00:00Z')`,
      ada.id,
      JSON.stringify([ada.id, lin.id])
    );
    expect((await h.request("DELETE", "/v1/expenses/exp_legacy", { token: TOKEN_ADA })).status).toBe(
      403
    );

    // Create expense + retry createOnly
    const exp = {
      id: "exp_1",
      label: "Carburant",
      amount: 100,
      type: "depense",
      payer_id: ada.id,
      participant_ids: [ada.id, lin.id],
      created_at: "2026-12-01T10:00:00Z",
    };
    const c1 = await h.request("POST", "/v1/expenses", { token: TOKEN_ADA, body: exp });
    expect(c1.status).toBe(201);
    expect(c1.json.created_by).toBe(ada.id);

    const c2 = await h.request("POST", "/v1/expenses", {
      token: TOKEN_ADA,
      body: { ...exp, amount: 999 },
    });
    expect(c2.status).toBe(200);
    expect(c2.json.amount).toBe(100);

    // Lin cannot delete Ada's expense
    expect((await h.request("DELETE", "/v1/expenses/exp_1", { token: TOKEN_LIN })).status).toBe(403);

    // Ledger now has Lin owing Ada 100 (50 legacy + 50 new)
    const ledger = (await h.request("GET", "/v1/expenses", { token: TOKEN_ADA })).json;
    expect(ledger.entries).toHaveLength(2);

    // Debtor Lin cannot confirm payment to member Ada
    const badConfirm = await h.request("POST", "/v1/expenses/receipts", {
      token: TOKEN_LIN,
      body: { from_id: lin.id, to_id: ada.id, amount: 100, revision: ledger.revision },
    });
    expect(badConfirm.status).toBe(403);
    expect(badConfirm.json.error.code).toBe("expense_recipient");

    // Beneficiary Ada confirms + retry is idempotent
    const okConfirm = await h.request("POST", "/v1/expenses/receipts", {
      token: TOKEN_ADA,
      body: { from_id: lin.id, to_id: ada.id, amount: 100, revision: ledger.revision },
    });
    expect(okConfirm.status).toBe(201);
    const retryConfirm = await h.request("POST", "/v1/expenses/receipts", {
      token: TOKEN_ADA,
      body: { from_id: lin.id, to_id: ada.id, amount: 100, revision: ledger.revision },
    });
    expect(retryConfirm.status).toBe(200);
    expect(retryConfirm.json.id).toBe(okConfirm.json.id);

    // Stale revision rejected with 409
    const stale = await h.request("POST", "/v1/expenses/receipts", {
      token: TOKEN_ADA,
      body: { from_id: lin.id, to_id: ada.id, amount: 50, revision: ledger.revision },
    });
    expect(stale.status).toBe(409);
    expect(stale.json.error.code).toBe("expense_changed");
  });

  it("handles member->guest and guest->guest confirmations and preserves exact aUEC above MAX_SAFE_INTEGER", async () => {
    const h = createTestHarness();
    h.seedTokens([
      { token: TOKEN_ADA, handle: "Ada" },
      { token: TOKEN_LIN, handle: "Lin" },
      { token: TOKEN_SOL, handle: "Sol" },
    ]);
    const ada = (await h.request("GET", "/v1/me", { token: TOKEN_ADA })).json;

    // Member Ada owes guest:comet 500
    await h.request("POST", "/v1/expenses", {
      token: TOKEN_ADA,
      body: {
        id: "exp_guest1",
        label: "Gain partagé",
        amount: 1000,
        type: "gain",
        payer_id: ada.id,
        participant_ids: [ada.id, "guest:comet"],
        guest_names: { "guest:comet": "Comet" },
        created_at: "2026-12-01T10:00:00Z",
      },
    });
    const l1 = (await h.request("GET", "/v1/expenses", { token: TOKEN_ADA })).json;
    // Lin cannot confirm Ada -> guest:comet
    expect(
      (
        await h.request("POST", "/v1/expenses/receipts", {
          token: TOKEN_LIN,
          body: { from_id: ada.id, to_id: "guest:comet", amount: 500, revision: l1.revision },
        })
      ).status
    ).toBe(403);
    // Ada (the paying member) confirms Ada -> guest:comet
    expect(
      (
        await h.request("POST", "/v1/expenses/receipts", {
          token: TOKEN_ADA,
          body: { from_id: ada.id, to_id: "guest:comet", amount: 500, revision: l1.revision },
        })
      ).status
    ).toBe(201);

    // Guest-to-guest transfer: any connected member (e.g. Sol) can confirm
    await h.request("POST", "/v1/expenses", {
      token: TOKEN_ADA,
      body: {
        id: "exp_guest2",
        label: "Entre externes",
        amount: 200,
        type: "depense",
        payer_id: "guest:orbit",
        participant_ids: ["guest:comet"],
        created_at: "2026-12-01T11:00:00Z",
      },
    });
    const l2 = (await h.request("GET", "/v1/expenses", { token: TOKEN_SOL })).json;
    expect(
      (
        await h.request("POST", "/v1/expenses/receipts", {
          token: TOKEN_SOL,
          body: { from_id: "guest:comet", to_id: "guest:orbit", amount: 200, revision: l2.revision },
        })
      ).status
    ).toBe(201);

    // Above Number.MAX_SAFE_INTEGER precision check
    const maxSafe = Number.MAX_SAFE_INTEGER;
    await h.request("POST", "/v1/expenses", {
      token: TOKEN_ADA,
      body: {
        id: "exp_big1",
        label: "Gros 1",
        amount: maxSafe,
        type: "depense",
        payer_id: ada.id,
        participant_ids: ["guest:big"],
        created_at: "2026-12-02T10:00:00Z",
      },
    });
    await h.request("POST", "/v1/expenses", {
      token: TOKEN_ADA,
      body: {
        id: "exp_big2",
        label: "Gros 2",
        amount: 3,
        type: "depense",
        payer_id: ada.id,
        participant_ids: ["guest:big"],
        created_at: "2026-12-02T10:01:00Z",
      },
    });
    const l3 = (await h.request("GET", "/v1/expenses", { token: TOKEN_ADA })).json;
    expect(
      (
        await h.request("POST", "/v1/expenses/receipts", {
          token: TOKEN_ADA,
          body: { from_id: "guest:big", to_id: ada.id, amount: maxSafe, revision: l3.revision },
        })
      ).status
    ).toBe(201);
    const l4 = (await h.request("GET", "/v1/expenses", { token: TOKEN_ADA })).json;
    // Exact remainder of 3 aUEC must survive!
    expect(
      (
        await h.request("POST", "/v1/expenses/receipts", {
          token: TOKEN_ADA,
          body: { from_id: "guest:big", to_id: ada.id, amount: 3, revision: l4.revision },
        })
      ).status
    ).toBe(201);
  });
});
