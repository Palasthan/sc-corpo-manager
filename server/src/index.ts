import { Hono } from "hono";
export { CorpoDatabase } from "./corpo-do";

export interface Env {
  CORPO_DB: DurableObjectNamespace;
  CORPO_ID?: string;
  ADMIN_API_KEY?: string;
}

const worker = new Hono<{ Bindings: Env }>();

worker.get("/v1/health", (c) =>
  c.json({ ok: true, app: "Corpo Manager API", version: 4 })
);

worker.all("/v1/*", async (c) => {
  const id = c.env.CORPO_DB.idFromName(c.env.CORPO_ID || "default");
  const stub = c.env.CORPO_DB.get(id);
  return stub.fetch(c.req.raw);
});

worker.notFound((c) =>
  c.json({ error: { code: "not_found", message: "Route introuvable." } }, 404)
);

export default {
  fetch: worker.fetch,
  async scheduled(_event: ScheduledController, env: Env) {
    const id = env.CORPO_DB.idFromName(env.CORPO_ID || "default");
    const response = await env.CORPO_DB.get(id).fetch("https://internal/catalog-refresh", { method: "POST" });
    if (!response.ok) throw new Error("Échec du rafraîchissement du catalogue");
  },
};
