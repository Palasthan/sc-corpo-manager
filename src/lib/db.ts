import { api, getSessionVersion } from './api';
import { invalidateTable, readTables, updateCachedRow } from './tableCache';
import type {
  Expense,
  Member,
  MemberStatus,
  Operation,
  OperationParticipant,
  OperationWithParticipants,
  RefineryJob,
  SalvageSession,
  Ship,
  StockLot,
  ShipStatus,
} from './types';

// ---------- Membres ----------

export async function getMembers(): Promise<Member[]> {
  const { members } = await readTables(['members']);
  return sortMembers(members);
}

const sortMembers = (members: Member[]) => [...members].sort((a, b) => a.display_name.localeCompare(b.display_name));

export async function updateMember(
  id: string,
  patch: Partial<Pick<Member, 'status' | 'notes' | 'display_name'>>,
): Promise<void> {
  await api.upsert('members', id, patch);
  invalidateTable('members');
}

// ---------- Flotte ----------

export async function getShips(refresh = false): Promise<Ship[]> {
  const { ships, members } = await readTables(['ships', 'members'], refresh);
  return withShipOwners(ships, members);
}

function withShipOwners(ships: Ship[], members: Member[]): Ship[] {
  const byId = new Map(members.map((m) => [m.id, m]));
  return ships
    .map((s) => ({
      ...s,
      owner: s.owner_id ? byId.get(s.owner_id) : undefined,
    }))
    .sort((a, b) => a.model.localeCompare(b.model));
}

export async function createShip({ id, owner: _owner, ...data }: Ship): Promise<Ship> {
  const version = getSessionVersion();
  const { item } = await api.upsert('ships', id, data, true);
  const saved: Ship = item ?? { ...data, id };
  if (version === getSessionVersion()) updateCachedRow('ships', id, () => saved);
  return saved;
}

export async function updateShip(id: string, patch: Partial<Ship>): Promise<Partial<Ship>> {
  const version = getSessionVersion();
  const { item } = await api.upsert('ships', id, patch);
  if (version === getSessionVersion()) updateCachedRow('ships', id, (previous) => item ?? (previous && { ...previous, ...patch }));
  return item ?? patch;
}

export async function deleteShip(id: string): Promise<void> {
  const version = getSessionVersion();
  await api.del('ships', id);
  if (version === getSessionVersion()) updateCachedRow('ships', id, () => undefined);
}

// ---------- Opérations ----------

export async function getOperations(): Promise<OperationWithParticipants[]> {
  const { operations, participants, members } = await readTables(['operations', 'participants', 'members']);
  return withParticipants(operations, participants, members);
}

export async function getDashboard(refresh = false) {
  const { members, ships, operations, participants } = await readTables(['members', 'ships', 'operations', 'participants'], refresh);
  return { members: sortMembers(members), ships: withShipOwners(ships, members), ops: withParticipants(operations, participants, members) };
}

export async function getHangar(refresh = false) {
  const { members, ships, operations, participants, expenses, refinery } = await readTables(
    ['members', 'ships', 'operations', 'participants', 'expenses', 'refinery'], refresh,
  );
  return {
    members: sortMembers(members), ships: withShipOwners(ships, members),
    ops: withParticipants(operations, participants, members),
    expenses: sortExpenses(expenses), jobs: sortRefineryJobs(refinery),
  };
}

function withParticipants(ops: Operation[], parts: OperationParticipant[], members: Member[]): OperationWithParticipants[] {
  const byId = new Map(members.map((m) => [m.id, m]));
  const participantsByOp = new Map<string, OperationParticipant[]>();
  for (const p of parts) {
    const list = participantsByOp.get(p.operation_id) ?? [];
    list.push({ ...p, member: p.member_id ? byId.get(p.member_id) : undefined });
    participantsByOp.set(p.operation_id, list);
  }
  return ops
    .map((o) => ({ ...o, participants: participantsByOp.get(o.id) ?? [] }))
    .sort((a, b) => a.start_time.localeCompare(b.start_time));
}

export async function createOperation(
  op: Pick<Operation, 'title' | 'description' | 'start_time' | 'location'> & { created_by: string },
): Promise<void> {
  await api.upsert('operations', null, { ...op, status: 'planned', created_at: new Date().toISOString() });
  invalidateTable('operations');
}

export async function updateOperation(
  id: string,
  patch: Partial<Pick<Operation, 'title' | 'description' | 'start_time' | 'location' | 'status'>>,
): Promise<void> {
  await api.upsert('operations', id, patch);
  invalidateTable('operations');
}

export async function deleteOperation(id: string): Promise<void> {
  await api.del('operations', id);
  invalidateTable('operations');
}

const participantKey = (operationId: string, memberId: string) => `${operationId}__${memberId}`;

export async function setParticipation(
  operationId: string,
  memberId: string,
  role: string,
  status: OperationParticipant['status'],
): Promise<void> {
  await api.upsert('participants', participantKey(operationId, memberId), {
    operation_id: operationId,
    member_id: memberId,
    role,
    status,
  });
  invalidateTable('participants');
}

export async function removeParticipation(operationId: string, memberId: string): Promise<void> {
  await api.del('participants', participantKey(operationId, memberId));
  invalidateTable('participants');
}

// ---------- Dépenses (Tricount) ----------

const sortExpenses = (rows: Expense[]) => [...rows].sort((a, b) => b.created_at.localeCompare(a.created_at));

export async function getExpenses(): Promise<Expense[]> {
  const { expenses } = await readTables(['expenses']);
  return sortExpenses(expenses);
}

export async function createExpense(expense: Expense): Promise<Expense> {
  const version = getSessionVersion();
  const saved = await createRow('expenses', expense);
  if (version === getSessionVersion()) updateCachedRow('expenses', saved.id, () => saved);
  return saved;
}

export async function deleteExpense(id: string): Promise<void> {
  await api.del('expenses', id);
  invalidateTable('expenses');
}

// ---------- Fonderie (jobs de raffinage) ----------

const sortRefineryJobs = (rows: RefineryJob[]) => [...rows].sort((a, b) => a.deposited_at.localeCompare(b.deposited_at));

export async function getRefineryJobs(): Promise<RefineryJob[]> {
  const { refinery } = await readTables(['refinery']);
  return sortRefineryJobs(refinery);
}

export async function createRefineryJob(job: RefineryJob): Promise<RefineryJob> {
  const version = getSessionVersion();
  const saved = await createRow('refinery', job);
  if (version === getSessionVersion()) updateCachedRow('refinery', saved.id, () => saved);
  return saved;
}

export async function updateRefineryJob(id: string, patch: Partial<RefineryJob>): Promise<void> {
  const { items } = await api.list('refinery');
  const cur = (items as RefineryJob[]).find((j) => j.id === id);
  if (!cur) throw new Error('Job introuvable');
  await api.upsert('refinery', id, { ...cur, ...patch });
  invalidateTable('refinery');
}

export async function deleteRefineryJob(id: string): Promise<void> {
  await api.del('refinery', id);
  invalidateTable('refinery');
}

// ---------- Stockage (lots de ressources, avec fusion) ----------

export async function getStockLots(): Promise<StockLot[]> {
  const { items } = await api.list('stock');
  return (items as StockLot[]).sort((a, b) => b.deposited_at.localeCompare(a.deposited_at));
}

/**
 * Ajoute un lot en fusionnant si un lot identique existe déjà
 * (même owner + marchandise + lieu + qualité) : la quantité s'additionne.
 */
export async function addStockLot(lot: StockLot): Promise<{ item: StockLot | null; removedId?: string }> {
  const { commodity_uuid, name, location, quality, scu, note } = lot;
  return api.depositStock(lot.id, { commodity_uuid, name, location, quality, scu, note });
}

export async function updateStockLot(id: string, patch: Partial<StockLot>): Promise<void> {
  const { items } = await api.list('stock');
  const cur = (items as StockLot[]).find((l) => l.id === id);
  if (!cur) throw new Error('Lot introuvable');
  await api.upsert('stock', id, { ...cur, ...patch });
}

export async function deleteStockLot(id: string): Promise<void> {
  await api.del('stock', id);
}

// ---------- Salvage (sessions de récupération) ----------

export async function getSalvageSessions(): Promise<SalvageSession[]> {
  const { items } = await api.list('salvage');
  return (items as SalvageSession[]).sort((a, b) => b.date.localeCompare(a.date));
}

export async function createSalvageSession(session: SalvageSession): Promise<SalvageSession> {
  return createRow('salvage', session);
}

async function createRow<T extends { id: string }>(table: string, row: T): Promise<T> {
  const { id, ...data } = row;
  const { item } = await api.upsert(table, id, data, true);
  return item ?? row;
}

export async function updateSalvageSession(id: string, patch: Partial<SalvageSession>): Promise<void> {
  const { items } = await api.list('salvage');
  const cur = (items as SalvageSession[]).find((x) => x.id === id);
  if (!cur) throw new Error('Session introuvable');
  await api.upsert('salvage', id, { ...cur, ...patch });
}

export async function deleteSalvageSession(id: string): Promise<void> {
  await api.del('salvage', id);
}

// ---------- Libellés ----------

export const STATUS_LABELS: Record<MemberStatus, string> = {
  active: 'Actif',
  away: 'Absent',
  inactive: 'Inactif',
};

export const SHIP_STATUS_LABELS: Record<ShipStatus, string> = {
  flyable: 'Prêt au vol',
  ingame: 'En jeu',
  lent: 'Prêté',
  reclaim: 'À récupérer',
};
