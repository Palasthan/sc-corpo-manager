import { SkeletonList, SkeletonRows } from '../components/LoadingPlaceholder';
import { usePendingLoad } from '../lib/usePendingLoad';
import { useOptimisticCreates } from '../lib/useOptimisticCreates';
import CreationStatus from '../components/CreationStatus';
import { useCallback, useEffect, useMemo, useState, type FormEvent } from 'react';
import { useAuth } from '../context/AuthContext';
import { createExpense, deleteExpense, getExpenses, getMembers } from '../lib/db';
import type { Expense, Member } from '../lib/types';
import embeddedBlueprints from '../data/blueprints.json';
import { computeSettlements, computeSoldes, eur } from '../lib/tricount';

// Fallback hors-ligne : les handles présents dans le référentiel blueprints
const FALLBACK_MEMBERS: Member[] = (() => {
  const set = new Set<string>();
  for (const r of embeddedBlueprints as { detenteurs: string }[]) {
    for (const h of (r.detenteurs || '').split(',')) {
      const t = h.trim();
      if (t) set.add(t);
    }
  }
  return [...set].sort().map((h) => ({
    id: 'h_' + h,
    handle: h,
    display_name: h,
    rank: '',
    status: 'active' as const,
    joined_at: '',
    notes: '',
    created_at: '',
  }));
})();

export default function Tricount() {
  const { loading, trackLoad } = usePendingLoad('Tricount');
  const { member, connected } = useAuth();
  const [expenses, setExpenses] = useState<Expense[]>([]);
  const [members, setMembers] = useState<Member[]>([]);
  const useLocal = !connected;
  const creations = useOptimisticCreates('expenses', member?.id, expenses, setExpenses, createExpense);
  const [error, setError] = useState<string | null>(null);

  const [type, setType] = useState<'depense' | 'gain'>('depense');
  const [label, setLabel] = useState('');
  const [amount, setAmount] = useState('');
  const [payerId, setPayerId] = useState('');
  const [picked, setPicked] = useState<Set<string>>(new Set());

  const load = useCallback(() => trackLoad(async () => {
    setError(null);
    if (useLocal) {
      try {
        setExpenses(JSON.parse(localStorage.getItem('cm_expenses') || '[]'));
      } catch {
        setExpenses([]);
      }
      setMembers(FALLBACK_MEMBERS);
      return;
    }
    try {
      const [rows, members] = await Promise.all([getExpenses(), getMembers()]);
      setExpenses(rows);
      setMembers(members);
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Impossible de lire le Tricount partagé.');
    }
  }), [trackLoad, useLocal]);

  useEffect(() => {
    load();
  }, [load]);

  // liste des membres utilisable (API ou fallback blueprints)
  const picker = members.length > 0 ? members : FALLBACK_MEMBERS;

  useEffect(() => {
    if (!payerId && picker.length > 0) {
      const me = picker.find((m) => m.id === member?.id);
      setPayerId(me?.id ?? picker[0].id);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [picker.length]);

  const saveLocal = (list: Expense[]) => localStorage.setItem('cm_expenses', JSON.stringify(list));

  const onAdd = async (e: FormEvent) => {
    e.preventDefault();
    const amt = parseFloat(amount.replace(',', '.'));
    if (!label.trim() || !amt || amt <= 0 || !payerId || picked.size === 0) return;
    const base = {
      label: label.trim(),
      amount: Math.round(amt * 100) / 100,
      type,
      payer_id: payerId,
      participant_ids: [...picked],
    };
    try {
      if (useLocal) {
        const local: Expense = { ...base, id: 'exp_' + Date.now(), created_at: new Date().toISOString() };
        const next = [local, ...expenses];
        setExpenses(next);
        saveLocal(next);
      } else {
        creations.enqueue({ ...base, id: `exp_${crypto.randomUUID()}`, created_at: new Date().toISOString() });
      }
      setLabel('');
      setAmount('');
      setPicked(new Set(picker.map((m) => m.id)));
      setError(null);
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Erreur');
    }
  };

  const onDelete = async (id: string) => {
    if (!confirm('Supprimer cette dépense ?')) return;
    try {
      if (useLocal) {
        const next = expenses.filter((x) => x.id !== id);
        setExpenses(next);
        saveLocal(next);
      } else {
        await deleteExpense(id);
        await load();
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Erreur');
    }
  };

  const nameOf = (id: string) => picker.find((m) => m.id === id)?.display_name ?? id.slice(0, 8);

  // soldes
  const soldes = useMemo(() => computeSoldes(expenses, picker), [expenses, picker]);

  const settlements = useMemo(() => computeSettlements(soldes), [soldes]);
  const totalDepenses = useMemo(
    () => expenses.filter((e) => (e.type ?? 'depense') === 'depense').reduce((s, e) => s + e.amount, 0),
    [expenses],
  );
  const totalGains = useMemo(
    () => expenses.filter((e) => e.type === 'gain').reduce((s, e) => s + e.amount, 0),
    [expenses],
  );

  const togglePicked = (id: string) => {
    setPicked((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  return (
    <div className="page">
      <header className="page-header">
        <h1>Tricount</h1>
        <p className="muted">
          Partage des dépenses de la corpo — qui doit combien à qui.
          {useLocal ? ' · mode local (backend non joignable)' : ''}
        </p>
      </header>
      {error && <div className="alert">{error}</div>}

      <div className="stats">
        <div className="stat">
          <div className="stat-value" style={{ color: 'var(--danger)' }}>-{eur(totalDepenses)}</div>
          <div className="stat-label">Dépenses</div>
        </div>
        <div className="stat">
          <div className="stat-value" style={{ color: 'var(--ok)' }}>+{eur(totalGains)}</div>
          <div className="stat-label">Gains</div>
        </div>
        <div className="stat">
          <div className="stat-value">{expenses.length}</div>
          <div className="stat-label">Entrées enregistrées</div>
        </div>
        <div className="stat">
          <div className="stat-value">{picker.length}</div>
          <div className="stat-label">Membres suivis</div>
        </div>
      </div>

      <form className="card form" onSubmit={onAdd}>
        <h2>Nouvelle entrée</h2>
        <div className="form-inline">
          <select value={type} onChange={(e) => setType(e.target.value as 'depense' | 'gain')} style={{ maxWidth: 130 }}>
            <option value="depense">Dépense</option>
            <option value="gain">Gain</option>
          </select>
          <input
            placeholder={type === 'depense' ? 'Libellé (ex : Essence Freelancer, resto…)' : 'Libellé (ex : Vente de minerai, remboursement…)'}
            value={label}
            onChange={(e) => setLabel(e.target.value)}
            required
          />
          <input
            type="number"
            step="0.01"
            min="0"
            placeholder="Montant (€)"
            value={amount}
            onChange={(e) => setAmount(e.target.value)}
            required
            style={{ maxWidth: 140 }}
          />
          <select value={payerId} onChange={(e) => setPayerId(e.target.value)} required>
            {payerId === '' && <option value="">{type === 'depense' ? 'Payé par…' : 'Reçu par…'}</option>}
            {picker.map((m) => (
              <option key={m.id} value={m.id}>{m.display_name}</option>
            ))}
          </select>
          <button className="btn btn-primary" type="submit" disabled={loading}>Ajouter</button>
        </div>
        <div className="chip-row" style={{ marginTop: 8 }}>
          <span className="muted">{type === 'depense' ? 'Partagé entre :' : 'Crédité à :'}</span>
          {picker.map((m) => (
            <button
              key={m.id}
              type="button"
              className={`chip chip-btn${picked.has(m.id) ? ' on' : ''}`}
              onClick={() => togglePicked(m.id)}
            >
              {m.display_name}
            </button>
          ))}
          <button type="button" className="btn btn-ghost btn-sm" onClick={() => setPicked(new Set(picker.map((m) => m.id)))}>
            Tous
          </button>
        </div>
      </form>

      <div className="grid-2">
        <section className="card">
          <div className="card-head"><h2>Soldes</h2></div>
          {!loading && soldes.length === 0 && <p className="muted">Aucune dépense.</p>}
          <ul className="list">
            {loading && expenses.length === 0 && <SkeletonList label="Chargement des soldes" />}
            {soldes
              .slice()
              .sort((a, b) => a.s - b.s)
              .map((x) => (
                <li key={x.member.id} className="list-row">
                  <span>{x.member.display_name}</span>
                  <span
                    className="mono"
                    style={{ color: x.s > 0.005 ? 'var(--ok)' : x.s < -0.005 ? 'var(--danger)' : 'var(--muted)' }}
                  >
                    {x.s > 0.005 ? `on lui doit ${eur(x.s)}` : x.s < -0.005 ? `il doit ${eur(-x.s)}` : 'équilibré'}
                  </span>
                </li>
              ))}
          </ul>
        </section>
        <section className="card">
          <div className="card-head"><h2>Règlements suggérés</h2></div>
          {!loading && settlements.length === 0 && <p className="muted">Rien à régler, tout est équilibré.</p>}
          <ul className="list">
            {loading && expenses.length === 0 && <SkeletonList label="Chargement des remboursements" />}
            {settlements.map((s, i) => (
              <li key={i} className="list-row">
                <span>
                  <strong>{s.from.display_name}</strong> → <strong>{s.to.display_name}</strong>
                </span>
                <span className="mono" style={{ color: 'var(--accent)' }}>{eur(s.amount)}</span>
              </li>
            ))}
          </ul>
        </section>
      </div>

      <div className="table-wrap">
        <table className="table">
          <thead>
            <tr>
              <th>Type</th>
              <th>Libellé</th>
              <th>Montant</th>
              <th>Payé / Reçu par</th>
              <th>Partagé / Crédité</th>
              <th>Date</th>
              <th></th>
            </tr>
          </thead>
          <tbody>
            {creations.rows.map((e) => {
              const pending = creations.pending[e.id];
              const t = e.type ?? 'depense';
              const share = e.participant_ids.length > 0 ? e.amount / e.participant_ids.length : 0;
              return (
                <tr key={e.id}>
                  <td>
                    <span className={`badge badge-${t}`}>{t === 'gain' ? 'Gain' : 'Dépense'}</span>
                  </td>
                  <td>{e.label}</td>
                  <td className="mono" style={{ color: t === 'gain' ? 'var(--ok)' : 'var(--danger)' }}>
                    {t === 'gain' ? '+' : '-'}{eur(e.amount)}
                  </td>
                  <td>{nameOf(e.payer_id)}</td>
                  <td className="muted">
                    {e.participant_ids.map((pid) => nameOf(pid)).join(', ')} ({eur(share)}/pers.)
                  </td>
                  <td className="muted">{new Date(e.created_at).toLocaleDateString('fr-FR')}</td>
                  <td>
                    {pending ? <CreationStatus error={pending.error} onRetry={() => void creations.retry(e)} /> :
                      <button className="btn btn-danger btn-sm" onClick={() => onDelete(e.id)}>Suppr.</button>}
                  </td>
                </tr>
              );
            })}
            {loading && creations.rows.length === 0 && <SkeletonRows widths={['67%', '82%', '65%', '72%', '70%', '62%', '48%']} label="Chargement des dépenses" />}
            {!loading && !error && creations.rows.length === 0 && (
              <tr>
                <td colSpan={6} className="muted center">Aucune dépense pour le moment.</td>
              </tr>
            )}
          </tbody>
        </table>
      </div>
    </div>
  );
}
