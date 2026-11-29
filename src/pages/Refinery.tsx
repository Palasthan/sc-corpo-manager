import { Skeleton, SkeletonRows } from '../components/LoadingPlaceholder';
import { usePendingLoad } from '../lib/usePendingLoad';
import { useOptimisticCreates } from '../lib/useOptimisticCreates';
import { useAuth } from '../context/AuthContext';
import CreationStatus from '../components/CreationStatus';
import { useCallback, useEffect, useMemo, useState, type FormEvent } from 'react';
import { listRefinables, type Refinable } from '../lib/refapi';
import { tr } from '../lib/i18n';
import {
  createRefineryJob,
  deleteRefineryJob,
  getRefineryJobs,
  updateRefineryJob,
} from '../lib/db';
import type { RefineryJob } from '../lib/types';

function toLocalInput(iso: string): string {
  const d = new Date(iso);
  const pad = (n: number) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

function jobEnd(job: RefineryJob): Date {
  return new Date(new Date(job.deposited_at).getTime() + job.scu * job.min_per_scu * 60000);
}

function jobOut(job: RefineryJob): number {
  return Math.round(job.scu * (job.yield_pct / 100) * 100) / 100;
}

export default function Refinery() {
  const { connected, member } = useAuth();
  const { loading, trackLoad } = usePendingLoad('Fonderie');
  const [refinables, setRefinables] = useState<Refinable[]>([]);
  const [jobs, setJobs] = useState<RefineryJob[]>([]);
  const useLocal = !connected;
  const creations = useOptimisticCreates('refinery', member?.id, jobs, setJobs, createRefineryJob);
  const [error, setError] = useState<string | null>(null);
  const [now, setNow] = useState(Date.now());

  // paramètres de raffinage (éditables, persistés)
  const [yieldPct, setYieldPct] = useState(() => Number(localStorage.getItem('cm_ref_yield') ?? 80));
  const [minPerScu, setMinPerScu] = useState(() => Number(localStorage.getItem('cm_ref_min') ?? 5));

  // formulaire
  const [oreUuid, setOreUuid] = useState('');
  const [scu, setScu] = useState('');
  const [deposited, setDeposited] = useState(() => toLocalInput(new Date().toISOString()));
  const [location, setLocation] = useState('');

  const saveLocal = (list: RefineryJob[]) => localStorage.setItem('cm_refinery', JSON.stringify(list));

  const load = useCallback(() => trackLoad(async () => {
    setError(null);
    if (useLocal) {
      try {
        setJobs(JSON.parse(localStorage.getItem('cm_refinery') || '[]'));
      } catch {
        setJobs([]);
      }
    }
    const [catalog, shared] = await Promise.allSettled([listRefinables(), useLocal ? Promise.resolve(null) : getRefineryJobs()]);
    if (catalog.status === 'fulfilled') setRefinables(catalog.value);
    if (shared.status === 'fulfilled' && shared.value) setJobs(shared.value);
    else if (shared.status === 'rejected') setError(String(shared.reason));
  }), [trackLoad, useLocal]);

  useEffect(() => {
    load();
    const t = window.setInterval(() => setNow(Date.now()), 30000);
    return () => window.clearInterval(t);
  }, [load]);

  const onParams = (y: number, m: number) => {
    setYieldPct(y);
    setMinPerScu(m);
    localStorage.setItem('cm_ref_yield', String(y));
    localStorage.setItem('cm_ref_min', String(m));
  };

  const onAdd = async (e: FormEvent) => {
    e.preventDefault();
    const ore = refinables.find((r) => r.oreUuid === oreUuid);
    const qty = parseFloat(scu);
    if (!ore || !qty || qty <= 0 || !deposited) return;
    const base = {
      ore_uuid: ore.oreUuid,
      ore_name: ore.oreName,
      refined_name: ore.refinedName,
      scu: qty,
      deposited_at: new Date(deposited).toISOString(),
      min_per_scu: minPerScu,
      yield_pct: yieldPct,
      location: location.trim(),
      status: 'running' as const,
      owner: member?.handle ?? (localStorage.getItem('cm_me_handle') || 'Skyse'),
    };
    try {
      if (useLocal) {
        const job = { ...base, id: 'ref_' + Date.now(), created_at: new Date().toISOString() };
        const next = [...jobs, job];
        setJobs(next);
        saveLocal(next);
      } else {
        creations.enqueue({ ...base, id: `ref_${crypto.randomUUID()}`, created_at: new Date().toISOString() });
      }
      setScu('');
      setLocation('');
      setError(null);
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Erreur');
    }
  };

  const setStatus = async (job: RefineryJob, status: 'running' | 'done') => {
    try {
      if (useLocal) {
        const next = jobs.map((j) => (j.id === job.id ? { ...j, status } : j));
        setJobs(next);
        saveLocal(next);
      } else {
        await updateRefineryJob(job.id, { status });
        await load();
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Erreur');
    }
  };

  const onDelete = async (id: string) => {
    if (!confirm('Supprimer ce job de fonderie ?')) return;
    try {
      if (useLocal) {
        const next = jobs.filter((j) => j.id !== id);
        setJobs(next);
        saveLocal(next);
      } else {
        await deleteRefineryJob(id);
        await load();
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Erreur');
    }
  };

  const running = creations.rows.filter((j) => j.status === 'running').sort((a, b) => jobEnd(a).getTime() - jobEnd(b).getTime());
  const done = useMemo(() => jobs.filter((j) => j.status === 'done'), [jobs]);

  return (
    <div className="page">
      <header className="page-header">
        <h1>Fonderie</h1>
        <p className="muted">
          Suivi des matériaux déposés à raffiner — heure de fin et rendement estimés.
          {useLocal ? ' · mode local' : ''}
        </p>
      </header>
      {error && <div className="alert">{error}</div>}

      <div className="stats">
        <div className="stat">
          <div className="stat-value">{loading && jobs.length === 0 ? <Skeleton width="3ch" /> : running.length}</div>
          <div className="stat-label">Jobs en cours</div>
        </div>
        <div className="stat">
          <div className="stat-value">{loading && refinables.length === 0 ? <Skeleton width="3ch" /> : refinables.length}</div>
          <div className="stat-label">Minerais raffinables</div>
        </div>
        <div className="stat">
          <div className="stat-value">{loading && jobs.length === 0 ? <Skeleton width="3ch" /> : done.length}</div>
          <div className="stat-label">Jobs terminés</div>
        </div>
      </div>

      <form className="card form-inline" onSubmit={onAdd}>
        <select value={oreUuid} onChange={(e) => setOreUuid(e.target.value)} required>
          <option value="">Minerai à raffiner…</option>
          {refinables.map((r) => (
            <option key={r.oreUuid} value={r.oreUuid}>
              {r.oreName} → {r.refinedName}
            </option>
          ))}
        </select>
        <input
          type="number"
          min="0"
          step="0.1"
          placeholder="Quantité (SCU)"
          value={scu}
          onChange={(e) => setScu(e.target.value)}
          required
          style={{ maxWidth: 130 }}
        />
        <input type="datetime-local" value={deposited} onChange={(e) => setDeposited(e.target.value)} required />
        <input placeholder="Lieu (ex : Raffinerie de Pyro)" value={location} onChange={(e) => setLocation(e.target.value)} />
        <button className="btn btn-primary" type="submit" disabled={loading}>Déposer à la fonderie</button>
      </form>

      <div className="card form-inline">
        <label style={{ maxWidth: 160 }}>
          Rendement (%) — défaut corpo
          <input
            type="number"
            min="1"
            max="100"
            value={yieldPct}
            onChange={(e) => onParams(Number(e.target.value) || 80, minPerScu)}
          />
        </label>
        <label style={{ maxWidth: 180 }}>
          Temps de raffinage (min / SCU)
          <input
            type="number"
            min="0.1"
            step="0.5"
            value={minPerScu}
            onChange={(e) => onParams(yieldPct, Number(e.target.value) || 5)}
          />
        </label>
        <span className="hint" style={{ margin: 0 }}>
          Appliqués aux prochains dépôts. Le calcul : fin = dépôt + SCU × min/SCU ; produit = SCU × rendement.
        </span>
      </div>

      <h2 className="section-title">En cours</h2>
      {!loading && !error && running.length === 0 && <p className="muted">Aucun job en cours.</p>}
      <div className="op-grid">
        {loading && creations.rows.length === 0 && [0, 1].map((index) => (
          <div className="card op-card" key={index}>
            <div className="op-head">
              <div className="loading-card-content">
                <Skeleton width="72%" label={index === 0 ? 'Chargement des jobs de raffinage' : undefined} />
                <Skeleton width="55%" />
              </div>
              <Skeleton width="4rem" />
            </div>
            <Skeleton width="65%" />
            <div className="loading-progress"><Skeleton /></div>
            <div className="op-actions"><Skeleton width="8rem" /><Skeleton width="4rem" /></div>
          </div>
        ))}
        {running.map((job) => {
          const pending = creations.pending[job.id];
          const end = jobEnd(job);
          const total = end.getTime() - new Date(job.deposited_at).getTime();
          const progress = total > 0 ? Math.min(100, Math.max(0, ((now - new Date(job.deposited_at).getTime()) / total) * 100)) : 100;
          const ready = now >= end.getTime();
          return (
            <div className="card op-card" key={job.id}>
              <div className="op-head">
                <div>
                  <div className="op-title">{tr(job.ore_name)} → {tr(job.refined_name)}</div>
                  <div className="muted">
                    {job.scu} SCU déposés le {new Date(job.deposited_at).toLocaleString('fr-FR')}
                    {job.location ? ` — ${job.location}` : ''}
                  </div>
                </div>
                <span className={`badge ${ready ? 'badge-gain' : 'badge-planned'}`}>
                  {ready ? 'Prêt' : 'En cours'}
                </span>
              </div>
              <div className="muted" style={{ fontSize: 13 }}>
                Fin prévue : <strong>{end.toLocaleString('fr-FR')}</strong> · Produit estimé :{' '}
                <strong>{jobOut(job)} SCU</strong> de {tr(job.refined_name)} (rendement {job.yield_pct}%)
              </div>
              <div style={{ background: 'var(--bg-soft)', borderRadius: 99, height: 8, overflow: 'hidden' }}>
                <div
                  style={{
                    width: `${progress}%`,
                    height: '100%',
                    background: ready ? 'var(--ok)' : 'var(--accent)',
                    boxShadow: '0 0 8px var(--accent)',
                    transition: 'width 0.4s',
                  }}
                />
              </div>
              <div className="op-actions">
                {pending ? <CreationStatus error={pending.error} onRetry={() => void creations.retry(job)} /> : (
                  <>
                    <button className="btn btn-primary btn-sm" onClick={() => setStatus(job, 'done')}>Marquer récupéré</button>
                    <button className="btn btn-danger btn-sm" onClick={() => onDelete(job.id)}>Supprimer</button>
                  </>
                )}
              </div>
            </div>
          );
        })}
      </div>

      {done.length > 0 && (
        <>
          <h2 className="section-title">Terminés</h2>
          <div className="table-wrap">
            <table className="table">
              <thead>
                <tr>
                  <th>Minerai</th>
                  <th>Raffiné</th>
                  <th>SCU</th>
                  <th>Produit</th>
                  <th>Dépôt</th>
                  <th>Fin</th>
                  <th></th>
                </tr>
              </thead>
              <tbody>
                {done.map((job) => (
                  <tr key={job.id}>
                    <td>{tr(job.ore_name)}</td>
                    <td className="muted">{tr(job.refined_name)}</td>
                    <td>{job.scu}</td>
                    <td>{jobOut(job)} SCU</td>
                    <td className="muted">{new Date(job.deposited_at).toLocaleString('fr-FR')}</td>
                    <td className="muted">{jobEnd(job).toLocaleString('fr-FR')}</td>
                    <td>
                      <button className="btn btn-ghost btn-sm" onClick={() => setStatus(job, 'running')}>
                        Rouvrir
                      </button>
                      <button className="btn btn-danger btn-sm" onClick={() => onDelete(job.id)}>
                        Suppr.
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </>
      )}

      <h2 className="section-title">Catalogue de raffinage (API)</h2>
      <div className="table-wrap">
        <table className="table">
          <thead>
            <tr>
              <th>Minerai</th>
              <th>→</th>
              <th>Matériau raffiné</th>
              <th>Rareté</th>
            </tr>
          </thead>
          <tbody>
            {refinables.map((r) => (
              <tr key={r.oreUuid}>
                <td>{r.oreName}</td>
                <td className="muted">→</td>
                <td>{r.refinedName}</td>
                <td className="muted">{r.tier}</td>
              </tr>
            ))}
            {loading && refinables.length === 0 && <SkeletonRows widths={['76%', '40%', '78%', '50%']} label="Chargement du catalogue de fonderie" />}
            {!loading && refinables.length === 0 && (
              <tr>
                <td colSpan={4} className="muted center">Catalogue indisponible (API hors ligne ?).</td>
              </tr>
            )}
          </tbody>
        </table>
      </div>
    </div>
  );
}
