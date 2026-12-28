import { describe, expect, it, vi } from "vitest";
import { createTestHarness, TOKEN_ADA, TOKEN_LIN } from "./helpers";
import { DbContext } from "../src/db/helpers";
import { applyMigrations } from "../src/db/schema";
import { advance, discover, nextJob, nextRefresh, published } from "../src/domain/reputation-catalog";
import { rebuild } from "../src/domain/reputations";

const version = "5.0.0-LIVE.123";
const org = "11111111-2222-3333-4444-555555555555";
const definition = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
const event = {
  mission: crypto.randomUUID(),
  definition,
  version,
  outcome: "complete",
  at: "2026-01-03T00:00:00.000Z",
  shared: false,
};
const min = { name: "Junior", min_reputation: 3000 };
const mission = {
  uuid: definition,
  version,
  shareable: false,
  faction: { uuid: org },
  min_standing: min,
  reputation_gained: [
    { faction_uuid: org, faction: "Example", scope: "Hauling", amount: 200 },
    { faction_uuid: org, faction: "Example", scope: "Affinity", amount: 12 },
    { faction_uuid: definition, faction: "Example Guild", scope: "Guild", amount: null },
  ],
};
const responses = [
  { data: [{ channel: "live", code: version }] },
  { data: [mission], meta: { last_page: 1, total: 1 } },
  { data: [{ uuid: org, has_reputation: true }], meta: { last_page: 1, total: 1 } },
  {
    data: {
      uuid: org,
      name: "Example",
      reputation_ladder: {
        scope_name: "Hauling",
        standings: [{ display_name: "Junior", min_reputation: 3000 }],
      },
    },
  },
];
function setup(through = Infinity) {
  const h = createTestHarness({}, through);
  h.seedTokens([
    { token: TOKEN_ADA, handle: "Ada" },
    { token: TOKEN_LIN, handle: "Lin" },
  ]);
  const db = new DbContext(h.runner);
  const post = (events: unknown[], token = TOKEN_ADA) =>
    h.request("POST", "/v1/reputations/sync", { token, body: { events, member_id: "fake" } });
  const read = async () => (await h.request("GET", "/v1/reputations", { token: TOKEN_LIN })).json;
  let index = 0;
  const wiki = vi.fn(async () => Response.json(responses[index++]));
  async function publish() {
    await discover(db, wiki);
    for (let i = 0; i < 4; i++) {
      expect(published(db)).toHaveLength(0);
      await advance(db, nextJob(db)!, wiki);
    }
    expect(published(db)).toHaveLength(1);
  }
  return { h, post, read, db, publish, wiki };
}

describe("reputations", () => {
  it("uses the recorded patch for sharing even when the only catalogue is on the other side of 4.10.3", async () => {
    const { db, post, read } = setup();
    const catalog = "4.10.3-LIVE.123";
    db.run(
      "INSERT INTO reputation_catalog_versions(version,phase,published_at) VALUES (?,'ready','2026-01-01')",
      catalog,
    );
    db.run(
      "INSERT INTO reputation_missions VALUES (?,?,?)",
      catalog,
      definition,
      JSON.stringify({ shareable: true, rewards: [mission.reputation_gained[0]] }),
    );
    const before = { ...event, version: "4.10.2-LIVE.999", participant_count: 4 };
    const occurrence = (version: string, shared: boolean, participant_count?: number) => ({
      ...event,
      mission: crypto.randomUUID(),
      version,
      shared,
      participant_count,
    });
    const events = [
      before,
      occurrence(before.version, true, 4),
      occurrence(before.version, true),
      occurrence(catalog, false, 4),
      occurrence(catalog, true, 4),
      occurrence(catalog, true),
      occurrence("4.10.10-LIVE.123", true, 2),
      { ...occurrence(before.version, true), outcome: "fail" },
    ];
    expect((await post(events)).json.changed).toBe(true);
    const [profile] = await read();
    expect(profile).toMatchObject({ counted: 6, ignored: 2, total: 8 });
    expect(profile.scores[0].points).toBe(3 * 200 + 2 * 50 + 100);
    expect((await post(events)).json.changed).toBe(false);
    // The reverse fallback must also keep the patch rule.
    db.run("UPDATE reputation_catalog_versions SET version=?", before.version);
    db.run("UPDATE reputation_missions SET version=?", before.version);
    rebuild(db, profile.member_id);
    expect((await read())[0].scores[0].points).toBe(800);
  });

  it("queues existing profiles once on upgrade and rebuilds from stored events without a rescan", async () => {
    const { db, h, post, read, publish } = setup(11);
    await publish();
    await post([{ ...event, participant_count: 4 }]);
    const [profile] = await read();
    db.run("UPDATE member_reputations SET data='{}'");
    applyMigrations(h.runner);
    expect(Number.isFinite(nextRefresh(db))).toBe(true);
    rebuild(db, profile.member_id);
    expect((await read())[0]).toMatchObject({ total: 1, counted: 1, scores: profile.scores });
    applyMigrations(h.runner);
    expect(nextRefresh(db)).toBe(Infinity);
  });

  it("publishes only after all pages and never calls Wiki on sync", async () => {
    const { db, h, post, publish, wiki } = setup();
    await publish();
    expect(wiki).toHaveBeenCalledTimes(4);
    await discover(db, async () => Response.json(responses[0]));
    expect(nextJob(db)).toBeNull();
    expect((await h.request("GET", "/v1/reputations")).status).toBe(401);
    expect(
      (await h.request("GET", "/v1/reputations/catalog/" + version, { token: TOKEN_ADA })).json.missions[
        definition
      ].rewards,
    ).toHaveLength(3);
    expect((await post([event])).json.changed).toBe(true);
    expect((await post([event])).json.changed).toBe(false);
    expect(wiki).toHaveBeenCalledTimes(4);
    expect(h.invalidations.filter((e) => e.resources.includes("reputations"))).toHaveLength(1);
    const res = await h.request("GET", "/v1/bootstrap?resources=members,reputations", { token: TOKEN_LIN });
    const p = res.json.reputations[0];
    expect(p.member_id).toBe(res.json.members.find((m: any) => m.handle === "Ada").id);
    expect(p.scores[0]).toMatchObject({ points: 3200, ranks: [min] });
    expect(p.scores[1]).toMatchObject({ points: 12, ranks: [] });
    expect(p.scores[2]).toMatchObject({ points: null, guild: true });
    expect(p.unresolved).toBe(1);
    expect((await post([event], TOKEN_LIN)).json.changed).toBe(true);
  });

  it("keeps the previous cursor on Wiki failure", async () => {
    const { db, wiki } = setup();
    await discover(db, wiki);
    const job = nextJob(db)!;
    await expect(advance(db, job, async () => new Response(null, { status: 429 }))).rejects.toThrow();
    expect(nextJob(db)).toEqual(job);
    expect(published(db)).toEqual([]);
    await advance(db, job, wiki);
    expect(nextJob(db)?.phase).toBe("factions");
  });

  it("fetches variants in pages, resumes the next page and keeps the previous catalog online", async () => {
    const { db, publish } = setup();
    await publish();
    const next = "5.0.1-LIVE.150";
    await discover(db, async () => Response.json({ data: [{ channel: "live", code: next }] }));
    const page = (uuid: string) =>
      Response.json({ data: [{ ...mission, uuid, version: next }], meta: { last_page: 2, total: 2 } });
    await advance(db, nextJob(db)!, async (url) => {
      expect(String(url)).toContain("filter[grouped]=false");
      expect(String(url)).toContain("page[size]=200&page[number]=1");
      return page(definition);
    });
    expect(nextJob(db)?.page).toBe(2);
    expect(published(db).map((v) => v.version)).toEqual([version]);
    await advance(db, nextJob(db)!, async (url) => {
      expect(String(url)).toContain("page[number]=2");
      return page(org);
    });
    expect(nextJob(db)?.phase).toBe("factions");
    const retry = Date.now() + 60000;
    db.run("UPDATE reputation_catalog_versions SET retry_at=? WHERE version=?", retry, next);
    expect(nextJob(db)).toBeNull();
    expect(nextRefresh(db)).toBe(retry);
  });

  it("uses a known minimum alone when the nominal reward is missing", async () => {
    const { post, read, db, publish } = setup();
    await publish();
    db.run(
      "UPDATE reputation_missions SET data=?",
      JSON.stringify({
        owner: org,
        shareable: false,
        min,
        rewards: [{ ...mission.reputation_gained[0], amount: null }],
      }),
    );
    await post([event]);
    expect((await read())[0].scores[0]).toMatchObject({ points: 3000, minimum: true });
  });

  it("credits only the scanner, revises historical solo gains and ignores older retries", async () => {
    const { post, read, db, publish } = setup();
    await publish();
    await post([event]);
    expect((await read())[0].scores[0].points).toBe(3200);
    const hosted = { ...event, participant_count: 3 };
    const result = await post([{ ...hosted, member_id: "Lin", players: ["Lin"] }]);
    expect(result.json).toMatchObject({ participant_counts: true, changed: true });
    expect(await read()).toHaveLength(1);
    const ada = (await read())[0];
    expect(ada).toMatchObject({ total: 1, ignored: 0, counted: 1 });
    expect(ada.scores[0]).toMatchObject({ points: 67, minimum: false, uncertain: true });
    expect(ada.scores[1].points).toBe(4);
    expect(JSON.parse(db.one<{ data: string }>("SELECT data FROM reputation_events")!.data)).toEqual(hosted);
    expect((await post([event])).json.changed).toBe(false);
    expect((await post([hosted])).json.changed).toBe(false);

    // The same occurrence can only contribute to Lin after Lin's own scan.
    const received = { ...hosted, shared: true };
    await post([{ ...event, shared: true }], TOKEN_LIN);
    await post([received], TOKEN_LIN);
    await post([{ ...received, mission: crypto.randomUUID() }], TOKEN_LIN);
    const profiles = await read();
    expect(profiles).toHaveLength(2);
    expect(profiles.find((p: any) => p.member_id === ada.member_id)).toEqual(ada);
    const lin = profiles.find((p: any) => p.member_id !== ada.member_id);
    expect(lin).toMatchObject({ counted: 2, total: 2, ignored: 0 });
    expect(lin.scores[0].points).toBe(133);
    await post([{ ...received, participant_count: 1 }], TOKEN_LIN);
    expect((await read()).find((p: any) => p.member_id === lin.member_id).scores[0].points).toBe(267);
  });

  it("rejects malformed counts and never divides or awards a minimum on a shared mission", async () => {
    const { post, read, publish } = setup();
    await publish();
    for (const participant_count of [null, 0, -1, 1.5, "2", true, 2 ** 32]) {
      expect((await post([{ ...event, participant_count }])).status).toBe(400);
    }
    expect(await read()).toHaveLength(0);
    await post([{ ...event, participant_count: 1 }]);
    await post([{ ...event, shared: true }]);
    expect((await read())[0].counted).toBe(0);
    await post([{ ...event, shared: true, participant_count: 2 }]);
    await post([{ ...event, mission: crypto.randomUUID(), outcome: "fail", participant_count: 2 }]);
    expect((await read())[0].scores[0].points).toBe(100);
  });

  it("replays late events and excludes failures, abandonments and unknown shares", async () => {
    const { post, read, db, publish } = setup();
    await post([{ ...event, definition: null }]);
    expect((await read())[0].unresolved).toBe(1);
    await post([event]);
    await publish();
    expect(Number.isFinite(nextRefresh(db))).toBe(true);
    rebuild(db, (await read())[0].member_id);
    expect(nextRefresh(db)).toBe(Infinity);
    expect((await read())[0].scores[0].points).toBe(3200);
    await post([
      { ...event, mission: crypto.randomUUID(), at: "2026-01-02T00:00:00.000Z" },
      ...["fail", "abandon"].map((outcome) => ({ ...event, mission: crypto.randomUUID(), outcome })),
      { ...event, mission: crypto.randomUUID(), shared: true },
    ]);
    const p = (await read())[0];
    expect(p.total).toBe(5);
    expect(p.ignored).toBe(3);
    expect(p.counted).toBe(2);
    expect(p.scores[0].points).toBe(3400);
    await post([{ ...event, shared: true }]);
    expect((await read())[0].scores[0].points).toBe(3200);
  });

  it("rejects malformed or contradictory events atomically and never transfers floors across versions", async () => {
    const { post, read, publish } = setup();
    await publish();
    expect((await post([{ ...event, at: "bad" }])).status).toBe(400);
    await post([{ ...event, version: "5.0.0-LIVE.124" }]);
    expect((await read())[0].scores[0].points).toBe(200);
    expect((await post([{ ...event, mission: crypto.randomUUID() }, event])).status).toBe(409);
    expect((await read())[0].total).toBe(1);
  });
});
