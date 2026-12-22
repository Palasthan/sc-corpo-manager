import type { DbContext } from "../db/helpers";
import { conflict, forbidden, unprocessable } from "../errors";
import type { PublicMember } from "./members";
import { isUuid } from "./text";

export interface ComponentLot {
  id: string;
  item_uuid: string;
  name: string;
  classification: string | null;
  size: number | null;
  grade: string | null;
  class: string | null;
  location: string;
  owner_id: string;
  owner: string;
  revision: number;
}

export interface ComponentDepositResult {
  id: string | null;
  ok: boolean;
  item?: ComponentLot | null;
  removedId?: string;
  error?: string;
}

interface ComponentRow {
  [key: string]: string | number | null | ArrayBuffer;
  id: string;
  owner_id: string;
  owner: string;
  item_uuid: string;
  name: string;
  classification: string | null;
  size: number | null;
  grade: string | null;
  item_class: string | null;
  location: string;
  revision: number;
  deleted: number;
}

interface ValidatedComponentFields {
  item_uuid: string;
  name: string;
  classification: string | null;
  size: number | null;
  grade: string | null;
  item_class: string | null;
  location: string;
}

function rowToComponent(row: ComponentRow): ComponentLot {
  return {
    id: row.id,
    item_uuid: row.item_uuid,
    name: row.name,
    classification: row.classification,
    size: row.size,
    grade: row.grade,
    class: row.item_class,
    location: row.location,
    owner_id: row.owner_id,
    owner: typeof row.current_owner === "string" ? row.current_owner : row.owner,
    revision: row.revision,
  };
}

function validateComponentFields(data: unknown): ValidatedComponentFields | null {
  if (!data || typeof data !== "object" || Array.isArray(data)) return null;
  const raw = data as Record<string, unknown>;
  const {
    item_uuid,
    name,
    classification = null,
    size = null,
    grade = null,
    class: itemClass = null,
    location,
  } = raw;
  const nonEmpty = (v: unknown): v is string => typeof v === "string" && v.trim().length > 0;
  if (
    !isUuid(item_uuid) ||
    !nonEmpty(name) ||
    !nonEmpty(location) ||
    (size !== null &&
      (typeof size !== "number" || !Number.isSafeInteger(size) || size < 0 || size > 0xffffffff)) ||
    [classification, grade, itemClass].some((v) => v !== null && !nonEmpty(v))
  ) {
    return null;
  }
  return {
    item_uuid,
    name: name.trim(),
    classification: typeof classification === "string" ? classification.trim() : null,
    size: size as number | null,
    grade: typeof grade === "string" ? grade.trim() : null,
    item_class: typeof itemClass === "string" ? itemClass.trim() : null,
    location: location.trim(),
  };
}

export function listComponentStock(db: DbContext): ComponentLot[] {
  return db
    .all<ComponentRow>(`SELECT s.*, m.handle AS current_owner FROM component_stock s
      LEFT JOIN members m ON m.id = s.owner_id WHERE s.deleted = 0`)
    .map(rowToComponent);
}

export function depositComponentStock(
  db: DbContext,
  member: PublicMember,
  deposits: unknown
): ComponentDepositResult[] {
  if (!Array.isArray(deposits) || deposits.length === 0) {
    throw unprocessable("Liste de dépôts invalide.");
  }

  return db.transaction(() =>
    deposits.map((entry): ComponentDepositResult => {
      const req = (entry && typeof entry === "object" ? entry : {}) as Record<string, unknown>;
      const { id, data } = req;
      if (
        typeof id !== "string" ||
        !/^cmp_[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/.test(id)
      ) {
        return {
          id: typeof id === "string" ? id : null,
          ok: false,
          error: "Identifiant de dépôt invalide.",
        };
      }

      const previous = db.one<ComponentRow>("SELECT * FROM component_stock WHERE id = ?", id);
      if (previous) {
        if (previous.owner_id !== member.id) {
          return { id, ok: false, error: "Accès refusé." };
        }
        return previous.deleted !== 0
          ? { id, ok: true, item: null, removedId: id }
          : { id, ok: true, item: rowToComponent(previous) };
      }

      const fields = validateComponentFields(data);
      if (!fields) {
        return { id, ok: false, error: "Vérifie le composant et le lieu de stockage." };
      }

      db.run(
        `INSERT INTO component_stock
           (id, owner_id, owner, item_uuid, name, classification, size, grade, item_class, location, revision, deleted)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 1, 0)`,
        id,
        member.id,
        member.handle,
        fields.item_uuid,
        fields.name,
        fields.classification,
        fields.size,
        fields.grade,
        fields.item_class,
        fields.location
      );

      const saved = db.one<ComponentRow>("SELECT * FROM component_stock WHERE id = ?", id)!;
      return { id, ok: true, item: rowToComponent(saved) };
    })
  );
}

export function editComponentStock(
  db: DbContext,
  member: PublicMember,
  id: string,
  body: Record<string, unknown>
): ComponentLot {
  return db.transaction(() => {
    const row = db.one<ComponentRow>("SELECT * FROM component_stock WHERE id = ?", id);
    if (!row || row.owner_id !== member.id) {
      throw forbidden();
    }
    if (row.deleted !== 0 || row.revision !== body.expectedRevision) {
      throw conflict("component_stock_changed", "Le composant a changé.");
    }
    const fields = validateComponentFields(body.data);
    if (!fields) {
      throw unprocessable("Composant ou lieu invalide.", "component_stock_invalid");
    }

    const nextRevision = row.revision + 1;
    db.run(
      `UPDATE component_stock
       SET owner = ?, item_uuid = ?, name = ?, classification = ?, size = ?, grade = ?,
           item_class = ?, location = ?, revision = ?
       WHERE id = ?`,
      member.handle,
      fields.item_uuid,
      fields.name,
      fields.classification,
      fields.size,
      fields.grade,
      fields.item_class,
      fields.location,
      nextRevision,
      id
    );

    const saved = db.one<ComponentRow>("SELECT * FROM component_stock WHERE id = ?", id)!;
    return rowToComponent(saved);
  });
}

export function deleteComponentStock(
  db: DbContext,
  member: PublicMember,
  id: string,
  expectedRevision: number | undefined
): { removedId: string } {
  return db.transaction(() => {
    const row = db.one<ComponentRow>("SELECT * FROM component_stock WHERE id = ?", id);
    if (!row || row.owner_id !== member.id) {
      throw forbidden();
    }
    if (row.deleted !== 0) {
      return { removedId: id };
    }
    if (row.revision !== expectedRevision) {
      throw conflict("component_stock_changed", "Le composant a changé.");
    }

    // Keep tombstone row so retries of earlier deposits cannot restore a deleted component.
    db.run(
      `UPDATE component_stock
       SET deleted = 1, owner = '', item_uuid = '', name = '', classification = NULL,
           size = NULL, grade = NULL, item_class = NULL, location = ''
       WHERE id = ?`,
      id
    );
    return { removedId: id };
  });
}
