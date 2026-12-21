import type { DbContext } from "../db/helpers";
import { conflict, forbidden, notFound, unprocessable } from "../errors";
import { listMembers, type PublicMember } from "./members";
import { isGenericId } from "./text";

export type OperationStatus = "planned" | "ongoing" | "done" | "cancelled";
export type ParticipationStatus = "registered" | "confirmed" | "bench";

export interface Operation {
  id: string;
  title: string;
  location: string;
  description: string;
  start_time: string | null;
  status: OperationStatus;
  created_by: string | null;
  created_at: string;
}

export interface Participant {
  operation_id: string;
  member_id: string;
  status: ParticipationStatus;
  role: string;
}

export interface DiscussionMessage {
  id: string;
  author: string;
  name: string;
  text: string;
  created_at: string;
  revision: number;
  updated_at?: string;
}

export interface DiscussionPage {
  count: number;
  older: boolean;
  messages: DiscussionMessage[];
}

interface OperationRow {
  [key: string]: string | number | null | ArrayBuffer;
  id: string;
  title: string;
  location: string;
  description: string;
  start_time: string | null;
  status: string;
  created_by: string | null;
  created_at: string;
}

interface ParticipantRow {
  [key: string]: string | number | null | ArrayBuffer;
  operation_id: string;
  member_id: string;
  status: string;
  role: string;
}

interface MessageRow {
  [key: string]: string | number | null | ArrayBuffer;
  id: string;
  operation_id: string;
  seq: number;
  author_id: string;
  author_name: string;
  text: string;
  visible: number;
  revision: number;
  created_at: string;
  updated_at: string | null;
}

const VALID_OP_STATUSES = new Set<OperationStatus>(["planned", "ongoing", "done", "cancelled"]);
const VALID_PARTICIPATION_STATUSES = new Set<ParticipationStatus>([
  "registered",
  "confirmed",
  "bench",
]);

function rowToOperation(row: OperationRow): Operation {
  return {
    id: row.id,
    title: row.title,
    location: row.location,
    description: row.description,
    start_time: row.start_time,
    status: VALID_OP_STATUSES.has(row.status as OperationStatus)
      ? (row.status as OperationStatus)
      : "planned",
    created_by: row.created_by,
    created_at: row.created_at,
  };
}

function rowToParticipant(row: ParticipantRow): Participant {
  return {
    operation_id: row.operation_id,
    member_id: row.member_id,
    status: VALID_PARTICIPATION_STATUSES.has(row.status as ParticipationStatus)
      ? (row.status as ParticipationStatus)
      : "registered",
    role: row.role,
  };
}

function rowToMessage(row: MessageRow): DiscussionMessage {
  const msg: DiscussionMessage = {
    id: row.id,
    author: row.author_id,
    name: row.author_name,
    text: row.text,
    created_at: row.created_at,
    revision: row.revision,
  };
  if (row.updated_at) msg.updated_at = row.updated_at;
  return msg;
}

export function listOperations(db: DbContext): Operation[] {
  return db.all<OperationRow>("SELECT * FROM operations").map(rowToOperation);
}

export function listParticipants(db: DbContext): Participant[] {
  return db.all<ParticipantRow>("SELECT * FROM participants").map(rowToParticipant);
}

export function createOperation(
  db: DbContext,
  member: PublicMember,
  body: Record<string, unknown>
): { created: boolean; operation: Operation; invitedIds: string[] } {
  const { id, data, invitees } = body;
  if (typeof id !== "string" || !/^op_[a-zA-Z0-9-]{1,60}$/.test(id)) {
    throw unprocessable("Identifiant invalide.");
  }

  return db.transaction(() => {
    const existing = db.one<OperationRow>("SELECT * FROM operations WHERE id = ?", id);
    if (existing) {
      if (existing.created_by !== member.id) {
        throw forbidden();
      }
      return { created: false, operation: rowToOperation(existing), invitedIds: [] };
    }

    const opData = data as Record<string, unknown> | undefined;
    if (
      !opData ||
      typeof opData.title !== "string" ||
      !opData.title.trim() ||
      typeof opData.start_time !== "string" ||
      !Number.isFinite(Date.parse(opData.start_time)) ||
      typeof opData.location !== "string" ||
      typeof opData.description !== "string" ||
      !Array.isArray(invitees)
    ) {
      throw unprocessable("Opération invalide.");
    }

    const guests = [...new Set(invitees)];
    const directory = new Set(listMembers(db).map((p) => p.id));
    if (
      guests.some((target) => typeof target !== "string" || target === member.id || !directory.has(target))
    ) {
      throw unprocessable("Invité invalide.");
    }

    const operation: Operation = {
      id,
      title: opData.title.trim(),
      location: opData.location,
      description: opData.description,
      start_time: opData.start_time,
      status: "planned",
      created_by: member.id,
      created_at: new Date().toISOString(),
    };

    db.run(
      `INSERT INTO operations (id, title, location, description, start_time, status, created_by, created_at)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?)`,
      operation.id,
      operation.title,
      operation.location,
      operation.description,
      operation.start_time,
      operation.status,
      operation.created_by,
      operation.created_at
    );

    for (const target of guests as string[]) {
      db.run(
        `INSERT INTO participants (operation_id, member_id, status, role)
         VALUES (?, ?, 'registered', '')`,
        operation.id,
        target
      );
    }

    return { created: true, operation, invitedIds: guests as string[] };
  });
}

export function patchOperation(
  db: DbContext,
  member: PublicMember,
  id: string,
  body: Record<string, unknown>
): Operation {
  if (!isGenericId(id)) {
    throw unprocessable("Identifiant invalide.");
  }

  return db.transaction(() => {
    const existing = db.one<OperationRow>("SELECT * FROM operations WHERE id = ?", id);
    if (!existing) {
      throw notFound("Opération introuvable.", "operation_missing");
    }
    if (existing.created_by !== member.id) {
      throw forbidden();
    }
    if (body.created_by !== undefined && body.created_by !== member.id) {
      throw forbidden();
    }

    const status =
      body.status !== undefined
        ? VALID_OP_STATUSES.has(body.status as OperationStatus)
          ? (body.status as OperationStatus)
          : (() => {
              throw unprocessable("Statut d’opération invalide.");
            })()
        : (existing.status as OperationStatus);

    const title =
      body.title !== undefined
        ? typeof body.title === "string" && body.title.trim()
          ? body.title.trim()
          : (() => {
              throw unprocessable("Titre invalide.");
            })()
        : existing.title;

    const startTime =
      body.start_time !== undefined
        ? typeof body.start_time === "string" && Number.isFinite(Date.parse(body.start_time))
          ? body.start_time
          : (() => {
              throw unprocessable("Date d’opération invalide.");
            })()
        : existing.start_time;

    const location = typeof body.location === "string" ? body.location : existing.location;
    const description =
      typeof body.description === "string" ? body.description : existing.description;

    db.run(
      `UPDATE operations SET title = ?, location = ?, description = ?, start_time = ?, status = ?
       WHERE id = ?`,
      title,
      location,
      description,
      startTime,
      status,
      id
    );

    return {
      ...rowToOperation(existing),
      title,
      location,
      description,
      start_time: startTime,
      status,
    };
  });
}

export function deleteOperation(db: DbContext, member: PublicMember, id: string): void {
  if (!isGenericId(id)) {
    throw unprocessable("Identifiant invalide.");
  }
  db.transaction(() => {
    const existing = db.one<OperationRow>("SELECT * FROM operations WHERE id = ?", id);
    if (!existing) return;
    if (existing.created_by !== member.id) {
      throw forbidden();
    }
    // Foreign keys cascade participants & operation_messages, explicit cleanup for extra safety.
    db.run("DELETE FROM operation_messages WHERE operation_id = ?", id);
    db.run("DELETE FROM participants WHERE operation_id = ?", id);
    db.run("DELETE FROM operations WHERE id = ?", id);
  });
}

export function changeParticipation(
  db: DbContext,
  member: PublicMember,
  operationId: string,
  memberId: string,
  status: ParticipationStatus | null,
  expected: ParticipationStatus | null | undefined
): { conflict: boolean; item: Participant | null; invitedOperation?: Operation } {
  return db.transaction(() => {
    const op = db.one<OperationRow>("SELECT * FROM operations WHERE id = ?", operationId);
    const old = db.one<ParticipantRow>(
      "SELECT * FROM participants WHERE operation_id = ? AND member_id = ?",
      operationId,
      memberId
    );
    const current: ParticipationStatus | null = old
      ? rowToParticipant(old).status
      : null;
    const own = memberId === member.id;

    if (!op) {
      if (own && expected != null) {
        throw conflict("participation_conflict", "La participation a changé.", {
          conflict: true,
          item: null,
        });
      }
      throw forbidden("Action de participation refusée.");
    }

    if (
      own
        ? status !== null && status !== "confirmed" && status !== "bench"
        : op.created_by !== member.id || (status !== null && status !== "registered")
    ) {
      throw forbidden("Action de participation refusée.");
    }

    if (current === status) {
      return { conflict: false, item: old ? rowToParticipant(old) : null };
    }

    if (expected !== undefined && expected !== current) {
      throw conflict("participation_conflict", "La participation a changé.", {
        conflict: true,
        item: old ? rowToParticipant(old) : null,
      });
    }

    if (!own && current !== null && current !== "registered") {
      throw forbidden("Action de participation refusée.");
    }

    if (status === null) {
      if (old) {
        db.run(
          "DELETE FROM participants WHERE operation_id = ? AND member_id = ?",
          operationId,
          memberId
        );
      }
      return { conflict: false, item: null };
    }

    if (!own && !listMembers(db).some((person) => person.id === memberId)) {
      throw forbidden("Action de participation refusée.");
    }

    const role = old?.role ?? "";
    const item: Participant = {
      operation_id: operationId,
      member_id: memberId,
      status,
      role,
    };

    db.run(
      `INSERT INTO participants (operation_id, member_id, status, role)
       VALUES (?, ?, ?, ?)
       ON CONFLICT(operation_id, member_id) DO UPDATE SET
         status = excluded.status,
         role = excluded.role`,
      item.operation_id,
      item.member_id,
      item.status,
      item.role
    );

    const newlyInvited = !own && status === "registered" && current !== "registered";
    return {
      conflict: false,
      item,
      ...(newlyInvited ? { invitedOperation: rowToOperation(op) } : {}),
    };
  });
}

export function getMessageCounts(db: DbContext, operationIds: string[]): Record<string, number> {
  const existingOps = new Set(
    db.all<{ id: string }>("SELECT id FROM operations").map((r) => r.id)
  );
  const counts: Record<string, number> = {};
  for (const id of operationIds) {
    if (existingOps.has(id)) counts[id] = 0;
  }
  const wanted = Object.keys(counts);
  if (wanted.length === 0) return counts;

  const rows = db.all<{ operation_id: string; cnt: number }>(
    `SELECT operation_id, COUNT(*) AS cnt
     FROM operation_messages
     WHERE visible = 1
     GROUP BY operation_id`
  );
  for (const row of rows) {
    if (Object.prototype.hasOwnProperty.call(counts, row.operation_id)) {
      counts[row.operation_id] = Number(row.cnt);
    }
  }
  return counts;
}

function buildMessagePage(
  db: DbContext,
  operationId: string,
  from?: string | null,
  older = false
): DiscussionPage {
  const all = db.all<MessageRow>(
    "SELECT * FROM operation_messages WHERE operation_id = ? ORDER BY seq ASC",
    operationId
  );
  const anchor = from ? all.findIndex((row) => row.id === from) : -1;
  const before =
    anchor >= 0 ? all.slice(0, anchor).filter((row) => row.visible !== 0).length : null;
  const visible = all.filter((row) => row.visible !== 0);
  const start = Math.max(0, before === null ? visible.length - 50 : before - (older ? 50 : 0));
  return {
    count: visible.length,
    older: start > 0,
    messages: visible.slice(start).map(rowToMessage),
  };
}

export function listOperationMessages(
  db: DbContext,
  operationId: string,
  from?: string | null,
  older = false
): DiscussionPage {
  const op = db.one<OperationRow>("SELECT * FROM operations WHERE id = ?", operationId);
  if (!op) {
    throw notFound("Opération introuvable.", "operation_missing");
  }
  return buildMessagePage(db, operationId, from, older);
}

export function sendOperationMessage(
  db: DbContext,
  member: PublicMember,
  operationId: string,
  body: Record<string, unknown>
): {
  created: boolean;
  page: DiscussionPage;
  operationTitle?: string;
  participantTargets?: string[];
  messageText?: string;
} {
  const id = body.id;
  if (typeof id !== "string" || !/^msg_[0-9a-f-]{36}$/.test(id)) {
    throw unprocessable("Identifiant invalide.");
  }
  const text = typeof body.text === "string" ? body.text.trim() : "";
  if (!text || [...text].length > 2000) {
    throw unprocessable("Message invalide.", "message_text");
  }
  const from = typeof body.from === "string" ? body.from : null;
  const older = body.older === true;

  return db.transaction(() => {
    const op = db.one<OperationRow>("SELECT * FROM operations WHERE id = ?", operationId);
    if (!op) {
      throw notFound("Opération introuvable.", "operation_missing");
    }

    const previous = db.one<MessageRow>(
      "SELECT * FROM operation_messages WHERE id = ? AND operation_id = ?",
      id,
      operationId
    );
    if (previous) {
      if (previous.author_id !== member.id) {
        throw forbidden();
      }
      // Retry of an already sent message (even if subsequently edited or deleted).
      return { created: false, page: buildMessagePage(db, operationId, from, older) };
    }

    const seq = db.nextSequence("operation_messages");
    const now = new Date().toISOString();
    db.run(
      `INSERT INTO operation_messages
         (id, operation_id, seq, author_id, author_name, text, visible, revision, created_at, updated_at)
       VALUES (?, ?, ?, ?, ?, ?, 1, 1, ?, NULL)`,
      id,
      operationId,
      seq,
      member.id,
      member.display_name,
      text,
      now
    );

    const participants = db.all<{ member_id: string }>(
      `SELECT member_id FROM participants
       WHERE operation_id = ? AND status IN ('registered', 'bench', 'confirmed') AND member_id != ?`,
      operationId,
      member.id
    );

    return {
      created: true,
      page: buildMessagePage(db, operationId, from, older),
      operationTitle: op.title,
      participantTargets: participants.map((p) => p.member_id),
      messageText: text,
    };
  });
}

export function editOperationMessage(
  db: DbContext,
  member: PublicMember,
  operationId: string,
  messageId: string,
  body: Record<string, unknown>
): DiscussionPage {
  if (!/^msg_[0-9a-f-]{36}$/.test(messageId)) {
    throw unprocessable("Identifiant invalide.");
  }
  const text = typeof body.text === "string" ? body.text.trim() : "";
  if (!text || [...text].length > 2000) {
    throw unprocessable("Message invalide.", "message_text");
  }
  const revision = body.revision;
  const from = typeof body.from === "string" ? body.from : null;
  const older = body.older === true;

  return db.transaction(() => {
    const op = db.one<OperationRow>("SELECT * FROM operations WHERE id = ?", operationId);
    if (!op) {
      throw notFound("Opération introuvable.", "operation_missing");
    }
    const previous = db.one<MessageRow>(
      "SELECT * FROM operation_messages WHERE id = ? AND operation_id = ?",
      messageId,
      operationId
    );
    if (!previous) {
      throw notFound("Message introuvable.");
    }
    if (previous.author_id !== member.id) {
      throw forbidden();
    }
    if (previous.visible === 0 || previous.revision !== revision) {
      throw conflict("message_conflict", "Le message a changé.");
    }

    db.run(
      `UPDATE operation_messages
       SET text = ?, revision = revision + 1, updated_at = ?
       WHERE id = ? AND operation_id = ?`,
      text,
      new Date().toISOString(),
      messageId,
      operationId
    );

    return buildMessagePage(db, operationId, from, older);
  });
}

export function deleteOperationMessage(
  db: DbContext,
  member: PublicMember,
  operationId: string,
  messageId: string,
  revision: number | undefined,
  from?: string | null,
  older = false
): DiscussionPage {
  if (!/^msg_[0-9a-f-]{36}$/.test(messageId)) {
    throw unprocessable("Identifiant invalide.");
  }

  return db.transaction(() => {
    const op = db.one<OperationRow>("SELECT * FROM operations WHERE id = ?", operationId);
    if (!op) {
      throw notFound("Opération introuvable.", "operation_missing");
    }
    const previous = db.one<MessageRow>(
      "SELECT * FROM operation_messages WHERE id = ? AND operation_id = ?",
      messageId,
      operationId
    );
    if (!previous) {
      throw notFound("Message introuvable.");
    }
    if (previous.author_id !== member.id && op.created_by !== member.id) {
      throw forbidden();
    }
    if (previous.visible === 0) {
      return buildMessagePage(db, operationId, from, older);
    }
    if (previous.revision !== revision) {
      throw conflict("message_conflict", "Le message a changé.");
    }

    db.run(
      `UPDATE operation_messages
       SET visible = 0, text = '', revision = revision + 1, updated_at = ?
       WHERE id = ? AND operation_id = ?`,
      new Date().toISOString(),
      messageId,
      operationId
    );

    return buildMessagePage(db, operationId, from, older);
  });
}
