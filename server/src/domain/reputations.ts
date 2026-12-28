import type { DbContext } from "../db/helpers";
import { badRequest, conflict } from "../errors";
import {
  lookupMission,
  published,
  uuid,
  versionPattern,
  type Ladder,
  type Mission,
} from "./reputation-catalog";
import { organizationIndex, scmdbMetadata } from "./scmdb";

type Event = {
  mission: string;
  definition: string | null;
  version: string;
  at: string;
  outcome: "complete" | "fail" | "abandon" | "unknown";
  shared: boolean;
  participant_count?: number;
};
type Score = {
  name_key?: string;
  organization: string;
  name: string;
  scope: string;
  guild: boolean;
  points: number | null;
  minimum: boolean;
  uncertain: boolean;
  ranks: Ladder["ranks"];
  at: string;
};

function parseEvent(raw: unknown): Event {
  const e = raw as Event;
  if (
    !e ||
    typeof e.mission !== "string" ||
    !uuid.test(e.mission) ||
    !(e.definition === null || (typeof e.definition === "string" && uuid.test(e.definition))) ||
    typeof e.version !== "string" ||
    !versionPattern.test(e.version) ||
    e.version.length > 48 ||
    typeof e.at !== "string" ||
    !Number.isFinite(Date.parse(e.at)) ||
    new Date(e.at).toISOString() !== e.at ||
    typeof e.shared !== "boolean" ||
    (e.participant_count !== undefined &&
      (!Number.isInteger(e.participant_count) ||
        e.participant_count < 1 ||
        e.participant_count > 0xffffffff)) ||
    !["complete", "fail", "abandon", "unknown"].includes(e.outcome)
  )
    throw badRequest("Événement de mission invalide.");
  return {
    mission: e.mission.toLowerCase(),
    definition: e.definition?.toLowerCase() ?? null,
    version: e.version,
    at: e.at,
    outcome: e.outcome,
    shared: e.shared,
    participant_count: e.participant_count,
  };
}

export function closest(version: string, available: string[]) {
  if (available.includes(version)) return version;
  const family = version.split(".").slice(0, 2).join(".") + ".";
  const distance = (v: string) => Math.abs(Number(v.split(".").pop()) - Number(version.split(".").pop()));
  return available.filter((v) => v.startsWith(family)).sort((a, b) => distance(a) - distance(b))[0];
}

function splitsReputation(version: string) {
  const [major, minor, patch] = version.split("-")[0].split(".").map(Number);
  return major > 4 || (major === 4 && (minor > 10 || (minor === 10 && patch >= 3)));
}

export function rebuild(db: DbContext, member: string) {
  const editions = published(db).map((v) => v.version);
  const scmdb = scmdbMetadata(db);
  const organizations = organizationIndex(scmdb);
  const events = db.all<{ data: string }>(
    "SELECT data FROM reputation_events WHERE member_id=? ORDER BY occurred_at,mission",
    member,
  );
  const scores = new Map<string, Score>();
  const ladders = new Map<string, Ladder | null>();
  const definitions = new Map<string, Mission | null>();
  let unresolved = 0,
    approximate = 0,
    counted = 0,
    ignored = 0;
  for (const entry of events) {
    const e: Event = JSON.parse(entry.data);
    // Sharing follows the recorded game build, even if the nearest catalogue crosses 4.10.3.
    const split = splitsReputation(e.version);
    const participants = e.participant_count ?? 1;
    const ambiguous = (split && e.shared && e.participant_count === undefined) || e.outcome !== "complete";
    const group = e.shared || participants > 1;
    if (ambiguous) ignored++;
    const version = closest(e.version, editions);
    if (!version || !e.definition) {
      unresolved++;
      continue;
    }
    if (version !== e.version) approximate++;
    const key = version + ":" + e.definition;
    if (!definitions.has(key)) {
      definitions.set(key, lookupMission(db, version, e.definition));
    }
    const mission = definitions.get(key);
    if (!mission) {
      unresolved++;
      continue;
    }
    let missing = false;
    let contributed = false;
    for (const reward of mission.rewards) {
      const org = reward.faction_uuid;
      if (!org || !reward.scope || !reward.faction) {
        missing = true;
        continue;
      }
      const canonical = organizations.get(reward.faction) ?? org;
      const id = canonical + ":" + reward.scope;
      const edition = scmdb.get(version);
      const ladderKey = version + ":" + org;
      if (!ladders.has(ladderKey)) {
        const row = db.one<{ data: string }>(
          "SELECT data FROM reputation_ladders WHERE version=? AND organization=?",
          version,
          org,
        );
        ladders.set(ladderKey, row ? JSON.parse(row.data) : null);
      }
      const ladder = ladders.get(ladderKey);
      const ranks = edition?.ranks[reward.scope] ?? (ladder?.scope === reward.scope ? ladder.ranks : []);
      const score: Score = scores.get(id) ?? {
        organization: canonical,
        name: reward.faction,
        scope: reward.scope,
        guild: reward.scope === "Guild" || reward.scope === "BountyHunter_BountyHuntersGuild",
        points: null,
        minimum: false,
        uncertain: false,
        at: e.at,
        ranks: [],
      };
      score.name_key = edition?.factions[canonical]?.nameKey ?? score.name_key;
      score.at = e.at;
      score.ranks = ranks;
      score.uncertain ||=
        ambiguous ||
        group ||
        version !== e.version ||
        reward.amount === null ||
        !!mission.viaParent ||
        !!mission.partial;
      // Only a personal, non-shareable contract tied to this exact ladder proves a floor.
      const min = mission.min;
      if (
        !ambiguous &&
        !group &&
        version === e.version &&
        !mission.shareable &&
        mission.owner === org &&
        (!mission.minScope || mission.minScope === reward.scope) &&
        min &&
        min.min_reputation > 0 &&
        ranks.some((r) => r.name === min.name && r.min_reputation === min.min_reputation) &&
        (score.points === null || score.points < min.min_reputation)
      ) {
        score.points = min.min_reputation;
        score.minimum = true;
        contributed = true;
      }
      if (!ambiguous && reward.amount !== null) {
        score.points = (score.points ?? 0) + (split ? reward.amount / participants : reward.amount);
        score.minimum = false;
        contributed = true;
      } else if (reward.amount === null) missing = true;
      scores.set(id, score);
    }
    if (missing) unresolved++;
    if (contributed) counted++;
  }
  // Keep fractions across missions and round only the final aggregate for the integer API.
  for (const score of scores.values()) {
    if (score.points !== null) score.points = Math.round(score.points);
    // Display only. A ladder from another release must never establish a historical minimum.
    if (!score.ranks.length && score.points !== null) {
      for (const edition of scmdb.values()) {
        const fallback = edition.ranks[score.scope];
        if (!fallback?.length) continue;
        score.ranks = fallback;
        score.uncertain = true;
        break;
      }
    }
  }
  const data = {
    scores: [...scores.values()],
    unresolved,
    approximate,
    ignored,
    counted,
    total: events.length,
  };
  db.run(
    `INSERT INTO member_reputations(member_id,data,updated_at) VALUES (?,?,?)
    ON CONFLICT(member_id) DO UPDATE SET data=excluded.data,updated_at=excluded.updated_at
    WHERE data<>excluded.data`,
    member,
    JSON.stringify(data),
    new Date().toISOString(),
  );
  db.run("UPDATE member_reputations SET needs_rebuild=0 WHERE member_id=? AND needs_rebuild=1", member);
}

export function listReputations(db: DbContext) {
  return db
    .all<{ member_id: string; data: string; updated_at: string }>("SELECT * FROM member_reputations")
    .map(({ member_id, data, updated_at }) => ({ member_id, updated_at, ...JSON.parse(data) }));
}

export function syncReputations(db: DbContext, member: string, body: Record<string, unknown>) {
  if (!Array.isArray(body.events) || !body.events.length || body.events.length > 200)
    throw badRequest("Lot de missions invalide.");
  const events = body.events.map(parseEvent);
  return db.transaction(() => {
    let changed = false;
    for (const event of events) {
      const previous = db.one<{ data: string }>(
        "SELECT data FROM reputation_events WHERE member_id=? AND mission=?",
        member,
        event.mission,
      );
      if (previous) {
        const old: Event = JSON.parse(previous.data);
        if (
          old.at !== event.at ||
          old.version !== event.version ||
          old.outcome !== event.outcome ||
          (old.definition && event.definition && old.definition !== event.definition)
        )
          throw conflict("mission_conflict", "Événement de mission contradictoire.");
        event.definition ??= old.definition;
        // An older client retry must not erase a known split. A newly discovered
        // incoming share invalidates an earlier count that missed its owner.
        if (old.shared && !event.shared) event.participant_count = old.participant_count;
        else if (old.shared === event.shared) event.participant_count ??= old.participant_count;
        event.shared ||= old.shared;
        if (JSON.stringify(event) === previous.data) continue;
      }
      db.run(
        `INSERT INTO reputation_events(member_id,mission,occurred_at,data) VALUES (?,?,?,?)
        ON CONFLICT(member_id,mission) DO UPDATE SET data=excluded.data`,
        member,
        event.mission,
        event.at,
        JSON.stringify(event),
      );
      changed = true;
    }
    if (changed) rebuild(db, member);
    return changed;
  });
}
