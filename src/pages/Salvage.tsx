import { Skeleton, SkeletonRows } from '../components/LoadingPlaceholder';
import { usePendingLoad } from '../lib/usePendingLoad';
import { useOptimisticCreates } from '../lib/useOptimisticCreates';
import { useAuth } from '../context/AuthContext';
import CreationStatus from '../components/CreationStatus';
import { useCallback, useEffect, useMemo, useState, type FormEvent } from 'react';
import {
  createSalvageSession,
  deleteSalvageSession,
  getMembers,
  getSalvageSessions,
  updateSalvageSession,
} from '../lib/db';
import { bestSell, findCommodityUuid, getMarket } from '../lib/market';
import { tr } from '../lib/i18n';
import type { CMType, Member, SalvageSession, SalvageStatus } from '../lib/types';
import embeddedBlueprints from '../data/blueprints.json';

const CM_YIELD: Record<CMType, number> = {
  'Construction Rubble': 30,
  'Construction Pieces': 20,
  'Construction Salvage': 15,
};
const CM_TYPES = Object.keys(CM_YIELD) as CMType[];
const STATUSES: SalvageStatus[] = ['En cours', 'Prêt pour vente', 'Clôturé'];

const auec = (n: number) => `${Math.round(n).toLocaleString('fr-FR')} aUEC`;

function fallbackHandles(): string[] {
  const set = new Set<string>();
  for (const r of embeddedBlueprints as { detenteurs: string }[]) {
    for (const h of (r.detenteurs || '').split(',')) {
      const t = h.trim();
      if (t) set.add(t);
    }
  }
  return [...set].sort();
}

function localSessions(): SalvageSession[] {
  try {
    return JSON.parse(localStorage.getItem('cm_salvage') || '[]');
  } catch {
    return [];
  }
}

function cmRefined(s: SalvageSession): number {
  return Math.round(s.cm_scu * (CM_YIELD[s.cm_type] / 100) * 100) / 100;
}
function valeurBrute(s: SalvageSession): number {
  return s.rmc_scu * s.price_rmc + cmRefined(s) * s.price_cm;
}
function net(s: SalvageSession): number {
  return valeurBrute(s) - s.costs;
}
function part(s: SalvageSession): number {
  return s.crew.length > 0 ? net(s) / s.crew.length : 0;
}

export default function Salvage() {
  const { member, connected } = useAuth();
  const { loading, trackLoad } = usePendingLoad('Salvage');
  const [sessions, setSessions] = useState<SalvageSession[]>([]);
  const [members, setMembers] = useState<Member[]>([]);
  const useLocal = !connected;
  const creations = useOptimisticCreates('salvage', member?.id, sessions, setSessions, createSalvageSession);
  const [error, setError] = useState<string | null>(null);
  const [showForm, setShowForm] = useState(false);
  const [editing, setEditing] = useState<SalvageSession | null>(null);
  const [selected, setSelected] = useState<SalvageSession | null>(null);
  const [filterStatus, setFilterStatus] = useState('');
  const [uexLoading, setUexLoading] = useState(false);

  // formulaire
  const [date, setDate] = useState(() => new Date().toISOString().slice(0, 10));
  const [crew, setCrew] = useState<Set<string>>(new Set());
  const [rmc, setRmc] = useState('');
  const [cm, setCm] = useState('');
  const [cmType, setCmType] = useState<CMType>('Construction Rubble');
  const [priceRmc, setPriceRmc] = useState('');
  const [priceCm, setPriceCm] = useState('');
  const [costs, setCosts] = useState('0');
  const [status, setStatus] = useState<SalvageStatus>('En cours');
  const [refineryLoc, setRefineryLoc] = useState('');
  const [seller, setSeller] = useState('');

  const saveLocal = (list: SalvageSession[]) => localStorage.setItem('cm_salvage', JSON.stringify(list));

  const load = useCallback(() => trackLoad(async () => {
    setError(null);
    if (useLocal) {
      setSessions(localSessions());
      return;
    }
    try {
      const [rows, members] = await Promise.all([getSalvageSessions(), getMembers()]);
      setSessions(rows);
      setMembers(members);
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Impossible de lire les sessions partagées.');
    }
  }), [trackLoad, useLocal]);

  useEffect(() => {
    load();
  }, [load]);

  const handles = useMemo(() => {
    const s = new Set<string>(members.map((m) => m.handle));
    if (s.size === 0) for (const h of fallbackHandles()) s.add(h);
    return [...s].sort();
  }, [members]);

  const resetForm = () => {
    setEditing(null);
    setShowForm(false);
    setCrew(new Set());
    setRmc('');
    setCm('');
    setPriceRmc('');
    setPriceCm('');
    setCosts('0');
    setRefineryLoc('');
    setSeller('');
  };

  const openEdit = (s: SalvageSession) => {
    setEditing(s);
    setDate(s.date.slice(0, 10));
    setCrew(new Set(s.crew));
    setRmc(String(s.rmc_scu));
    setCm(String(s.cm_scu));
    setCmType(s.cm_type);
    setPriceRmc(String(s.price_rmc));
    setPriceCm(String(s.price_cm));
    setCosts(String(s.costs));
    setStatus(s.status);
    setRefineryLoc(s.refinery_location);
    setSeller(s.seller);
    setShowForm(true);
  };

  // prix UEX auto : RMC + CM au meilleur prix de vente
  const fillUexPrices = async () => {
    setUexLoading(true);
    try {
      const [rmcUuid, cmUuid] = await Promise.all([
        findCommodityUuid('Recycled Material Composite'),
        findCommodityUuid('Construction Materials'),
      ]);
      const [rmcM, cmM] = await Promise.all([
        rmcUuid ? getMarket(rmcUuid) : null,
        cmUuid ? getMarket(cmUuid) : null,
      ]);
      const rmcSell = rmcM ? bestSell(rmcM) : null;
      const cmSell = cmM ? bestSell(cmM) : null;
      if (rmcSell) setPriceRmc(String(Math.round(rmcSell.price_buy)));
      if (cmSell) setPriceCm(String(Math.round(cmSell.price_buy)));
    } finally {
      setUexLoading(false);
    }
  };

  const onSubmit = async (e: FormEvent) => {
    e.preventDefault();
    if (crew.size === 0) return;
    const base = {
      date: new Date(date).toISOString(),
      crew: [...crew],
      rmc_scu: parseFloat(rmc) || 0,
      cm_scu: parseFloat(cm) || 0,
      cm_type: cmType,
      price_rmc: parseFloat(priceRmc) || 0,
      price_cm: parseFloat(priceCm) || 0,
      costs: parseFloat(costs) || 0,
      status,
      refinery_location: refineryLoc.trim(),
      seller: seller.trim(),
    };
    try {
      if (useLocal) {
        if (editing) {
          const next = sessions.map((s) => (s.id === editing.id ? { ...s, ...base } : s));
          setSessions(next);
          saveLocal(next);
        } else {
          const s = { ...base, id: 'sv_' + Date.now(), created_at: new Date().toISOString() };
          const next = [s, ...sessions];
          setSessions(next);
          saveLocal(next);
        }
      } else if (editing) {
        await updateSalvageSession(editing.id, base);
        await load();
      } else {
        creations.enqueue({ ...base, id: `sv_${crypto.randomUUID()}`, created_at: new Date().toISOString() });
        if (filterStatus && filterStatus !== status) setFilterStatus('');
      }
      resetForm();
      setError(null);
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Erreur');
    }
  };

  const onDelete = async (id: string) => {
    if (!confirm('Supprimer cette session ?')) return;
    try {
      if (useLocal) {
        const next = sessions.filter((s) => s.id !== id);
        setSessions(next);
        saveLocal(next);
      } else {
        await deleteSalvageSession(id);
        await load();
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Erreur');
    }
  };

  const setStatusOf = async (s: SalvageSession, st: SalvageStatus) => {
    try {
      if (useLocal) {
        const next = sessions.map((x) => (x.id === s.id ? { ...x, status: st } : x));
        setSessions(next);
        saveLocal(next);
      } else {
        await updateSalvageSession(s.id, { status: st });
        await load();
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Erreur');
    }
  };

  const filtered = filterStatus === '' ? creations.rows : creations.rows.filter((s) => s.status === filterStatus);

  const stats = useMemo(() => {
    const totalNet = sessions.reduce((a, s) => a + (s.status === 'Clôturé' ? net(s) : 0), 0);
    const totalScu = sessions.reduce((a, s) => a + s.rmc_scu + s.cm_scu, 0);
    const active = sessions.filter((s) => s.status !== 'Clôturé').length;
    const pending = sessions
      .filter((s) => s.status === 'Prêt pour vente')
      .reduce((a, s) => a + valeurBrute(s), 0);
    return { totalNet, totalScu, active, pending };
  }, [sessions]);

  return (
    <div className="page">
      <header className="page-header">
        <h1>Salvage & Recycling</h1>
        <p className="muted">
          Journal des sessions de salvage — équipage, RMC/CM, raffinage, répartition des gains.
          {useLocal ? ' · mode local' : ''}
        </p>
      </header>
      {error && <div className="alert">{error}</div>}

      <div className="stats">
        <div className="stat">
          <div className="stat-value" style={{ color: 'var(--ok)' }}>{loading && sessions.length === 0 ? <Skeleton width="8ch" /> : auec(stats.totalNet)}</div>
          <div className="stat-label">Bénéfice total (clôturé)</div>
        </div>
        <div className="stat">
          <div className="stat-value">{loading && sessions.length === 0 ? <Skeleton width="8ch" /> : <>{stats.totalScu.toLocaleString('fr-FR')} SCU</>}</div>
          <div className="stat-label">Total récolté (RMC+CM)</div>
        </div>
        <div className="stat">
          <div className="stat-value">{loading && sessions.length === 0 ? <Skeleton width="3ch" /> : stats.active}</div>
          <div className="stat-label">Sessions actives</div>
        </div>
        <div className="stat">
          <div className="stat-value" style={{ color: 'var(--accent)' }}>{loading && sessions.length === 0 ? <Skeleton width="8ch" /> : auec(stats.pending)}</div>
          <div className="stat-label">En attente de vente</div>
        </div>
      </div>

      <div className="toolbar">
        <button className="btn btn-primary" onClick={() => { setEditing(null); setShowForm(true); }}>
          + Nouvelle session
        </button>
        <select value={filterStatus} onChange={(e) => setFilterStatus(e.target.value)}>
          <option value="">Tous les statuts</option>
          {STATUSES.map((s) => <option key={s}>{s}</option>)}
        </select>
      </div>

      <div className="table-wrap">
        <table className="table">
          <thead>
            <tr>
              <th>Date</th>
              <th>Équipage</th>
              <th>RMC (SCU)</th>
              <th>CM (SCU)</th>
              <th>Type CM</th>
              <th>CM raffiné</th>
              <th>Valeur brute</th>
              <th>Coûts</th>
              <th>Bénéfice net</th>
              <th>Part/joueur</th>
              <th>Statut</th>
              <th></th>
            </tr>
          </thead>
          <tbody>
            {filtered.map((s) => {
              const pending = creations.pending[s.id];
              return (
              <tr key={s.id} className={pending ? undefined : 'clickable'} onClick={() => { if (!pending) setSelected(s); }}>
                <td className="muted">{new Date(s.date).toLocaleDateString('fr-FR')}</td>
                <td>{s.crew.join(', ')}</td>
                <td className="mono">{s.rmc_scu || '—'}</td>
                <td className="mono">{s.cm_scu || '—'}</td>
                <td className="muted">{s.cm_type ? tr(s.cm_type) : '—'}</td>
                <td className="mono">{s.cm_scu ? cmRefined(s) : '—'}</td>
                <td className="mono">{auec(valeurBrute(s))}</td>
                <td className="mono" style={{ color: 'var(--danger)' }}>{s.costs ? `-${auec(s.costs)}` : '—'}</td>
                <td className="mono" style={{ color: net(s) >= 0 ? 'var(--ok)' : 'var(--danger)' }}>{auec(net(s))}</td>
                <td className="mono" style={{ color: 'var(--accent)' }}>{auec(part(s))}</td>
                <td>
                  <span className={`badge ${s.status === 'Clôturé' ? 'badge-done' : s.status === 'Prêt pour vente' ? 'badge-gain' : 'badge-planned'}`}>
                    {s.status}
                  </span>
                </td>
                <td>
                  {pending ? <CreationStatus error={pending.error} onRetry={() => void creations.retry(s)} /> : (
                    <>
                      <button className="btn btn-ghost btn-sm" onClick={(e) => { e.stopPropagation(); openEdit(s); }}>Modifier</button>{' '}
                      <button className="btn btn-danger btn-sm" onClick={(e) => { e.stopPropagation(); onDelete(s.id); }}>Suppr.</button>
                    </>
                  )}
                </td>
              </tr>
            ); })}
            {loading && creations.rows.length === 0 && <SkeletonRows widths={['72%', '80%', '58%', '58%', '72%', '64%', '58%', '55%', '67%', '60%', '75%', '48%']} label="Chargement des sessions" />}
            {!loading && !error && filtered.length === 0 && (
              <tr><td colSpan={12} className="muted center">Aucune session.</td></tr>
            )}
          </tbody>
        </table>
      </div>

      {/* panneau détail : répartition */}
      {selected && (
        <div className="side-overlay" onClick={() => setSelected(null)}>
          <aside className="side-panel" onClick={(e) => e.stopPropagation()}>
            <div className="modal-head">
              <h2>Session du {new Date(selected.date).toLocaleDateString('fr-FR')}</h2>
              <button className="btn btn-ghost btn-sm" onClick={() => setSelected(null)}>Fermer</button>
            </div>
            <ul className="list">
              <li className="list-row"><span className="muted">Équipage</span><span>{selected.crew.join(', ')}</span></li>
              <li className="list-row"><span className="muted">RMC</span><span>{selected.rmc_scu} SCU × {auec(selected.price_rmc)}</span></li>
              <li className="list-row">
                <span className="muted">CM ({tr(selected.cm_type)})</span>
                <span>{selected.cm_scu} SCU → {cmRefined(selected)} raffiné (rendement {CM_YIELD[selected.cm_type]}%) × {auec(selected.price_cm)}</span>
              </li>
              <li className="list-row"><span className="muted">Valeur brute</span><span className="mono">{auec(valeurBrute(selected))}</span></li>
              <li className="list-row"><span className="muted">Coûts</span><span className="mono" style={{ color: 'var(--danger)' }}>-{auec(selected.costs)}</span></li>
              <li className="list-row"><span className="muted">Bénéfice net</span><span className="mono" style={{ color: 'var(--ok)' }}>{auec(net(selected))}</span></li>
              {selected.refinery_location && (
                <li className="list-row"><span className="muted">Raffinage</span><span>{selected.refinery_location}{selected.seller ? ` (${selected.seller})` : ''}</span></li>
              )}
            </ul>
            <h3>Répartition ({selected.crew.length} joueur(s) — parts égales)</h3>
            <ul className="list">
              {selected.crew.map((m) => (
                <li key={m} className="list-row">
                  <span>{m}</span>
                  <span className="mono" style={{ color: 'var(--accent)' }}>{auec(part(selected))}</span>
                </li>
              ))}
            </ul>
            <h3>Statut</h3>
            <div className="toolbar">
              {STATUSES.map((st) => (
                <button
                  key={st}
                  className={`btn btn-sm ${selected.status === st ? 'btn-primary' : 'btn-ghost'}`}
                  onClick={() => setStatusOf(selected, st)}
                >
                  {st}
                </button>
              ))}
            </div>
          </aside>
        </div>
      )}

      {/* panneau formulaire */}
      {showForm && (
        <div className="side-overlay" onClick={resetForm}>
          <aside className="side-panel" onClick={(e) => e.stopPropagation()}>
            <div className="modal-head">
              <h2>{editing ? 'Modifier la session' : 'Nouvelle session de salvage'}</h2>
              <button className="btn btn-ghost btn-sm" onClick={resetForm}>Fermer</button>
            </div>
            <form className="form" onSubmit={onSubmit}>
              <label>
                Date
                <input type="date" required value={date} onChange={(e) => setDate(e.target.value)} />
              </label>
              <div>
                <span className="muted" style={{ fontSize: 12, textTransform: 'uppercase', letterSpacing: '0.1em' }}>Équipage</span>
                <div className="chip-row" style={{ marginTop: 6 }}>
                  {handles.map((h) => (
                    <button
                      key={h}
                      type="button"
                      className={`chip chip-btn${crew.has(h) ? ' on' : ''}`}
                      onClick={() => setCrew((prev) => { const n = new Set(prev); if (n.has(h)) n.delete(h); else n.add(h); return n; })}
                    >
                      {h}
                    </button>
                  ))}
                </div>
              </div>
              <div className="form-inline">
                <label>
                  RMC (SCU)
                  <input type="number" min="0" step="0.1" value={rmc} onChange={(e) => setRmc(e.target.value)} />
                </label>
                <label>
                  CM (SCU)
                  <input type="number" min="0" step="0.1" value={cm} onChange={(e) => setCm(e.target.value)} />
                </label>
                <label>
                  Type de CM
                  <select value={cmType} onChange={(e) => setCmType(e.target.value as CMType)}>
                    {CM_TYPES.map((t) => <option key={t}>{tr(t)} ({CM_YIELD[t]}%)</option>)}
                  </select>
                </label>
              </div>
              <div className="form-inline">
                <label>
                  Prix RMC (aUEC/SCU)
                  <input type="number" min="0" value={priceRmc} onChange={(e) => setPriceRmc(e.target.value)} />
                </label>
                <label>
                  Prix CM raffiné (aUEC/SCU)
                  <input type="number" min="0" value={priceCm} onChange={(e) => setPriceCm(e.target.value)} />
                </label>
                <label>
                  Coûts (aUEC)
                  <input type="number" min="0" value={costs} onChange={(e) => setCosts(e.target.value)} />
                </label>
              </div>
              <button type="button" className="btn btn-ghost btn-sm" onClick={fillUexPrices} disabled={uexLoading}>
                {uexLoading ? 'Prix UEX…' : 'Remplir les prix automatiquement (UEX)'}
              </button>
              <div className="form-inline">
                <label>
                  Lieu de raffinage
                  <input placeholder="ex : ARC-L2 Lively Pathway" value={refineryLoc} onChange={(e) => setRefineryLoc(e.target.value)} />
                </label>
                <label>
                  Vendeur
                  <input placeholder="ex : Widen" value={seller} onChange={(e) => setSeller(e.target.value)} />
                </label>
                <label>
                  Statut
                  <select value={status} onChange={(e) => setStatus(e.target.value as SalvageStatus)}>
                    {STATUSES.map((s) => <option key={s}>{s}</option>)}
                  </select>
                </label>
              </div>
              <button className="btn btn-primary" type="submit" disabled={loading}>
                {editing ? 'Enregistrer' : 'Créer la session'}
              </button>
            </form>
          </aside>
        </div>
      )}
    </div>
  );
}
