import { describe, expect, it } from "vitest";
import { fetchWikiBlueprintReference } from "../src/domain/blueprints";
import { ADMIN_KEY, createTestHarness, TOKEN_ADA, TOKEN_LIN } from "./helpers";

describe("Blueprints, wishlist & Wiki normalization", () => {
  it("imports inventories idempotently, shares catalog, and removes only importing member's matching wishes", async () => {
    const h = createTestHarness();
    h.seedTokens([
      { token: TOKEN_ADA, handle: "Ada" },
      { token: TOKEN_LIN, handle: "Lin" },
    ]);

    const uuid1 = "47f1994d-373b-4ade-b03e-c62f1eaa3538";
    const uuid2 = "57f1994d-373b-4ade-b03e-c62f1eaa3539";

    // Both Ada and Lin wish for Surveyor; Ada also wishes for Beacon
    const wAda1 = await h.request("POST", "/v1/blueprints/wishlist", {
      token: TOKEN_ADA,
      body: { blueprint_uuid: uuid1, name: "Surveyor", category: "Radar" },
    });
    expect(wAda1.status).toBe(201);
    // Deduplicated per owner + uuid
    const wAdaDup = await h.request("POST", "/v1/blueprints/wishlist", {
      token: TOKEN_ADA,
      body: { blueprint_uuid: uuid1, name: "Surveyor", category: "Radar" },
    });
    expect(wAdaDup.status).toBe(200);
    expect(wAdaDup.json.id).toBe(wAda1.json.id);

    await h.request("POST", "/v1/blueprints/wishlist", {
      token: TOKEN_ADA,
      body: { blueprint_uuid: uuid2, name: "Beacon", category: "Radar" },
    });
    const wLin1 = await h.request("POST", "/v1/blueprints/wishlist", {
      token: TOKEN_LIN,
      body: { blueprint_uuid: uuid1, name: "Surveyor", category: "Radar" },
    });
    expect(wLin1.status).toBe(201);

    // Lin cannot delete Ada's wish
    expect(
      (await h.request("DELETE", `/v1/blueprints/wishlist/${wAda1.json.id}`, { token: TOKEN_LIN }))
        .status
    ).toBe(403);

    // Ada imports Surveyor -> clears Ada's Surveyor wish only, keeps Ada's Beacon and Lin's Surveyor
    const imp1 = await h.request("POST", "/v1/blueprints/import", {
      token: TOKEN_ADA,
      body: { version: 2, blueprints: [{ name: "Surveyor [BP]", category: "Radar" }] },
    });
    expect(imp1.status).toBe(200);
    expect(imp1.json).toEqual({
      player: "Ada",
      added: 1,
      existing: 0,
      wishlist_removed: 1,
    });

    // Retry import is idempotent
    const impRetry = await h.request("POST", "/v1/blueprints/import", {
      token: TOKEN_ADA,
      body: { version: 2, blueprints: [{ name: "Surveyor", category: "Radar" }] },
    });
    expect(impRetry.json).toEqual({
      player: "Ada",
      added: 0,
      existing: 1,
      wishlist_removed: 0,
    });

    // Lin also imports Surveyor
    await h.request("POST", "/v1/blueprints/import", {
      token: TOKEN_LIN,
      body: { version: 2, blueprints: [{ name: "Surveyor", category: "Radar" }] },
    });

    const catalog = (await h.request("GET", "/v1/blueprints", { token: TOKEN_ADA })).json;
    const ids = await Promise.all([TOKEN_ADA, TOKEN_LIN].map(async token =>
      (await h.request("GET", "/v1/me", { token })).json.id
    ));
    expect(catalog).toEqual([
      { category: "Radar", name: "Surveyor", count: 2, holders: "Ada, Lin", holder_ids: ids },
    ]);

    const remainingWishes = (
      await h.request("GET", "/v1/blueprints/wishlist", { token: TOKEN_ADA })
    ).json;
    expect(remainingWishes).toHaveLength(1);
    expect(remainingWishes[0].name).toBe("Beacon");
  });

  it("follows only the last page number from a duplicated Wiki pagination link", async () => {
    const paths: string[] = [];
    const reference = await fetchWikiBlueprintReference(async input => {
      paths.push(String(input));
      const next = paths.length === 1
        ? "https://api.star-citizen.wiki/api/blueprints?page%5Bnumber%5D=1&page%5Bsize%5D=200&page%5Bnumber%5D=2"
        : null;
      return Response.json({ data: [{ output_name: "Item " + paths.length }], links: { next } });
    });
    expect(paths[1]).toBe("https://api.star-citizen.wiki/api/blueprints?page%5Bsize%5D=200&page%5Bnumber%5D=2");
    expect(reference.names.size).toBe(2);
  });

  it("normalizes catalog recipe aliases from mocked Wiki reference while keeping all holders", async () => {
    const mockFetch: typeof fetch = async () =>
      new Response(
        JSON.stringify({
          data: [
            {
              output_name: "FR-76",
              output: { type: "Shield", type_label: "Bouclier", grade: 1 },
            },
          ],
          links: { next: null },
        }),
        { status: 200, headers: { "Content-Type": "application/json" } }
      );

    const h = createTestHarness({ fetchImpl: mockFetch });
    h.seedTokens([
      { token: TOKEN_ADA, handle: "Ada" },
      { token: TOKEN_LIN, handle: "Lin" },
    ]);

    await h.request("POST", "/v1/blueprints/import", {
      token: TOKEN_ADA,
      body: { version: 2, blueprints: [{ name: "FR-76 Military A", category: "" }] },
    });
    await h.request("POST", "/v1/blueprints/import", {
      token: TOKEN_LIN,
      body: { version: 2, blueprints: [{ name: "FR-76", category: "Shield" }] },
    });

    const norm = await h.request("POST", "/v1/admin/blueprints/normalize", {
      token: ADMIN_KEY,
    });
    expect(norm.status).toBe(200);
    expect(norm.json.renamed).toBe(1);

    const catalog = (await h.request("GET", "/v1/blueprints", { token: TOKEN_ADA })).json;
    const ids = await Promise.all([TOKEN_ADA, TOKEN_LIN].map(async token =>
      (await h.request("GET", "/v1/me", { token })).json.id
    ));
    expect(catalog).toEqual([
      { category: "Bouclier", name: "FR-76", count: 2, holders: "Ada, Lin", holder_ids: ids },
    ]);
  });
});
