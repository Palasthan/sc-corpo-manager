export type SqlValue = string | number | null | ArrayBuffer;
export type SqlRow = Record<string, SqlValue>;

export interface SqlCursor<T extends SqlRow = SqlRow> {
  toArray(): T[];
  readonly rowsRead?: number;
}

export interface SqlRunner {
  exec<T extends SqlRow = SqlRow>(query: string, ...bindings: SqlValue[]): SqlCursor<T>;
  transactionSync<T>(closure: () => T): T;
}

export interface RequestMetrics {
  dbMs: number;
  rowsRead: number;
}

export class DbContext {
  readonly runner: SqlRunner;
  readonly metrics: RequestMetrics = { dbMs: 0, rowsRead: 0 };

  constructor(runner: SqlRunner) {
    this.runner = runner;
  }

  all<T extends SqlRow>(query: string, ...bindings: SqlValue[]): T[] {
    const start = Date.now();
    const cursor = this.runner.exec<T>(query, ...bindings);
    const rows = cursor.toArray();
    this.metrics.dbMs += Date.now() - start;
    this.metrics.rowsRead += cursor.rowsRead ?? rows.length;
    return rows;
  }

  one<T extends SqlRow>(query: string, ...bindings: SqlValue[]): T | null {
    const rows = this.all<T>(query, ...bindings);
    return rows.length > 0 ? rows[0] : null;
  }

  run(query: string, ...bindings: SqlValue[]): void {
    const start = Date.now();
    const cursor = this.runner.exec(query, ...bindings);
    cursor.toArray();
    this.metrics.dbMs += Date.now() - start;
    this.metrics.rowsRead += cursor.rowsRead ?? 0;
  }

  transaction<T>(closure: () => T): T {
    return this.runner.transactionSync(closure);
  }

  nextSequence(name: string): number {
    this.run(
      `INSERT INTO sequences (name, value) VALUES (?, 1)
       ON CONFLICT(name) DO UPDATE SET value = value + 1`,
      name
    );
    const row = this.one<{ value: number }>("SELECT value FROM sequences WHERE name = ?", name);
    return row?.value ?? 1;
  }

  setSequenceAtLeast(name: string, value: number): void {
    this.run(
      `INSERT INTO sequences (name, value) VALUES (?, ?)
       ON CONFLICT(name) DO UPDATE SET value = MAX(value, excluded.value)`,
      name,
      value
    );
  }
}
