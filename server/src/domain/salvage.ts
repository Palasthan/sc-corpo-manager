import { jsonDigest } from "../crypto";
import type { DbContext } from "../db/helpers";
import { conflict, forbidden, notFound, unprocessable } from "../errors";
import { SALVAGE_GAIN_PREFIX, type Expense } from "./expenses";
import { listMembers, type PublicMember } from "./members";
import { formatDateParis, isGenericId, normalizeKey } from "./text";

export const SALVAGE_OPEN = new Set([
  "En vol",
  "En cours de raffinage",
  "Prêt pour vente",
  "Vente incomplète",
]);
export const SALVAGE_CLOSED = "Clôturé";

const YIELD_PCT = new Map<string, number>([
  ["Construction Rubble", 30],
  ["Construction Pieces", 20],
  ["Construction Salvage", 15],
]);

export interface SalvageSession {
  id: string;
  date: string;
  crew: string[];
  crew_ids: Record<string, string>;
  rmc_scu: number;
  cm_scu: number;
  cm_type: string;
  price_rmc: number;
  price_cm: number;
  costs: number;
  status: string;
  refinery_location: string;
  seller: string;
  created_at: string;
  closed_at?: string;
  closed_by?: string;
  revision: string;
}

interface SalvageRow {
  [key: string]: string | number | null | ArrayBuffer;
  id: string;
  date: string;
  crew_json: string;
  crew_ids_json: string;
  rmc_scu: number;
  cm_scu: number;
  cm_type: string;
  price_rmc: number;
  price_cm: number;
  costs: number;
  status: string;
  refinery_location: string;
  seller: string;
  created_at: string;
  closed_at: string | null;
  closed_by: string | null;
  tricount_entry_json: string | null;
}

export function normalizeSalvageStatus(status: unknown): string {
  return status === "En cours" ? "En vol" : typeof status === "string" ? status : "";
}

function rowToCanonicalObject(row: SalvageRow): Record<string, unknown> {
  const crew = JSON.parse(row.crew_json || "[]") as string[];
  const crewIds = JSON.parse(row.crew_ids_json || "{}") as Record<string, string>;
  const obj: Record<string, unknown> = {
    date: row.date,
    crew,
    crew_ids: crewIds,
    rmc_scu: row.rmc_scu,
    cm_scu: row.cm_scu,
    cm_type: row.cm_type,
    price_rmc: row.price_rmc,
    price_cm: row.price_cm,
    costs: row.costs,
    status: row.status,
    refinery_location: row.refinery_location,
    seller: row.seller,
    created_at: row.created_at,
  };
  if (row.closed_at !== null) obj.closed_at = row.closed_at;
  if (row.closed_by !== null) obj.closed_by = row.closed_by;
  return obj;
}

function rowToSession(row: SalvageRow): SalvageSession {
  const canonical = rowToCanonicalObject(row);
  const revision = jsonDigest(canonical);
  return {
    id: row.id,
    date: row.date,
    crew: canonical.crew as string[],
    crew_ids: canonical.crew_ids as Record<string, string>,
    rmc_scu: row.rmc_scu,
    cm_scu: row.cm_scu,
    cm_type: row.cm_type,
    price_rmc: row.price_rmc,
    price_cm: row.price_cm,
    costs: row.costs,
    status: row.status,
    refinery_location: row.refinery_location,
    seller: row.seller,
    created_at: row.created_at,
    ...(row.closed_at ? { closed_at: row.closed_at } : {}),
    ...(row.closed_by ? { closed_by: row.closed_by } : {}),
    revision,
  };
}

interface ResolvedCrewMember {
  id: string;
  handle: string;
  member: PublicMember | undefined;
}

function resolveCrew(
  crew: string[],
  crewIds: Record<string, string>,
  members: PublicMember[]
): ResolvedCrewMember[] {
  const result: ResolvedCrewMember[] = [];
  for (const handle of crew) {
    if (typeof handle !== "string" || !handle.trim()) continue;
    const saved =
      Object.prototype.hasOwnProperty.call(crewIds, handle) && typeof crewIds[handle] === "string"
        ? crewIds[handle]
        : null;
    const member = members.find(candidate => candidate.id === saved);
    const guest = /^[a-zA-Z0-9_.-]{1,64}$/.test(handle.trim())
      ? "guest:" + handle.trim().toLowerCase()
      : null;
    const id = member?.id || (saved?.startsWith("guest:") ? guest : saved) || guest;
    if (typeof id === "string") {
      result.push({ id, handle, member });
    }
  }
  return result;
}

function validateCrewIdsMapping(
  crew: string[],
  mapping: unknown,
  oldCrewIds: Record<string, string> | undefined,
  members: PublicMember[]
): Record<string, string> {
  if (mapping === undefined) mapping = {};
  if (!mapping || typeof mapping !== "object" || Array.isArray(mapping)) {
    throw unprocessable("Identifiants d’équipage invalides.");
  }
  const directory = new Map(members.map((m) => [m.id, m]));
  const entries = Object.entries(mapping as Record<string, unknown>);
  const invalid = entries.some(([handle, participant]) => {
    if (!crew.includes(handle) || typeof participant !== "string") return true;
    if (
      oldCrewIds &&
      Object.prototype.hasOwnProperty.call(oldCrewIds, handle) &&
      oldCrewIds[handle] === participant
    ) {
      return false;
    }
    if (participant === "guest:" + handle.toLowerCase()) {
      return !/^[a-zA-Z0-9_.-]{1,64}$/.test(handle);
    }
    return (
      normalizeKey(directory.get(participant)?.handle) !== normalizeKey(handle) ||
      !normalizeKey(handle)
    );
  });
  if (invalid) {
    throw unprocessable("Identifiants d’équipage invalides.");
  }
  // Accept older clients sending just a list of names, but resolve each name
  // once at write time. Keep existing identities through renames and edits.
  const result = new Map<string, string>(entries as [string, string][]);
  const byKey = new Map(members.map(m => [normalizeKey(m.handle), m.id]));
  for (const handle of crew) {
    if (result.has(handle)) continue;
    const saved = oldCrewIds && Object.hasOwn(oldCrewIds, handle) ? oldCrewIds[handle] : undefined;
    const id = saved || byKey.get(normalizeKey(handle)) || "guest:" + normalizeKey(handle);
    result.set(handle, id);
  }
  return Object.fromEntries(result);
}

function canManageSalvage(member: PublicMember, crew: ResolvedCrewMember[]): boolean {
  return (
    member.role === "admin" ||
    member.role === "moderator" ||
    crew.some((person) => person.member && person.id === member.id)
  );
}

export function listSalvageSessions(db: DbContext): SalvageSession[] {
  return db.all<SalvageRow>("SELECT * FROM salvage_sessions").map(rowToSession);
}

export function createSalvageSession(
  db: DbContext,
  member: PublicMember,
  body: Record<string, unknown>
): { created: boolean; session: SalvageSession } {
  const id = body.id ? String(body.id) : "id_" + crypto.randomUUID();
  if (!isGenericId(id)) {
    throw unprocessable("Session de salvage invalide.");
  }

  return db.transaction(() => {
    const previous = db.one<SalvageRow>("SELECT * FROM salvage_sessions WHERE id = ?", id);
    if (previous) {
      return { created: false, session: rowToSession(previous) };
    }

    const status =
      body.status === undefined ? "En vol" : normalizeSalvageStatus(body.status);
    if (!SALVAGE_OPEN.has(status)) {
      throw unprocessable("Utilise la confirmation pour clôturer une session de salvage.");
    }

    const crew = Array.isArray(body.crew)
      ? body.crew.filter((x): x is string => typeof x === "string")
      : [];
    const members = listMembers(db);
    const crewIds = validateCrewIdsMapping(crew, body.crew_ids, undefined, members);

    const cmType = typeof body.cm_type === "string" ? body.cm_type : "Construction Rubble";
    const row: SalvageRow = {
      id,
      date: typeof body.date === "string" ? body.date : new Date().toISOString().slice(0, 10),
      crew_json: JSON.stringify(crew),
      crew_ids_json: JSON.stringify(crewIds),
      rmc_scu: typeof body.rmc_scu === "number" ? body.rmc_scu : 0,
      cm_scu: typeof body.cm_scu === "number" ? body.cm_scu : 0,
      cm_type: cmType,
      price_rmc: typeof body.price_rmc === "number" ? body.price_rmc : 0,
      price_cm: typeof body.price_cm === "number" ? body.price_cm : 0,
      costs: typeof body.costs === "number" ? body.costs : 0,
      status,
      refinery_location: typeof body.refinery_location === "string" ? body.refinery_location : "",
      seller: typeof body.seller === "string" ? body.seller : "",
      created_at:
        typeof body.created_at === "string" ? body.created_at : new Date().toISOString(),
      closed_at: null,
      closed_by: null,
      tricount_entry_json: null,
    };

    db.run(
      `INSERT INTO salvage_sessions
         (id, date, crew_json, crew_ids_json, rmc_scu, cm_scu, cm_type, price_rmc, price_cm, costs, status, refinery_location, seller, created_at, closed_at, closed_by, tricount_entry_json)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, NULL, NULL, NULL)`,
      row.id,
      row.date,
      row.crew_json,
      row.crew_ids_json,
      row.rmc_scu,
      row.cm_scu,
      row.cm_type,
      row.price_rmc,
      row.price_cm,
      row.costs,
      row.status,
      row.refinery_location,
      row.seller,
      row.created_at
    );

    return { created: true, session: rowToSession(row) };
  });
}

export function patchSalvageSession(
  db: DbContext,
  member: PublicMember,
  id: string,
  body: Record<string, unknown>
): SalvageSession {
  if (!isGenericId(id)) {
    throw unprocessable("Session de salvage invalide.");
  }

  return db.transaction(() => {
    const previous = db.one<SalvageRow>("SELECT * FROM salvage_sessions WHERE id = ?", id);
    if (!previous) {
      throw notFound("Session de salvage introuvable.");
    }
    if (previous.status === SALVAGE_CLOSED) {
      throw conflict("salvage_closed", "Cette session de salvage est clôturée.");
    }

    const oldCrew = JSON.parse(previous.crew_json || "[]") as string[];
    const oldCrewIds = JSON.parse(previous.crew_ids_json || "{}") as Record<string, string>;

    const nextCrew =
      body.crew !== undefined
        ? Array.isArray(body.crew)
          ? body.crew.filter((x): x is string => typeof x === "string")
          : (() => {
              throw unprocessable("Équipage invalide.");
            })()
        : oldCrew;

    const nextStatus =
      body.status !== undefined
        ? normalizeSalvageStatus(body.status)
        : normalizeSalvageStatus(previous.status);
    if (!SALVAGE_OPEN.has(nextStatus)) {
      throw unprocessable("Utilise la confirmation pour clôturer une session de salvage.");
    }

    const members = listMembers(db);
    if (!canManageSalvage(member, resolveCrew(oldCrew, oldCrewIds, members))) {
      throw forbidden(
        "Seul un membre de cet équipage ou un modérateur peut modifier cette session."
      );
    }

    const nextCrewIds = validateCrewIdsMapping(nextCrew, body.crew_ids, oldCrewIds, members);

    const updated: SalvageRow = {
      ...previous,
      date: typeof body.date === "string" ? body.date : previous.date,
      crew_json: JSON.stringify(nextCrew),
      crew_ids_json: JSON.stringify(nextCrewIds),
      rmc_scu: typeof body.rmc_scu === "number" ? body.rmc_scu : previous.rmc_scu,
      cm_scu: typeof body.cm_scu === "number" ? body.cm_scu : previous.cm_scu,
      cm_type: typeof body.cm_type === "string" ? body.cm_type : previous.cm_type,
      price_rmc: typeof body.price_rmc === "number" ? body.price_rmc : previous.price_rmc,
      price_cm: typeof body.price_cm === "number" ? body.price_cm : previous.price_cm,
      costs: typeof body.costs === "number" ? body.costs : previous.costs,
      status: nextStatus,
      refinery_location:
        typeof body.refinery_location === "string"
          ? body.refinery_location
          : previous.refinery_location,
      seller: typeof body.seller === "string" ? body.seller : previous.seller,
      // Always preserve original created_at.
      created_at: previous.created_at,
    };

    db.run(
      `UPDATE salvage_sessions
       SET date = ?, crew_json = ?, crew_ids_json = ?, rmc_scu = ?, cm_scu = ?, cm_type = ?,
           price_rmc = ?, price_cm = ?, costs = ?, status = ?, refinery_location = ?, seller = ?
       WHERE id = ?`,
      updated.date,
      updated.crew_json,
      updated.crew_ids_json,
      updated.rmc_scu,
      updated.cm_scu,
      updated.cm_type,
      updated.price_rmc,
      updated.price_cm,
      updated.costs,
      updated.status,
      updated.refinery_location,
      updated.seller,
      id
    );

    return rowToSession(updated);
  });
}

export function closeSalvageSession(
  db: DbContext,
  member: PublicMember,
  id: string,
  body: Record<string, unknown>
): { closedNow: boolean; session: SalvageSession; tricountEntry?: Expense } {
  if (!isGenericId(id)) {
    throw unprocessable("Session de salvage invalide.");
  }

  return db.transaction(() => {
    const previous = db.one<SalvageRow>("SELECT * FROM salvage_sessions WHERE id = ?", id);
    if (!previous) {
      throw notFound("Cette session de salvage n’existe plus.");
    }

    const oldCrew = JSON.parse(previous.crew_json || "[]") as string[];
    const oldCrewIds = JSON.parse(previous.crew_ids_json || "{}") as Record<string, string>;
    const members = listMembers(db);
    const participants = resolveCrew(oldCrew, oldCrewIds, members);
    const crew = [...new Map(participants.map((p) => [p.id, p])).values()];

    if (!canManageSalvage(member, crew)) {
      throw forbidden(
        "Seul un membre de cet équipage ou un modérateur peut clôturer la session."
      );
    }

    if (previous.status === SALVAGE_CLOSED) {
      if (previous.tricount_entry_json) {
        return { closedNow: false, session: rowToSession(previous) };
      }
      throw conflict("salvage_closed", "Cette session de salvage est clôturée.");
    }

    if (!SALVAGE_OPEN.has(normalizeSalvageStatus(previous.status))) {
      throw unprocessable("Le statut de cette session est invalide.");
    }

    const currentRevision = rowToSession(previous).revision;
    if (body.revision !== currentRevision) {
      throw conflict(
        "salvage_conflict",
        "La session a changé. Vérifie la fiche avant de confirmer à nouveau."
      );
    }

    const seller = crew.find((person) => person.member && person.id === body.sellerId);
    if (!seller) {
      throw unprocessable("Choisis un vendeur membre de l’équipage.");
    }
    if (!Array.isArray(oldCrew) || participants.length !== oldCrew.length) {
      throw unprocessable("Corrige les pseudos d’équipage avant de clôturer.");
    }

    const cargo = [
      previous.rmc_scu,
      previous.cm_scu,
      previous.price_rmc,
      previous.price_cm,
      previous.costs,
    ];
    const yieldPct = YIELD_PCT.get(previous.cm_type || "Construction Rubble");
    if (yieldPct === undefined) {
      throw unprocessable("Type de matériau invalide.");
    }

    const amount = Math.round(
      previous.rmc_scu * previous.price_rmc +
        (Math.round(previous.cm_scu * yieldPct) / 100) * previous.price_cm -
        previous.costs
    );
    if (
      !cargo.every((v) => Number.isFinite(v) && v >= 0) ||
      !Number.isSafeInteger(amount) ||
      amount <= 0
    ) {
      throw unprocessable(
        "Le bénéfice net doit être positif et représentable en aUEC entiers."
      );
    }

    const declared = new Date(previous.created_at);
    const day = previous.created_at.slice(0, 10);
    const calendar = new Date(day + "T00:00:00Z");
    if (
      !Number.isFinite(declared.getTime()) ||
      !/^\d{4}-\d{2}-\d{2}(?:$|T)/.test(previous.created_at) ||
      !Number.isFinite(calendar.getTime()) ||
      calendar.toISOString().slice(0, 10) !== day
    ) {
      throw unprocessable("La date d’enregistrement de cette session est invalide.");
    }

    const gainId = SALVAGE_GAIN_PREFIX + jsonDigest(previous.id);
    const collision = db.one<{ id: string }>("SELECT id FROM expenses WHERE id = ?", gainId);
    if (collision) {
      throw conflict("salvage_conflict", "L’identifiant Tricount de cette session est déjà utilisé.");
    }

    const closedAt = new Date().toISOString();
    const guestNames = Object.fromEntries(
      crew
        .filter((person) => person.id.startsWith("guest:"))
        .map((person) => [person.id, person.handle])
    );

    const tricountEntry: Expense = {
      id: gainId,
      label: "Session salvage du " + formatDateParis(declared),
      type: "gain",
      amount,
      payer_id: seller.id,
      created_at: closedAt,
      participant_ids: crew.map((person) => person.id),
      ...(Object.keys(guestNames).length > 0 ? { guest_names: guestNames } : {}),
    };

    const closedRow: SalvageRow = {
      ...previous,
      status: SALVAGE_CLOSED,
      seller: seller.handle,
      closed_at: closedAt,
      closed_by: member.id,
      tricount_entry_json: JSON.stringify(tricountEntry),
    };

    db.run(
      `UPDATE salvage_sessions
       SET status = ?, seller = ?, closed_at = ?, closed_by = ?, tricount_entry_json = ?
       WHERE id = ?`,
      closedRow.status,
      closedRow.seller,
      closedRow.closed_at,
      closedRow.closed_by,
      closedRow.tricount_entry_json,
      id
    );

    return { closedNow: true, session: rowToSession(closedRow), tricountEntry };
  });
}

export function deleteSalvageSession(db: DbContext, member: PublicMember, id: string): void {
  if (!isGenericId(id)) {
    throw unprocessable("Identifiant invalide.");
  }

  db.transaction(() => {
    const previous = db.one<SalvageRow>("SELECT * FROM salvage_sessions WHERE id = ?", id);
    if (!previous) return;
    if (previous.status === SALVAGE_CLOSED) {
      throw conflict("salvage_closed", "Cette session de salvage est clôturée.");
    }
    const oldCrew = JSON.parse(previous.crew_json || "[]") as string[];
    const oldCrewIds = JSON.parse(previous.crew_ids_json || "{}") as Record<string, string>;
    if (!canManageSalvage(member, resolveCrew(oldCrew, oldCrewIds, listMembers(db)))) {
      throw forbidden(
        "Seul un membre de cet équipage ou un modérateur peut supprimer cette session."
      );
    }
    db.run("DELETE FROM salvage_sessions WHERE id = ?", id);
  });
}
