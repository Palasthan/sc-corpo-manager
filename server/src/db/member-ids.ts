import { sha256Hex } from "../crypto";
import { normalizeKey } from "../domain/text";
import type { DbContext } from "./helpers";

type OldToken = { token_hash: string; handle: string; created_at: string; revoked_at: string | null };
export type HistoricalUser = { id: string; username: string; display_name: string };

// Only V6 upgrades and historical snapshot imports reproduce the old IDs.
// Priority: saved profile, historical user, then token-only identity.
export function importIdentities(db: DbContext, tokens: OldToken[], users: Iterable<HistoricalUser>) {
  const ids = new Map(db.all<{ id: string; handle_key: string }>("SELECT id, handle_key FROM members")
    .map(row => [row.handle_key, row.id]));
  function add(id: string, handle: string, display: string) {
    const key = normalizeKey(handle);
    if (!key || ids.has(key)) return;
    db.run(`INSERT INTO members (id, handle, handle_key, display_name, directory_requires_token)
            VALUES (?, ?, ?, ?, 1)`, id, handle.trim(), key, display || handle.trim());
    ids.set(key, id);
  }
  for (const row of users) {
    add(row.id, row.username, row.display_name);
  }
  for (const token of tokens) {
    const key = normalizeKey(token.handle);
    if (!key) throw new Error("Un jeton historique est dépourvu de handle.");
    if (!ids.has(key)) add("m_" + sha256Hex(key), token.handle, token.handle.trim());
    db.run(`INSERT INTO member_tokens (token_hash, member_id, created_at, revoked_at)
            VALUES (?, ?, ?, ?)`, token.token_hash, ids.get(key)!, token.created_at, token.revoked_at);
  }
  return ids;
}

// Resolve old labels once. Never give unknown possessions to a future namesake.
export function linkHistoricalData(db: DbContext, ids: Map<string, string>) {
  const known = new Set(ids.values());
  for (const table of ["member_presence", "member_presence_v2"]) {
    for (const p of db.all<{ member_id: string; handle_key: string }>(
      `SELECT member_id, handle_key FROM ${table}`
    )) {
      const id = ids.get(p.handle_key);
      if (id && !known.has(p.member_id)) {
        db.run(`UPDATE OR IGNORE ${table} SET member_id = ? WHERE member_id = ?`, id, p.member_id);
      }
    }
  }
  for (const table of ["stock_lots", "component_stock", "refinery_jobs"]) {
    const rows = db.all<{ id: string; owner: string }>(
      `SELECT id, owner FROM ${table} WHERE owner_id IS NULL OR owner_id = ''`
    );
    for (const row of rows) {
      const id = ids.get(normalizeKey(row.owner));
      if (id) db.run(`UPDATE ${table} SET owner_id = ? WHERE id = ?`, id, row.id);
    }
  }
  for (const row of db.all<{ owner_id: string }>("SELECT DISTINCT owner_id FROM stock_deposit_receipts")) {
    const id = ids.get(normalizeKey(row.owner_id));
    if (id && !known.has(row.owner_id)) {
      db.run("UPDATE stock_deposit_receipts SET owner_id = ? WHERE owner_id = ?", id, row.owner_id);
    }
  }
  for (const row of db.all<{ id: string; crew_json: string; crew_ids_json: string }>(
    "SELECT id, crew_json, crew_ids_json FROM salvage_sessions"
  )) {
    const crew = JSON.parse(row.crew_json) as string[];
    const mapping = new Map<string, string>(Object.entries(JSON.parse(row.crew_ids_json)));
    for (const name of crew) {
      if (typeof name !== "string" || mapping.has(name)) continue;
      const key = normalizeKey(name);
      const id = ids.get(key) ?? (/^[a-z0-9_.-]{1,64}$/.test(key) ? "guest:" + key : undefined);
      if (id) mapping.set(name, id);
    }
    const json = JSON.stringify(Object.fromEntries(mapping));
    if (json !== row.crew_ids_json) db.run("UPDATE salvage_sessions SET crew_ids_json = ? WHERE id = ?", json, row.id);
  }
}

export function migrateMemberIds(db: DbContext, users: HistoricalUser[]) {
  db.run("ALTER TABLE members ADD COLUMN directory_requires_token INTEGER NOT NULL DEFAULT 0");
  db.run("ALTER TABLE member_tokens RENAME TO old_member_tokens");
  db.run(`CREATE TABLE member_tokens (
    token_hash TEXT PRIMARY KEY,
    member_id TEXT NOT NULL REFERENCES members(id),
    created_at TEXT NOT NULL,
    revoked_at TEXT
  )`);
  db.run("CREATE INDEX idx_member_tokens_member ON member_tokens(member_id, revoked_at)");
  const ids = importIdentities(db, db.all<OldToken>(
    "SELECT * FROM old_member_tokens ORDER BY revoked_at IS NOT NULL, created_at"
  ), users);
  db.run("DROP TABLE old_member_tokens");
  db.run("ALTER TABLE refinery_jobs ADD COLUMN owner_id TEXT REFERENCES members(id)");
  db.run("ALTER TABLE blueprint_holders RENAME TO old_blueprint_holders");
  db.run(`CREATE TABLE blueprint_holders (
    recipe_key TEXT NOT NULL REFERENCES blueprints(recipe_key) ON DELETE CASCADE,
    member_id TEXT REFERENCES members(id),
    holder_name TEXT NOT NULL,
    UNIQUE(recipe_key, member_id)
  )`);
  db.run(`INSERT INTO blueprint_holders (recipe_key, member_id, holder_name)
          SELECT h.recipe_key, m.id, h.holder_name FROM old_blueprint_holders h
          LEFT JOIN members m ON m.handle_key = h.holder_key`);
  db.run("DROP TABLE old_blueprint_holders");
  db.run(`CREATE UNIQUE INDEX idx_unlinked_blueprint_holders
          ON blueprint_holders(recipe_key, holder_name COLLATE NOCASE) WHERE member_id IS NULL`);
  linkHistoricalData(db, ids);
}
