import { DurableObject } from "cloudflare:workers";
import { createCorpoApp } from "./app";
import type { SqlCursor, SqlRow, SqlRunner, SqlValue } from "./db/helpers";
import { applyMigrations } from "./db/schema";
import type { Env } from "./index";

export class CorpoDatabase extends DurableObject<Env> {
  private readonly app: ReturnType<typeof createCorpoApp>;

  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    const runner: SqlRunner = {
      exec: <T extends SqlRow = SqlRow>(query: string, ...bindings: SqlValue[]): SqlCursor<T> =>
        this.ctx.storage.sql.exec<T>(query, ...bindings),
      transactionSync: <T>(closure: () => T): T => this.ctx.storage.transactionSync(closure),
    };
    ctx.blockConcurrencyWhile(async () => {
      applyMigrations(runner);
    });
    this.app = createCorpoApp(runner, { adminApiKey: env.ADMIN_API_KEY });
  }

  async fetch(request: Request): Promise<Response> {
    return this.app.fetch(request);
  }
}
