import type { Expense, Member } from './types';

export const eur = (n: number) => n.toLocaleString('fr-FR', { style: 'currency', currency: 'EUR' });

interface Solde {
  member: Member;
  s: number; // + = on lui doit, - = il doit
}

export function computeSoldes(expenses: Expense[], picker: Member[]): Solde[] {
  const paid: Record<string, number> = {};
  const owed: Record<string, number> = {};
  const ids = new Set<string>();
  for (const e of expenses) {
    const t = e.type ?? 'depense';
    const share = e.participant_ids.length > 0 ? e.amount / e.participant_ids.length : 0;
    ids.add(e.payer_id);
    if (t === 'depense') {
      paid[e.payer_id] = (paid[e.payer_id] ?? 0) + e.amount;
      for (const pid of e.participant_ids) {
        owed[pid] = (owed[pid] ?? 0) + share;
        ids.add(pid);
      }
    } else {
      paid[e.payer_id] = (paid[e.payer_id] ?? 0) - e.amount;
      for (const pid of e.participant_ids) {
        owed[pid] = (owed[pid] ?? 0) - share;
        ids.add(pid);
      }
    }
  }
  return [...ids].map((id) => {
    const m = picker.find((x) => x.id === id) ?? {
      id,
      handle: id.startsWith('h_') ? id.slice(2) : id,
      display_name: id.startsWith('h_') ? id.slice(2) : id,
      rank: '',
      status: 'active' as const,
      joined_at: '',
      notes: '',
      created_at: '',
    };
    return { member: m, s: (paid[id] ?? 0) - (owed[id] ?? 0) };
  });
}

export function computeSettlements(soldes: Solde[]): { from: Member; to: Member; amount: number }[] {
  const debtors = soldes
    .filter((x) => x.s < -0.005)
    .map((x) => ({ ...x, s: -x.s }))
    .sort((a, b) => b.s - a.s);
  const creditors = soldes.filter((x) => x.s > 0.005).sort((a, b) => b.s - a.s);
  const out: { from: Member; to: Member; amount: number }[] = [];
  let i = 0;
  let j = 0;
  while (i < debtors.length && j < creditors.length) {
    const amount = Math.min(debtors[i].s, creditors[j].s);
    out.push({ from: debtors[i].member, to: creditors[j].member, amount: Math.round(amount * 100) / 100 });
    debtors[i].s -= amount;
    creditors[j].s -= amount;
    if (debtors[i].s < 0.005) i++;
    if (creditors[j].s < 0.005) j++;
  }
  return out;
}

/** Retrouve l'id interne d'un handle (membres API ou fallback 'h_<handle>') */
export function idOfHandle(handle: string, members: Member[]): string {
  const m = members.find((x) => x.handle.toLowerCase() === handle.toLowerCase());
  return m ? m.id : 'h_' + handle;
}
