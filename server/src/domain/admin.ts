import { importIdentities, linkHistoricalData } from "../db/member-ids";
import { ensureMember, memberById } from "./members";
import { MEMBER_HASH_FORMAT } from "../auth";
import type { DbContext } from "../db/helpers";
import { conflict, notFound, unprocessable } from "../errors";
import { UNCLASSIFIED } from "./blueprints";
import { getExpenseLedger } from "./expenses";
import { normalizeSalvageStatus } from "./salvage";
import { stockVolumeMilli } from "./stock";
import { cleanText, normalizeKey, recipeKey, recipeName } from "./text";

export interface TokenRecord {
  hash: string;
  handle: string;
  member_id: string;
  created_at: string;
  revoked_at: string | null;
}

interface TokenRow {
  [key: string]: string | number | null | ArrayBuffer;
  token_hash: string;
  handle: string;
  member_id: string;
  created_at: string;
  revoked_at: string | null;
}

export function listTokens(db: DbContext): TokenRecord[] {
  return db
    .all<TokenRow>(`SELECT t.token_hash, t.member_id, m.handle, t.created_at, t.revoked_at
      FROM member_tokens t JOIN members m ON m.id = t.member_id ORDER BY m.handle`)
    .map((r) => ({
      hash: r.token_hash,
      member_id: r.member_id,
      handle: r.handle,
      created_at: r.created_at,
      revoked_at: r.revoked_at,
    }));
}

export function upsertToken(
  db: DbContext,
  body: Record<string, unknown>
): TokenRecord {
  const { hash, handle, member_id } = body;
  if (typeof hash !== "string" || !MEMBER_HASH_FORMAT.test(hash)) {
    throw unprocessable("Empreinte de jeton invalide (attendu : sha256:<64 hex>).");
  }
  const now = new Date().toISOString();

  return db.transaction(() => {
    const member = member_id === undefined
      ? ensureMember(db, cleanText(handle, 100, true))
      : memberById(db, cleanText(member_id, 160, true));
    if (!member) throw notFound("Membre introuvable.");
    if (handle !== undefined && normalizeKey(handle) !== normalizeKey(member.handle)) {
      throw conflict("member_mismatch", "Le handle et l’identifiant désignent des comptes différents.");
    }
    const previous = db.one<{ member_id: string; created_at: string }>(
      "SELECT member_id, created_at FROM member_tokens WHERE token_hash = ?", hash
    );
    if (previous && previous.member_id !== member.id) {
      throw conflict("token_in_use", "Ce jeton appartient à un autre compte.");
    }
    db.run(
      `INSERT INTO member_tokens (token_hash, member_id, created_at) VALUES (?, ?, ?)
       ON CONFLICT(token_hash) DO UPDATE SET revoked_at = NULL`,
      hash, member.id, now
    );
    return {
      hash,
      member_id: member.id,
      handle: member.handle,
      created_at: previous?.created_at ?? now,
      revoked_at: null,
    };
  });
}

export function revokeToken(db: DbContext, hash: string, hard: boolean): void {
  if (!MEMBER_HASH_FORMAT.test(hash)) {
    throw unprocessable("Empreinte de jeton invalide.");
  }
  if (hard) {
    db.run("DELETE FROM member_tokens WHERE token_hash = ?", hash);
  } else {
    db.run(
      "UPDATE member_tokens SET revoked_at = ? WHERE token_hash = ? AND revoked_at IS NULL",
      new Date().toISOString(),
      hash
    );
  }
}

export function exportDatabase(db: DbContext): Record<string, unknown> {
  return {
    schemaVersion: 1,
    exportedAt: new Date().toISOString(),
    tables: {
      member_tokens: db.all("SELECT t.*, m.handle FROM member_tokens t JOIN members m ON m.id = t.member_id"),
      legacy_users: db.all("SELECT * FROM legacy_users"),
      members: db.all("SELECT * FROM members"),
      member_presence: db.all("SELECT * FROM member_presence"),
      member_presence_v2: db.all("SELECT * FROM member_presence_v2"),
      ships: db.all("SELECT * FROM ships"),
      operations: db.all("SELECT * FROM operations"),
      participants: db.all("SELECT * FROM participants"),
      operation_messages: db.all("SELECT * FROM operation_messages ORDER BY seq ASC"),
      expenses: db.all("SELECT * FROM expenses"),
      expense_receipts: db.all("SELECT * FROM expense_receipts"),
      refinery_jobs: db.all("SELECT * FROM refinery_jobs"),
      stock_lots: db.all("SELECT * FROM stock_lots"),
      stock_deposit_receipts: db.all("SELECT * FROM stock_deposit_receipts"),
      component_stock: db.all("SELECT * FROM component_stock"),
      salvage_sessions: db.all("SELECT * FROM salvage_sessions"),
      blueprints: db.all("SELECT * FROM blueprints"),
      blueprint_holders: db.all(
        `SELECT h.recipe_key, h.member_id, COALESCE(m.handle, h.holder_name) AS holder_name,
                COALESCE(m.handle_key, lower(h.holder_name)) AS holder_key
         FROM blueprint_holders h LEFT JOIN members m ON m.id = h.member_id`
      ),
      blueprint_wishlist: db.all("SELECT * FROM blueprint_wishlist"),
    },
  };
}

interface SheetMigrationSnapshot {
  schemaVersion?: number;
  tokens?: Record<string, string>;
  corpoRows?: Array<{ table: string; id: string; data: Record<string, unknown> }>;
  blueprints?: Array<{ category?: string; name: string; holders: string[] | string }>;
  presence?: Array<{
    member_id: string;
    handle: string;
    shard?: string;
    location?: string;
    updated_at?: string;
    presence_at?: string;
  }>;
  operationMessages?: Array<{
    operation_id: string;
    visible?: boolean;
    message_id: string;
    data: Record<string, unknown>;
  }>;
}

export function importFromSheetSnapshot(
  db: DbContext,
  snapshot: SheetMigrationSnapshot,
  force: boolean
): Record<string, unknown> {
  if (!snapshot || typeof snapshot !== "object" || Array.isArray(snapshot)) {
    throw unprocessable("Snapshot d’import invalide.");
  }

  return db.transaction(() => {
    const existingCount =
      (db.one<{ c: number }>("SELECT COUNT(*) AS c FROM member_tokens")?.c ?? 0) +
      (db.one<{ c: number }>("SELECT COUNT(*) AS c FROM members")?.c ?? 0) +
      (db.one<{ c: number }>("SELECT COUNT(*) AS c FROM expenses")?.c ?? 0);

    if (existingCount > 0 && !force) {
      throw conflict(
        "import_not_empty",
        "La base contient déjà des données. Utilise ?force=true pour réinitialiser et réimporter."
      );
    }

    if (force) {
      const clearOrder = [
        "blueprint_holders",
        "blueprints",
        "blueprint_wishlist",
        "stock_deposit_receipts",
        "stock_lots",
        "component_stock",
        "operation_messages",
        "participants",
        "operations",
        "ships",
        "expenses",
        "expense_receipts",
        "refinery_jobs",
        "salvage_sessions",
        "member_presence_v2",
        "member_presence",
        "player_alert_receipts",
        "member_tokens",
        "members",
        "legacy_users",
        "sequences",
      ];
      for (const table of clearOrder) {
        db.run(`DELETE FROM ${table}`);
      }
    }

    const now = new Date().toISOString();
    const counts: Record<string, number> = {
      tokens: 0,
      legacy_users: 0,
      members: 0,
      presence: 0,
      ships: 0,
      operations: 0,
      participants: 0,
      operation_messages: 0,
      expenses: 0,
      expense_receipts: 0,
      refinery: 0,
      stock: 0,
      stock_receipts: 0,
      component_stock: 0,
      salvage: 0,
      blueprints: 0,
      wishlist_bp: 0,
    };
    const skipped: string[] = [];

    const tokens = [];
    if (snapshot.tokens && typeof snapshot.tokens === "object") {
      for (const [hash, handle] of Object.entries(snapshot.tokens)) {
        if (!MEMBER_HASH_FORMAT.test(hash)) {
          throw unprocessable(
            "Le snapshot contient un jeton non hashé. Exécute migrateMemberTokensToHashes avant l’export."
          );
        }
        tokens.push({ token_hash: hash, handle: cleanText(handle, 100, true), created_at: now, revoked_at: null });
        counts.tokens++;
      }
    }

    const corpoRows = Array.isArray(snapshot.corpoRows) ? snapshot.corpoRows : [];

    // Pass 1: users, members, operations (so foreign keys exist for participants & messages)
    for (const row of corpoRows) {
      const data = row.data ?? {};
      if (row.table === "users") {
        const username = String(data.username ?? "");
        const key = normalizeKey(username);
        if (!key) continue;
        db.run(
          "INSERT OR REPLACE INTO legacy_users (id, handle_key, username, display_name) VALUES (?, ?, ?, ?)",
          row.id,
          key,
          username,
          String(data.display_name ?? "")
        );
        counts.legacy_users++;
      } else if (row.table === "members") {
        const handle = String(data.handle ?? "");
        const key = normalizeKey(handle);
        if (!key) continue;
        const status = ["active", "away", "inactive"].includes(String(data.status))
          ? String(data.status)
          : "active";
        db.run(
          `INSERT OR REPLACE INTO members (id, handle, handle_key, display_name, rank, status, joined_at, notes, created_at)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)`,
          row.id,
          handle,
          key,
          String(data.display_name || handle),
          String(data.rank ?? ""),
          status,
          String(data.joined_at ?? ""),
          String(data.notes ?? ""),
          String(data.created_at ?? "")
        );
        counts.members++;
      } else if (row.table === "operations") {
        const status = ["planned", "ongoing", "done", "cancelled"].includes(String(data.status))
          ? String(data.status)
          : "planned";
        db.run(
          `INSERT OR REPLACE INTO operations (id, title, location, description, start_time, status, created_by, created_at)
           VALUES (?, ?, ?, ?, ?, ?, ?, ?)`,
          row.id,
          String(data.title ?? ""),
          String(data.location ?? ""),
          String(data.description ?? ""),
          typeof data.start_time === "string" ? data.start_time : null,
          status,
          typeof data.created_by === "string" ? data.created_by : null,
          String(data.created_at ?? "")
        );
        counts.operations++;
      }
    }

    const ids = importIdentities(db, tokens);
    const opIds = new Set(
      db.all<{ id: string }>("SELECT id FROM operations").map((r) => r.id)
    );

    // Pass 2: all other corpo rows
    for (const row of corpoRows) {
      const data = row.data ?? {};
      switch (row.table) {
        case "ships": {
          db.run(
            `INSERT OR REPLACE INTO ships (id, name, model, manufacturer, owner_id, category, capacity_scu, pledge, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)`,
            row.id,
            String(data.name ?? ""),
            String(data.model ?? ""),
            String(data.manufacturer ?? ""),
            typeof data.owner_id === "string" ? data.owner_id : null,
            typeof data.category === "string" ? data.category : null,
            typeof data.capacity_scu === "number" ? data.capacity_scu : null,
            data.pledge ? 1 : 0,
            String(data.created_at ?? "")
          );
          counts.ships++;
          break;
        }
        case "participants": {
          const opId = String(data.operation_id ?? "");
          const memberId = String(data.member_id ?? "");
          if (!opIds.has(opId) || !memberId) {
            skipped.push(`participant:${row.id}`);
            break;
          }
          const status = ["registered", "confirmed", "bench"].includes(String(data.status))
            ? String(data.status)
            : "registered";
          db.run(
            "INSERT OR REPLACE INTO participants (operation_id, member_id, status, role) VALUES (?, ?, ?, ?)",
            opId,
            memberId,
            status,
            String(data.role ?? "")
          );
          counts.participants++;
          break;
        }
        case "expenses": {
          const type = data.type === "gain" ? "gain" : "depense";
          db.run(
            `INSERT OR REPLACE INTO expenses (id, label, amount, type, payer_id, participant_ids_json, guest_names_json, created_by, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)`,
            row.id,
            String(data.label ?? ""),
            Number(data.amount ?? 0),
            type,
            String(data.payer_id ?? ""),
            JSON.stringify(Array.isArray(data.participant_ids) ? data.participant_ids : []),
            JSON.stringify(
              data.guest_names && typeof data.guest_names === "object" ? data.guest_names : {}
            ),
            typeof data.created_by === "string" && data.created_by ? data.created_by : null,
            String(data.created_at ?? "")
          );
          counts.expenses++;
          break;
        }
        case "expense_receipts": {
          db.run(
            "INSERT OR REPLACE INTO expense_receipts (id, from_id, to_id, amount, created_at) VALUES (?, ?, ?, ?, ?)",
            row.id,
            String(data.from_id ?? ""),
            String(data.to_id ?? ""),
            Math.round(Number(data.amount ?? 0)),
            String(data.created_at ?? "")
          );
          counts.expense_receipts++;
          break;
        }
        case "refinery": {
          const status = data.status === "done" ? "done" : "running";
          db.run(
            `INSERT OR REPLACE INTO refinery_jobs (id, ore_uuid, ore_name, refined_name, scu, deposited_at, min_per_scu, yield_pct, location, status, owner, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
            row.id,
            String(data.ore_uuid ?? ""),
            String(data.ore_name ?? ""),
            String(data.refined_name ?? ""),
            Number(data.scu ?? 0),
            String(data.deposited_at ?? ""),
            Number(data.min_per_scu ?? 0),
            Number(data.yield_pct ?? 0),
            String(data.location ?? ""),
            status,
            typeof data.owner === "string" ? data.owner : null,
            String(data.created_at ?? "")
          );
          counts.refinery++;
          break;
        }
        case "stock": {
          if (Object.prototype.hasOwnProperty.call(data, "scu")) {
            throw unprocessable(
              "Un lot de stock utilise encore l’ancien champ 'scu'. Applique applyStockQuantityMigration avant l’export."
            );
          }
          const unit = data.unit === "u" ? "u" : "scu";
          const milli = stockVolumeMilli(Number(data.qty), unit);
          if (!Number.isSafeInteger(milli) || milli <= 0) {
            throw unprocessable(`Quantité de stock invalide pour le lot ${row.id}.`);
          }
          const owner = String(data.owner ?? "");
          const location = String(data.location ?? "");
          db.run(
            `INSERT OR REPLACE INTO stock_lots (id, owner_id, owner, owner_key, commodity_uuid, name, location, location_key, quality, qty_milli, unit, deposited_at, note, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
            row.id,
            typeof data.owner_id === "string" ? data.owner_id : null,
            owner,
            normalizeKey(owner),
            String(data.commodity_uuid ?? ""),
            String(data.name ?? ""),
            location,
            normalizeKey(location),
            typeof data.quality === "number" ? data.quality : null,
            milli,
            unit,
            String(data.deposited_at ?? ""),
            String(data.note ?? ""),
            String(data.created_at ?? "")
          );
          counts.stock++;
          if (Array.isArray(data._deposits)) {
            const ownerId = typeof data.owner_id === "string" ? data.owner_id : owner;
            for (const reqId of data._deposits) {
              if (typeof reqId !== "string" || !reqId) continue;
              db.run(
                `INSERT OR REPLACE INTO stock_deposit_receipts (request_id, owner_id, lot_id, deleted_lot_id, created_at)
                 VALUES (?, ?, ?, NULL, ?)`,
                reqId,
                ownerId,
                row.id,
                String(data.deposited_at ?? now)
              );
              counts.stock_receipts++;
            }
          }
          break;
        }
        case "stock_receipts": {
          if (Array.isArray(data._deposits)) {
            const ownerId = String(data.owner_id ?? "");
            for (const reqId of data._deposits) {
              if (typeof reqId !== "string" || !reqId) continue;
              db.run(
                `INSERT OR REPLACE INTO stock_deposit_receipts (request_id, owner_id, lot_id, deleted_lot_id, created_at)
                 VALUES (?, ?, NULL, ?, ?)`,
                reqId,
                ownerId,
                row.id,
                now
              );
              counts.stock_receipts++;
            }
          }
          break;
        }
        case "component_stock": {
          const deleted = data.deleted ? 1 : 0;
          db.run(
            `INSERT OR REPLACE INTO component_stock (id, owner_id, owner, item_uuid, name, classification, size, grade, item_class, location, revision, deleted)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
            row.id,
            String(data.owner_id ?? ""),
            String(data.owner ?? ""),
            String(data.item_uuid ?? ""),
            String(data.name ?? ""),
            typeof data.classification === "string" ? data.classification : null,
            typeof data.size === "number" ? data.size : null,
            typeof data.grade === "string" ? data.grade : null,
            typeof data.class === "string" ? data.class : null,
            String(data.location ?? ""),
            typeof data.revision === "number" ? data.revision : 1,
            deleted
          );
          counts.component_stock++;
          break;
        }
        case "salvage": {
          db.run(
            `INSERT OR REPLACE INTO salvage_sessions (id, date, crew_json, crew_ids_json, rmc_scu, cm_scu, cm_type, price_rmc, price_cm, costs, status, refinery_location, seller, created_at, closed_at, closed_by, tricount_entry_json)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
            row.id,
            String(data.date ?? ""),
            JSON.stringify(Array.isArray(data.crew) ? data.crew : []),
            JSON.stringify(
              data.crew_ids && typeof data.crew_ids === "object" ? data.crew_ids : {}
            ),
            Number(data.rmc_scu ?? 0),
            Number(data.cm_scu ?? 0),
            String(data.cm_type ?? "Construction Rubble"),
            Number(data.price_rmc ?? 0),
            Number(data.price_cm ?? 0),
            Number(data.costs ?? 0),
            normalizeSalvageStatus(data.status || "En vol"),
            String(data.refinery_location ?? ""),
            String(data.seller ?? ""),
            String(data.created_at ?? ""),
            typeof data.closed_at === "string" ? data.closed_at : null,
            typeof data.closed_by === "string" ? data.closed_by : null,
            data.tricount_entry ? JSON.stringify(data.tricount_entry) : null
          );
          counts.salvage++;
          break;
        }
        case "wishlist_bp": {
          db.run(
            `INSERT OR REPLACE INTO blueprint_wishlist (id, owner_id, owner_name, blueprint_uuid, name, category)
             VALUES (?, ?, ?, ?, ?, ?)`,
            row.id,
            String(data.owner_id ?? ""),
            String(data.owner_name ?? ""),
            String(data.blueprint_uuid ?? "").toLowerCase(),
            String(data.name ?? ""),
            String(data.category ?? "")
          );
          counts.wishlist_bp++;
          break;
        }
      }
    }

    // 3. Presence
    for (const entry of Array.isArray(snapshot.presence) ? snapshot.presence : []) {
      const presenceAt = entry.presence_at ?? entry.updated_at;
      if (!entry.member_id || !presenceAt) continue;
      db.run(
        `INSERT OR REPLACE INTO member_presence (member_id, handle, handle_key, shard, location, presence_at)
         VALUES (?, ?, ?, ?, ?, ?)`,
        entry.member_id,
        entry.handle ?? "",
        normalizeKey(entry.handle ?? ""),
        entry.shard ?? "",
        entry.location ?? "",
        presenceAt
      );
      counts.presence++;
    }

    // 4. Operation messages (preserving exact row order via seq)
    let seq = 0;
    for (const msg of Array.isArray(snapshot.operationMessages) ? snapshot.operationMessages : []) {
      if (!opIds.has(msg.operation_id)) {
        skipped.push(`message:${msg.message_id}`);
        continue;
      }
      seq++;
      const d = msg.data ?? {};
      db.run(
        `INSERT OR REPLACE INTO operation_messages
           (id, operation_id, seq, author_id, author_name, text, visible, revision, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
        msg.message_id,
        msg.operation_id,
        seq,
        String(d.author ?? ""),
        String(d.name ?? ""),
        String(d.text ?? ""),
        msg.visible === false ? 0 : 1,
        typeof d.revision === "number" ? d.revision : 1,
        String(d.created_at ?? now),
        typeof d.updated_at === "string" ? d.updated_at : null
      );
      counts.operation_messages++;
    }
    if (seq > 0) db.setSequenceAtLeast("operation_messages", seq);

    // 5. Blueprints
    for (const bp of Array.isArray(snapshot.blueprints) ? snapshot.blueprints : []) {
      if (!bp.name) continue;
      const cleanName = cleanText(recipeName(cleanText(bp.name, 240, true)), 240, true);
      const key = recipeKey(cleanName);
      const category = cleanText(bp.category ?? "", 120, false) || UNCLASSIFIED;
      const rawHolders = Array.isArray(bp.holders)
        ? bp.holders
        : String(bp.holders ?? "")
            .split(/[,\r\n]+/u)
            .map((h) => h.trim())
            .filter(Boolean);
      if (rawHolders.length === 0) continue;

      db.run(
        `INSERT INTO blueprints (recipe_key, name, category) VALUES (?, ?, ?)
         ON CONFLICT(recipe_key) DO UPDATE SET
           category = CASE WHEN excluded.category != ? THEN excluded.category ELSE blueprints.category END`,
        key,
        cleanName,
        category,
        UNCLASSIFIED
      );
      for (const h of new Set(rawHolders)) {
        const canonical = cleanText(h, 100, true);
        db.run(
          "INSERT OR IGNORE INTO blueprint_holders (recipe_key, member_id, holder_name) VALUES (?, ?, ?)",
          key,
          ids.get(normalizeKey(canonical)) ?? null,
          canonical
        );
      }
      counts.blueprints++;
    }

    linkHistoricalData(db, ids);
    const ledger = getExpenseLedger(db);
    return {
      ok: true,
      counts,
      skipped,
      tricountRevision: ledger.revision,
    };
  });
}
