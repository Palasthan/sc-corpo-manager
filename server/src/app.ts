import { reportPlayerAlert } from "./domain/player-alerts";
import { Hono, type Context } from "hono";
import { authenticatedTokenHash, extractBearerToken, memberTokenHash, requireAdmin } from "./auth";
import { DbContext, type SqlRunner } from "./db/helpers";
import {
  exportDatabase,
  importFromSheetSnapshot,
  listTokens,
  revokeToken,
  upsertToken,
} from "./domain/admin";
import {
  addBlueprintWish,
  applyBlueprintNormalization,
  deleteBlueprintWish,
  fetchWikiBlueprintReference,
  importBlueprints,
  listBlueprints,
  listBlueprintWishlist,
} from "./domain/blueprints";
import {
  deleteComponentStock,
  depositComponentStock,
  editComponentStock,
  listComponentStock,
} from "./domain/component-stock";
import {
  createExpense,
  deleteExpense,
  getExpenseLedger,
  receiveExpenseSettlement,
} from "./domain/expenses";
import {
  createMemberWithToken,
  listMembers,
  parseMemberRole,
  memberForToken,
  setMemberRole,
  updateMemberPresence,
  updateMemberPresenceV2,
  updateOwnMemberProfile,
  type PublicMember,
  type PositionUpdate,
  type SavedPresence,
} from "./domain/members";
import {
  changeParticipation,
  createOperation,
  deleteOperation,
  deleteOperationMessage,
  editOperationMessage,
  getMessageCounts,
  listOperationMessages,
  listOperations,
  listParticipants,
  patchOperation,
  sendOperationMessage,
  type ParticipationStatus,
} from "./domain/operations";
import {
  createRefineryJob,
  deleteRefineryJob,
  listRefineryJobs,
  updateRefineryStatus,
} from "./domain/refinery";
import {
  closeSalvageSession,
  createSalvageSession,
  deleteSalvageSession,
  listSalvageSessions,
  patchSalvageSession,
} from "./domain/salvage";
import { createShip, deleteShip, listShips, patchShip } from "./domain/ships";
import { catalog, published } from "./domain/reputation-catalog";
import { listReputations, syncReputations } from "./domain/reputations";
import {
  deleteStockLot,
  depositStockMany,
  editStockLot,
  listStockLots,
  moveStockLots,
} from "./domain/stock";
import {
  createNotification,
  formatAuec,
  formatOperationDateParis,
  NOTIFICATION_TYPES,
  truncateText,
  validateAdminNotification,
  validateModerationNotification,
  type InvalidationSink,
  type NotificationSink,
  type SyncResource,
} from "./domain/notifications";
import { ApiError, badRequest, forbidden, notFound, unauthorized, unprocessable } from "./errors";

export interface AppOptions {
  adminApiKey?: string;
  fetchImpl?: typeof fetch;
  notify?: NotificationSink;
  issueWsTicket?: (memberId: string, tokenHash: string) => string;
  onPosition?: (position: PositionUpdate | SavedPresence) => void;
  onDirectoryChange?: () => void;
  onInvalidate?: InvalidationSink;
}

type AppVariables = {
  db: DbContext;
  member: PublicMember;
};

const BOOTSTRAP_RESOURCES = new Set([
  "reputations",
  "members",
  "ships",
  "operations",
  "participants",
  "expenses",
  "refinery",
  "stock",
  "salvage",
  "wishlist_bp",
  "component_stock",
]);

async function readJsonObject(c: Context): Promise<Record<string, unknown>> {
  let raw: unknown;
  try {
    raw = await c.req.json();
  } catch {
    throw badRequest("JSON invalide.");
  }
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    throw badRequest("Requête JSON invalide.");
  }
  return raw as Record<string, unknown>;
}

function parseOptionalInt(value: string | undefined): number | undefined {
  if (value === undefined || value === "") return undefined;
  if (!/^\d+$/.test(value)) return NaN;
  const parsed = Number(value);
  return Number.isSafeInteger(parsed) ? parsed : NaN;
}

function parseExpectedParticipation(value: string | undefined): ParticipationStatus | null | undefined {
  if (value === undefined) return undefined;
  if (value === "" || value === "null") return null;
  if (value === "registered" || value === "confirmed" || value === "bench") return value;
  throw unprocessable("Statut attendu invalide.");
}

export function createCorpoApp(runner: SqlRunner, options: AppOptions = {}): Hono<{ Variables: AppVariables }> {
  const app = new Hono<{ Variables: AppVariables }>();

  app.onError((err, c) => {
    if (err instanceof ApiError) {
      return c.json(err.toBody(), err.status);
    }
    console.error("[corpo-api]", c.req.method, c.req.path, err);
    return c.json(
      { error: { code: "internal_error", message: "Impossible de traiter la requête." } },
      500
    );
  });

  app.notFound((c) =>
    c.json({ error: { code: "not_found", message: "Route introuvable." } }, 404)
  );

  app.use("*", async (c, next) => {
    c.set("db", new DbContext(runner));
    await next();
  });

  // Public health probe
  app.get("/v1/health", (c) =>
    c.json({ ok: true, app: "Corpo Manager API", version: 4 })
  );

  // Admin routes (/v1/admin/*)
  app.use("/v1/admin/*", async (c, next) => {
    requireAdmin(c.req.header("Authorization"), options.adminApiKey);
    await next();
  });

  app.get("/v1/admin/tokens", (c) => {
    return c.json({ tokens: listTokens(c.get("db")) });
  });

  app.post("/v1/admin/tokens", async (c) => {
    const body = await readJsonObject(c);
    const record = upsertToken(c.get("db"), body);
    options.onDirectoryChange?.();
    return c.json(record, 201);
  });

  app.delete("/v1/admin/tokens/:hash", (c) => {
    const hard = c.req.query("hard") === "true";
    revokeToken(c.get("db"), decodeURIComponent(c.req.param("hash")), hard);
    options.onDirectoryChange?.();
    return c.body(null, 204);
  });

  app.get("/v1/admin/export", (c) => {
    return c.json(exportDatabase(c.get("db")));
  });

  app.post("/v1/admin/import", async (c) => {
    const body = await readJsonObject(c);
    const force = c.req.query("force") === "true";
    const report = importFromSheetSnapshot(c.get("db"), body, force);
    options.onDirectoryChange?.();
    invalidate([
      "reputations",
      "ships",
      "operations",
      "participants",
      "expenses",
      "refinery",
      "stock",
      "component_stock",
      "salvage",
      "blueprints",
      "wishlist_bp",
    ]);
    return c.json(report, 200);
  });

  const emit = options.notify ?? (() => 0);
  const invalidate = (
    resources: SyncResource[],
    actorId?: string,
    operationId?: string
  ) => {
    options.onInvalidate?.({
      resources,
      ...(actorId ? { actor_id: actorId } : {}),
      ...(operationId ? { operation_id: operationId } : {}),
    });
  };

  app.post("/v1/admin/blueprints/normalize", async (c) => {
    const reference = await fetchWikiBlueprintReference(options.fetchImpl ?? fetch);
    const result = applyBlueprintNormalization(c.get("db"), reference);
    invalidate(["blueprints"]);
    return c.json(result, 200);
  });

  app.post("/v1/admin/notify", async (c) => {
    const body = await readJsonObject(c);
    const { targets, event } = validateAdminNotification(body);
    const delivered = emit(targets, event);
    return c.json({ ok: true, id: event.id, delivered }, 200);
  });

  app.patch("/v1/admin/members/:handle/role", async (c) => {
    const body = await readJsonObject(c);
    const role = parseMemberRole(body.role);
    const handle = decodeURIComponent(c.req.param("handle"));
    const updated = setMemberRole(c.get("db"), { handle }, role, { allowAdminChanges: true });
    options.onDirectoryChange?.();
    return c.json(updated, 200);
  });

  // Member authentication middleware for all non-admin, non-health /v1/* routes
  app.use("/v1/*", async (c, next) => {
    if (c.req.path === "/v1/health" || c.req.path.startsWith("/v1/admin/")) {
      await next();
      return;
    }
    const db = c.get("db");
    const member = memberForToken(db, authenticatedTokenHash(c.req.header("Authorization")));
    if (!member) throw unauthorized();
    c.set("member", member);
    await next();
  });

  app.get("/v1/notifications/types", (c) => c.json({ types: NOTIFICATION_TYPES }));

  for (const kind of ["incapacitation", "death"] as const) {
    app.post(`/v1/${kind}`, async (c) => {
      reportPlayerAlert(c.get("db"), c.get("member"), kind, await readJsonObject(c), emit);
      return c.body(null, 204);
    });
  }

  app.post("/v1/ws-ticket", (c) => {
    if (!options.issueWsTicket) {
      throw notFound("Notifications temps réel indisponibles.");
    }
    const token = extractBearerToken(c.req.header("Authorization"))!;
    const ticket = options.issueWsTicket(c.get("member").id, memberTokenHash(token));
    return c.json({ ticket });
  });

  // Bootstrap (lecture groupée de ressources)
  app.get("/v1/bootstrap", (c) => {
    const raw = c.req.query("resources") ?? "";
    const names = [...new Set(raw.split(",").map((s) => s.trim()).filter(Boolean))];
    if (names.length === 0 || names.some((n) => !BOOTSTRAP_RESOURCES.has(n))) {
      throw badRequest("Ressources invalides.");
    }
    const db = c.get("db");
    const out: Record<string, unknown> = {};
    for (const name of names) {
      switch (name) {
        case "reputations":
          out.reputations = listReputations(db);
          break;
        case "members":
          out.members = listMembers(db, c.req.query("presence") === "v2");
          break;
        case "ships":
          out.ships = listShips(db);
          break;
        case "operations":
          out.operations = listOperations(db);
          break;
        case "participants":
          out.participants = listParticipants(db);
          break;
        case "expenses":
          out.expenses = getExpenseLedger(db);
          break;
        case "refinery":
          out.refinery = listRefineryJobs(db);
          break;
        case "stock":
          out.stock = listStockLots(db);
          break;
        case "salvage":
          out.salvage = listSalvageSessions(db);
          break;
        case "wishlist_bp":
          out.wishlist_bp = listBlueprintWishlist(db);
          break;
        case "component_stock":
          out.component_stock = listComponentStock(db);
          break;
      }
    }
    return c.json(out);
  });

  app.get("/v1/reputations", (c) => c.json(listReputations(c.get("db"))));
  app.get("/v1/reputations/catalog/versions", (c) => c.json(published(c.get("db"))));
  app.get("/v1/reputations/catalog/:version", (c) =>
    c.json(catalog(c.get("db"), c.req.param("version"))));
  app.post("/v1/reputations/sync", async (c) => {
    const actor = c.get("member");
    const changed = syncReputations(c.get("db"), actor.id, await readJsonObject(c));
    if (changed) invalidate(["reputations"], actor.id);
    return c.json({ changed, participant_counts: true });
  });

  // Members & Presence
  app.get("/v1/me", (c) => c.json(c.get("member")));
  app.get("/v1/members", (c) =>
    c.json(listMembers(c.get("db"), c.req.query("presence") === "v2"))
  );
  app.patch("/v1/members/me", async (c) => {
    const body = await readJsonObject(c);
    const profile = updateOwnMemberProfile(c.get("db"), c.get("member"), body);
    options.onDirectoryChange?.();
    return c.json(profile);
  });
  app.patch("/v1/members/:id/role", async (c) => {
    const actor = c.get("member");
    if (actor.role !== "admin") {
      throw forbidden("Action réservée aux administrateurs de la corporation.");
    }
    const body = await readJsonObject(c);
    const role = parseMemberRole(body.role);
    const targetId = decodeURIComponent(c.req.param("id"));
    const updated = setMemberRole(c.get("db"), { id: targetId }, role, {
      allowAdminChanges: false,
    });
    options.onDirectoryChange?.();
    return c.json(updated, 200);
  });
  app.post("/v1/moderation/client-update", (c) => {
    if (c.get("member").role !== "admin") {
      throw forbidden("Action réservée aux administrateurs de la corporation.");
    }
    // Older clients display the announcement and ignore the extra field.
    const event = createNotification({
      category: "announcement",
      badge: "Administration",
      title: "Mise à jour de Corpo Manager",
      body: "Vérifie la dernière version dans Paramètres → Mises à jour. Si elle est disponible, télécharge-la puis redémarre quand tu es prêt.",
      sound: false,
      icon: "download",
    });
    const delivered = emit("all", { ...event, check_for_update: true });
    return c.json({ ok: true, id: event.id, delivered });
  });
  app.post("/v1/moderation/notify", async (c) => {
    const actor = c.get("member");
    if (actor.role !== "moderator" && actor.role !== "admin") {
      throw forbidden("Action réservée aux modérateurs et administrateurs.");
    }
    const body = await readJsonObject(c);
    const { targets, event } = validateModerationNotification(actor.display_name, body);
    const delivered = emit(targets, event);
    return c.json({ ok: true, id: event.id, delivered }, 200);
  });
  app.post("/v1/moderation/members", async (c) => {
    const actor = c.get("member");
    if (actor.role !== "moderator" && actor.role !== "admin") {
      throw forbidden("Action réservée aux modérateurs et administrateurs.");
    }
    const body = await readJsonObject(c);
    const created = createMemberWithToken(c.get("db"), body);
    options.onDirectoryChange?.();
    return c.json(created, 201);
  });
  app.put("/v1/presence", async (c) => {
    const body = await readJsonObject(c);
    const saved = updateMemberPresence(c.get("db"), c.get("member"), body);
    options.onPosition?.(saved);
    return c.json(saved);
  });

  app.put("/v1/presence/v2", async (c) => {
    const body = await readJsonObject(c);
    return c.json(updateMemberPresenceV2(c.get("db"), c.get("member"), body, options.onPosition));
  });

  // Ships
  app.get("/v1/ships", (c) => c.json(listShips(c.get("db"))));
  app.post("/v1/ships", async (c) => {
    const body = await readJsonObject(c);
    const actor = c.get("member");
    const { created, ship } = createShip(c.get("db"), actor, body);
    if (created) invalidate(["ships"], actor.id);
    return c.json(ship, created ? 201 : 200);
  });
  app.patch("/v1/ships/:id", async (c) => {
    const body = await readJsonObject(c);
    const actor = c.get("member");
    const updated = patchShip(c.get("db"), actor, c.req.param("id"), body);
    invalidate(["ships"], actor.id);
    return c.json(updated);
  });
  app.delete("/v1/ships/:id", (c) => {
    const actor = c.get("member");
    deleteShip(c.get("db"), actor, c.req.param("id"));
    invalidate(["ships"], actor.id);
    return c.body(null, 204);
  });

  // Operations, Participants & Discussions
  app.get("/v1/operations", (c) => c.json(listOperations(c.get("db"))));
  app.get("/v1/operations/message-counts", (c) => {
    const raw = c.req.query("ids") ?? "";
    const ids = raw ? raw.split(",").map((s) => s.trim()).filter(Boolean) : [];
    return c.json(getMessageCounts(c.get("db"), ids));
  });
  app.post("/v1/operations", async (c) => {
    const body = await readJsonObject(c);
    const actor = c.get("member");
    const { created, operation, invitedIds } = createOperation(c.get("db"), actor, body);
    if (created) {
      invalidate(["operations", "participants"], actor.id);
    }
    if (created && invitedIds.length > 0) {
      const details = [operation.location, formatOperationDateParis(operation.start_time)]
        .filter(Boolean)
        .join(" · ");
      const suffix = details ? ` (${details})` : "";
      emit(
        invitedIds,
        createNotification({
          category: "planning_invite",
          badge: "Planning · Invitation",
          title: operation.title,
          body: `${actor.display_name} t’a invité à cette opération${suffix}.`,
          color: null,
          sound: "05-pulsar",
        })
      );
    }
    return c.json(operation, created ? 201 : 200);
  });
  app.patch("/v1/operations/:id", async (c) => {
    const body = await readJsonObject(c);
    const actor = c.get("member");
    const updated = patchOperation(c.get("db"), actor, c.req.param("id"), body);
    invalidate(["operations"], actor.id);
    return c.json(updated);
  });
  app.delete("/v1/operations/:id", (c) => {
    const actor = c.get("member");
    deleteOperation(c.get("db"), actor, c.req.param("id"));
    invalidate(["operations", "participants"], actor.id);
    return c.body(null, 204);
  });

  app.get("/v1/participants", (c) => c.json(listParticipants(c.get("db"))));
  app.put("/v1/operations/:opId/participants/:memberId", async (c) => {
    const body = await readJsonObject(c);
    const status = body.status;
    if (status !== "registered" && status !== "confirmed" && status !== "bench") {
      throw unprocessable("Statut de participation invalide.");
    }
    const expected =
      body.expected === undefined
        ? undefined
        : body.expected === null
          ? null
          : body.expected === "registered" ||
              body.expected === "confirmed" ||
              body.expected === "bench"
            ? (body.expected as ParticipationStatus)
            : (() => {
                throw unprocessable("Statut attendu invalide.");
              })();
    const actor = c.get("member");
    const targetMemberId = c.req.param("memberId");
    const result = changeParticipation(
      c.get("db"),
      actor,
      c.req.param("opId"),
      targetMemberId,
      status,
      expected
    );
    if (!result.conflict) {
      invalidate(["participants"], actor.id);
    }
    if (result.invitedOperation) {
      const op = result.invitedOperation;
      const details = [op.location, formatOperationDateParis(op.start_time)]
        .filter(Boolean)
        .join(" · ");
      const suffix = details ? ` (${details})` : "";
      emit(
        [targetMemberId],
        createNotification({
          category: "planning_invite",
          badge: "Planning · Invitation",
          title: op.title,
          body: `${actor.display_name} t’a invité à cette opération${suffix}.`,
          color: null,
          sound: "05-pulsar",
        })
      );
    }
    return c.json({ conflict: result.conflict, item: result.item });
  });
  app.delete("/v1/operations/:opId/participants/:memberId", (c) => {
    const expected = parseExpectedParticipation(c.req.query("expected"));
    const actor = c.get("member");
    const result = changeParticipation(
      c.get("db"),
      actor,
      c.req.param("opId"),
      c.req.param("memberId"),
      null,
      expected
    );
    if (!result.conflict) {
      invalidate(["participants"], actor.id);
    }
    return c.json(result);
  });

  app.get("/v1/operations/:opId/messages", (c) => {
    const from = c.req.query("from") ?? null;
    const older = c.req.query("older") === "true";
    return c.json(listOperationMessages(c.get("db"), c.req.param("opId"), from, older));
  });
  app.post("/v1/operations/:opId/messages", async (c) => {
    const body = await readJsonObject(c);
    const actor = c.get("member");
    const opId = c.req.param("opId");
    const { created, page, operationTitle, participantTargets, messageText } = sendOperationMessage(
      c.get("db"),
      actor,
      opId,
      body
    );
    if (created) {
      invalidate(["operation_messages"], actor.id, opId);
    }
    if (created && participantTargets && participantTargets.length > 0 && operationTitle) {
      emit(
        participantTargets,
        createNotification({
          category: "planning_message",
          badge: `Discussion · ${operationTitle}`,
          title: `${actor.display_name} a écrit un message`,
          body: truncateText(messageText ?? "", 160),
          color: null,
          sound: "02-echo",
        })
      );
    }
    return c.json(page, created ? 201 : 200);
  });
  app.patch("/v1/operations/:opId/messages/:msgId", async (c) => {
    const body = await readJsonObject(c);
    const actor = c.get("member");
    const opId = c.req.param("opId");
    const updated = editOperationMessage(
      c.get("db"),
      actor,
      opId,
      c.req.param("msgId"),
      body
    );
    invalidate(["operation_messages"], actor.id, opId);
    return c.json(updated);
  });
  app.delete("/v1/operations/:opId/messages/:msgId", (c) => {
    const revision = parseOptionalInt(c.req.query("revision"));
    const from = c.req.query("from") ?? null;
    const older = c.req.query("older") === "true";
    const actor = c.get("member");
    const opId = c.req.param("opId");
    const result = deleteOperationMessage(
      c.get("db"),
      actor,
      opId,
      c.req.param("msgId"),
      revision,
      from,
      older
    );
    invalidate(["operation_messages"], actor.id, opId);
    return c.json(result);
  });

  // Expenses / Tricount
  app.get("/v1/expenses", (c) => c.json(getExpenseLedger(c.get("db"))));
  app.post("/v1/expenses", async (c) => {
    const body = await readJsonObject(c);
    const actor = c.get("member");
    const { created, expense } = createExpense(c.get("db"), actor, body);
    if (created) {
      invalidate(["expenses"], actor.id);
      const targets = [
        ...new Set(
          expense.participant_ids.filter(
            (id) => !id.startsWith("guest:") && id !== actor.id
          )
        ),
      ];
      if (targets.length > 0) {
        const isGain = expense.type === "gain";
        const kindLabel = isGain ? "un gain" : "une dépense";
        emit(
          targets,
          createNotification({
            category: "tricount_entry",
            badge: isGain ? "Tricount · Nouveau gain" : "Tricount · Nouvelle dépense",
            title: expense.label,
            body: `${actor.display_name} a ajouté ${kindLabel} de ${formatAuec(expense.amount)} avec toi.`,
            color: isGain ? "#3ddc97" : "#ffb020",
            sound: "04-cascade",
          })
        );
      }
    }
    return c.json(expense, created ? 201 : 200);
  });
  app.delete("/v1/expenses/:id", (c) => {
    const actor = c.get("member");
    deleteExpense(c.get("db"), actor, c.req.param("id"));
    invalidate(["expenses"], actor.id);
    return c.body(null, 204);
  });
  app.post("/v1/expenses/receipts", async (c) => {
    const body = await readJsonObject(c);
    const actor = c.get("member");
    const { created, receipt } = receiveExpenseSettlement(c.get("db"), actor, body);
    if (created) {
      invalidate(["expenses"], actor.id);
      const targets = [receipt.from_id, receipt.to_id].filter(
        (id, index, arr) =>
          !id.startsWith("guest:") && id !== actor.id && arr.indexOf(id) === index
      );
      if (targets.length > 0) {
        emit(
          targets,
          createNotification({
            category: "tricount_settlement",
            badge: "Tricount · Règlement reçu",
            title: `Règlement confirmé · ${formatAuec(receipt.amount)}`,
            body: `${actor.display_name} a confirmé avoir reçu ton règlement.`,
            color: "#3ddc97",
            sound: "04-cascade",
            icon: "circle-check",
          })
        );
      }
    }
    return c.json(receipt, created ? 201 : 200);
  });

  // Refinery
  app.get("/v1/refinery", (c) => c.json(listRefineryJobs(c.get("db"))));
  app.post("/v1/refinery", async (c) => {
    const body = await readJsonObject(c);
    const actor = c.get("member");
    const { created, job } = createRefineryJob(c.get("db"), actor, body);
    if (created) invalidate(["refinery"], actor.id);
    return c.json(job, created ? 201 : 200);
  });
  app.patch("/v1/refinery/:id/status", async (c) => {
    const body = await readJsonObject(c);
    const actor = c.get("member");
    const updated = updateRefineryStatus(c.get("db"), actor, c.req.param("id"), body.status);
    invalidate(["refinery"], actor.id);
    return c.json(updated);
  });
  app.delete("/v1/refinery/:id", (c) => {
    const actor = c.get("member");
    deleteRefineryJob(c.get("db"), actor, c.req.param("id"));
    invalidate(["refinery"], actor.id);
    return c.body(null, 204);
  });

  // Stock (minerals & commodities)
  app.get("/v1/stock", (c) => c.json(listStockLots(c.get("db"))));
  app.post("/v1/stock/deposits", async (c) => {
    const body = await readJsonObject(c);
    const actor = c.get("member");
    const results = depositStockMany(c.get("db"), actor, body.deposits);
    invalidate(["stock"], actor.id);
    return c.json({ results });
  });
  app.post("/v1/stock/move", async (c) => {
    const body = await readJsonObject(c);
    const actor = c.get("member");
    const result = moveStockLots(c.get("db"), actor, body);
    invalidate(["stock"], actor.id);
    return c.json(result);
  });
  app.patch("/v1/stock/:id", async (c) => {
    const body = await readJsonObject(c);
    const actor = c.get("member");
    const updated = editStockLot(c.get("db"), actor, c.req.param("id"), body);
    invalidate(["stock"], actor.id);
    return c.json(updated);
  });
  app.delete("/v1/stock/:id", (c) => {
    const actor = c.get("member");
    deleteStockLot(c.get("db"), actor, c.req.param("id"));
    invalidate(["stock"], actor.id);
    return c.body(null, 204);
  });

  // Component stock
  app.get("/v1/component-stock", (c) => c.json(listComponentStock(c.get("db"))));
  app.post("/v1/component-stock/deposits", async (c) => {
    const body = await readJsonObject(c);
    const actor = c.get("member");
    const results = depositComponentStock(c.get("db"), actor, body.deposits);
    invalidate(["component_stock"], actor.id);
    return c.json({ results });
  });
  app.patch("/v1/component-stock/:id", async (c) => {
    const body = await readJsonObject(c);
    const actor = c.get("member");
    const updated = editComponentStock(c.get("db"), actor, c.req.param("id"), body);
    invalidate(["component_stock"], actor.id);
    return c.json(updated);
  });
  app.delete("/v1/component-stock/:id", (c) => {
    const expectedRevision = parseOptionalInt(c.req.query("expectedRevision"));
    const actor = c.get("member");
    const result = deleteComponentStock(
      c.get("db"),
      actor,
      c.req.param("id"),
      expectedRevision
    );
    invalidate(["component_stock"], actor.id);
    return c.json(result);
  });

  // Salvage
  app.get("/v1/salvage", (c) => c.json(listSalvageSessions(c.get("db"))));
  app.post("/v1/salvage", async (c) => {
    const body = await readJsonObject(c);
    const actor = c.get("member");
    const { created, session } = createSalvageSession(c.get("db"), actor, body);
    if (created) invalidate(["salvage"], actor.id);
    return c.json(session, created ? 201 : 200);
  });
  app.patch("/v1/salvage/:id", async (c) => {
    const body = await readJsonObject(c);
    const actor = c.get("member");
    const updated = patchSalvageSession(c.get("db"), actor, c.req.param("id"), body);
    invalidate(["salvage"], actor.id);
    return c.json(updated);
  });
  app.post("/v1/salvage/:id/close", async (c) => {
    const body = await readJsonObject(c);
    const actor = c.get("member");
    const { closedNow, session, tricountEntry } = closeSalvageSession(
      c.get("db"),
      actor,
      c.req.param("id"),
      body
    );
    if (closedNow) {
      invalidate(tricountEntry ? ["salvage", "expenses"] : ["salvage"], actor.id);
    }
    if (closedNow && tricountEntry) {
      const targets = [
        ...new Set(
          tricountEntry.participant_ids.filter(
            (id) => !id.startsWith("guest:") && id !== actor.id
          )
        ),
      ];
      if (targets.length > 0) {
        emit(
          targets,
          createNotification({
            category: "tricount_entry",
            badge: "Tricount · Nouveau gain",
            title: tricountEntry.label,
            body: `${actor.display_name} a clôturé la session (${formatAuec(tricountEntry.amount)} à partager).`,
            color: "#3ddc97",
            sound: "04-cascade",
          })
        );
      }
    }
    return c.json(session);
  });
  app.delete("/v1/salvage/:id", (c) => {
    const actor = c.get("member");
    deleteSalvageSession(c.get("db"), actor, c.req.param("id"));
    invalidate(["salvage"], actor.id);
    return c.body(null, 204);
  });

  // Blueprints & Wishlist
  app.get("/v1/blueprints", (c) => c.json(listBlueprints(c.get("db"))));
  app.post("/v1/blueprints/import", async (c) => {
    const body = await readJsonObject(c);
    const actor = c.get("member");
    const { result, unlockedWishlistByOwner } = importBlueprints(c.get("db"), actor, body);
    if (result.added > 0 || result.wishlist_removed > 0) {
      invalidate(
        result.wishlist_removed > 0 ? ["blueprints", "wishlist_bp"] : ["blueprints"],
        actor.id
      );
    }
    for (const [ownerId, recipeNames] of unlockedWishlistByOwner) {
      const count = recipeNames.length;
      const title =
        count === 1
          ? `${actor.display_name} a débloqué ${recipeNames[0]}`
          : `${actor.display_name} a débloqué ${count} blueprints de ta wishlist`;
      const text =
        count === 1
          ? "Recette de ta wishlist maintenant disponible dans la corporation."
          : recipeNames.slice(0, 4).join(", ") + (count > 4 ? ` (+${count - 4})` : "");
      emit(
        [ownerId],
        createNotification({
          category: "blueprint_wishlist_unlocked",
          badge: "Blueprints · Wishlist",
          title,
          body: text,
          color: "#ae95ff",
          sound: "06-aurore",
        })
      );
    }
    return c.json(result);
  });
  app.get("/v1/blueprints/wishlist", (c) => c.json(listBlueprintWishlist(c.get("db"))));
  app.post("/v1/blueprints/wishlist", async (c) => {
    const body = await readJsonObject(c);
    const actor = c.get("member");
    const { created, wish } = addBlueprintWish(c.get("db"), actor, body);
    if (created) invalidate(["wishlist_bp"], actor.id);
    return c.json(wish, created ? 201 : 200);
  });
  app.delete("/v1/blueprints/wishlist/:id", (c) => {
    const actor = c.get("member");
    deleteBlueprintWish(c.get("db"), actor, c.req.param("id"));
    invalidate(["wishlist_bp"], actor.id);
    return c.body(null, 204);
  });

  return app;
}
