import type { PublicMember } from "./members";
import type { DbContext } from "../db/helpers";
import { forbidden, notFound, unprocessable } from "../errors";
import { isGenericId } from "./text";

export type RefineryStatus = "running" | "done";

export interface RefineryJob {
  id: string;
  ore_uuid: string;
  ore_name: string;
  refined_name: string;
  scu: number;
  deposited_at: string;
  min_per_scu: number;
  yield_pct: number;
  location: string;
  status: RefineryStatus;
  owner?: string;
  owner_id: string | null;
  created_at: string;
}

interface RefineryRow {
  [key: string]: string | number | null | ArrayBuffer;
  id: string;
  ore_uuid: string;
  ore_name: string;
  refined_name: string;
  scu: number;
  deposited_at: string;
  min_per_scu: number;
  yield_pct: number;
  location: string;
  status: string;
  owner: string | null;
  owner_id: string | null;
  created_at: string;
}

function rowToJob(row: RefineryRow): RefineryJob {
  const job: RefineryJob = {
    id: row.id,
    owner_id: row.owner_id,
    ore_uuid: row.ore_uuid,
    ore_name: row.ore_name,
    refined_name: row.refined_name,
    scu: row.scu,
    deposited_at: row.deposited_at,
    min_per_scu: row.min_per_scu,
    yield_pct: row.yield_pct,
    location: row.location,
    status: row.status === "done" ? "done" : "running",
    created_at: row.created_at,
  };
  if (typeof row.current_owner === "string") job.owner = row.current_owner;
  else if (row.owner !== null) job.owner = row.owner;
  return job;
}

function canManageRefineryJob(member: PublicMember, row: RefineryRow): boolean {
  if (member.role === "admin" || member.role === "moderator") {
    return true;
  }
  return row.owner_id !== null && row.owner_id === member.id;
}

export function listRefineryJobs(db: DbContext): RefineryJob[] {
  return db.all<RefineryRow>(`SELECT r.*, m.handle AS current_owner FROM refinery_jobs r
    LEFT JOIN members m ON m.id = r.owner_id`).map(rowToJob);
}

export function createRefineryJob(
  db: DbContext,
  member: PublicMember,
  body: Record<string, unknown>
): { created: boolean; job: RefineryJob } {
  const id = body.id ? String(body.id) : "id_" + crypto.randomUUID();
  if (!isGenericId(id)) {
    throw unprocessable("Identifiant invalide.");
  }

  return db.transaction(() => {
    const existing = db.one<RefineryRow>("SELECT * FROM refinery_jobs WHERE id = ?", id);
    if (existing) {
      if (existing.owner_id !== member.id) {
        throw forbidden("Cet identifiant de dépôt appartient à un autre membre.");
      }
      return { created: false, job: rowToJob(existing) };
    }

    if (
      typeof body.ore_uuid !== "string" ||
      typeof body.ore_name !== "string" ||
      typeof body.refined_name !== "string" ||
      typeof body.scu !== "number" ||
      !Number.isFinite(body.scu) ||
      typeof body.deposited_at !== "string" ||
      typeof body.min_per_scu !== "number" ||
      !Number.isFinite(body.min_per_scu) ||
      typeof body.yield_pct !== "number" ||
      !Number.isFinite(body.yield_pct)
    ) {
      throw unprocessable("Dépôt de fonderie invalide.");
    }

    const status: RefineryStatus = body.status === "done" ? "done" : "running";
    const location = typeof body.location === "string" ? body.location : "";
    const createdAt =
      typeof body.created_at === "string" ? body.created_at : new Date().toISOString();

    db.run(
      `INSERT INTO refinery_jobs
         (id, ore_uuid, ore_name, refined_name, scu, deposited_at, min_per_scu, yield_pct, location, status, owner, owner_id, created_at)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
      id,
      body.ore_uuid,
      body.ore_name,
      body.refined_name,
      body.scu,
      body.deposited_at,
      body.min_per_scu,
      body.yield_pct,
      location,
      status,
      member.handle,
      member.id,
      createdAt
    );

    const saved = db.one<RefineryRow>("SELECT * FROM refinery_jobs WHERE id = ?", id)!;
    return { created: true, job: rowToJob(saved) };
  });
}

export function updateRefineryStatus(
  db: DbContext,
  member: PublicMember,
  id: string,
  status: unknown
): RefineryJob {
  if (!isGenericId(id) || (status !== "running" && status !== "done")) {
    throw unprocessable("Statut de fonderie invalide.");
  }

  return db.transaction(() => {
    const existing = db.one<RefineryRow>("SELECT * FROM refinery_jobs WHERE id = ?", id);
    if (!existing) {
      throw notFound("Dépôt de fonderie introuvable.");
    }
    if (!canManageRefineryJob(member, existing)) {
      throw forbidden("Seul le propriétaire de ce dépôt ou un modérateur peut modifier son statut.");
    }
    db.run("UPDATE refinery_jobs SET status = ? WHERE id = ?", status, id);
    return rowToJob({ ...existing, status });
  });
}

export function deleteRefineryJob(db: DbContext, member: PublicMember, id: string): void {
  if (!isGenericId(id)) {
    throw unprocessable("Identifiant invalide.");
  }
  db.transaction(() => {
    const existing = db.one<RefineryRow>("SELECT * FROM refinery_jobs WHERE id = ?", id);
    if (!existing) return;
    if (!canManageRefineryJob(member, existing)) {
      throw forbidden("Seul le propriétaire de ce dépôt ou un modérateur peut supprimer ce dépôt.");
    }
    db.run("DELETE FROM refinery_jobs WHERE id = ?", id);
  });
}
