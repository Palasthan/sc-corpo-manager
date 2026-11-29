import { SkeletonRows } from '../components/LoadingPlaceholder';
import { usePendingLoad } from '../lib/usePendingLoad';
import { useEffect, useState } from 'react';
import { useAuth } from '../context/AuthContext';
import { getMembers, STATUS_LABELS, updateMember } from '../lib/db';
import type { Member, MemberStatus } from '../lib/types';

export default function Members() {
  const { loading, trackLoad } = usePendingLoad();
  const { member: me, refreshMember } = useAuth();
  const [members, setMembers] = useState<Member[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [filter, setFilter] = useState('');

  const load = () => trackLoad(() => getMembers()
      .then((members) => { setMembers(members); setError(null); })
      .catch((e) => setError(e.message)));

  useEffect(() => {
    load();
  }, []);

  const onChange = async (id: string, patch: Parameters<typeof updateMember>[1]) => {
    try {
      await updateMember(id, patch);
      await refreshMember();
      load();
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Erreur');
    }
  };

  const filtered = members.filter(
    (m) =>
      m.display_name.toLowerCase().includes(filter.toLowerCase()) ||
      m.handle.toLowerCase().includes(filter.toLowerCase()),
  );

  return (
    <div className="page">
      <header className="page-header">
        <h1>Membres</h1>
        {(!loading || members.length > 0) && <p className="muted">{members.length} pilote(s) dans la corporation.</p>}
      </header>
      {error && <div className="alert">{error}</div>}
      <div className="toolbar">
        <input
          placeholder="Rechercher un handle…"
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
        />
      </div>
      <div className="table-wrap">
        <table className="table">
          <thead>
            <tr>
              <th>Membre</th>
              <th>Handle RSI</th>
              <th>Grade</th>
              <th>Statut</th>
              <th>Depuis</th>
            </tr>
          </thead>
          <tbody>
            {filtered.map((m) => (
              <tr key={m.id}>
                <td>
                  <span className={`dot dot-${m.status}`} /> {m.display_name}
                </td>
                <td className="mono">@{m.handle}</td>
                <td>{m.rank || '—'}</td>
                <td>
                  {me?.id === m.id ? (
                    <select aria-label="Mon statut" value={m.status} onChange={(e) => onChange(m.id, { status: e.target.value as MemberStatus })}>
                      {Object.entries(STATUS_LABELS).map(([value, label]) => (
                        <option key={value} value={value}>{label}</option>
                      ))}
                    </select>
                  ) : STATUS_LABELS[m.status]}
                </td>
                <td className="muted">{m.joined_at ? new Date(m.joined_at).toLocaleDateString('fr-FR') : '—'}</td>
              </tr>
            ))}
            {loading && members.length === 0 && <SkeletonRows widths={['78%', '80%', '54%', '58%', '70%']} label="Chargement des membres" />}
            {!loading && !error && filtered.length === 0 && (
              <tr>
                <td colSpan={5} className="muted center">Aucun membre trouvé.</td>
              </tr>
            )}
          </tbody>
        </table>
      </div>
    </div>
  );
}
