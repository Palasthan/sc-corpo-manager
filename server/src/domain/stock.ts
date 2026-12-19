import type { DbContext } from "../db/helpers";
import { conflict, forbidden, unprocessable } from "../errors";
import type { PublicMember } from "./members";
import { isGenericId, normalizeKey } from "./text";

export type StockUnit = "scu" | "u";

export interface StockLot {
  id: string;
  owner: string;
  owner_id: string | null;
  commodity_uuid: string;
  name: string;
  location: string;
  quality: number | null;
  qty: number;
  unit: StockUnit;
  deposited_at: string;
  note: string;
  created_at: string;
}

export interface StockUpdate {
  rows: StockLot[];
  removed: string[];
}

export interface StockDepositResult {
  requestId: string | null;
  ok: boolean;
  item?: StockLot | null;
  removedId?: string;
  error?: string;
}

interface StockRow {
  [key: string]: string | number | null | ArrayBuffer;
  id: string;
  owner_id: string | null;
  owner: string;
  owner_key: string;
  commodity_uuid: string;
  name: string;
  location: string;
  location_key: string;
  quality: number | null;
  qty_milli: number;
  unit: string;
  deposited_at: string;
  note: string;
  created_at: string;
}

interface StockReceiptRow {
  [key: string]: string | number | null | ArrayBuffer;
  request_id: string;
  owner_id: string;
  lot_id: string | null;
  deleted_lot_id: string | null;
  created_at: string;
}

export function stockVolumeMilli(qty: unknown, unit: unknown): number {
  if (typeof qty !== "number" || !Number.isFinite(qty) || qty <= 0) return NaN;
  if (unit === "u") return Number.isSafeInteger(qty) ? qty : NaN;
  if (unit !== "scu") return NaN;
  const milli = Math.round(qty * 1000);
  return Number.isSafeInteger(milli) && milli / 1000 === qty ? milli : NaN;
}

export function stockQuantity(milli: number, unit: StockUnit): number {
  return unit === "u" ? milli : milli / 1000;
}

function ownsStock(row: StockRow, member: PublicMember): boolean {
  return row.owner_id
    ? row.owner_id === member.id
    : row.owner_key === normalizeKey(member.handle);
}

function rowToLot(row: StockRow): StockLot {
  const unit: StockUnit = row.unit === "u" ? "u" : "scu";
  return {
    id: row.id,
    owner: row.owner,
    owner_id: row.owner_id,
    commodity_uuid: row.commodity_uuid,
    name: row.name,
    location: row.location,
    quality: row.quality,
    qty: stockQuantity(row.qty_milli, unit),
    unit,
    deposited_at: row.deposited_at,
    note: row.note,
    created_at: row.created_at,
  };
}

function mergeKey(row: {
  commodity_uuid: string;
  location_key: string;
  quality: number | null;
  unit: string;
}): string {
  return JSON.stringify([row.commodity_uuid, row.location_key, row.quality ?? null, row.unit]);
}

interface ValidatedStockFields {
  commodity_uuid: string;
  name: string;
  location: string;
  location_key: string;
  quality: number | null;
  qty: number;
  qty_milli: number;
  unit: StockUnit;
  note: string;
}

function validateStockData(data: unknown): ValidatedStockFields | null {
  if (!data || typeof data !== "object" || Array.isArray(data)) return null;
  const raw = data as Record<string, unknown>;
  const {
    commodity_uuid,
    name,
    location,
    quality = null,
    qty,
    unit,
    note = "",
  } = raw;
  const milli = stockVolumeMilli(qty, unit);
  if (
    typeof commodity_uuid !== "string" ||
    !commodity_uuid.trim() ||
    typeof name !== "string" ||
    !name.trim() ||
    typeof location !== "string" ||
    !location.trim() ||
    typeof note !== "string" ||
    (quality !== null && (typeof quality !== "number" || !Number.isFinite(quality) || quality < 0)) ||
    !Number.isSafeInteger(milli) ||
    milli <= 0
  ) {
    return null;
  }
  return {
    commodity_uuid,
    name: name.trim(),
    location: location.trim(),
    location_key: normalizeKey(location),
    quality: quality as number | null,
    qty: qty as number,
    qty_milli: milli,
    unit: unit as StockUnit,
    note: note.trim(),
  };
}

export function listStockLots(db: DbContext): StockLot[] {
  return db.all<StockRow>("SELECT * FROM stock_lots").map(rowToLot);
}

function depositSingleInTx(
  db: DbContext,
  member: PublicMember,
  requestId: unknown,
  data: unknown
): StockDepositResult {
  if (typeof requestId !== "string" || !/^st_[a-f0-9-]{36}$/.test(requestId)) {
    return {
      requestId: typeof requestId === "string" ? requestId : null,
      ok: false,
      error: "Identifiant de dépôt invalide.",
    };
  }

  const receipt = db.one<StockReceiptRow>(
    "SELECT * FROM stock_deposit_receipts WHERE request_id = ? AND owner_id = ?",
    requestId,
    member.id
  );
  if (receipt) {
    if (receipt.lot_id) {
      const lot = db.one<StockRow>("SELECT * FROM stock_lots WHERE id = ?", receipt.lot_id);
      if (lot) return { requestId, ok: true, item: rowToLot(lot) };
    }
    return {
      requestId,
      ok: true,
      item: null,
      removedId: receipt.deleted_lot_id ?? receipt.lot_id ?? requestId,
    };
  }

  const fields = validateStockData(data);
  if (!fields) {
    return {
      requestId,
      ok: false,
      error: "Dépôt invalide. Vérifie la quantité, le lieu et la marchandise.",
    };
  }

  const ownerKey = normalizeKey(member.handle);
  const candidates = db.all<StockRow>(
    `SELECT * FROM stock_lots
     WHERE commodity_uuid = ? AND location_key = ? AND unit = ?
       AND (owner_id = ? OR ((owner_id IS NULL OR owner_id = '') AND owner_key = ?))`,
    fields.commodity_uuid,
    fields.location_key,
    fields.unit,
    member.id,
    ownerKey
  );
  const previous = candidates.find((row) => (row.quality ?? null) === fields.quality) ?? null;

  const totalMilli = (previous ? previous.qty_milli : 0) + fields.qty_milli;
  const combinedQty = stockQuantity(totalMilli, fields.unit);
  if (!Number.isSafeInteger(totalMilli) || stockVolumeMilli(combinedQty, fields.unit) !== totalMilli) {
    return { requestId, ok: false, error: "Quantité de stock trop élevée." };
  }

  const now = new Date().toISOString();
  const id = previous?.id ?? "id_" + crypto.randomUUID();
  const finalLocation = previous?.location ?? fields.location;
  const finalNote = fields.note || previous?.note || "";
  const createdAt = previous?.created_at ?? now;

  if (previous) {
    db.run(
      `UPDATE stock_lots
       SET owner_id = ?, owner = ?, owner_key = ?, name = ?, location = ?, location_key = ?,
           qty_milli = ?, deposited_at = ?, note = ?
       WHERE id = ?`,
      member.id,
      member.handle,
      ownerKey,
      fields.name,
      finalLocation,
      normalizeKey(finalLocation),
      totalMilli,
      now,
      finalNote,
      id
    );
  } else {
    db.run(
      `INSERT INTO stock_lots
         (id, owner_id, owner, owner_key, commodity_uuid, name, location, location_key, quality, qty_milli, unit, deposited_at, note, created_at)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
      id,
      member.id,
      member.handle,
      ownerKey,
      fields.commodity_uuid,
      fields.name,
      finalLocation,
      fields.location_key,
      fields.quality,
      totalMilli,
      fields.unit,
      now,
      finalNote,
      createdAt
    );
  }

  db.run(
    `INSERT INTO stock_deposit_receipts (request_id, owner_id, lot_id, deleted_lot_id, created_at)
     VALUES (?, ?, ?, NULL, ?)`,
    requestId,
    member.id,
    id,
    now
  );

  const saved = db.one<StockRow>("SELECT * FROM stock_lots WHERE id = ?", id)!;
  return { requestId, ok: true, item: rowToLot(saved) };
}

export function depositStockMany(
  db: DbContext,
  member: PublicMember,
  deposits: unknown
): StockDepositResult[] {
  if (!Array.isArray(deposits) || deposits.length === 0) {
    throw unprocessable("Liste de dépôts invalide.");
  }

  return db.transaction(() =>
    deposits.map((entry) => {
      const req = (entry && typeof entry === "object" ? entry : {}) as Record<string, unknown>;
      return depositSingleInTx(db, member, req.requestId, req.data);
    })
  );
}

function mergeStockInTx(
  db: DbContext,
  member: PublicMember,
  changed: StockRow[],
  initialRemoved: string[]
): StockUpdate {
  const removed = [...initialRemoved];
  if (changed.length === 0) {
    return { rows: [], removed };
  }

  const changedIds = new Set(changed.map((r) => r.id));
  const ownerKey = normalizeKey(member.handle);
  const ownedRows = db.all<StockRow>(
    "SELECT * FROM stock_lots WHERE owner_id = ? OR ((owner_id IS NULL OR owner_id = '') AND owner_key = ?)",
    member.id,
    ownerKey
  );

  const groups = new Map<string, { stationary: StockRow[]; moved: StockRow[] }>();
  for (const row of changed) {
    const key = mergeKey(row);
    if (!groups.has(key)) groups.set(key, { stationary: [], moved: [] });
    groups.get(key)!.moved.push(row);
  }
  for (const row of ownedRows) {
    if (changedIds.has(row.id)) continue;
    groups.get(mergeKey(row))?.stationary.push(row);
  }

  const saved: StockLot[] = [];
  const now = new Date().toISOString();

  for (const { stationary, moved } of groups.values()) {
    const [target, ...sources] = [...stationary, ...moved];
    const group = [target, ...sources];
    const unit: StockUnit = target.unit === "u" ? "u" : "scu";
    const totalMilli = group.reduce((sum, row) => sum + row.qty_milli, 0);
    const qty = stockQuantity(totalMilli, unit);
    if (!Number.isSafeInteger(totalMilli) || stockVolumeMilli(qty, unit) !== totalMilli) {
      throw unprocessable("Quantité de stock invalide.");
    }

    const note =
      [...moved].reverse().find((row) => row.note)?.note || target.note || "";

    db.run(
      `UPDATE stock_lots
       SET owner_id = ?, owner = ?, owner_key = ?, commodity_uuid = ?, name = ?,
           location = ?, location_key = ?, quality = ?, qty_milli = ?, unit = ?,
           deposited_at = ?, note = ?
       WHERE id = ?`,
      member.id,
      member.handle,
      ownerKey,
      target.commodity_uuid,
      target.name,
      target.location,
      target.location_key,
      target.quality,
      totalMilli,
      unit,
      now,
      note,
      target.id
    );

    for (const source of sources) {
      db.run(
        "UPDATE stock_deposit_receipts SET lot_id = ? WHERE lot_id = ?",
        target.id,
        source.id
      );
      db.run("DELETE FROM stock_lots WHERE id = ?", source.id);
      removed.push(source.id);
    }

    const refreshed = db.one<StockRow>("SELECT * FROM stock_lots WHERE id = ?", target.id)!;
    saved.push(rowToLot(refreshed));
  }

  return { rows: saved, removed };
}

export function editStockLot(
  db: DbContext,
  member: PublicMember,
  id: string,
  body: Record<string, unknown>
): StockUpdate {
  if (!isGenericId(id) || typeof body.expectedDeposit !== "string") {
    throw unprocessable("Modification de stock invalide.");
  }

  const fields = validateStockData(body.data);
  if (!fields) {
    throw unprocessable("Modification de stock invalide.");
  }

  return db.transaction(() => {
    const previous = db.one<StockRow>("SELECT * FROM stock_lots WHERE id = ?", id);
    if (!previous) {
      return { rows: [], removed: [id] };
    }
    if (!ownsStock(previous, member)) {
      throw forbidden();
    }

    if (body.expectedDeposit !== previous.deposited_at) {
      const same =
        previous.commodity_uuid === fields.commodity_uuid &&
        previous.name === fields.name &&
        previous.location === fields.location &&
        (previous.quality ?? null) === fields.quality &&
        previous.qty_milli === fields.qty_milli &&
        previous.unit === fields.unit &&
        previous.note === fields.note;
      if (same) {
        return { rows: [rowToLot(previous)], removed: [] };
      }
      throw conflict(
        "stock_changed",
        "Le lot a changé. Actualise le stock avant de le modifier."
      );
    }

    const editedRow: StockRow = {
      ...previous,
      commodity_uuid: fields.commodity_uuid,
      name: fields.name,
      location: fields.location,
      location_key: fields.location_key,
      quality: fields.quality,
      qty_milli: fields.qty_milli,
      unit: fields.unit,
      note: fields.note,
    };

    return mergeStockInTx(db, member, [editedRow], []);
  });
}

export function moveStockLots(
  db: DbContext,
  member: PublicMember,
  body: Record<string, unknown>
): StockUpdate {
  const { ids, location } = body;
  if (
    typeof location !== "string" ||
    !location.trim() ||
    !Array.isArray(ids) ||
    ids.length === 0 ||
    ids.some((id) => typeof id !== "string" || !id)
  ) {
    throw unprocessable("Relocalisation invalide.");
  }

  const uniqueIds = [...new Set(ids as string[])];
  const trimmedLocation = location.trim();
  const targetLocationKey = normalizeKey(trimmedLocation);

  return db.transaction(() => {
    // Cloudflare Durable Objects SQLite caps bound parameters at 100 per query.
    const moved: StockRow[] = [];
    const CHUNK_SIZE = 50;
    for (let i = 0; i < uniqueIds.length; i += CHUNK_SIZE) {
      const chunk = uniqueIds.slice(i, i + CHUNK_SIZE);
      const placeholders = chunk.map(() => "?").join(", ");
      moved.push(
        ...db.all<StockRow>(
          `SELECT * FROM stock_lots WHERE id IN (${placeholders})`,
          ...chunk
        )
      );
    }
    if (moved.some((row) => !ownsStock(row, member))) {
      throw forbidden();
    }

    const foundIds = new Set(moved.map((row) => row.id));
    const missing = uniqueIds.filter((id) => !foundIds.has(id));
    const changed = moved
      .filter((row) => row.location_key !== targetLocationKey)
      .map((row) => ({
        ...row,
        location: trimmedLocation,
        location_key: targetLocationKey,
      }));

    return mergeStockInTx(db, member, changed, missing);
  });
}

export function deleteStockLot(db: DbContext, member: PublicMember, id: string): void {
  if (!isGenericId(id)) {
    throw unprocessable("Identifiant invalide.");
  }

  db.transaction(() => {
    const previous = db.one<StockRow>("SELECT * FROM stock_lots WHERE id = ?", id);
    if (!previous) return;
    if (!ownsStock(previous, member)) {
      throw forbidden();
    }
    db.run(
      "UPDATE stock_deposit_receipts SET deleted_lot_id = ?, lot_id = NULL WHERE lot_id = ?",
      id,
      id
    );
    db.run("DELETE FROM stock_lots WHERE id = ?", id);
  });
}
