import { describe, expect, it } from "vitest";
import { createTestHarness, TOKEN_ADA, TOKEN_LIN } from "./helpers";

describe("Stock & component stock", () => {
  it("merges mineral deposits per owner in thousandths, supports retries even after deletion, and merges edits/moves", async () => {
    const h = createTestHarness();
    h.seedTokens([
      { token: TOKEN_ADA, handle: "Ada" },
      { token: TOKEN_LIN, handle: "Lin" },
    ]);

    const req1 = "st_00000000-0000-4000-8000-000000000001";
    const req2 = "st_00000000-0000-4000-8000-000000000002";
    const req3 = "st_00000000-0000-4000-8000-000000000003";
    const reqBad = "st_00000000-0000-4000-8000-000000000004";

    // Grouped deposit batch: req1 + req2 merge on Orison, req3 is on Lorville, reqBad fails per-row
    const batch = await h.request("POST", "/v1/stock/deposits", {
      token: TOKEN_ADA,
      body: {
        deposits: [
          {
            requestId: req1,
            data: { commodity_uuid: "gold", name: "Or", location: "Orison", qty: 1.125, unit: "scu" },
          },
          {
            requestId: req2,
            data: { commodity_uuid: "gold", name: "Or", location: "orison", qty: 0.375, unit: "scu" },
          },
          {
            requestId: req3,
            data: { commodity_uuid: "gold", name: "Or", location: "Lorville", qty: 2.5, unit: "scu" },
          },
          {
            requestId: reqBad,
            data: { commodity_uuid: "gold", name: "Or", location: "Orison", qty: 1.5, unit: "u" },
          },
        ],
      },
    });
    expect(batch.status).toBe(200);
    expect(batch.json.results).toHaveLength(4);
    expect(batch.json.results[0].ok).toBe(true);
    expect(batch.json.results[1].ok).toBe(true);
    expect(batch.json.results[1].item.qty).toBe(1.5);
    expect(batch.json.results[0].item.id).toBe(batch.json.results[1].item.id);
    expect(batch.json.results[2].ok).toBe(true);
    expect(batch.json.results[3].ok).toBe(false);

    const orisonLot = batch.json.results[1].item;
    const lorvilleLot = batch.json.results[2].item;

    // Retry req1 returns current merged lot without adding again
    const retry = await h.request("POST", "/v1/stock/deposits", {
      token: TOKEN_ADA,
      body: {
        deposits: [
          {
            requestId: req1,
            data: { commodity_uuid: "gold", name: "Or", location: "Orison", qty: 1.125, unit: "scu" },
          },
        ],
      },
    });
    expect(retry.json.results[0].item.qty).toBe(1.5);

    // Lin cannot move or delete Ada's lot
    expect(
      (
        await h.request("POST", "/v1/stock/move", {
          token: TOKEN_LIN,
          body: { ids: [lorvilleLot.id], location: "Orison" },
        })
      ).status
    ).toBe(403);

    // Ada moves Lorville lot to Orison -> merges into orisonLot (1.5 + 2.5 = 4 SCU) and keeps req3 receipt
    const moved = await h.request("POST", "/v1/stock/move", {
      token: TOKEN_ADA,
      body: { ids: [lorvilleLot.id], location: "Orison" },
    });
    expect(moved.status).toBe(200);
    expect(moved.json.rows).toHaveLength(1);
    expect(moved.json.rows[0].qty).toBe(4);
    expect(moved.json.removed).toContain(lorvilleLot.id);

    // Retrying req3 now resolves to the merged target lot
    const retryReq3 = await h.request("POST", "/v1/stock/deposits", {
      token: TOKEN_ADA,
      body: {
        deposits: [
          {
            requestId: req3,
            data: { commodity_uuid: "gold", name: "Or", location: "Lorville", qty: 2.5, unit: "scu" },
          },
        ],
      },
    });
    expect(retryReq3.json.results[0].item.id).toBe(orisonLot.id);
    expect(retryReq3.json.results[0].item.qty).toBe(4);

    // Edit with stale expectedDeposit conflicts 409
    const staleEdit = await h.request("PATCH", `/v1/stock/${orisonLot.id}`, {
      token: TOKEN_ADA,
      body: {
        expectedDeposit: "2020-01-01T00:00:00Z",
        data: { commodity_uuid: "gold", name: "Or", location: "Orison", qty: 5, unit: "scu" },
      },
    });
    expect(staleEdit.status).toBe(409);
    expect(staleEdit.json.error.code).toBe("stock_changed");

    // Delete lot and verify retrying req1 reports removedId without recreating the lot
    expect((await h.request("DELETE", `/v1/stock/${orisonLot.id}`, { token: TOKEN_ADA })).status).toBe(
      204
    );
    const retryAfterDel = await h.request("POST", "/v1/stock/deposits", {
      token: TOKEN_ADA,
      body: {
        deposits: [
          {
            requestId: req1,
            data: { commodity_uuid: "gold", name: "Or", location: "Orison", qty: 1.125, unit: "scu" },
          },
        ],
      },
    });
    expect(retryAfterDel.json.results[0]).toEqual({
      requestId: req1,
      ok: true,
      item: null,
      removedId: orisonLot.id,
    });
    expect((await h.request("GET", "/v1/stock", { token: TOKEN_ADA })).json).toHaveLength(0);
  });

  it("relocates more than 100 stock lots at once without exceeding Cloudflare SQLite parameter limits", async () => {
    const h = createTestHarness();
    h.seedTokens([{ token: TOKEN_ADA, handle: "Ada" }]);

    // Create 120 distinct lots across 2 locations (60 commodities x 2 locations -> merges into 60 at Orison)
    const deposits = [];
    for (let i = 1; i <= 120; i++) {
      const commodityIndex = ((i - 1) % 60) + 1;
      const location = i <= 60 ? "Lorville" : "Area18";
      deposits.push({
        requestId: `st_00000000-0000-4000-8000-${String(i).padStart(12, "0")}`,
        data: {
          commodity_uuid: `ore-${commodityIndex}`,
          name: `Minerai ${commodityIndex}`,
          location,
          qty: 1.5,
          unit: "scu",
        },
      });
    }
    const dep = await h.request("POST", "/v1/stock/deposits", {
      token: TOKEN_ADA,
      body: { deposits },
    });
    expect(dep.status).toBe(200);
    const ids = dep.json.results.map((r: any) => r.item.id);
    expect(ids).toHaveLength(120);

    const moved = await h.request("POST", "/v1/stock/move", {
      token: TOKEN_ADA,
      body: { ids, location: "Orison" },
    });
    expect(moved.status).toBe(200);
    expect(moved.json.rows).toHaveLength(60);
    expect(moved.json.removed).toHaveLength(60);
    expect(moved.json.rows.every((r: any) => r.location === "Orison" && r.qty === 3)).toBe(true);

    const remaining = (await h.request("GET", "/v1/stock", { token: TOKEN_ADA })).json;
    expect(remaining).toHaveLength(60);
  });

  it("component stock keeps distinct copies, enforces optimistic revisions, and tombstones deletions", async () => {
    const h = createTestHarness();
    h.seedTokens([
      { token: TOKEN_ADA, handle: "Ada" },
      { token: TOKEN_LIN, handle: "Lin" },
    ]);

    const itemUuid = "00000000-0000-4000-8000-000000000001";
    const cmp1 = "cmp_00000000-0000-4000-8000-000000000001";
    const cmp2 = "cmp_00000000-0000-4000-8000-000000000002";

    const dep = await h.request("POST", "/v1/component-stock/deposits", {
      token: TOKEN_ADA,
      body: {
        deposits: [
          {
            id: cmp1,
            data: {
              item_uuid: itemUuid,
              name: "FR-76",
              classification: "Shield",
              size: 2,
              grade: "A",
              class: "Military",
              location: "Orison",
            },
          },
          {
            id: cmp2,
            data: {
              item_uuid: itemUuid,
              name: "FR-76",
              classification: "Shield",
              size: 2,
              grade: "A",
              class: "Military",
              location: "Orison",
            },
          },
        ],
      },
    });
    expect(dep.status).toBe(200);
    expect(dep.json.results).toHaveLength(2);
    expect(dep.json.results[0].item.id).toBe(cmp1);
    expect(dep.json.results[1].item.id).toBe(cmp2);

    // Edit cmp1 increments revision
    const edited = await h.request("PATCH", `/v1/component-stock/${cmp1}`, {
      token: TOKEN_ADA,
      body: {
        expectedRevision: 1,
        data: {
          item_uuid: itemUuid,
          name: "FR-76",
          classification: "Shield",
          size: 2,
          grade: "A",
          class: "Military",
          location: "Seraphim",
        },
      },
    });
    expect(edited.status).toBe(200);
    expect(edited.json.revision).toBe(2);
    expect(edited.json.location).toBe("Seraphim");

    // Stale delete conflicts 409
    expect(
      (
        await h.request("DELETE", `/v1/component-stock/${cmp1}?expectedRevision=1`, {
          token: TOKEN_ADA,
        })
      ).status
    ).toBe(409);

    // Delete with current revision tombstones cmp1
    const deleted = await h.request("DELETE", `/v1/component-stock/${cmp1}?expectedRevision=2`, {
      token: TOKEN_ADA,
    });
    expect(deleted.status).toBe(200);
    expect(deleted.json.removedId).toBe(cmp1);

    // Retrying deposit of deleted cmp1 returns removedId instead of resurrecting it
    const retryDeleted = await h.request("POST", "/v1/component-stock/deposits", {
      token: TOKEN_ADA,
      body: {
        deposits: [
          {
            id: cmp1,
            data: { item_uuid: itemUuid, name: "FR-76", location: "Orison" },
          },
        ],
      },
    });
    expect(retryDeleted.json.results[0]).toEqual({
      id: cmp1,
      ok: true,
      item: null,
      removedId: cmp1,
    });

    // Active list only returns cmp2
    const active = (await h.request("GET", "/v1/component-stock", { token: TOKEN_ADA })).json;
    expect(active).toHaveLength(1);
    expect(active[0].id).toBe(cmp2);
  });
});
