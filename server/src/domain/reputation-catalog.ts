import type { DbContext } from "../db/helpers";
import { notFound } from "../errors";
import { importScmdb } from "./scmdb";

export const uuid = /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i;
export const versionPattern = /^\d+\.\d+\.\d+-LIVE\.\d+$/;
type Reward = { faction_uuid: string | null; faction: string | null; scope: string; amount: number | null };
type Standing = { name: string; min_reputation: number; name_key?: string };
type WikiMission = {
  uuid: string;
  version: string;
  shareable: boolean;
  faction?: { uuid: string } | null;
  min_standing?: Standing | null;
  max_standing?: Standing | null;
  reputation_gained: Reward[] | null;
};
export type Mission = {
  rewards: Reward[];
  owner?: string;
  shareable: boolean;
  min?: Standing | null;
  max?: Standing | null;
  minScope?: string;
  partial?: boolean;
  viaParent?: boolean;
};
export type Ladder = { scope: string; name: string; ranks: Standing[] };
type Faction = {
  uuid: string;
  name: string;
  has_reputation: boolean;
  reputation_ladder?: {
    scope_name: string;
    standings: { display_name: string; min_reputation: number }[];
  } | null;
};
type Page<T> = { data: T[]; meta: { last_page: number; total: number } };
type Job = { version: string; phase: string; page: number };

async function read<T>(request: typeof fetch, path: string): Promise<T> {
  const response = await request("https://api.star-citizen.wiki/api/" + path, {
    headers: { Accept: "application/json" },
    signal: AbortSignal.timeout(25000),
  });
  if (!response.ok) throw new Error("Catalogue Wiki HTTP " + response.status);
  return response.json<T>();
}

export async function discover(db: DbContext, request = fetch) {
  const { data } = await read<{ data: { code: string; channel: string }[] }>(request, "game-versions");
  for (const { code, channel } of data) {
    if (
      channel === "live" &&
      versionPattern.test(code) &&
      code.localeCompare("4.10.0", "en", { numeric: true }) >= 0
    ) {
      db.run(
        "INSERT OR IGNORE INTO reputation_catalog_versions(version, phase) VALUES (?, 'missions')",
        code,
      );
    }
  }
}

export function nextJob(db: DbContext) {
  const scmdb = db.one<Job>(
    `SELECT version, 'scmdb' AS phase, 1 AS page FROM reputation_scmdb_versions
      WHERE published_at IS NULL AND retry_at<=? ORDER BY rowid LIMIT 1`,
    Date.now(),
  );
  if (scmdb) return scmdb;
  return db.one<Job>(
    `SELECT version, phase, page FROM reputation_catalog_versions
    WHERE published_at IS NULL AND retry_at <= ? ORDER BY retry_at, rowid LIMIT 1`,
    Date.now(),
  );
}

export function nextRefresh(db: DbContext) {
  if (db.one("SELECT 1 FROM member_reputations WHERE needs_rebuild=1 LIMIT 1")) return Date.now() + 1000;
  const at = db.one<{ at: number | null }>(
    `SELECT MIN(retry_at) AS at FROM (
       SELECT retry_at FROM reputation_catalog_versions WHERE published_at IS NULL
       UNION ALL SELECT retry_at FROM reputation_scmdb_versions WHERE published_at IS NULL
    )`,
  )?.at;
  return at == null ? Infinity : Math.max(Date.now() + 3000, at);
}

function validatePage<T>(result: Page<T>, page: number) {
  if (
    !Number.isSafeInteger(result.meta.last_page) ||
    result.meta.last_page < page ||
    !result.data.length ||
    result.data.length > 200 ||
    !Number.isSafeInteger(result.meta.total) ||
    result.meta.total < result.data.length
  ) {
    throw new Error("Page Wiki incomplète");
  }
}

// One request per alarm. A failed page never advances the durable cursor.
export async function advance(db: DbContext, job: Job, request = fetch): Promise<boolean> {
  const { version, phase, page } = job;
  if (phase === "scmdb") {
    await importScmdb(db, version, request);
    return true;
  }
  const query = "version=" + version + "&page[size]=200&page[number]=" + page;
  if (phase === "missions") {
    const result = await read<Page<WikiMission>>(request, "missions?filter[grouped]=false&" + query);
    validatePage(result, page);
    db.transaction(() => {
      for (const row of result.data) {
        if (!uuid.test(row.uuid) || row.version !== version || !("reputation_gained" in row))
          throw new Error("Mission Wiki incompatible");
        const rewards = (row.reputation_gained ?? []).map(({ faction_uuid, faction, scope, amount }) => ({
          faction_uuid,
          faction,
          scope,
          amount: Number.isSafeInteger(amount) ? amount : null,
        }));
        const mission: Mission = {
          rewards,
          owner: row.faction?.uuid,
          shareable: row.shareable !== false,
          min: row.min_standing,
          max: row.max_standing,
        };
        db.run(
          "INSERT OR IGNORE INTO reputation_missions VALUES (?,?,?)",
          version,
          row.uuid,
          JSON.stringify(mission),
        );
      }
      if (page === result.meta.last_page) {
        const count = db.one<{ n: number }>(
          "SELECT COUNT(*) AS n FROM reputation_missions WHERE version=?",
          version,
        )!.n;
        // Tied titles sometimes repeat across Wiki pages. Never invent missing definitions.
        if (count < result.meta.total * 0.95) throw new Error("Catalogue de missions tronqué");
        db.run(
          "UPDATE reputation_catalog_versions SET phase='factions',page=1,incomplete=? WHERE version=?",
          Number(count !== result.meta.total),
          version,
        );
      } else db.run("UPDATE reputation_catalog_versions SET page=? WHERE version=?", page + 1, version);
    });
  } else if (phase === "factions") {
    const result = await read<Page<Faction>>(request, "factions?" + query);
    validatePage(result, page);
    db.transaction(() => {
      for (const row of result.data)
        if (row.has_reputation && uuid.test(row.uuid))
          db.run(
            "INSERT OR IGNORE INTO reputation_ladders(version,organization) VALUES (?,?)",
            version,
            row.uuid,
          );
      db.run(
        "UPDATE reputation_catalog_versions SET page=?,phase=? WHERE version=?",
        page + 1,
        page === result.meta.last_page ? "ladders" : "factions",
        version,
      );
    });
  } else {
    const item = db.one<{ organization: string }>(
      "SELECT organization FROM reputation_ladders WHERE version=? AND data IS NULL LIMIT 1",
      version,
    );
    if (item) {
      const { data } = await read<{ data: Faction }>(
        request,
        "factions/" + item.organization + "?version=" + version,
      );
      if (data.uuid !== item.organization || !("reputation_ladder" in data))
        throw new Error("Faction Wiki incompatible");
      const ladder = data.reputation_ladder;
      const value: Ladder = {
        name: data.name,
        scope: ladder?.scope_name ?? "",
        ranks: (ladder?.standings ?? [])
          .filter((s) => s.display_name && Number.isSafeInteger(s.min_reputation))
          .map((s) => ({ name: s.display_name, min_reputation: s.min_reputation }))
          .sort((a, b) => a.min_reputation - b.min_reputation),
      };
      db.run(
        "UPDATE reputation_ladders SET data=? WHERE version=? AND organization=?",
        JSON.stringify(value),
        version,
        item.organization,
      );
    } else {
      const valid = db.one("SELECT 1 FROM reputation_ladders WHERE version=? AND data IS NOT NULL", version);
      if (!valid) throw new Error("Aucune organisation");
      db.transaction(() => {
        db.run(
          "UPDATE reputation_catalog_versions SET phase='ready',published_at=? WHERE version=?",
          new Date().toISOString(),
          version,
        );
        db.run("UPDATE member_reputations SET needs_rebuild=1");
      });
      return true;
    }
  }
  return false;
}

export function published(db: DbContext) {
  return db.all<{ version: string; published_at: string; incomplete: number }>(
    `SELECT version,MAX(published_at) AS published_at,MAX(incomplete) AS incomplete FROM (
      SELECT version,MAX(published_at,COALESCE((SELECT MAX(published_at) FROM reputation_scmdb_versions),'')) AS published_at,incomplete
      FROM reputation_catalog_versions WHERE published_at IS NOT NULL
      UNION ALL SELECT version,published_at,0 FROM reputation_scmdb_versions WHERE published_at IS NOT NULL
    ) GROUP BY version`,
  );
}

function resolveMission(wiki: Mission | undefined, scmdb: Mission | undefined, parent: Mission | undefined) {
  if (scmdb?.rewards.length) return scmdb;
  if (wiki) return wiki;
  if (parent && !scmdb) return { ...parent, viaParent: true, shareable: true };
  return scmdb;
}

export function lookupMission(db: DbContext, version: string, definition: string): Mission | null {
  const row = db.one<{ wiki: string | null; scmdb: string | null; parent: string | null }>(
    `
    SELECT
      (SELECT data FROM reputation_missions WHERE version=? AND definition=?
        AND EXISTS(SELECT 1 FROM reputation_catalog_versions WHERE version=? AND published_at IS NOT NULL)) AS wiki,
      (SELECT data FROM reputation_scmdb_missions WHERE version=? AND definition=?) AS scmdb,
      (SELECT data FROM reputation_missions WHERE version=? AND definition=(
        SELECT MIN(parent) FROM reputation_scmdb_missions WHERE definition=? AND parent IS NOT NULL
        HAVING COUNT(DISTINCT parent)=1)
        AND EXISTS(SELECT 1 FROM reputation_catalog_versions WHERE version=? AND published_at IS NOT NULL)) AS parent`,
    version,
    definition,
    version,
    version,
    definition,
    version,
    definition,
    version,
  );
  const decode = (value: string | null) => (value ? (JSON.parse(value) as Mission) : undefined);
  return row ? (resolveMission(decode(row.wiki), decode(row.scmdb), decode(row.parent)) ?? null) : null;
}

export function catalog(db: DbContext, version: string) {
  if (!published(db).some((v) => v.version === version)) throw notFound("Catalogue indisponible.");
  const wikiReady = db.one(
    "SELECT 1 FROM reputation_catalog_versions WHERE version=? AND published_at IS NOT NULL",
    version,
  );
  const missions: Record<string, Mission> = Object.create(null);
  if (wikiReady) {
    for (const row of db.all<{ definition: string; data: string }>(
      "SELECT definition,data FROM reputation_missions WHERE version=?",
      version,
    ))
      missions[row.definition] = JSON.parse(row.data);
  }
  const merged = { ...missions };
  for (const row of db.all<{
    definition: string;
    parent: string;
  }>(`SELECT definition,MIN(parent) AS parent FROM reputation_scmdb_missions
    WHERE parent IS NOT NULL GROUP BY definition HAVING COUNT(DISTINCT parent)=1`)) {
    if (!missions[row.definition] && missions[row.parent])
      merged[row.definition] = resolveMission(undefined, undefined, missions[row.parent])!;
  }
  for (const row of db.all<{ definition: string; data: string }>(
    "SELECT definition,data FROM reputation_scmdb_missions WHERE version=?",
    version,
  ))
    merged[row.definition] = resolveMission(missions[row.definition], JSON.parse(row.data), undefined)!;
  return {
    version,
    missions: merged,
    ladders: !wikiReady
      ? {}
      : Object.fromEntries(
          db
            .all<{
              organization: string;
              data: string;
            }>("SELECT organization,data FROM reputation_ladders WHERE version=?", version)
            .map((r) => [r.organization, JSON.parse(r.data)]),
        ),
  };
}
