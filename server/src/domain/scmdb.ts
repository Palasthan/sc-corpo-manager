import type { DbContext } from "../db/helpers";
import type { Ladder, Mission } from "./reputation-catalog";

const root = "https://scmdb.net/data/";
const guid = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i;
const live = /^(\d+)\.\d+\.\d+-live\.\d+$/;

type Organization = { name: string; nameKey?: string | null };
type Standing = { name: string; nameKey?: string; minReputation: number };
type Contract = {
  id: string;
  parentId?: string;
  contractDefinitionIds?: string[];
  subContractIds?: string[];
  factionRewardsIndex?: number | null;
  partialRewardPayoutIndex?: number;
  canBeShared?: boolean;
  minStanding?: Standing & { scopeName?: string; factions?: { guid: string }[] };
};
type Source = {
  version: string;
  scopes: Record<string, { scopeName: string; ranks: Standing[] }>;
  factions: Record<string, Organization>;
  factionRewardsPools: { factionGuid: string; scopeGuid: string; amount: number }[][];
  contracts: Contract[];
  legacyContracts: Contract[];
};
export type Metadata = {
  factions: Record<string, Organization>;
  ranks: Record<string, Ladder["ranks"]>;
};

async function read<T>(request: typeof fetch, file: string): Promise<T> {
  const response = await request(root + file, {
    signal: AbortSignal.timeout(60000),
    redirect: "manual",
    headers: { Accept: "application/json" },
  });
  if (!response.ok) throw new Error("SCMDB HTTP " + response.status);
  return response.json<T>();
}

export async function discoverScmdb(db: DbContext, request = fetch) {
  const files = await read<{ version: string; file: string }[]>(request, "versions.json");
  if (!Array.isArray(files)) throw new Error("Index SCMDB invalide");
  for (const entry of files) {
    const match = live.exec(entry.version);
    if (!match || Number(match[1]) < 5 || entry.file !== "merged-" + entry.version + ".json") continue;
    db.run(
      "INSERT OR IGNORE INTO reputation_scmdb_versions(version) VALUES (?)",
      entry.version.toUpperCase(),
    );
  }
}

function standing(s: Standing) {
  if (!s.name || !Number.isSafeInteger(s.minReputation)) throw new Error("Rang SCMDB invalide");
  return { name: s.name, name_key: s.nameKey, min_reputation: s.minReputation };
}

// Keep identifiers only for explicit associations. A board grouping does not, by
// itself, prove two contracts were interchangeable in older game versions.
function normalize(source: Source) {
  const ranks: Metadata["ranks"] = Object.create(null);
  for (const scope of Object.values(source.scopes)) {
    if (!scope.scopeName || !scope.ranks.length) throw new Error("Échelle SCMDB invalide");
    ranks[scope.scopeName] = scope.ranks.map(standing).sort((a, b) => a.min_reputation - b.min_reputation);
  }
  if (
    !ranks.Guild ||
    !ranks.FactionReputation ||
    !source.contracts.length ||
    !source.factionRewardsPools.length
  )
    throw new Error("Catalogue SCMDB incomplet");
  const rewards = source.factionRewardsPools.map((pool) =>
    pool.map((item) => {
      const faction = source.factions[item.factionGuid]?.name;
      const scope = source.scopes[item.scopeGuid]?.scopeName;
      if (!guid.test(item.factionGuid) || !faction || !scope || !Number.isSafeInteger(item.amount))
        throw new Error("Récompense SCMDB invalide");
      return { faction_uuid: item.factionGuid, faction, scope, amount: item.amount };
    }),
  );
  const records = new Map<string, { parent: string | null; mission: Mission; direct: boolean }>();
  const ambiguous = new Set<string>();
  for (const contract of [...source.contracts, ...source.legacyContracts]) {
    const i = contract.factionRewardsIndex;
    if (i != null && (!Number.isInteger(i) || !rewards[i])) throw new Error("Indice SCMDB invalide");
    const min = contract.minStanding;
    const mission: Mission = {
      rewards: i == null ? [] : rewards[i],
      shareable: contract.canBeShared !== false,
      partial: !!contract.partialRewardPayoutIndex,
    };
    if (min?.scopeName && min.factions?.length === 1 && Number.isSafeInteger(min.minReputation)) {
      mission.owner = min.factions[0].guid;
      mission.minScope = min.scopeName;
      mission.min = standing(min);
    }
    const children = new Set(contract.subContractIds ?? []);
    const ids = new Set([contract.id, ...(contract.contractDefinitionIds ?? []), ...children]);
    for (const id of ids) {
      const direct = id === contract.id;
      const parent = direct ? (contract.parentId ?? null) : children.has(id) ? contract.id : null;
      if (!guid.test(id) || (parent && !guid.test(parent))) throw new Error("Identifiant SCMDB invalide");
      const previous = records.get(id);
      if (previous?.direct && !direct) continue;
      if (previous && previous.direct === direct) {
        if (
          previous.parent !== parent ||
          JSON.stringify(previous.mission.rewards) !== JSON.stringify(mission.rewards)
        )
          ambiguous.add(id);
        continue;
      }
      if (direct) ambiguous.delete(id);
      records.set(id, { parent, mission, direct });
    }
  }
  for (const id of ambiguous) records.delete(id);
  if (!records.size) throw new Error("Aucun contrat SCMDB");
  return { metadata: { factions: source.factions, ranks }, records };
}

export async function importScmdb(db: DbContext, version: string, request = fetch) {
  const code = version.toLowerCase();
  if (!live.test(code)) throw new Error("Version SCMDB invalide");
  const source = await read<Source>(request, "merged-" + code + ".json");
  if (source.version !== code) throw new Error("Version SCMDB inattendue");
  const { metadata, records } = normalize(source);
  const stamp = new Date().toISOString();
  db.transaction(() => {
    const pending = db.one(
      "SELECT 1 FROM reputation_scmdb_versions WHERE version=? AND published_at IS NULL",
      version,
    );
    if (!pending) return;
    const rows = [...records];
    // Bound payloads stay well below the SQLite row and SQL parameter limits.
    for (let i = 0; i < rows.length; i += 100) {
      const batch = rows.slice(i, i + 100).map(([id, r]) => [id, r.parent, r.mission]);
      db.run(
        "INSERT INTO reputation_scmdb_missions(version,definition,parent,data) " +
          "SELECT ?,json_extract(value,'$[0]'),json_extract(value,'$[1]'),json_extract(value,'$[2]') FROM json_each(?)",
        version,
        JSON.stringify(batch),
      );
    }
    db.run(
      "UPDATE reputation_scmdb_versions SET metadata=?,published_at=? WHERE version=?",
      JSON.stringify(metadata),
      stamp,
      version,
    );
    db.run("UPDATE member_reputations SET needs_rebuild=1");
  });
}

export function scmdbMetadata(db: DbContext) {
  const versions = new Map<string, Metadata>();
  for (const row of db.all<{ version: string; metadata: string }>(
    "SELECT version,metadata FROM reputation_scmdb_versions WHERE published_at IS NOT NULL ORDER BY published_at DESC",
  )) {
    versions.set(row.version, JSON.parse(row.metadata));
  }
  return versions;
}

// Different providers can assign different UUIDs to the same organization.
// Only unambiguous exact names can bridge namespaces. Never use a translated label.
export function organizationIndex(editions: Map<string, Metadata>) {
  const index = new Map<string, string | null>();
  for (const data of editions.values()) {
    for (const [id, org] of Object.entries(data.factions)) {
      if (!index.has(org.name)) index.set(org.name, id);
      else if (index.get(org.name) !== id) index.set(org.name, null);
    }
  }
  return index;
}
