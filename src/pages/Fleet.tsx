import { SkeletonRows } from '../components/LoadingPlaceholder';
import { usePendingLoad } from '../lib/usePendingLoad';
import { useEffect, useState, type FormEvent } from 'react';
import { useAuth } from '../context/AuthContext';
import { createShip, deleteShip, getShips, SHIP_STATUS_LABELS, updateShip } from '../lib/db';
import ShipDetail from '../components/ShipDetail';
import VehicleSelect from '../components/VehicleSelect';
import { findVehicle } from '../lib/vehapi';
import type { Ship, ShipStatus } from '../lib/types';

const emptyForm = { name: '', model: '', manufacturer: '', location: 'Hangar', status: 'flyable' as ShipStatus, pledge: false };
type DraftShip = { ship: Ship; error?: string };

export default function Fleet() {
  const { loading, trackLoad } = usePendingLoad('Flotte');
  const { member: me, connected } = useAuth();
  const [confirmed, setShips] = useState<Ship[]>([]);
  const [drafts, setDrafts] = useState<Record<string, DraftShip>>({});
  const [error, setError] = useState<string | null>(null);
  const useLocal = !connected;
  const [showForm, setShowForm] = useState(false);
  const [form, setForm] = useState(emptyForm);
  const [selected, setSelected] = useState<Ship | null>(null);
  const ships = [...Object.values(drafts).map(({ ship }) => ship), ...confirmed.filter((ship) => !drafts[ship.id])];

  const saveLocal = (list: Ship[]) => localStorage.setItem('cm_ships', JSON.stringify(list));

  const load = (refresh = false) => trackLoad(async () => {
    setError(null);
    if (useLocal) {
      try {
        setShips(JSON.parse(localStorage.getItem('cm_ships') || '[]'));
      } catch {
        setShips([]);
      }
      return;
    }
    await getShips(refresh).then((ships) => {
      setShips(ships);
      setDrafts((previous) => Object.fromEntries(Object.entries(previous)
        .filter(([id, draft]) => !draft.error || !ships.some((ship) => ship.id === id))));
    }).catch((err: Error) => setError(err.message));
  });

  useEffect(() => {
    load();
  }, []);

  const sendShip = async (ship: Ship) => {
    setDrafts((previous) => ({ ...previous, [ship.id]: { ship } }));
    try {
      const saved = await createShip(ship);
      setShips((previous) => [...previous.filter((row) => row.id !== ship.id), { ...saved, owner: ship.owner }]
        .sort((a, b) => a.model.localeCompare(b.model)));
      setDrafts((previous) => {
        const next = { ...previous };
        delete next[ship.id];
        return next;
      });
    } catch (err) {
      const message = err instanceof Error ? err.message : 'Enregistrement impossible.';
      setDrafts((previous) => ({ ...previous, [ship.id]: { ship, error: message } }));
    }
  };

  const onSubmit = (e: FormEvent) => {
    e.preventDefault();
    const ship: Ship = {
      ...form,
      id: `sh_${crypto.randomUUID()}`,
      owner_id: me?.id ?? 'local',
      owner: me ?? undefined,
      created_at: new Date().toISOString(),
    };
    if (useLocal) {
      const next = [...confirmed, ship];
      try {
        saveLocal(next);
        setShips(next);
      } catch {
        setError('Impossible d’enregistrer le vaisseau sur ce poste.');
        return;
      }
    } else {
      void sendShip(ship);
    }
    setForm(emptyForm);
    setShowForm(false);
    setError(null);
  };

  const patchShip = async (id: string, patch: Partial<Ship>) => {
    try {
      if (useLocal) {
        const next = ships.map((s) => (s.id === id ? { ...s, ...patch } : s));
        setShips(next);
        saveLocal(next);
      } else {
        const saved = await updateShip(id, patch);
        setShips((previous) => previous.map((s) => s.id === id ? { ...s, ...saved } : s));
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Erreur');
    }
  };

  const onDelete = async (id: string) => {
    if (!confirm('Supprimer ce vaisseau ?')) return;
    try {
      if (useLocal) {
        const next = ships.filter((s) => s.id !== id);
        setShips(next);
        saveLocal(next);
      } else {
        await deleteShip(id);
        setShips((previous) => previous.filter((ship) => ship.id !== id));
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Erreur');
    }
  };

  return (
    <div className="page">
      <header className="page-header">
        <h1>Flotte</h1>
        {(!loading || confirmed.length > 0) && <p className="muted">
          {confirmed.length} vaisseau(x) enregistré(s)
          {useLocal ? ' · mode local' : ''}.
        </p>}
      </header>
      {error && <div className="alert">{error}</div>}
      <div className="toolbar">
        <button className="btn btn-primary" onClick={() => setShowForm((v) => !v)}>
          {showForm ? 'Annuler' : '+ Déclarer un vaisseau'}
        </button>
        {!useLocal && <button className="btn btn-ghost" onClick={() => load(true)}>Actualiser</button>}
      </div>
      {showForm && (
        <form className="card form-inline" onSubmit={onSubmit}>
          <input required placeholder="Nom (ex : Nomade)" value={form.name} onChange={(e) => setForm({ ...form, name: e.target.value })} />
          <VehicleSelect
            value={form.model}
            onChange={(model) => setForm((f) => ({ ...f, model }))}
            onPick={async (name) => {
              const v = await findVehicle(name);
              if (v.found) {
                setForm((f) => ({
                  ...f,
                  model: v.name,
                  manufacturer: v.manufacturer !== '—' ? v.manufacturer : f.manufacturer,
                  name: f.name || v.name,
                }));
              }
            }}
          />
          <input placeholder="Constructeur (auto)" value={form.manufacturer} onChange={(e) => setForm({ ...form, manufacturer: e.target.value })} />
          <input placeholder="Localisation" value={form.location} onChange={(e) => setForm({ ...form, location: e.target.value })} />
          <select value={form.status} onChange={(e) => setForm({ ...form, status: e.target.value as ShipStatus })}>
            {Object.entries(SHIP_STATUS_LABELS).map(([k, v]) => (
              <option key={k} value={k}>{v}</option>
            ))}
          </select>
          <label className="chk" title="Vaisseau acquis en pledge">
            <input
              type="checkbox"
              checked={form.pledge}
              onChange={(e) => setForm({ ...form, pledge: e.target.checked })}
            />
            ★ Pledge
          </label>
          <button className="btn btn-primary" type="submit">Enregistrer</button>
        </form>
      )}
      <div className="table-wrap">
        <table className="table">
          <thead>
            <tr>
              <th>Vaisseau</th>
              <th>Modèle</th>
              <th>Constructeur</th>
              <th>Propriétaire</th>
              <th>Localisation</th>
              <th>Statut</th>
              <th>Pledge</th>
              <th></th>
            </tr>
          </thead>
          <tbody>
            {ships.map((s) => {
              const draft = drafts[s.id];
              const canEdit = !draft && (s.owner_id === me?.id || useLocal);
              return (
                <tr
                  key={s.id}
                  className="clickable"
                  onClick={() => setSelected(s)}
                  title="Voir la fiche vaisseau (image, specs, plan 3D)"
                >
                  <td>
                    {s.name}
                    {draft && !draft.error && (
                      <span className="fleet-sync-spinner" role="status" aria-label="Enregistrement en cours" title="Enregistrement en cours" />
                    )}
                  </td>
                  <td>{s.model}</td>
                  <td className="muted">{s.manufacturer}</td>
                  <td>{s.owner?.display_name ?? '—'}</td>
                  <td>
                    {canEdit ? (
                      <input
                        className="inline-input"
                        key={s.location}
                        defaultValue={s.location}
                        onClick={(e) => e.stopPropagation()}
                        onBlur={(e) => {
                          if (e.target.value !== s.location) void patchShip(s.id, { location: e.target.value });
                        }}
                      />
                    ) : (
                      s.location
                    )}
                  </td>
                  <td>
                    {canEdit ? (
                      <select
                        value={s.status}
                        onClick={(e) => e.stopPropagation()}
                        onChange={(e) => patchShip(s.id, { status: e.target.value as ShipStatus })}
                      >
                        {Object.entries(SHIP_STATUS_LABELS).map(([k, v]) => (
                          <option key={k} value={k}>{v}</option>
                        ))}
                      </select>
                    ) : (
                      SHIP_STATUS_LABELS[s.status]
                    )}
                  </td>
                  <td>
                    {canEdit ? (
                      <button
                        className={`btn btn-sm ${s.pledge ? 'btn-primary' : 'btn-ghost'}`}
                        title={s.pledge ? 'Vaisseau acquis en pledge' : 'Marquer comme pledge'}
                        onClick={(e) => {
                          e.stopPropagation();
                          patchShip(s.id, { pledge: !s.pledge });
                        }}
                      >
                        {s.pledge ? '★ Pledge' : '☆'}
                      </button>
                    ) : s.pledge ? (
                      <span className="badge badge-gain" title="Vaisseau pledge">★ Pledge</span>
                    ) : (
                      '—'
                    )}
                  </td>
                  <td>
                    {draft?.error && (
                      <>
                        <span className="muted" role="status" title={draft.error}>Échec de l’enregistrement</span>{' '}
                        <button className="btn btn-sm" onClick={(e) => { e.stopPropagation(); void sendShip(s); }}>Réessayer</button>
                      </>
                    )}
                    {canEdit && (
                      <button
                        className="btn btn-danger btn-sm"
                        onClick={(e) => {
                          e.stopPropagation();
                          onDelete(s.id);
                        }}
                      >
                        Suppr.
                      </button>
                    )}
                  </td>
                </tr>
              );
            })}
            {loading && ships.length === 0 && <SkeletonRows widths={['72%', '86%', '65%', '74%', '71%', '58%', '48%', '55%']} label="Chargement de la flotte" />}
            {!loading && !error && ships.length === 0 && (
              <tr>
                <td colSpan={8} className="muted center">Aucun vaisseau. Déclare le tien !</td>
              </tr>
            )}
          </tbody>
        </table>
      </div>
      <p className="hint">
        Clic sur une ligne pour la fiche vaisseau (image, specs, plan 3D). Le modèle se choisit dans le menu
        déroulant alimenté par l'API star-citizen.wiki.
      </p>
      {selected && <ShipDetail ship={selected} onClose={() => setSelected(null)} />}
    </div>
  );
}
