import { memberTokenHash } from "../auth";
import { sha256Hex } from "../crypto";
import type { DbContext } from "../db/helpers";
import { conflict, forbidden, notFound, unprocessable } from "../errors";
import { cleanText, normalizeKey } from "./text";

export type MemberStatus = "active" | "away" | "inactive";
export type MemberRole = "member" | "moderator" | "admin";

export interface PublicMember {
  id: string;
  handle: string;
  display_name: string;
  rank: string;
  role: MemberRole;
  status: MemberStatus;
  joined_at: string;
  notes: string;
  created_at: string;
  shard?: string;
  location?: string;
  system_name?: string;
  parent_name?: string;
  location_name?: string;
  presence_at?: string;
  telemetry?: boolean;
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
  role: string;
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
const VALID_ROLES = new Set<MemberRole>(["member", "moderator", "admin"]);

function sanitizeStatus(status: unknown): MemberStatus {
  return typeof status === "string" && VALID_STATUSES.has(status as MemberStatus)
    ? (status as MemberStatus)
    : "active";
}

function sanitizeRole(role: unknown): MemberRole {
  return typeof role === "string" && VALID_ROLES.has(role as MemberRole)
    ? (role as MemberRole)
    : "member";
}

export function parseMemberRole(value: unknown): MemberRole {
  if (typeof value !== "string" || !VALID_ROLES.has(value as MemberRole)) {
    throw unprocessable("Rôle invalide (member, moderator ou admin attendu).");
  }
  return value as MemberRole;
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
    role: sanitizeRole(saved?.role),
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

type PresenceV2 = {
  telemetry: number;
  member_id: string;
  handle_key: string;
  shard: string;
  system_name: string;
  parent_name: string;
  location_name: string;
  presence_at: string;
};

export function listMembers(db: DbContext, useV2 = false): PublicMember[] {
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

  const byId = new Map<string, PresenceV2>();
  const byHandle = new Map<string, PresenceV2>();
  if (useV2) {
    for (const row of db.all<PresenceV2>("SELECT * FROM member_presence_v2")) {
      byId.set(row.member_id, row);
      byHandle.set(row.handle_key, row);
    }
  }

  return [...items.values()].map((profile) => {
    const key = normalizeKey(profile.handle);
    const p = presenceById.get(profile.id) ?? presenceByHandle.get(key);
    const v2 = byId.get(profile.id) ?? byHandle.get(key);
    const legacyTime = p ? Date.parse(p.presence_at) : NaN;
    if (v2 && (!Number.isFinite(legacyTime) || Date.parse(v2.presence_at) >= legacyTime)) {
      return {
        ...profile,
        shard: v2.shard || p?.shard || "",
        system_name: v2.system_name,
        parent_name: v2.parent_name,
        location_name: v2.location_name,
        ...(!v2.system_name && !v2.parent_name && !v2.location_name && p ? { location: p.location } : {}),
        presence_at: v2.presence_at,
        telemetry: v2.telemetry === 1,
      };
    }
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
      `INSERT INTO members (id, handle, handle_key, display_name, rank, role, status, joined_at, notes, created_at)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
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
      updated.role,
      updated.status,
      updated.joined_at,
      updated.notes,
      updated.created_at
    );
  });

  return updated;
}

function findKnownMember(
  db: DbContext,
  target: { id?: string; handle?: string }
): PublicMember | null {
  if (target.id) {
    const targetId = target.id.trim();
    if (!targetId) return null;
    const saved = db.one<MemberRow>("SELECT * FROM members WHERE id = ?", targetId);
    if (saved) return toPublicMember(saved.id, saved.handle, saved);
    const legacy = db.one<LegacyUserRow>("SELECT * FROM legacy_users WHERE id = ?", targetId);
    if (legacy) return resolveMemberByHandle(db, legacy.username);
    const all = listMembers(db, false);
    return all.find((m) => m.id === targetId) ?? null;
  }
  if (target.handle) {
    const key = normalizeKey(target.handle);
    if (!key) return null;
    const saved = db.one<MemberRow>("SELECT * FROM members WHERE handle_key = ?", key);
    if (saved) return toPublicMember(saved.id, saved.handle, saved);
    const legacy = db.one<LegacyUserRow>("SELECT * FROM legacy_users WHERE handle_key = ?", key);
    if (legacy) return toPublicMember(legacy.id, legacy.username, null, legacy.display_name);
    const token = db.one<{ handle: string }>(
      "SELECT handle FROM member_tokens WHERE lower(trim(handle)) = ? AND revoked_at IS NULL LIMIT 1",
      key
    );
    if (token) return resolveMemberByHandle(db, token.handle);
    // Allow pre-assigning a role to an explicit handle via admin endpoint.
    return resolveMemberByHandle(db, target.handle.trim());
  }
  return null;
}

export function setMemberRole(
  db: DbContext,
  target: { id?: string; handle?: string },
  nextRole: MemberRole,
  options?: { allowAdminChanges?: boolean }
): PublicMember {
  const existing = findKnownMember(db, target);
  if (!existing) {
    throw notFound("Membre introuvable.");
  }
  if (!options?.allowAdminChanges) {
    if (existing.role === "admin") {
      throw forbidden("Impossible de modifier le rôle d’un administrateur.");
    }
    if (nextRole === "admin") {
      throw forbidden("Seule la clé d’administration serveur peut attribuer le rôle admin.");
    }
  }

  const updated: PublicMember = {
    ...existing,
    role: nextRole,
  };
  const key = normalizeKey(updated.handle);

  db.transaction(() => {
    db.run(
      `INSERT INTO members (id, handle, handle_key, display_name, rank, role, status, joined_at, notes, created_at)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
       ON CONFLICT(id) DO UPDATE SET
         role = excluded.role`,
      updated.id,
      updated.handle,
      key,
      updated.display_name,
      updated.rank,
      updated.role,
      updated.status,
      updated.joined_at,
      updated.notes,
      updated.created_at
    );
  });

  return updated;
}

export function createMemberWithToken(
  db: DbContext,
  body: Record<string, unknown>
): { member: PublicMember; token: string } {
  const handle = cleanText(body.handle, 100, true);
  if (/\s/.test(handle)) {
    throw unprocessable("Le handle ne doit pas contenir d’espaces.");
  }
  const displayName = cleanText(body.display_name ?? "", 100, false) || handle;
  const rank = cleanText(body.rank ?? "", 80, false);
  const key = normalizeKey(handle);

  const activeToken = db.one<{ handle: string }>(
    "SELECT handle FROM member_tokens WHERE lower(trim(handle)) = ? AND revoked_at IS NULL LIMIT 1",
    key
  );
  if (activeToken) {
    throw conflict("member_exists", "Ce membre possède déjà un jeton actif.");
  }

  const saved = db.one<MemberRow>("SELECT * FROM members WHERE handle_key = ?", key);
  if (saved && (saved.role === "admin" || saved.role === "moderator")) {
    throw forbidden("Impossible de créer un jeton pour un modérateur ou administrateur existant.");
  }

  const legacy = saved
    ? null
    : db.one<LegacyUserRow>("SELECT * FROM legacy_users WHERE handle_key = ?", key);
  const id = saved?.id || legacy?.id || "m_" + sha256Hex(key);

  const bytes = new Uint8Array(32);
  crypto.getRandomValues(bytes);
  const token = [...bytes].map((b) => b.toString(16).padStart(2, "0")).join("");
  const hash = memberTokenHash(token);

  const now = new Date().toISOString();
  const today = now.slice(0, 10);
  const createdMember: PublicMember = {
    id,
    handle,
    display_name: displayName,
    rank: rank || saved?.rank || "",
    role: "member",
    status: "active",
    joined_at: saved?.joined_at || today,
    notes: saved?.notes || "",
    created_at: saved?.created_at || now,
  };

  db.transaction(() => {
    db.run(
      `INSERT INTO member_tokens (token_hash, handle, created_at, revoked_at)
       VALUES (?, ?, ?, NULL)`,
      hash,
      handle,
      now
    );
    db.run(
      `INSERT INTO members (id, handle, handle_key, display_name, rank, role, status, joined_at, notes, created_at)
       VALUES (?, ?, ?, ?, ?, 'member', ?, ?, ?, ?)
       ON CONFLICT(id) DO UPDATE SET
         handle = excluded.handle,
         handle_key = excluded.handle_key,
         display_name = excluded.display_name,
         rank = excluded.rank,
         status = 'active'`,
      createdMember.id,
      createdMember.handle,
      key,
      createdMember.display_name,
      createdMember.rank,
      createdMember.status,
      createdMember.joined_at,
      createdMember.notes,
      createdMember.created_at
    );
  });

  return { member: createdMember, token };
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

  const ms = presenceTime(body);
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

function presenceTime(body: Record<string, unknown>): number {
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
  return Math.min(parsedTime, nowMs);
}

function readPlaceName(value: unknown): string {
  if (value === undefined) return "";
  if (typeof value !== "string" || value.length > 140 || /[\x00-\x1f\x7f]/.test(value)) {
    throw unprocessable("Nom de lieu invalide.");
  }
  return value.trim();
}

export type PositionUpdate = Omit<PresenceV2, "member_id" | "handle_key" | "telemetry"> & { id: string; telemetry: boolean };

export function updateMemberPresenceV2(
  db: DbContext,
  member: PublicMember,
  body: Record<string, unknown>,
  onChange?: (position: PositionUpdate) => void
): PositionUpdate {
  const shard = body.shard === undefined ? "" : body.shard;
  if (typeof shard !== "string" || shard.length > 80 || /[^A-Za-z0-9._-]/.test(shard)) {
    throw unprocessable("Shard invalide.");
  }
  const system = readPlaceName(body.system_name);
  const parent = readPlaceName(body.parent_name);
  const location = readPlaceName(body.location_name);
  const hasPosition = Boolean(system || parent || location);
  if (body.telemetry !== undefined && typeof body.telemetry !== "boolean") {
    throw unprocessable("Indicateur de télémétrie invalide.");
  }
  if (body.telemetry === true && !hasPosition) {
    throw unprocessable("Position de télémétrie manquante.");
  }
  if ((!hasPosition && !shard) || "location" in body || "location_id" in body ||
      "parent_id" in body || "system_id" in body) {
    throw unprocessable("Présence V2 invalide.");
  }
  const ms = presenceTime(body);
  const key = normalizeKey(member.handle);
  let changed = false;
  const result = db.transaction(() => {
    const saved =
      db.one<PresenceV2>("SELECT * FROM member_presence_v2 WHERE member_id = ?", member.id) ??
      db.one<PresenceV2>("SELECT * FROM member_presence_v2 WHERE handle_key = ?", key);
    // A shard-only update keeps the origin of the previous location.
    const telemetry = hasPosition ? body.telemetry === true : saved?.telemetry === 1;
    const identical = saved && saved.member_id === member.id && (saved.telemetry === 1) === telemetry &&
      (!shard || shard === saved.shard) &&
      (!hasPosition || (system === saved.system_name && parent === saved.parent_name &&
        location === saved.location_name));
    // An older client can have moved the pilot since the last V2 snapshot.
    // In that case returning to the same V2 location is a real change.
    const legacy = identical && db.one<{ presence_at: string }>(
      "SELECT presence_at FROM member_presence WHERE member_id = ? OR handle_key = ? ORDER BY presence_at DESC LIMIT 1",
      member.id, key
    );
    const unchanged = identical && (!legacy || Date.parse(legacy.presence_at) <= Date.parse(saved.presence_at)
      || Date.parse(legacy.presence_at) > ms);
    if (saved && (Date.parse(saved.presence_at) > ms || unchanged)) {
      return {
        id: saved.member_id,
        shard: saved.shard,
        telemetry: saved.telemetry === 1,
        system_name: saved.system_name,
        parent_name: saved.parent_name,
        location_name: saved.location_name,
        presence_at: saved.presence_at,
      };
    }
    // A position is one snapshot. A system-only update clears the previous station.
    const item = {
      id: member.id,
      shard: shard || saved?.shard || "",
      telemetry,
      system_name: hasPosition ? system : (saved?.system_name ?? ""),
      parent_name: hasPosition ? parent : (saved?.parent_name ?? ""),
      location_name: hasPosition ? location : (saved?.location_name ?? ""),
      presence_at: new Date(ms).toISOString(),
    };
    if (saved && saved.member_id !== member.id) {
      db.run("DELETE FROM member_presence_v2 WHERE member_id = ?", saved.member_id);
    }
    db.run(
      `INSERT INTO member_presence_v2 (member_id, handle_key, shard, system_name, parent_name, location_name, presence_at, telemetry)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?)
       ON CONFLICT(member_id) DO UPDATE SET
         handle_key = excluded.handle_key,
         shard = excluded.shard,
         system_name = excluded.system_name,
         parent_name = excluded.parent_name,
         location_name = excluded.location_name,
         telemetry = excluded.telemetry,
         presence_at = excluded.presence_at`,
      item.id, key, item.shard, item.system_name, item.parent_name, item.location_name, item.presence_at, Number(item.telemetry)
    );
    changed = true;
    return item;
  });
  if (changed) onChange?.(result);
  return result;
}
