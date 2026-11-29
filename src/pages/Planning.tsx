import { Skeleton, SkeletonRows } from '../components/LoadingPlaceholder';
import { usePendingLoad } from '../lib/usePendingLoad';
import { useCallback, useEffect, useMemo, useState } from 'react';
import { useAuth } from '../context/AuthContext';
import {
  createOperation,
  deleteOperation,
  getMembers,
  getOperations,
  removeParticipation,
  setParticipation,
} from '../lib/db';
import type { Member, OperationParticipant, OperationWithParticipants } from '../lib/types';

const JOURS = ['Lun', 'Mar', 'Mer', 'Jeu', 'Ven', 'Sam', 'Dim'];
const MOIS = ['janv.', 'févr.', 'mars', 'avr.', 'mai', 'juin', 'juil.', 'août', 'sept.', 'oct.', 'nov.', 'déc.'];
const PARTICIPANT_LABELS: Record<string, string> = {
  registered: 'Inscrit',
  confirmed: 'Confirmé',
  bench: 'Réserve',
};

function mondayOf(d: Date): Date {
  const x = new Date(d);
  const day = (x.getDay() + 6) % 7;
  x.setDate(x.getDate() - day);
  x.setHours(0, 0, 0, 0);
  return x;
}

function addDays(d: Date, n: number): Date {
  const x = new Date(d);
  x.setDate(x.getDate() + n);
  return x;
}

function sameDay(a: Date, b: Date): boolean {
  return a.toDateString() === b.toDateString();
}

function fmtDay(d: Date): string {
  return `${JOURS[(d.getDay() + 6) % 7]} ${d.getDate()} ${MOIS[d.getMonth()]}`;
}

function fmtTime(iso: string): string {
  return new Date(iso).toLocaleTimeString('fr-FR', { hour: '2-digit', minute: '2-digit' });
}

interface Draft {
  day: Date;
  title: string;
  time: string;
  location: string;
}

// ---------- Fiche événement (participants) ----------

function EventModal({
  op,
  me,
  members,
  canManage,
  useLocal,
  onClose,
  onLocalUpdate,
  onRefresh,
  onDelete,
}: {
  op: OperationWithParticipants;
  me: { id: string; handle: string; display_name: string } | null;
  members: Member[];
  canManage: boolean;
  useLocal: boolean;
  onClose: () => void;
  onLocalUpdate: (op: OperationWithParticipants) => void;
  onRefresh: () => Promise<void>;
  onDelete: (id: string) => Promise<void>;
}) {
  const [cur, setCur] = useState(op);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);

  const mine = cur.participants.find((p) => p.member_id === me?.id);

  const patchParticipants = (next: OperationParticipant[]) => {
    const updated = { ...cur, participants: next };
    setCur(updated);
    if (useLocal) onLocalUpdate(updated);
  };

  const toggleMine = async () => {
    if (!me) return;
    setBusy(true);
    setErr(null);
    try {
      if (useLocal) {
        patchParticipants(
          mine
            ? cur.participants.filter((p) => p.member_id !== me.id)
            : [
                ...cur.participants,
                {
                  operation_id: cur.id,
                  member_id: me.id,
                  role: '',
                  status: 'registered' as const,
                  member: { id: me.id, handle: me.handle, display_name: me.display_name, rank: '' },
                },
              ],
        );
      } else {
        if (mine) await removeParticipation(cur.id, me.id);
        else await setParticipation(cur.id, me.id, '', 'registered');
        await onRefresh();
      }
    } catch (e) {
      setErr(e instanceof Error ? e.message : 'Erreur');
    } finally {
      setBusy(false);
    }
  };

  const toggleMember = async (m: Member) => {
    setBusy(true);
    setErr(null);
    const has = cur.participants.some((p) => p.member_id === m.id);
    try {
      if (useLocal) {
        patchParticipants(
          has
            ? cur.participants.filter((p) => p.member_id !== m.id)
            : [
                ...cur.participants,
                {
                  operation_id: cur.id,
                  member_id: m.id,
                  role: '',
                  status: 'registered' as const,
                  member: { id: m.id, handle: m.handle, display_name: m.display_name, rank: m.rank },
                },
              ],
        );
      } else {
        if (has) await removeParticipation(cur.id, m.id);
        else await setParticipation(cur.id, m.id, '', 'registered');
        await onRefresh();
      }
    } catch (e) {
      setErr(e instanceof Error ? e.message : 'Erreur');
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="side-overlay" onClick={onClose}>
      <aside className="side-panel" onClick={(e) => e.stopPropagation()}>
        <div className="modal-head">
          <h2>{cur.title}</h2>
          <button className="btn btn-ghost btn-sm" onClick={onClose}>
            Fermer
          </button>
        </div>
        <p className="muted">
          {fmtDay(new Date(cur.start_time))} à {fmtTime(cur.start_time)}
          {cur.location ? ` — ${cur.location}` : ''}
        </p>
        {err && <div className="alert">{err}</div>}
        <h3>Participants ({cur.participants.length})</h3>
        <div className="chip-row">
          {cur.participants.map((p) => (
            <span key={p.member_id} className="chip" title={PARTICIPANT_LABELS[p.status] ?? p.status}>
              {p.member?.display_name ?? p.member_id.slice(0, 8)} ({PARTICIPANT_LABELS[p.status] ?? p.status})
            </span>
          ))}
          {cur.participants.length === 0 && <span className="muted">personne pour le moment</span>}
        </div>
        <div className="toolbar" style={{ marginTop: 10 }}>
          <button className={`btn btn-sm ${mine ? 'btn-ghost' : 'btn-primary'}`} onClick={toggleMine} disabled={busy || !me}>
            {mine ? 'Me désinscrire' : "Je participe"}
          </button>
          {canManage && (
            <button
              className="btn btn-danger btn-sm"
              onClick={async () => {
                await onDelete(cur.id);
                onClose();
              }}
            >
              Supprimer l'événement
            </button>
          )}
        </div>
        {canManage && members.length > 0 && (
          <>
            <h3>Inscrire un membre</h3>
            <ul className="member-pick">
              {members.map((m) => {
                const has = cur.participants.some((p) => p.member_id === m.id);
                return (
                  <li key={m.id}>
                    <label className="chk">
                      <input type="checkbox" checked={has} onChange={() => toggleMember(m)} disabled={busy} />
                      {m.display_name} <span className="muted">@{m.handle}</span>
                    </label>
                  </li>
                );
              })}
            </ul>
          </>
        )}
      </aside>
    </div>
  );
}

// ---------- Page Planning ----------

export default function Planning() {
  const { loading, trackLoad } = usePendingLoad();
  const { member } = useAuth();
  const [weekStart, setWeekStart] = useState(() => mondayOf(new Date()));
  const [events, setEvents] = useState<OperationWithParticipants[]>([]);
  const [members, setMembers] = useState<Member[]>([]);
  const [useLocal, setUseLocal] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [draft, setDraft] = useState<Draft | null>(null);
  const [selectedOp, setSelectedOp] = useState<OperationWithParticipants | null>(null);

  const load = useCallback(() => trackLoad(async () => {
    try {
      setEvents(await getOperations());
      setUseLocal(false);
      setError(null);
      try {
        setMembers(await getMembers());
      } catch {
        setMembers([]);
      }
    } catch {
      setUseLocal(true);
      try {
        setEvents(JSON.parse(localStorage.getItem('cm_planning') || '[]'));
      } catch {
        setEvents([]);
      }
    }
  }), [trackLoad]);

  useEffect(() => {
    load();
  }, [load]);

  const days = useMemo(() => Array.from({ length: 7 }, (_, i) => addDays(weekStart, i)), [weekStart]);

  const eventsOfDay = (d: Date) =>
    events
      .filter((o) => sameDay(new Date(o.start_time), d))
      .sort((a, b) => a.start_time.localeCompare(b.start_time));

  const weekEvents = useMemo(
    () =>
      events.filter((o) => {
        const t = new Date(o.start_time).getTime();
        return t >= weekStart.getTime() && t < addDays(weekStart, 7).getTime();
      }),
    [events, weekStart],
  );

  // récap : membre -> événements de la semaine
  const recap = useMemo(
    () =>
      members
        .map((m) => ({
          member: m,
          ops: weekEvents
            .map((o) => ({
              op: o,
              status: o.participants.find((p) => p.member_id === m.id)?.status ?? null,
            }))
            .filter((x) => x.status !== null),
        }))
        .filter((r) => r.ops.length > 0),
    [members, weekEvents],
  );

  const saveLocal = (list: OperationWithParticipants[]) => {
    localStorage.setItem('cm_planning', JSON.stringify(list));
  };

  const onLocalUpdate = (updated: OperationWithParticipants) => {
    const next = events.map((e) => (e.id === updated.id ? updated : e));
    setEvents(next);
    saveLocal(next);
  };

  const onAdd = async () => {
    if (!draft || !draft.title.trim() || !draft.time) return;
    const start = new Date(draft.day);
    const [h, m] = draft.time.split(':').map(Number);
    start.setHours(h || 0, m || 0, 0, 0);
    const base = {
      title: draft.title.trim(),
      description: '',
      location: draft.location.trim(),
      start_time: start.toISOString(),
      created_by: member?.id ?? 'local',
    };
    try {
      if (useLocal) {
        const local = {
          ...base,
          id: 'loc_' + Date.now(),
          status: 'planned' as const,
          created_at: new Date().toISOString(),
          participants: [],
        };
        const next = [...events, local as OperationWithParticipants];
        setEvents(next);
        saveLocal(next);
      } else {
        await createOperation(base);
        await load();
      }
      setDraft(null);
      setError(null);
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Erreur');
    }
  };

  const onDelete = async (id: string) => {
    if (!confirm('Supprimer cet événement ?')) return;
    try {
      if (useLocal) {
        const next = events.filter((e) => e.id !== id);
        setEvents(next);
        saveLocal(next);
      } else {
        await deleteOperation(id);
        await load();
      }
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Erreur');
    }
  };

  return (
    <div className="page">
      <header className="page-header">
        <h1>Planning de la semaine</h1>
        <p className="muted">
          {fmtDay(weekStart)} – {fmtDay(addDays(weekStart, 6))}
          {useLocal ? ' · mode local (backend non joignable)' : ''}
        </p>
      </header>
      <div className="toolbar">
        <button className="btn btn-ghost btn-sm" onClick={() => setWeekStart(addDays(weekStart, -7))}>
          ‹ Semaine précédente
        </button>
        <button className="btn btn-ghost btn-sm" onClick={() => setWeekStart(mondayOf(new Date()))}>
          Cette semaine
        </button>
        <button className="btn btn-ghost btn-sm" onClick={() => setWeekStart(addDays(weekStart, 7))}>
          Semaine suivante ›
        </button>
      </div>
      {error && <div className="alert">{error}</div>}
      <div className="week-grid">
        {days.map((d, index) => {
          const today = sameDay(d, new Date());
          const evs = eventsOfDay(d);
          const isDraft = draft !== null && sameDay(draft.day, d);
          return (
            <div key={d.toISOString()} className={`day-col${today ? ' today' : ''}`}>
              <div className="day-head">
                {fmtDay(d)}
                {today && <span className="today-badge">Aujourd'hui</span>}
              </div>
              {loading && events.length === 0 && (
                <div className="event loading-card-content">
                  <Skeleton width="3ch" label={index === 0 ? 'Chargement du calendrier' : undefined} />
                  <Skeleton width="78%" />
                </div>
              )}
              {evs.map((o) => (
                <div
                  key={o.id}
                  className="event"
                  title="Cliquer pour voir les participants"
                  onClick={() => setSelectedOp(o)}
                >
                  <div className="event-time">{fmtTime(o.start_time)}</div>
                  <div className="event-title">{o.title}</div>
                  {o.location && <div className="event-loc muted">{o.location}</div>}
                  {o.participants.length > 0 && (
                    <div className="event-loc muted">{o.participants.length} participant(s)</div>
                  )}
                </div>
              ))}
              {isDraft && draft ? (
                <div className="event-form">
                  <input
                    placeholder="Titre"
                    value={draft.title}
                    onChange={(e) => setDraft({ ...draft, title: e.target.value })}
                    autoFocus
                  />
                  <input
                    type="time"
                    value={draft.time}
                    onChange={(e) => setDraft({ ...draft, time: e.target.value })}
                  />
                  <input
                    placeholder="Lieu"
                    value={draft.location}
                    onChange={(e) => setDraft({ ...draft, location: e.target.value })}
                  />
                  <div className="event-form-actions">
                    <button className="btn btn-primary btn-sm" onClick={onAdd}>
                      Ajouter
                    </button>
                    <button className="btn btn-ghost btn-sm" onClick={() => setDraft(null)}>
                      Annuler
                    </button>
                  </div>
                </div>
              ) : (
                <button
                  className="btn btn-ghost btn-sm day-add"
                  onClick={() => setDraft({ day: d, title: '', time: '20:00', location: '' })}
                >
                  +
                </button>
              )}
            </div>
          );
        })}
      </div>

      <section className="card">
        <div className="card-head">
          <h2>Récap — qui participe à quoi cette semaine</h2>
        </div>
        {recap.length === 0 && !loading ? (
          !loading && <p className="muted">Aucune participation enregistrée cette semaine.</p>
        ) : (
          <div className="table-wrap">
            <table className="table">
              <thead>
                <tr>
                  <th>Membre</th>
                  <th>Événements de la semaine</th>
                </tr>
              </thead>
              <tbody>
                {loading && recap.length === 0 && <SkeletonRows widths={['70%', '88%']} label="Chargement des inscriptions" />}
                {recap.map((r) => (
                  <tr key={r.member.id}>
                    <td>
                      {r.member.display_name} <span className="muted">@{r.member.handle}</span>
                    </td>
                    <td>
                      {r.ops.map(({ op, status }) => (
                        <span key={op.id} className="chip" title={PARTICIPANT_LABELS[status ?? ''] ?? ''}>
                          {fmtDay(new Date(op.start_time))} {fmtTime(op.start_time)} — {op.title}
                          {status ? ` (${PARTICIPANT_LABELS[status] ?? status})` : ''}
                        </span>
                      ))}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </section>

      <p className="hint">
        Bouton « + » pour ajouter un événement, clic sur un événement pour gérer les participants. Les
        événements sont les mêmes que l'onglet Opérations.
      </p>

      {selectedOp && (
        <EventModal
          op={events.find((e) => e.id === selectedOp.id) ?? selectedOp}
          me={member}
          members={members}
          canManage={useLocal || Boolean(member && selectedOp.created_by === member.id)}
          useLocal={useLocal}
          onClose={() => setSelectedOp(null)}
          onLocalUpdate={onLocalUpdate}
          onRefresh={load}
          onDelete={onDelete}
        />
      )}
    </div>
  );
}
