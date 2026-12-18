import { sha256Hex } from "../crypto";
import type { DbContext } from "../db/helpers";
import { unprocessable } from "../errors";
import { normalizeKey } from "./text";

export type MemberStatus = "active" | "away" | "inactive";

export interface PublicMember {
  id: string;
  handle: string;
  display_name: string;
  rank: string;
  status: MemberStatus;
  joined_at: string;
  notes: string;
  created_at: string;
  shard?: string;
  location?: string;
  presence_at?: string;
}

export interface SavedPresence {
  id: string;
  handle: string;
  shard: string;
  location: string;
  presence_at: string;
}

interface MemberRow {
  [key: string]: string | number | null | ArrayBuffer;
  id: string;
  handle: string;
  handle_key: string;
  display_name: string;
  rank: string;
  status: string;
  joined_at: string;
  notes: string;
  created_at: string;
}

interface LegacyUserRow {
  [key: string]: string | number | null | ArrayBuffer;
  id: string;
  handle_key: string;
  username: string;
  display_name: string;
}

interface PresenceRow {
  [key: string]: string | number | null | ArrayBuffer;
  member_id: string;
  handle: string;
  handle_key: string;
  shard: string;
  location: string;
  presence_at: string;
}

const VALID_STATUSES = new Set<MemberStatus>(["active", "away", "inactive"]);

function sanitizeStatus(status: unknown): MemberStatus {
  return typeof status === "string" && VALID_STATUSES.has(status as MemberStatus)
    ? (status as MemberStatus)
    : "active";
}

function toPublicMember(
  id: string,
  handle: string,
  saved?: Partial<MemberRow> | null,
  legacyDisplayName?: string
): PublicMember {
  return {
    id,
    handle,
    display_name: saved?.display_name || legacyDisplayName || handle,
    rank: saved?.rank || "",
    status: sanitizeStatus(saved?.status),
    joined_at: saved?.joined_at || "",
    notes: saved?.notes || "",
    created_at: saved?.created_at || "",
  };
}

export function resolveMemberByHandle(db: DbContext, handle: string): PublicMember {
  const key = normalizeKey(handle);
  const saved = db.one<MemberRow>("SELECT * FROM members WHERE handle_key = ?", key);
  const legacy = saved
    ? null
    : db.one<LegacyUserRow>("SELECT * FROM legacy_users WHERE handle_key = ?", key);
  const id = saved?.id || legacy?.id || "m_" + sha256Hex(key);
  return toPublicMember(id, handle, saved, legacy?.display_name);
}

export function listMembers(db: DbContext): PublicMember[] {
  const savedRows = db.all<MemberRow>("SELECT * FROM members WHERE handle != ''");
  const legacyRows = db.all<LegacyUserRow>("SELECT * FROM legacy_users");
  const tokenHandles = db.all<{ handle: string }>(
    "SELECT DISTINCT handle FROM member_tokens WHERE revoked_at IS NULL"
  );
  const presenceRows = db.all<PresenceRow>("SELECT * FROM member_presence");

  const savedByKey = new Map<string, MemberRow>();
  const items = new Map<string, PublicMember>();
  for (const row of savedRows) {
    savedByKey.set(row.handle_key, row);
    items.set(row.id, toPublicMember(row.id, row.handle, row));
  }

  const legacyByKey = new Map<string, LegacyUserRow>();
  for (const row of legacyRows) {
    legacyByKey.set(row.handle_key, row);
  }

  for (const { handle } of tokenHandles) {
    const trimmed = typeof handle === "string" ? handle.trim() : "";
    if (!trimmed) continue;
    const key = normalizeKey(trimmed);
    const saved = savedByKey.get(key) ?? null;
    const legacy = saved ? null : (legacyByKey.get(key) ?? null);
    const id = saved?.id || legacy?.id || "m_" + sha256Hex(key);
    items.set(id, toPublicMember(id, trimmed, saved, legacy?.display_name));
  }

  const presenceById = new Map<string, PresenceRow>();
  const presenceByHandle = new Map<string, PresenceRow>();
  for (const p of presenceRows) {
    presenceById.set(p.member_id, p);
    presenceByHandle.set(p.handle_key, p);
  }

  return [...items.values()].map((profile) => {
    const p = presenceById.get(profile.id) ?? presenceByHandle.get(normalizeKey(profile.handle));
    if (!p) return profile;
    return {
      ...profile,
      shard: p.shard,
      location: p.location,
      presence_at: p.presence_at,
    };
  });
}

export function updateOwnMemberProfile(
  db: DbContext,
  member: PublicMember,
  patch: Record<string, unknown>
): PublicMember {
  const displayName =
    typeof patch.display_name === "string" && patch.display_name.trim()
      ? patch.display_name.trim()
      : member.display_name;
  const status =
    patch.status !== undefined ? sanitizeStatus(patch.status) : member.status;
  const notes = typeof patch.notes === "string" ? patch.notes : member.notes;

  const updated: PublicMember = {
    ...member,
    display_name: displayName,
    status,
    notes,
  };
  const key = normalizeKey(updated.handle);

  db.transaction(() => {
    db.run(
      `INSERT INTO members (id, handle, handle_key, display_name, rank, status, joined_at, notes, created_at)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
       ON CONFLICT(id) DO UPDATE SET
         handle = excluded.handle,
         handle_key = excluded.handle_key,
         display_name = excluded.display_name,
         rank = excluded.rank,
         status = excluded.status,
         joined_at = excluded.joined_at,
         notes = excluded.notes,
         created_at = excluded.created_at`,
      updated.id,
      updated.handle,
      key,
      updated.display_name,
      updated.rank,
      updated.status,
      updated.joined_at,
      updated.notes,
      updated.created_at
    );
  });

  return updated;
}

export function updateMemberPresence(
  db: DbContext,
  member: PublicMember,
  body: Record<string, unknown>
): SavedPresence {
  const shardRaw = body.shard === undefined ? "" : body.shard;
  const locationRaw = body.location === undefined ? "" : body.location;

  if (typeof shardRaw !== "string" || !/^[A-Za-z0-9._-]{0,80}$/.test(shardRaw.trim())) {
    throw unprocessable("Shard invalide.");
  }
  if (
    typeof locationRaw !== "string" ||
    locationRaw.trim().length > 140 ||
    /[\x00-\x1f\x7f]/.test(locationRaw)
  ) {
    throw unprocessable("Position invalide.");
  }
  const shard = shardRaw.trim();
  const location = locationRaw.trim();
  if (!shard && !location) {
    throw unprocessable("Présence vide.");
  }

  const nowMs = Date.now();
  const parsedTime =
    body.presence_at === undefined
      ? nowMs
      : typeof body.presence_at === "string"
        ? Date.parse(body.presence_at)
        : NaN;
  if (!Number.isFinite(parsedTime)) {
    throw unprocessable("Date invalide.");
  }
  const ms = Math.min(parsedTime, nowMs);
  const handleKey = normalizeKey(member.handle);

  return db.transaction(() => {
    const saved =
      db.one<PresenceRow>("SELECT * FROM member_presence WHERE member_id = ?", member.id) ??
      db.one<PresenceRow>("SELECT * FROM member_presence WHERE handle_key = ?", handleKey);

    if (saved && Date.parse(saved.presence_at) > ms) {
      return {
        id: saved.member_id,
        handle: saved.handle,
        shard: saved.shard,
        location: saved.location,
        presence_at: saved.presence_at,
      };
    }

    const item: SavedPresence = {
      id: member.id,
      handle: member.handle,
      shard: shard || saved?.shard || "",
      location: location || saved?.location || "",
      presence_at: new Date(ms).toISOString(),
    };

    if (saved && saved.member_id !== member.id) {
      db.run("DELETE FROM member_presence WHERE member_id = ?", saved.member_id);
    }

    db.run(
      `INSERT INTO member_presence (member_id, handle, handle_key, shard, location, presence_at)
       VALUES (?, ?, ?, ?, ?, ?)
       ON CONFLICT(member_id) DO UPDATE SET
         handle = excluded.handle,
         handle_key = excluded.handle_key,
         shard = excluded.shard,
         location = excluded.location,
         presence_at = excluded.presence_at`,
      item.id,
      item.handle,
      handleKey,
      item.shard,
      item.location,
      item.presence_at
    );

    return item;
  });
}
