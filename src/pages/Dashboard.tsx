import { Skeleton, SkeletonList } from '../components/LoadingPlaceholder';
import { usePendingLoad } from '../lib/usePendingLoad';
import { useEffect, useState } from 'react';
import { Link } from 'react-router-dom';
import { useAuth } from '../context/AuthContext';
import { getDashboard } from '../lib/db';
import type { Member, OperationWithParticipants, Ship } from '../lib/types';

export default function Dashboard() {
  const { loading, trackLoad } = usePendingLoad('Tableau de bord');
  const { member } = useAuth();
  const [members, setMembers] = useState<Member[]>([]);
  const [ships, setShips] = useState<Ship[]>([]);
  const [ops, setOps] = useState<OperationWithParticipants[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [hasData, setHasData] = useState(false);

  const load = (refresh = false) => trackLoad(async () => {
    setError(null);
    await getDashboard(refresh).then(({ members, ships, ops }) => {
      setMembers(members);
      setShips(ships);
      setOps(ops);
      setHasData(true);
    }).catch((e: Error) => setError(e.message));
  });

  useEffect(() => {
    load();
  }, []);

  const now = Date.now();
  const upcoming = ops.filter((o) => new Date(o.start_time).getTime() >= now && o.status !== 'cancelled');
  const nextOp = upcoming[0];
  const activeMembers = members.filter((m) => m.status === 'active').length;
  const flyable = ships.filter((s) => s.status === 'flyable').length;

  return (
    <div className="page">
      <header className="page-header">
        <h1>Tableau de bord</h1>
        <p className="muted">Bonjour {member?.display_name} — vue d'ensemble de la corporation.</p>
        {member && <button className="btn btn-ghost btn-sm" onClick={() => load(true)}>Actualiser</button>}
      </header>
      {error && <div className="alert">{error}</div>}
      <div className="stats">
        <div className="stat">
          <div className="stat-value">{hasData ? members.length : loading ? <Skeleton width="3ch" label="Chargement du nombre de membres" /> : '—'}</div>
          <div className="stat-label">Membres{hasData && ` (${activeMembers} actifs)`}</div>
        </div>
        <div className="stat">
          <div className="stat-value">{hasData ? ships.length : loading ? <Skeleton width="3ch" label="Chargement du nombre de vaisseaux" /> : '—'}</div>
          <div className="stat-label">Vaisseaux{hasData && ` (${flyable} prêts)`}</div>
        </div>
        <div className="stat">
          <div className="stat-value">{hasData ? upcoming.length : loading ? <Skeleton width="3ch" label="Chargement du nombre d’opérations" /> : '—'}</div>
          <div className="stat-label">Opérations à venir</div>
        </div>
      </div>
      <section className="card">
        <div className="card-head">
          <h2>Prochaine opération</h2>
          <Link className="btn btn-ghost btn-sm" to="/operations">Voir tout</Link>
        </div>
        {nextOp ? (
          <div className="op-next">
            <div className="op-next-title">{nextOp.title}</div>
            <div className="muted">
              {new Date(nextOp.start_time).toLocaleString('fr-FR')} — {nextOp.location || 'Lieu à définir'}
            </div>
            <div className="muted">{nextOp.participants.length} inscrit(s)</div>
          </div>
        ) : (
          loading ? <><Skeleton width="42%" label="Chargement de la prochaine opération" /><br /><Skeleton width="28%" /></> :
            !error && <p className="muted">Aucune opération planifiée.</p>
        )}
      </section>
      <div className="grid-2">
        <section className="card">
          <div className="card-head">
            <h2>Membres récents</h2>
            <Link className="btn btn-ghost btn-sm" to="/members">Voir tout</Link>
          </div>
          <ul className="list">
            {members.slice(0, 5).map((m) => (
              <li key={m.id} className="list-row">
                <span className={`dot dot-${m.status}`} />
                <span>{m.display_name}</span>
                <span className="muted">@{m.handle} · {m.rank}</span>
              </li>
            ))}
            {!loading && !error && members.length === 0 && <li className="muted">Aucun membre.</li>}
            {loading && members.length === 0 && <SkeletonList label="Chargement des membres" />}
          </ul>
        </section>
        <section className="card">
          <div className="card-head">
            <h2>Flotte</h2>
            <Link className="btn btn-ghost btn-sm" to="/fleet">Voir tout</Link>
          </div>
          <ul className="list">
            {ships.slice(0, 5).map((s) => (
              <li key={s.id} className="list-row">
                <span>{s.model}</span>
                <span className="muted">
                  {s.owner?.display_name ?? '?'} · {s.location}
                </span>
              </li>
            ))}
            {!loading && !error && ships.length === 0 && <li className="muted">Aucun vaisseau enregistré.</li>}
            {loading && ships.length === 0 && <SkeletonList label="Chargement de la flotte" />}
          </ul>
        </section>
      </div>
    </div>
  );
}
