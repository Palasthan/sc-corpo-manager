import { migrateMemberIds, type HistoricalUser } from "./member-ids";
import { DbContext, type SqlRunner } from "./helpers";

const MIGRATION_V1_STATEMENTS: string[] = [
  `CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY,
    applied_at TEXT NOT NULL
  )`,

  `CREATE TABLE IF NOT EXISTS member_tokens (
    token_hash TEXT PRIMARY KEY,
    handle TEXT NOT NULL,
    created_at TEXT NOT NULL,
    revoked_at TEXT
  )`,
  `CREATE INDEX IF NOT EXISTS idx_member_tokens_active
    ON member_tokens (handle) WHERE revoked_at IS NULL`,

  `CREATE TABLE IF NOT EXISTS members (
    id TEXT PRIMARY KEY,
    handle TEXT NOT NULL,
    handle_key TEXT NOT NULL UNIQUE,
    display_name TEXT NOT NULL,
    rank TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'away', 'inactive')),
    joined_at TEXT NOT NULL DEFAULT '',
    notes TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL DEFAULT ''
  )`,

  `CREATE TABLE IF NOT EXISTS member_presence (
    member_id TEXT PRIMARY KEY,
    handle TEXT NOT NULL,
    handle_key TEXT NOT NULL,
    shard TEXT NOT NULL DEFAULT '',
    location TEXT NOT NULL DEFAULT '',
    presence_at TEXT NOT NULL
  )`,
  `CREATE INDEX IF NOT EXISTS idx_member_presence_handle ON member_presence (handle_key)`,

  `CREATE TABLE IF NOT EXISTS ships (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL DEFAULT '',
    model TEXT NOT NULL,
    manufacturer TEXT NOT NULL DEFAULT '',
    owner_id TEXT,
    category TEXT,
    capacity_scu REAL,
    pledge INTEGER NOT NULL DEFAULT 0 CHECK (pledge IN (0, 1)),
    created_at TEXT NOT NULL DEFAULT ''
  )`,
  `CREATE INDEX IF NOT EXISTS idx_ships_owner ON ships (owner_id)`,

  `CREATE TABLE IF NOT EXISTS operations (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    location TEXT NOT NULL DEFAULT '',
    description TEXT NOT NULL DEFAULT '',
    start_time TEXT,
    status TEXT NOT NULL DEFAULT 'planned' CHECK (status IN ('planned', 'ongoing', 'done', 'cancelled')),
    created_by TEXT,
    created_at TEXT NOT NULL DEFAULT ''
  )`,
  `CREATE INDEX IF NOT EXISTS idx_operations_start ON operations (start_time)`,

  `CREATE TABLE IF NOT EXISTS participants (
    operation_id TEXT NOT NULL REFERENCES operations(id) ON DELETE CASCADE,
    member_id TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'registered' CHECK (status IN ('registered', 'confirmed', 'bench')),
    role TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (operation_id, member_id)
  )`,
  `CREATE INDEX IF NOT EXISTS idx_participants_member ON participants (member_id)`,

  `CREATE TABLE IF NOT EXISTS operation_messages (
    id TEXT PRIMARY KEY,
    operation_id TEXT NOT NULL REFERENCES operations(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    author_id TEXT NOT NULL,
    author_name TEXT NOT NULL,
    text TEXT NOT NULL,
    visible INTEGER NOT NULL DEFAULT 1 CHECK (visible IN (0, 1)),
    revision INTEGER NOT NULL DEFAULT 1,
    created_at TEXT NOT NULL,
    updated_at TEXT
  )`,
  `CREATE UNIQUE INDEX IF NOT EXISTS idx_operation_messages_order
    ON operation_messages (operation_id, seq)`,
  `CREATE INDEX IF NOT EXISTS idx_operation_messages_visible
    ON operation_messages (operation_id, visible)`,

  `CREATE TABLE IF NOT EXISTS sequences (
    name TEXT PRIMARY KEY,
    value INTEGER NOT NULL
  )`,

  `CREATE TABLE IF NOT EXISTS expenses (
    id TEXT PRIMARY KEY,
    label TEXT NOT NULL,
    amount REAL NOT NULL,
    type TEXT NOT NULL DEFAULT 'depense' CHECK (type IN ('depense', 'gain')),
    payer_id TEXT NOT NULL,
    participant_ids_json TEXT NOT NULL,
    guest_names_json TEXT NOT NULL DEFAULT '{}',
    created_by TEXT,
    created_at TEXT NOT NULL DEFAULT ''
  )`,

  `CREATE TABLE IF NOT EXISTS expense_receipts (
    id TEXT PRIMARY KEY,
    from_id TEXT NOT NULL,
    to_id TEXT NOT NULL,
    amount INTEGER NOT NULL CHECK (amount > 0),
    created_at TEXT NOT NULL
  )`,

  `CREATE TABLE IF NOT EXISTS refinery_jobs (
    id TEXT PRIMARY KEY,
    ore_uuid TEXT NOT NULL,
    ore_name TEXT NOT NULL,
    refined_name TEXT NOT NULL,
    scu REAL NOT NULL,
    deposited_at TEXT NOT NULL,
    min_per_scu REAL NOT NULL,
    yield_pct REAL NOT NULL,
    location TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL CHECK (status IN ('running', 'done')),
    owner TEXT,
    created_at TEXT NOT NULL DEFAULT ''
  )`,

  `CREATE TABLE IF NOT EXISTS stock_lots (
    id TEXT PRIMARY KEY,
    owner_id TEXT,
    owner TEXT NOT NULL,
    owner_key TEXT NOT NULL,
    commodity_uuid TEXT NOT NULL,
    name TEXT NOT NULL,
    location TEXT NOT NULL,
    location_key TEXT NOT NULL,
    quality REAL,
    qty_milli INTEGER NOT NULL CHECK (qty_milli > 0),
    unit TEXT NOT NULL CHECK (unit IN ('scu', 'u')),
    deposited_at TEXT NOT NULL,
    note TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL
  )`,
  `CREATE INDEX IF NOT EXISTS idx_stock_owner ON stock_lots (owner_id, owner_key)`,
  `CREATE INDEX IF NOT EXISTS idx_stock_merge_key
    ON stock_lots (commodity_uuid, location_key, unit)`,

  `CREATE TABLE IF NOT EXISTS stock_deposit_receipts (
    request_id TEXT PRIMARY KEY,
    owner_id TEXT NOT NULL,
    lot_id TEXT REFERENCES stock_lots(id) ON DELETE SET NULL,
    deleted_lot_id TEXT,
    created_at TEXT NOT NULL
  )`,
  `CREATE INDEX IF NOT EXISTS idx_stock_receipts_lot ON stock_deposit_receipts (lot_id)`,

  `CREATE TABLE IF NOT EXISTS component_stock (
    id TEXT PRIMARY KEY,
    owner_id TEXT NOT NULL,
    owner TEXT NOT NULL DEFAULT '',
    item_uuid TEXT NOT NULL DEFAULT '',
    name TEXT NOT NULL DEFAULT '',
    classification TEXT,
    size INTEGER,
    grade TEXT,
    item_class TEXT,
    location TEXT NOT NULL DEFAULT '',
    revision INTEGER NOT NULL DEFAULT 1,
    deleted INTEGER NOT NULL DEFAULT 0 CHECK (deleted IN (0, 1))
  )`,
  `CREATE INDEX IF NOT EXISTS idx_component_stock_active ON component_stock (deleted, owner_id)`,

  `CREATE TABLE IF NOT EXISTS salvage_sessions (
    id TEXT PRIMARY KEY,
    date TEXT NOT NULL,
    crew_json TEXT NOT NULL,
    crew_ids_json TEXT NOT NULL DEFAULT '{}',
    rmc_scu REAL NOT NULL,
    cm_scu REAL NOT NULL,
    cm_type TEXT NOT NULL DEFAULT 'Construction Rubble',
    price_rmc REAL NOT NULL,
    price_cm REAL NOT NULL,
    costs REAL NOT NULL,
    status TEXT NOT NULL,
    refinery_location TEXT NOT NULL DEFAULT '',
    seller TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    closed_at TEXT,
    closed_by TEXT,
    tricount_entry_json TEXT
  )`,

  `CREATE TABLE IF NOT EXISTS blueprints (
    recipe_key TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    category TEXT NOT NULL DEFAULT 'Non classée'
  )`,

  `CREATE TABLE IF NOT EXISTS blueprint_holders (
    recipe_key TEXT NOT NULL REFERENCES blueprints(recipe_key) ON DELETE CASCADE,
    holder_key TEXT NOT NULL,
    holder_name TEXT NOT NULL,
    PRIMARY KEY (recipe_key, holder_key)
  )`,

  `CREATE TABLE IF NOT EXISTS blueprint_wishlist (
    id TEXT PRIMARY KEY,
    owner_id TEXT NOT NULL,
    owner_name TEXT NOT NULL,
    blueprint_uuid TEXT NOT NULL,
    name TEXT NOT NULL,
    category TEXT NOT NULL DEFAULT '',
    UNIQUE (owner_id, blueprint_uuid)
  )`,
  `CREATE INDEX IF NOT EXISTS idx_wishlist_owner ON blueprint_wishlist (owner_id)`,
];

const MIGRATION_V2_STATEMENTS = [
  `CREATE TABLE IF NOT EXISTS member_presence_v2 (
    member_id TEXT PRIMARY KEY,
    handle_key TEXT NOT NULL,
    shard TEXT NOT NULL DEFAULT '',
    system_name TEXT NOT NULL DEFAULT '',
    parent_name TEXT NOT NULL DEFAULT '',
    location_name TEXT NOT NULL DEFAULT '',
    presence_at TEXT NOT NULL
  )`,
  `CREATE INDEX IF NOT EXISTS idx_member_presence_v2_handle ON member_presence_v2 (handle_key)`,
];

export function applyMigrations(runner: SqlRunner, through = Infinity): void {
  runner.exec("PRAGMA foreign_keys = ON").toArray();
  runner.exec(MIGRATION_V1_STATEMENTS[0]).toArray();
  const applied = runner.exec<{ version: number }>("SELECT version FROM schema_migrations").toArray();
  for (const [version, statements] of [
    [1, MIGRATION_V1_STATEMENTS],
    [2, MIGRATION_V2_STATEMENTS],
    [3, [`ALTER TABLE member_presence_v2 ADD COLUMN telemetry INTEGER NOT NULL DEFAULT 0 CHECK (telemetry IN (0, 1))`]],
    [4, [`CREATE TABLE IF NOT EXISTS incapacitation_receipts (
      member_id TEXT NOT NULL,
      request_id TEXT NOT NULL,
      received_at INTEGER NOT NULL,
      PRIMARY KEY (member_id, request_id)
    )`]],
    [5, [
      `CREATE TABLE IF NOT EXISTS player_alert_receipts (
        member_id TEXT NOT NULL,
        kind TEXT NOT NULL CHECK (kind IN ('incapacitation', 'death')),
        request_id TEXT NOT NULL,
        received_at INTEGER NOT NULL,
        PRIMARY KEY (member_id, kind, request_id)
      )`,
      `INSERT OR IGNORE INTO player_alert_receipts (member_id, kind, request_id, received_at)
       SELECT member_id, 'incapacitation', request_id, received_at FROM incapacitation_receipts`,
      "DROP TABLE incapacitation_receipts",
    ]],
    [6, [
      `ALTER TABLE members ADD COLUMN role TEXT NOT NULL DEFAULT 'member' CHECK (role IN ('member', 'moderator', 'admin'))`,
    ]],
    [7, []],
    [8, ["DROP TABLE IF EXISTS legacy_users"]],
    [9, [
      "ALTER TABLE members DROP COLUMN rank",
      "ALTER TABLE members DROP COLUMN joined_at",
      "ALTER TABLE members DROP COLUMN notes",
      "ALTER TABLE members DROP COLUMN created_at",
    ]],
    [10, [
      `CREATE TABLE reputation_catalog_versions (
        version TEXT PRIMARY KEY, phase TEXT NOT NULL, page INTEGER NOT NULL DEFAULT 1,
        published_at TEXT, incomplete INTEGER NOT NULL DEFAULT 0,
        retry_at INTEGER NOT NULL DEFAULT 0
      )`,
      `CREATE TABLE reputation_missions (
        version TEXT NOT NULL, definition TEXT NOT NULL, data TEXT NOT NULL,
        PRIMARY KEY(version, definition)
      )`,
      `CREATE TABLE reputation_ladders (
        version TEXT NOT NULL, organization TEXT NOT NULL, data TEXT,
        PRIMARY KEY(version, organization)
      )`,
      `CREATE TABLE reputation_events (
        member_id TEXT NOT NULL REFERENCES members(id) ON DELETE CASCADE,
        mission TEXT NOT NULL, occurred_at TEXT NOT NULL, data TEXT NOT NULL,
        PRIMARY KEY(member_id, mission)
      )`,
      `CREATE TABLE member_reputations (
        member_id TEXT PRIMARY KEY REFERENCES members(id) ON DELETE CASCADE,
        data TEXT NOT NULL, updated_at TEXT NOT NULL,
        needs_rebuild INTEGER NOT NULL DEFAULT 0
      )`,
    ]],
    [11, [
      `CREATE TABLE reputation_scmdb_versions (
        version TEXT PRIMARY KEY, published_at TEXT, metadata TEXT,
        retry_at INTEGER NOT NULL DEFAULT 0
      )`,
      `CREATE TABLE reputation_scmdb_missions (
        version TEXT NOT NULL, definition TEXT NOT NULL, parent TEXT, data TEXT NOT NULL,
        PRIMARY KEY(version, definition)
      )`,
      "CREATE INDEX scmdb_variants ON reputation_scmdb_missions(definition,parent) WHERE parent IS NOT NULL",
    ]],
    [12, ["UPDATE member_reputations SET needs_rebuild=1"]],
  ] as const) {
    if (version > through) break;
    if (applied.some((row) => row.version === version)) continue;
    runner.transactionSync(() => {
      if (version === 7) {
        const db = new DbContext(runner);
        // Only pre-V7 databases may still need to recover IDs from the old table.
        const users = applied.length > 0 && db.one("PRAGMA table_info(legacy_users)")
          ? db.all<HistoricalUser>("SELECT id, username, display_name FROM legacy_users")
          : [];
        migrateMemberIds(db, users);
      }
      for (const stmt of statements) {
        if (
          version === 6 &&
          runner
            .exec<{ name: string }>("PRAGMA table_info(members)")
            .toArray()
            .some((col) => col.name === "role")
        ) {
          continue;
        }
        runner.exec(stmt).toArray();
      }
      runner.exec(
        "INSERT INTO schema_migrations (version, applied_at) VALUES (?, ?)",
        version, new Date().toISOString()
      ).toArray();
    });
  }
}
