import { Skeleton } from '../components/LoadingPlaceholder';
import { usePendingLoad } from '../lib/usePendingLoad';
import { useEffect, useState, type FormEvent } from 'react';
import { useAuth } from '../context/AuthContext';
import {
  createOperation,
  deleteOperation,
  getOperations,
  removeParticipation,
  setParticipation,
  updateOperation,
} from '../lib/db';
import type { OperationStatus, OperationWithParticipants } from '../lib/types';

const OP_STATUS_LABELS: Record<OperationStatus, string> = {
  planned: 'Planifiée',
  ongoing: 'En cours',
  done: 'Terminée',
  cancelled: 'Annulée',
};

const PARTICIPANT_LABELS = {
  registered: 'Inscrit',
  confirmed: 'Confirmé',
  bench: 'Réserve',
} as const;

export default function Operations() {
  const { loading, trackLoad } = usePendingLoad();
  const { member: me } = useAuth();
  const [ops, setOps] = useState<OperationWithParticipants[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [showForm, setShowForm] = useState(false);
  const [form, setForm] = useState({ title: '', description: '', start_time: '', location: '' });


  const load = () => trackLoad(() => getOperations()
      .then((ops) => { setOps(ops); setError(null); })
      .catch((e) => setError(e.message)));

  useEffect(() => {
    load();
  }, []);

  const onSubmit = async (e: FormEvent) => {
    e.preventDefault();
    if (!me || !form.start_time) return;
    try {
      await createOperation({
        title: form.title,
        description: form.description,
        location: form.location,
        start_time: new Date(form.start_time).toISOString(),
        created_by: me.id,
      });
      setForm({ title: '', description: '', start_time: '', location: '' });
      setShowForm(false);
      load();
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Erreur');
    }
  };

  const toggleParticipation = async (op: OperationWithParticipants) => {
    if (!me) return;
    const mine = op.participants.find((p) => p.member_id === me.id);
    try {
      if (mine) {
        await removeParticipation(op.id, me.id);
      } else {
        await setParticipation(op.id, me.id, '', 'registered');
      }
      load();
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Erreur');
    }
  };

  const setMyStatus = async (op: OperationWithParticipants, status: 'registered' | 'confirmed' | 'bench') => {
    if (!me) return;
    try {
      const mine = op.participants.find((p) => p.member_id === me.id);
      await setParticipation(op.id, me.id, mine?.role ?? '', status);
      load();
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Erreur');
    }
  };

  const upcoming = ops.filter((o) => new Date(o.start_time).getTime() >= Date.now() || o.status === 'ongoing');
  const past = ops.filter((o) => new Date(o.start_time).getTime() < Date.now() && o.status !== 'ongoing');

  const renderCard = (op: OperationWithParticipants) => {
    const canManage = Boolean(me && op.created_by === me.id);
    const mine = op.participants.find((p) => p.member_id === me?.id);
    return (
      <div className="card op-card" key={op.id}>
        <div className="op-head">
          <div>
            <div className="op-title">{op.title}</div>
            <div className="muted">
              {new Date(op.start_time).toLocaleString('fr-FR')} — {op.location || 'Lieu à définir'}
            </div>
          </div>
          {canManage ? (
            <select
              value={op.status}
              onChange={(e) => updateOperation(op.id, { status: e.target.value as OperationStatus }).then(load)}
            >
              {Object.entries(OP_STATUS_LABELS).map(([k, v]) => (
                <option key={k} value={k}>{v}</option>
              ))}
            </select>
          ) : (
            <span className={`badge badge-${op.status}`}>{OP_STATUS_LABELS[op.status]}</span>
          )}
        </div>
        {op.description && <p className="op-desc">{op.description}</p>}
        <div className="op-participants">
          <strong>{op.participants.length} inscrit(s) :</strong>{' '}
          {op.participants.map((p) => (
            <span key={p.member_id} className="chip" title={PARTICIPANT_LABELS[p.status]}>
              {p.member?.display_name ?? p.member_id.slice(0, 8)}
            </span>
          ))}
          {op.participants.length === 0 && <span className="muted">personne pour le moment</span>}
        </div>
        <div className="op-actions">
          <button className={`btn btn-sm ${mine ? 'btn-ghost' : 'btn-primary'}`} onClick={() => toggleParticipation(op)}>
            {mine ? 'Me désinscrire' : "S'inscrire"}
          </button>
          {mine && (
            <select
              className="btn-sm"
              value={mine.status}
              onChange={(e) => setMyStatus(op, e.target.value as 'registered' | 'confirmed' | 'bench')}
            >
              {Object.entries(PARTICIPANT_LABELS).map(([k, v]) => (
                <option key={k} value={k}>{v}</option>
              ))}
            </select>
          )}
          {canManage && (
            <button
              className="btn btn-danger btn-sm"
              onClick={async () => {
                if (!confirm('Supprimer cette opération ?')) return;
                try {
                  await deleteOperation(op.id);
                  load();
                } catch (err) {
                  setError(err instanceof Error ? err.message : 'Erreur');
                }
              }}
            >
              Supprimer
            </button>
          )}
        </div>
      </div>
    );
  };

  return (
    <div className="page">
      <header className="page-header">
        <h1>Opérations</h1>
        <p className="muted">Planifie et suis les ops de la corpo.</p>
      </header>
      {error && <div className="alert">{error}</div>}
      {me && (
        <div className="toolbar">
          <button className="btn btn-primary" onClick={() => setShowForm((v) => !v)}>
            {showForm ? 'Annuler' : '+ Nouvelle opération'}
          </button>
        </div>
      )}
      {showForm && me && (
        <form className="card form-inline" onSubmit={onSubmit}>
          <input required placeholder="Titre (ex : Extraction de cargo, MicroTech)" value={form.title} onChange={(e) => setForm({ ...form, title: e.target.value })} />
          <input placeholder="Lieu (ex : Port Olisar)" value={form.location} onChange={(e) => setForm({ ...form, location: e.target.value })} />
          <input required type="datetime-local" value={form.start_time} onChange={(e) => setForm({ ...form, start_time: e.target.value })} />
          <input placeholder="Description" value={form.description} onChange={(e) => setForm({ ...form, description: e.target.value })} />
          <button className="btn btn-primary" type="submit">Créer</button>
        </form>
      )}
      <h2 className="section-title">À venir</h2>
      <div className="op-grid">{upcoming.map(renderCard)}</div>
      {!loading && !error && upcoming.length === 0 && <p className="muted">Aucune opération planifiée.</p>}
      {loading && upcoming.length === 0 && [0, 1].map((index) => (
        <div className="card op-card" key={index}>
          <div className="op-head">
            <div className="loading-card-content">
              <Skeleton width="55%" label={index === 0 ? 'Chargement des opérations' : undefined} />
              <Skeleton width="38%" />
            </div>
            <Skeleton width="5rem" />
          </div>
          <div className="op-participants"><Skeleton width="24%" /></div>
          <div className="op-actions"><Skeleton width="7rem" /></div>
        </div>
      ))}
      {past.length > 0 && (
        <>
          <h2 className="section-title">Passées</h2>
          <div className="op-grid">{past.slice(0, 6).map(renderCard)}</div>
        </>
      )}
    </div>
  );
}
