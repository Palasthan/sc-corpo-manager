import { Skeleton, SkeletonList } from '../components/LoadingPlaceholder';
import { usePendingLoad } from '../lib/usePendingLoad';
import { useCallback, useEffect, useMemo, useState } from 'react';
import { Link } from 'react-router-dom';
import { useAuth } from '../context/AuthContext';
import { getHangar } from '../lib/db';
import { computeSettlements, computeSoldes, eur, idOfHandle } from '../lib/tricount';
import type { Expense, Member, OperationWithParticipants, RefineryJob, Ship } from '../lib/types';
import embeddedBlueprints from '../data/blueprints.json';

const EMPTY_HANGAR: Awaited<ReturnType<typeof getHangar>> = { members: [], ships: [], expenses: [], ops: [], jobs: [] };

interface BPRow {
  categorie: string;
  recette: string;
  nb: string;
  detenteurs: string;
}

function fallbackMembers(handles: string[]): Member[] {
  return handles.map((h) => ({
    id: 'h_' + h,
    handle: h,
    display_name: h,
    rank: '',
    status: 'active' as const,
    joined_at: '',
    notes: '',
    created_at: '',
  }));
}

function localList<T>(key: string): T[] {
  try {
    const value: unknown = JSON.parse(localStorage.getItem(key) || '[]');
    return Array.isArray(value) ? value as T[] : [];
  } catch {
    return [];
  }
}

export default function Hangar() {
  const { connected, member } = useAuth();
  const { loading, trackLoad } = usePendingLoad('Mon hangar');
  const [myHandle, setMyHandle] = useState(() => member?.handle || localStorage.getItem('cm_me_handle') || 'Skyse');
  const [snapshot, setSnapshot] = useState<Awaited<ReturnType<typeof getHangar>> | null>(null);
  const [error, setError] = useState('');
  const { members, ships, expenses, ops, jobs } = snapshot ?? EMPTY_HANGAR;

  useEffect(() => {
    if (!connected) localStorage.setItem('cm_me_handle', myHandle);
  }, [connected, myHandle]);

  const load = useCallback((refresh = false) => trackLoad(async () => {
    setError('');
    try {
      setSnapshot(connected ? await getHangar(refresh) : {
        members: [], ships: localList<Ship>('cm_ships'), expenses: localList<Expense>('cm_expenses'),
        ops: localList<OperationWithParticipants>('cm_planning'), jobs: localList<RefineryJob>('cm_refinery'),
      });
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : 'Impossible de lire les données du hangar.');
    }
  }), [connected, trackLoad]);

  useEffect(() => { void load(); }, [load]);

  const handles = useMemo(() => {
    const set = new Set<string>();
    for (const m of members) set.add(m.handle);
    if (set.size === 0) {
      for (const r of embeddedBlueprints as BPRow[]) {
        for (const h of (r.detenteurs || '').split(',')) {
          const t = h.trim();
          if (t) set.add(t);
        }
      }
    }
    if (!set.has(myHandle)) set.add(myHandle);
    return [...set].sort();
  }, [members, myHandle]);

  const picker = useMemo(
    () => (members.length > 0 ? members : fallbackMembers(handles)),
    [members, handles],
  );

  const myId = idOfHandle(myHandle, picker);

  const soldes = useMemo(() => computeSoldes(expenses, picker), [expenses, picker]);
  const mySolde = soldes.find((s) => s.member.id === myId)?.s ?? 0;
  const mySettlements = useMemo(
    () => computeSettlements(soldes).filter((s) => s.from.id === myId || s.to.id === myId),
    [soldes, myId],
  );

  const myShips = useMemo(
    () =>
      ships.filter(
        (s) => s.owner_id === myId || s.owner?.display_name?.toLowerCase() === myHandle.toLowerCase(),
      ),
    [ships, myId, myHandle],
  );

  const myBlueprints = useMemo(
    () =>
      (embeddedBlueprints as BPRow[]).filter((r) =>
        (r.detenteurs || '')
          .split(',')
          .map((h) => h.trim().toLowerCase())
          .includes(myHandle.toLowerCase()),
      ),
    [myHandle],
  );

  const myOps = useMemo(
    () =>
      ops
        .filter(
          (o) =>
            o.participants.some((p) => p.member_id === myId) && new Date(o.start_time).getTime() >= Date.now(),
        )
        .sort((a, b) => a.start_time.localeCompare(b.start_time)),
    [ops, myId],
  );

  const myJobs = useMemo(
    () => jobs.filter((j) => j.status === 'running' && (j.owner ?? '').toLowerCase() === myHandle.toLowerCase()),
    [jobs, myHandle],
  );

  return (
    <div className="page">
      <header className="page-header">
        <h1>Mon hangar</h1>
        <p className="muted">Ta vue perso : argent, vaisseaux, blueprints, ops, fonderie.</p>
      </header>
      {error && <p className="alert" role="alert">{error}</p>}
      <div className="toolbar">
        <label className="chk" style={{ textTransform: 'uppercase', letterSpacing: '0.1em' }}>
          Je suis :
          <select value={myHandle} onChange={(e) => setMyHandle(e.target.value)}>
            {handles.map((h) => (
              <option key={h}>{h}</option>
            ))}
          </select>
        </label>
        {connected && <button className="btn btn-ghost btn-sm" onClick={() => void load(true)} disabled={loading}>Actualiser</button>}
      </div>

      <div className="grid-2">
        <section className="card">
          <div className="card-head">
            <h2>Mon argent (Tricount)</h2>
            <Link className="btn btn-ghost btn-sm" to="/tricount">Ouvrir</Link>
          </div>
          <div className="stat-value" style={{ color: mySolde > 0.005 ? 'var(--ok)' : mySolde < -0.005 ? 'var(--danger)' : 'var(--muted)' }}>
            {loading && !snapshot ? <Skeleton width="9ch" label="Chargement du solde" /> : !snapshot ? '—' :
              mySolde > 0.005 ? `on te doit ${eur(mySolde)}` : mySolde < -0.005 ? `tu dois ${eur(-mySolde)}` : 'équilibré'}
          </div>
          {mySettlements.length > 0 && (
            <ul className="list" style={{ marginTop: 10 }}>
              {mySettlements.map((s, i) => (
                <li key={i} className="list-row">
                  <span>
                    {s.from.id === myId ? `Tu dois à ${s.to.display_name}` : `${s.from.display_name} te doit`}
                  </span>
                  <span className="mono" style={{ color: 'var(--accent)' }}>{eur(s.amount)}</span>
                </li>
              ))}
            </ul>
          )}
        </section>

        <section className="card">
          <div className="card-head">
            <h2>Mes vaisseaux{snapshot && ` (${myShips.length})`}</h2>
            <Link className="btn btn-ghost btn-sm" to="/fleet">Flotte</Link>
          </div>
          <ul className="list">
            {myShips.slice(0, 8).map((s) => (
              <li key={s.id} className="list-row">
                <span>{s.name} <span className="muted">— {s.model}</span> {s.pledge && <span className="badge badge-gain" title="Vaisseau pledge">★ Pledge</span>}</span>
                <span className="muted">{s.location}</span>
              </li>
            ))}
            {snapshot && !loading && myShips.length === 0 && <li className="muted">Aucun vaisseau déclaré.</li>}
            {loading && myShips.length === 0 && <SkeletonList label="Chargement de tes vaisseaux" />}
          </ul>
        </section>

        <section className="card">
          <div className="card-head">
            <h2>Mes blueprints ({myBlueprints.length})</h2>
            <Link className="btn btn-ghost btn-sm" to="/blueprints">Blueprints</Link>
          </div>
          <ul className="list">
            {myBlueprints.slice(0, 8).map((r, i) => (
              <li key={i} className="list-row">
                <span>{r.recette}</span>
                <span className="muted">{r.categorie}</span>
              </li>
            ))}
            {myBlueprints.length === 0 && <li className="muted">Aucun blueprint à ton nom.</li>}
          </ul>
        </section>

        <section className="card">
          <div className="card-head">
            <h2>Mes ops à venir{snapshot && ` (${myOps.length})`}</h2>
            <Link className="btn btn-ghost btn-sm" to="/planning">Planning</Link>
          </div>
          <ul className="list">
            {myOps.slice(0, 8).map((o) => (
              <li key={o.id} className="list-row">
                <span>{o.title}</span>
                <span className="muted">{new Date(o.start_time).toLocaleString('fr-FR')}</span>
              </li>
            ))}
            {snapshot && !loading && myOps.length === 0 && <li className="muted">Aucune op prévue.</li>}
            {loading && myOps.length === 0 && <SkeletonList label="Chargement de tes opérations" />}
          </ul>
        </section>

        <section className="card">
          <div className="card-head">
            <h2>Ma fonderie en cours{snapshot && ` (${myJobs.length})`}</h2>
            <Link className="btn btn-ghost btn-sm" to="/refinery">Fonderie</Link>
          </div>
          <ul className="list">
            {myJobs.slice(0, 8).map((j) => {
              const end = new Date(new Date(j.deposited_at).getTime() + j.scu * j.min_per_scu * 60000);
              return (
                <li key={j.id} className="list-row">
                  <span>{j.ore_name} → {j.refined_name}</span>
                  <span className="muted">fin : {end.toLocaleString('fr-FR')}</span>
                </li>
              );
            })}
            {snapshot && !loading && myJobs.length === 0 && <li className="muted">Aucun job de raffinage.</li>}
            {loading && myJobs.length === 0 && <SkeletonList label="Chargement de tes jobs de raffinage" />}
          </ul>
        </section>
      </div>
    </div>
  );
}
