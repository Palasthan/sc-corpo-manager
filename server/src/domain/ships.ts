import type { DbContext } from "../db/helpers";
import { forbidden, notFound, unprocessable } from "../errors";
import type { PublicMember } from "./members";
import { isGenericId } from "./text";

export interface Ship {
  id: string;
  name: string;
  model: string;
  manufacturer: string;
  owner_id: string | null;
  category: string | null;
  capacity_scu: number | null;
  pledge: boolean;
  created_at: string;
}

interface ShipRow {
  [key: string]: string | number | null | ArrayBuffer;
  id: string;
  name: string;
  model: string;
  manufacturer: string;
  owner_id: string | null;
  category: string | null;
  capacity_scu: number | null;
  pledge: number;
  created_at: string;
}

function rowToShip(row: ShipRow): Ship {
  return {
    id: row.id,
    name: row.name,
    model: row.model,
    manufacturer: row.manufacturer,
    owner_id: row.owner_id,
    category: row.category,
    capacity_scu: row.capacity_scu,
    pledge: row.pledge !== 0,
    created_at: row.created_at,
  };
}

export function listShips(db: DbContext): Ship[] {
  return db.all<ShipRow>("SELECT * FROM ships").map(rowToShip);
}

export function createShip(
  db: DbContext,
  member: PublicMember,
  body: Record<string, unknown>
): { created: boolean; ship: Ship } {
  const id = body.id ? String(body.id) : "id_" + crypto.randomUUID();
  if (!isGenericId(id)) {
    throw unprocessable("Identifiant invalide.");
  }

  return db.transaction(() => {
    const existing = db.one<ShipRow>("SELECT * FROM ships WHERE id = ?", id);
    if (existing) {
      if (existing.owner_id !== member.id) {
        throw forbidden();
      }
      return { created: false, ship: rowToShip(existing) };
    }

    const ownerId =
      body.owner_id === undefined || body.owner_id === null ? member.id : String(body.owner_id);
    if (ownerId !== member.id) {
      throw forbidden();
    }
    if (typeof body.model !== "string" || !body.model.trim()) {
      throw unprocessable("Modèle de vaisseau invalide.");
    }

    const ship: Ship = {
      id,
      name: typeof body.name === "string" ? body.name : "",
      model: body.model,
      manufacturer: typeof body.manufacturer === "string" ? body.manufacturer : "",
      owner_id: member.id,
      category: typeof body.category === "string" ? body.category : null,
      capacity_scu:
        typeof body.capacity_scu === "number" && Number.isFinite(body.capacity_scu)
          ? body.capacity_scu
          : null,
      pledge: Boolean(body.pledge),
      created_at: typeof body.created_at === "string" ? body.created_at : new Date().toISOString(),
    };

    db.run(
      `INSERT INTO ships (id, name, model, manufacturer, owner_id, category, capacity_scu, pledge, created_at)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)`,
      ship.id,
      ship.name,
      ship.model,
      ship.manufacturer,
      ship.owner_id,
      ship.category,
      ship.capacity_scu,
      ship.pledge ? 1 : 0,
      ship.created_at
    );
    return { created: true, ship };
  });
}

export function patchShip(
  db: DbContext,
  member: PublicMember,
  id: string,
  body: Record<string, unknown>
): Ship {
  if (!isGenericId(id)) {
    throw unprocessable("Identifiant invalide.");
  }

  return db.transaction(() => {
    const existing = db.one<ShipRow>("SELECT * FROM ships WHERE id = ?", id);
    if (!existing) {
      throw notFound("Vaisseau introuvable.");
    }
    if (existing.owner_id !== member.id) {
      throw forbidden();
    }
    if (body.owner_id !== undefined && body.owner_id !== member.id) {
      throw forbidden();
    }

    const updated: Ship = {
      ...rowToShip(existing),
      name: typeof body.name === "string" ? body.name : existing.name,
      model: typeof body.model === "string" && body.model.trim() ? body.model : existing.model,
      manufacturer:
        typeof body.manufacturer === "string" ? body.manufacturer : existing.manufacturer,
      category:
        body.category === null
          ? null
          : typeof body.category === "string"
            ? body.category
            : existing.category,
      capacity_scu:
        body.capacity_scu === null
          ? null
          : typeof body.capacity_scu === "number" && Number.isFinite(body.capacity_scu)
            ? body.capacity_scu
            : existing.capacity_scu,
      pledge: typeof body.pledge === "boolean" ? body.pledge : existing.pledge !== 0,
    };

    db.run(
      `UPDATE ships SET name = ?, model = ?, manufacturer = ?, category = ?, capacity_scu = ?, pledge = ?
       WHERE id = ?`,
      updated.name,
      updated.model,
      updated.manufacturer,
      updated.category,
      updated.capacity_scu,
      updated.pledge ? 1 : 0,
      updated.id
    );
    return updated;
  });
}

export function deleteShip(db: DbContext, member: PublicMember, id: string): void {
  if (!isGenericId(id)) {
    throw unprocessable("Identifiant invalide.");
  }
  db.transaction(() => {
    const existing = db.one<ShipRow>("SELECT * FROM ships WHERE id = ?", id);
    if (!existing) return;
    if (existing.owner_id !== member.id) {
      throw forbidden();
    }
    db.run("DELETE FROM ships WHERE id = ?", id);
  });
}
