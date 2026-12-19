export type SqlValue = string | number | null | ArrayBuffer;
export type SqlRow = Record<string, SqlValue>;

export interface SqlCursor<T extends SqlRow = SqlRow> {
  toArray(): T[];
}

export interface SqlRunner {
  exec<T extends SqlRow = SqlRow>(query: string, ...bindings: SqlValue[]): SqlCursor<T>;
  transactionSync<T>(closure: () => T): T;
}

export class DbContext {
  readonly runner: SqlRunner;

  constructor(runner: SqlRunner) {
    this.runner = runner;
  }

  all<T extends SqlRow>(query: string, ...bindings: SqlValue[]): T[] {
    return this.runner.exec<T>(query, ...bindings).toArray();
  }

  one<T extends SqlRow>(query: string, ...bindings: SqlValue[]): T | null {
    const rows = this.all<T>(query, ...bindings);
    return rows.length > 0 ? rows[0] : null;
  }

  run(query: string, ...bindings: SqlValue[]): void {
    this.runner.exec(query, ...bindings).toArray();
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
