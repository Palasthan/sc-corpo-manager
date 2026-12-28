import { describe, it, expect, vi } from "vitest";
import { createTestHarness, TOKEN_ADA } from "./helpers";
import { DbContext } from "../src/db/helpers";
import { nextJob, advance, published, catalog, lookupMission } from "../src/domain/reputation-catalog";
import { discoverScmdb } from "../src/domain/scmdb";
import { listReputations, rebuild, syncReputations } from "../src/domain/reputations";

const current = "5.0.0-LIVE.123",
  old = "4.10.3-LIVE.100";
const version = current.toLowerCase();
const file = "merged-" + version + ".json";
const parent = crypto.randomUUID(),
  variant = crypto.randomUUID(),
  other = crypto.randomUUID();
const guild = crypto.randomUUID(),
  faction = crypto.randomUUID(),
  wikiId = crypto.randomUUID();
const rank = { name: "Applicant", nameKey: "@RepScope_Contractor_Rank0", minReputation: 0 };
const source = {
  version,
  scopes: { g: { scopeName: "Guild", ranks: [rank] }, f: { scopeName: "FactionReputation", ranks: [rank] } },
  factions: { [guild]: { name: "Guild A", nameKey: "@A_RepUI_Name" }, [faction]: { name: "Agency" } },
  factionRewardsPools: [
    [
      { factionGuid: guild, scopeGuid: "g", amount: 100 },
      { factionGuid: faction, scopeGuid: "f", amount: 50 },
    ],
  ],
  contracts: [
    {
      id: parent,
      contractDefinitionIds: [parent, variant],
      subContractIds: [variant],
      factionRewardsIndex: 0,
    },
  ],
  legacyContracts: [{ id: other, factionRewardsIndex: null }],
};
const index = () =>
  Response.json([
    { version, file },
    { version: "5.1.0-ptu.123", file: "preview.json" },
  ]);
const event = (definition: string, edition = current) => ({
  definition,
  mission: crypto.randomUUID(),
  version: edition,
  at: "2026-01-03T00:00:00.000Z",
  outcome: "complete",
  shared: false,
});
async function setup() {
  const h = createTestHarness();
  h.seedTokens([{ token: TOKEN_ADA, handle: "Ada" }]);
  const member = (await h.request("GET", "/v1/me", { token: TOKEN_ADA })).json.id;
  const db = new DbContext(h.runner);
  for (const v of [old, current]) {
    db.run(
      "INSERT INTO reputation_catalog_versions(version,phase,published_at) VALUES (?,'ready','2026-01-01')",
      v,
    );
    for (const id of [parent, other]) {
      const data = {
        shareable: true,
        rewards: [
          {
            faction_uuid: wikiId,
            faction: "Agency",
            scope: "FactionReputation",
            amount: v === old ? 25 : 75,
          },
        ],
      };
      db.run("INSERT INTO reputation_missions VALUES (?,?,?)", v, id, JSON.stringify(data));
    }
  }
  await discoverScmdb(db, async () => index());
  return { member, db };
}
describe("SCMDB", () => {
  it("uses only the matching SCMDB ladder for display without importing its gains or minimum", async () => {
    const { member, db } = await setup();
    const promotion = { name: "Contractor", minReputation: 750 };
    await advance(db, nextJob(db)!, async () =>
      Response.json({
        ...source,
        scopes: { ...source.scopes, f: { scopeName: "FactionReputation", ranks: [rank, promotion] } },
      }),
    );
    const historical = {
      shareable: false,
      owner: wikiId,
      min: { name: "Contractor", min_reputation: 750 },
      rewards: [
        { faction_uuid: wikiId, faction: "Agency", scope: "FactionReputation", amount: 25 },
        { faction_uuid: wikiId, faction: "Agency", scope: "Hauling", amount: 5 },
      ],
    };
    db.run("UPDATE reputation_missions SET data=? WHERE version=?", JSON.stringify(historical), old);
    syncReputations(db, member, { events: [event(parent, old)] });
    const [profile] = listReputations(db);
    expect(profile.scores[0]).toMatchObject({
      points: 25,
      minimum: false,
      uncertain: true,
      ranks: [{ name: "Applicant" }, { name: "Contractor", min_reputation: 750 }],
    });
    expect(profile.scores[1]).toMatchObject({ points: 5, ranks: [] });
    const ranks = [{ name: "Historical", min_reputation: 0 }];
    db.run(
      "INSERT INTO reputation_ladders VALUES (?,?,?)",
      old,
      wikiId,
      JSON.stringify({ scope: "FactionReputation", ranks }),
    );
    rebuild(db, member);
    expect(listReputations(db)[0].scores[0]).toMatchObject({ points: 25, ranks, uncertain: false });
  });

  it("publishes once, prioritizes 5.0 rewards and resolves old variants at their historical rate", async () => {
    const { member, db } = await setup();
    const events = [event(variant, old), event(variant), event(parent), event(other)];
    syncReputations(db, member, { events });
    expect(listReputations(db)[0].unresolved).toBe(2);
    const request = vi.fn(async () => Response.json(source));
    await advance(db, nextJob(db)!, request);
    expect(request).toHaveBeenCalledTimes(1);
    expect(request.mock.calls[0][0]).toBe("https://scmdb.net/data/" + file);
    await discoverScmdb(db, async () => index());
    expect(nextJob(db)).toBeNull();
    expect(published(db)).toHaveLength(2);
    expect(db.one("SELECT needs_rebuild FROM member_reputations")?.needs_rebuild).toBe(1);
    rebuild(db, member);
    expect(syncReputations(db, member, { events })).toBe(false);
    const profile = listReputations(db)[0];
    expect(profile.counted).toBe(4);
    expect(profile.scores).toHaveLength(2);
    expect(profile.scores).toContainEqual(expect.objectContaining({ name: "Agency", points: 200 }));
    expect(profile.scores).toContainEqual(
      expect.objectContaining({
        name: "Guild A",
        guild: true,
        points: 200,
        name_key: "@A_RepUI_Name",
        ranks: [{ name: "Applicant", name_key: rank.nameKey, min_reputation: 0 }],
      }),
    );
    for (const v of [old, current]) {
      const client = catalog(db, v);
      expect(client.missions[variant]).toEqual(lookupMission(db, v, variant));
      expect(client.missions[other].rewards[0].amount).toBe(v === old ? 25 : 75);
    }
  });
  it("keeps the previous data on invalid or unavailable imports", async () => {
    const { db } = await setup();
    const job = nextJob(db)!;
    for (const payload of [
      { ...source, version: "wrong" },
      { ...source, factionRewardsPools: [] },
      { ...source, contracts: [{ id: parent, factionRewardsIndex: 999 }] },
    ]) {
      await expect(advance(db, job, async () => Response.json(payload))).rejects.toThrow();
    }
    await expect(advance(db, job, async () => new Response(null, { status: 503 }))).rejects.toThrow();
    expect(nextJob(db)).toEqual(job);
    expect(lookupMission(db, current, parent)?.rewards[0].amount).toBe(75);
    expect(db.one("SELECT COUNT(*) AS n FROM reputation_scmdb_missions")?.n).toBe(0);
  });
  it("keeps two organizations separate for a conflicting assignment and ignores shared events", async () => {
    const { db, member } = await setup();
    await advance(db, nextJob(db)!, async () =>
      Response.json({ ...source, factions: { ...source.factions, [faction]: { name: "Other Agency" } } }),
    );
    syncReputations(db, member, {
      events: [event(variant, old), event(variant), { ...event(parent), shared: true }],
    });
    const profile = listReputations(db)[0];
    expect(profile.ignored).toBe(1);
    expect(profile.scores).toHaveLength(3);
    expect(profile.scores).toContainEqual(expect.objectContaining({ name: "Agency", points: 25 }));
    expect(profile.scores).toContainEqual(expect.objectContaining({ name: "Other Agency", points: 50 }));
  });
  it("does not infer an old parent from a mere board grouping", async () => {
    const { db } = await setup();
    await advance(db, nextJob(db)!, async () =>
      Response.json({ ...source, contracts: [{ ...source.contracts[0], subContractIds: [] }] }),
    );
    expect(lookupMission(db, old, variant)).toBeNull();
    expect(lookupMission(db, current, variant)?.rewards[0].amount).toBe(100);
  });
});
