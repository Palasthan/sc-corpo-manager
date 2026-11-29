import { api, getSessionVersion } from './api';
import { recordMetric } from './performanceMetrics';
import type { Expense, Member, Operation, OperationParticipant, RefineryJob, Ship } from './types';

interface Tables {
  members: Member[];
  ships: Ship[];
  operations: Operation[];
  participants: OperationParticipant[];
  expenses: Expense[];
  refinery: RefineryJob[];
}

type Table = keyof Tables;
type Snapshot = { rows: Tables[Table]; expires: number };
type Entry = { snapshot?: Snapshot; pending?: Promise<void> };

const TTL = 60_000;
const cache = new Map<Table, Entry>();
let session = -1;

function entry(table: Table): Entry {
  const current = getSessionVersion();
  if (session !== current) {
    cache.clear();
    session = current;
  }
  let value = cache.get(table);
  if (!value) {
    value = {};
    cache.set(table, value);
  }
  return value;
}

async function fetchTables(tables: Table[]): Promise<Partial<Tables>> {
  if (tables.length === 1) {
    return { [tables[0]]: (await api.list(tables[0])).items };
  }
  try {
    return (await api.listMany(tables)).tables;
  } catch (error) {
    if (!(error instanceof Error) || !error.message.startsWith('Action inconnue')) throw error;
    // Existing deployments can still use their individual list action.
    return Object.fromEntries(await Promise.all(tables.map(async (table) => [table, (await api.list(table)).items])));
  }
}

export async function readTables<K extends Table>(tables: readonly K[], refresh = false): Promise<Pick<Tables, K>> {
  const version = getSessionVersion();
  const entries = tables.map((table) => ({ table, value: entry(table) }));
  const missing = entries.filter(({ value }) => !value.pending && (refresh || !value.snapshot || value.snapshot.expires <= Date.now()));
  if (!refresh && entries.every(({ value }) => !value.pending) && missing.length === 0) recordMetric({ kind: 'cache' });
  if (missing.length) {
    const pending = fetchTables(missing.map(({ table }) => table)).then((result) => {
      for (const { table } of missing) {
        if (!Array.isArray(result?.[table])) throw new Error(`Réponse incomplète pour la table ${table}.`);
      }
      for (const { table, value } of missing) {
        if (value.pending === pending) value.snapshot = { rows: result[table]!, expires: Date.now() + TTL };
      }
    }).finally(() => {
      for (const { value } of missing) {
        if (value.pending === pending) value.pending = undefined;
      }
    });
    for (const { value } of missing) value.pending = pending;
  }
  await Promise.all(entries.map(({ value }) => value.pending));
  if (version !== getSessionVersion()) throw new Error('La session a changé.');
  if (entries.some(({ value }) => !value.snapshot)) return readTables(tables);
  return Object.fromEntries(entries.map(({ table, value }) => [table, value.snapshot!.rows])) as Pick<Tables, K>;
}

export function invalidateTable(table: Table): void {
  const value = entry(table);
  value.pending = undefined;
  value.snapshot = undefined;
}

export function updateCachedRow<T extends 'ships' | 'expenses' | 'refinery'>(
  table: T, id: string, change: (previous: Tables[T][number] | undefined) => Tables[T][number] | undefined,
): void {
  const value = entry(table);
  value.pending = undefined;
  if (!value.snapshot) return;
  const rows = value.snapshot.rows as Tables[T][number][];
  const next = change(rows.find((ship) => ship.id === id));
  value.snapshot.rows = [...rows.filter((row) => row.id !== id), ...(next ? [next] : [])] as Tables[T];
}
