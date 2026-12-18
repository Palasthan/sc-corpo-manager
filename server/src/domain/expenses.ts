import { jsonDigest } from "../crypto";
import type { DbContext } from "../db/helpers";
import { conflict, forbidden, unprocessable } from "../errors";
import type { PublicMember } from "./members";
import { isGenericId } from "./text";

export const SALVAGE_GAIN_PREFIX = "salvage_gain_";

export interface Expense {
  id: string;
  label: string;
  amount: number;
  type: "depense" | "gain";
  payer_id: string;
  participant_ids: string[];
  created_by?: string;
  created_at: string;
  guest_names?: Record<string, string>;
}

export interface ExpenseReceipt {
  id: string;
  from_id: string;
  to_id: string;
  amount: number;
  created_at: string;
}

export interface ExpenseLedger {
  entries: Expense[];
  receipts: ExpenseReceipt[];
  revision: string;
}

interface ExpenseRow {
  [key: string]: string | number | null | ArrayBuffer;
  id: string;
  label: string;
  amount: number;
  type: string;
  payer_id: string;
  participant_ids_json: string;
  guest_names_json: string;
  created_by: string | null;
  created_at: string;
}

interface ReceiptRow {
  [key: string]: string | number | null | ArrayBuffer;
  id: string;
  from_id: string;
  to_id: string;
  amount: number;
  created_at: string;
}

interface SalvageGainRow {
  [key: string]: string | number | null | ArrayBuffer;
  tricount_entry_json: string;
}

function rowToExpense(row: ExpenseRow): Expense {
  const expense: Expense = {
    id: row.id,
    label: row.label,
    amount: row.amount,
    type: row.type === "gain" ? "gain" : "depense",
    payer_id: row.payer_id,
    participant_ids: JSON.parse(row.participant_ids_json || "[]"),
    created_at: row.created_at,
  };
  if (row.created_by) expense.created_by = row.created_by;
  const guests = JSON.parse(row.guest_names_json || "{}") as Record<string, string>;
  if (guests && Object.keys(guests).length > 0) {
    expense.guest_names = guests;
  }
  return expense;
}

function rowToReceipt(row: ReceiptRow): ExpenseReceipt {
  return {
    id: row.id,
    from_id: row.from_id,
    to_id: row.to_id,
    amount: row.amount,
    created_at: row.created_at,
  };
}

export function getExpenseLedger(db: DbContext): ExpenseLedger {
  const manualRows = db.all<ExpenseRow>("SELECT * FROM expenses ORDER BY id ASC");
  const salvageGains = db.all<SalvageGainRow>(
    "SELECT tricount_entry_json FROM salvage_sessions WHERE status = 'Clôturé' AND tricount_entry_json IS NOT NULL ORDER BY id ASC"
  );
  const receiptRows = db.all<ReceiptRow>("SELECT * FROM expense_receipts ORDER BY id ASC");

  const entries: Expense[] = manualRows.map(rowToExpense);
  for (const row of salvageGains) {
    try {
      const entry = JSON.parse(row.tricount_entry_json) as Expense;
      if (entry && typeof entry.id === "string") entries.push(entry);
    } catch {
      // Ignore malformed legacy entry.
    }
  }
  const receipts = receiptRows.map(rowToReceipt);
  return {
    entries,
    receipts,
    revision: jsonDigest([entries, receipts]),
  };
}

export function createExpense(
  db: DbContext,
  member: PublicMember,
  body: Record<string, unknown>
): { created: boolean; expense: Expense } {
  const id = body.id ? String(body.id) : "id_" + crypto.randomUUID();
  if (!isGenericId(id)) {
    throw unprocessable("Identifiant invalide.");
  }
  if (id.startsWith(SALVAGE_GAIN_PREFIX)) {
    throw forbidden("Le gain est lié à une session de salvage clôturée.");
  }

  return db.transaction(() => {
    const existing = db.one<ExpenseRow>("SELECT * FROM expenses WHERE id = ?", id);
    if (existing) {
      if (existing.created_by && existing.created_by !== member.id) {
        throw forbidden();
      }
      return { created: false, expense: rowToExpense(existing) };
    }

    if (
      typeof body.label !== "string" ||
      !body.label.trim() ||
      typeof body.amount !== "number" ||
      !Number.isFinite(body.amount) ||
      typeof body.payer_id !== "string" ||
      !body.payer_id.trim() ||
      !Array.isArray(body.participant_ids) ||
      body.participant_ids.length === 0 ||
      body.participant_ids.some((p) => typeof p !== "string" || !p.trim())
    ) {
      throw unprocessable("Écriture Tricount invalide.");
    }

    const type: "depense" | "gain" = body.type === "gain" ? "gain" : "depense";
    const guestNames: Record<string, string> = {};
    if (body.guest_names && typeof body.guest_names === "object" && !Array.isArray(body.guest_names)) {
      for (const [k, v] of Object.entries(body.guest_names as Record<string, unknown>)) {
        if (typeof v === "string") guestNames[k] = v;
      }
    }
    const createdAt =
      typeof body.created_at === "string" ? body.created_at : new Date().toISOString();

    db.run(
      `INSERT INTO expenses (id, label, amount, type, payer_id, participant_ids_json, guest_names_json, created_by, created_at)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)`,
      id,
      body.label,
      body.amount,
      type,
      body.payer_id,
      JSON.stringify(body.participant_ids),
      JSON.stringify(guestNames),
      member.id,
      createdAt
    );

    const saved = db.one<ExpenseRow>("SELECT * FROM expenses WHERE id = ?", id)!;
    return { created: true, expense: rowToExpense(saved) };
  });
}

export function deleteExpense(db: DbContext, member: PublicMember, id: string): void {
  if (!isGenericId(id)) {
    throw unprocessable("Identifiant invalide.");
  }
  if (id.startsWith(SALVAGE_GAIN_PREFIX)) {
    throw forbidden("Le gain est lié à une session de salvage clôturée.");
  }

  db.transaction(() => {
    const existing = db.one<ExpenseRow>("SELECT * FROM expenses WHERE id = ?", id);
    if (!existing) return;
    if (!existing.created_by || existing.created_by !== member.id) {
      throw forbidden();
    }
    db.run("DELETE FROM expenses WHERE id = ?", id);
  });
}

export function computeBalances(ledger: Pick<ExpenseLedger, "entries" | "receipts">): Map<string, bigint> {
  const balances = new Map<string, bigint>();
  const add = (id: string, delta: bigint) => {
    balances.set(id, (balances.get(id) ?? 0n) + delta);
  };

  for (const entry of ledger.entries) {
    const participants = entry.participant_ids;
    if (!Array.isArray(participants) || participants.length === 0 || !Number.isFinite(entry.amount)) {
      continue;
    }
    const clamped = Math.max(0, Math.min(Number.MAX_SAFE_INTEGER, Math.round(entry.amount)));
    const amount = BigInt(clamped);
    const sign = entry.type === "gain" ? -1n : 1n;
    const count = BigInt(participants.length);
    const base = amount / count;
    const remainder = Number(amount % count);

    add(entry.payer_id, sign * amount);
    for (let i = 0; i < participants.length; i++) {
      const share = base + (i < remainder ? 1n : 0n);
      add(participants[i], -sign * share);
    }
  }

  for (const receipt of ledger.receipts) {
    const amt = BigInt(receipt.amount);
    add(receipt.from_id, amt);
    add(receipt.to_id, -amt);
  }

  return balances;
}

export function isSuggestedSettlement(
  balances: Map<string, bigint>,
  fromId: string,
  toId: string,
  amount: number
): boolean {
  const limit = BigInt(Number.MAX_SAFE_INTEGER);
  const requested = BigInt(amount);
  const debtors: Array<[string, bigint]> = [];
  const creditors: Array<[string, bigint]> = [];

  for (const [id, net] of balances) {
    if (net < 0n) debtors.push([id, -net]);
    if (net > 0n) creditors.push([id, net]);
  }

  const compare = ([a, x]: [string, bigint], [b, y]: [string, bigint]) =>
    y > x ? 1 : y < x ? -1 : a < b ? -1 : a > b ? 1 : 0;

  debtors.sort(compare);
  creditors.sort(compare);

  for (let i = 0, j = 0; i < debtors.length && j < creditors.length; ) {
    const [from, debt] = debtors[i];
    const [to, credit] = creditors[j];
    const total = debt < credit ? debt : credit;
    const suggested = total < limit ? total : limit;
    if (from === fromId && to === toId && requested === suggested) {
      return true;
    }
    debtors[i][1] = debt - total;
    creditors[j][1] = credit - total;
    if (debtors[i][1] === 0n) i++;
    if (creditors[j][1] === 0n) j++;
  }
  return false;
}

export function receiveExpenseSettlement(
  db: DbContext,
  member: PublicMember,
  body: Record<string, unknown>
): { created: boolean; receipt: ExpenseReceipt } {
  const { from_id, to_id, amount, revision } = body;
  if (
    typeof from_id !== "string" ||
    !from_id ||
    from_id.length > 160 ||
    typeof to_id !== "string" ||
    !to_id ||
    to_id.length > 160 ||
    from_id === to_id ||
    typeof amount !== "number" ||
    !Number.isSafeInteger(amount) ||
    amount <= 0 ||
    typeof revision !== "string" ||
    !/^[a-f0-9]{64}$/.test(revision)
  ) {
    throw unprocessable("Règlement invalide.");
  }

  const canConfirm = to_id.startsWith("guest:")
    ? from_id === member.id || from_id.startsWith("guest:")
    : to_id === member.id;

  if (!canConfirm) {
    throw forbidden("Ce membre ne peut pas valider ce règlement.", "expense_recipient");
  }

  const id = "receipt_" + jsonDigest([revision, from_id, to_id, amount]);

  return db.transaction(() => {
    const previous = db.one<ReceiptRow>("SELECT * FROM expense_receipts WHERE id = ?", id);
    if (previous) {
      return { created: false, receipt: rowToReceipt(previous) };
    }

    const ledger = getExpenseLedger(db);
    if (ledger.revision !== revision) {
      throw conflict(
        "expense_changed",
        "Les soldes ont changé. Vérifie les règlements actualisés."
      );
    }

    if (!isSuggestedSettlement(computeBalances(ledger), from_id, to_id, amount)) {
      throw conflict(
        "expense_changed",
        "Les soldes ont changé. Vérifie les règlements actualisés."
      );
    }

    const receipt: ExpenseReceipt = {
      id,
      from_id,
      to_id,
      amount,
      created_at: new Date().toISOString(),
    };

    db.run(
      `INSERT INTO expense_receipts (id, from_id, to_id, amount, created_at)
       VALUES (?, ?, ?, ?, ?)`,
      receipt.id,
      receipt.from_id,
      receipt.to_id,
      receipt.amount,
      receipt.created_at
    );

    return { created: true, receipt };
  });
}
