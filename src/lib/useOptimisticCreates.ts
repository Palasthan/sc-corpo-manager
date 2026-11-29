import { useEffect, useState, type Dispatch, type SetStateAction } from 'react';
import { getBaseUrl } from './api';

type Row = { id: string };
type PendingCreation<T extends Row> = { row: T; error?: string };

const CONFIRMED_EVENT = 'corpo-creation-confirmed';

export function useOptimisticCreates<T extends Row>(
  table: string, memberId: string | undefined, confirmed: T[],
  setConfirmed: Dispatch<SetStateAction<T[]>>, save: (row: T) => Promise<T>,
) {
  const key = `cm_pending:${getBaseUrl()}:${memberId}:${table}:`;
  const [pending, setPending] = useState<Record<string, PendingCreation<T>>>(() => {
    if (!memberId) return {};
    try {
      return Object.fromEntries(Object.keys(localStorage).filter((name) => name.startsWith(key)).flatMap((name) => {
        const row = JSON.parse(localStorage.getItem(name) || 'null') as T | null;
        return row && key + row.id === name ? [[row.id, { row, error: 'Confirmation en attente.' }]] : [];
      }));
    } catch {
      return {};
    }
  });

  useEffect(() => {
    const onConfirmed = (event: Event) => {
      const detail = (event as CustomEvent<{ key: string; row: T }>).detail;
      if (detail.key === key) setConfirmed((previous) => [detail.row, ...previous.filter((item) => item.id !== detail.row.id)]);
    };
    window.addEventListener(CONFIRMED_EVENT, onConfirmed);
    return () => window.removeEventListener(CONFIRMED_EVENT, onConfirmed);
  }, [key, setConfirmed]);

  useEffect(() => {
    const acknowledged = confirmed.filter((row) => pending[row.id]);
    if (!acknowledged.length) return;
    for (const row of acknowledged) {
      try { localStorage.removeItem(key + row.id); } catch { /* The same ID can still be retried. */ }
    }
    setPending((previous) => {
      const next = { ...previous };
      for (const row of acknowledged) delete next[row.id];
      return next;
    });
  }, [confirmed, key, pending]);

  async function send(row: T) {
    setPending((previous) => ({ ...previous, [row.id]: { row } }));
    try {
      const saved = await save(row);
      try { localStorage.removeItem(key + row.id); } catch { /* The same ID can still be retried. */ }
      window.dispatchEvent(new CustomEvent(CONFIRMED_EVENT, { detail: { key, row: saved } }));
    } catch (reason) {
      const error = reason instanceof Error ? reason.message : 'Enregistrement impossible.';
      setPending((previous) => ({ ...previous, [row.id]: { row, error } }));
    }
  }

  function enqueue(row: T) {
    localStorage.setItem(key + row.id, JSON.stringify(row));
    void send(row);
  }

  const rows = [...Object.values(pending).filter(({ row }) => !confirmed.some((item) => item.id === row.id)).map(({ row }) => row), ...confirmed];
  return { rows, pending, enqueue, retry: send };
}
