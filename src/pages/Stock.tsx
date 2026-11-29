import { Skeleton, SkeletonList, SkeletonRows } from '../components/LoadingPlaceholder';
import { usePendingLoad } from '../lib/usePendingLoad';
import { formatStockQuantity, parseStockQuantity, roundStockQuantity } from '../lib/stockQuantity';
import { useCallback, useEffect, useMemo, useState, type FormEvent } from 'react';
import { getBaseUrl } from '../lib/api';
import { addStockLot, deleteStockLot, getStockLots, updateStockLot } from '../lib/db';
import { useAuth } from '../context/AuthContext';
import { listCommodityIds } from '../lib/market';
import { tr } from '../lib/i18n';
import type { StockLot } from '../lib/types';
import embeddedBlueprints from '../data/blueprints.json';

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

function localLots(): StockLot[] {
  try {
    return JSON.parse(localStorage.getItem('cm_stock') || '[]');
  } catch {
    return [];
  }
}

type Tab = 'lieu' | 'membre' | 'tableau';
type StockDraft = { lot: StockLot; error?: string; restored?: boolean };

function stockKeyPart(value: string): string {
  return value.normalize('NFC').trim().toLowerCase();
}

function sameKey(a: Omit<StockLot, 'id' | 'created_at'>, b: StockLot): boolean {
  const sameOwner = a.owner_id && b.owner_id ? a.owner_id === b.owner_id : stockKeyPart(a.owner) === stockKeyPart(b.owner);
  return sameOwner && a.commodity_uuid === b.commodity_uuid && stockKeyPart(a.location) === stockKeyPart(b.location) &&
    (a.quality ?? null) === (b.quality ?? null);
}

export default function Stock() {
  const { member, connected } = useAuth();
  const useLocal = !connected;
  const draftKey = member ? `cm_stock_draft:${getBaseUrl()}:${member.id}` : '';
  const { loading, trackLoad } = usePendingLoad('Stockage');
  const [confirmed, setLots] = useState<StockLot[]>([]);
  const [draft, setDraft] = useState<StockDraft | null>(() => {
    if (!draftKey) return null;
    try {
      const lot = JSON.parse(localStorage.getItem(draftKey) || 'null') as StockLot | null;
      return lot ? { lot, restored: true, error: 'Confirmation du dernier dépôt en attente.' } : null;
    } catch {
      return null;
    }
  });
  const draftMatch = draft && confirmed.find((lot) => sameKey(draft.lot, lot));
  const draftRowId = draftMatch?.id ?? draft?.lot.id;
  const lots = useMemo(() => {
    if (!draft) return confirmed;
    if (!draftMatch) return [draft.lot, ...confirmed];
    if (draft.restored) return confirmed;
    return confirmed.map((lot) => lot.id === draftMatch.id ? {
      ...lot, scu: roundStockQuantity(lot.scu + draft.lot.scu), deposited_at: draft.lot.deposited_at,
    } : lot);
  }, [confirmed, draft, draftMatch]);
  const [commodities, setCommodities] = useState<{ uuid: string; name: string }[]>([]);
  const [error, setError] = useState<string | null>(null);

  const [tab, setTab] = useState<Tab>('lieu');
  const [showForm, setShowForm] = useState(false);
  const [editing, setEditing] = useState<StockLot | null>(null);
  const [relocMode, setRelocMode] = useState(false);
  const [relocTarget, setRelocTarget] = useState('');
  const [query, setQuery] = useState('');
  const [filterOwner, setFilterOwner] = useState('');
  const [filterLoc, setFilterLoc] = useState('');

  // formulaire
  const [name, setName] = useState('');
  const [commodityUuid, setCommodityUuid] = useState('');
  const [owner, setOwner] = useState(() => localStorage.getItem('cm_me_handle') || 'Skyse');
  const [location, setLocation] = useState('');
  const [quality, setQuality] = useState('');
  const [scu, setScu] = useState('');
  const [quantityError, setQuantityError] = useState(false);
  const [note, setNote] = useState('');

  const saveLocal = (list: StockLot[]) => localStorage.setItem('cm_stock', JSON.stringify(list));

  const load = useCallback(() => trackLoad(async () => {
    if (useLocal) {
      setLots(localLots());
    } else {
      try {
        setLots(await getStockLots());
        setError(null);
      } catch (err) {
        setError(err instanceof Error ? err.message : 'Impossible de lire le stock partagé.');
      }
    }
    await listCommodityIds(3)
      .then(setCommodities)
      .catch(() => setCommodities([]));
  }), [trackLoad, useLocal]);

  useEffect(() => {
    load();
  }, [load]);

  const handles = useMemo(() => {
    const s = new Set<string>(fallbackHandles());
    if (!s.has(owner)) s.add(owner);
    return [...s].sort();
  }, [owner]);

  const locations = useMemo(() => [...new Set(lots.map((l) => l.location).filter(Boolean))].sort(), [lots]);
  const owners = useMemo(() => [...new Set(lots.map((l) => l.owner))].sort(), [lots]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return lots.filter(
      (l) =>
        (filterOwner === '' || l.owner === filterOwner) &&
        (filterLoc === '' || l.location === filterLoc) &&
        (q === '' ||
          tr(l.name).toLowerCase().includes(q) ||
          l.name.toLowerCase().includes(q) ||
          l.owner.toLowerCase().includes(q) ||
          l.location.toLowerCase().includes(q)),
    );
  }, [lots, query, filterOwner, filterLoc]);

  const addLocal = (lot: Omit<StockLot, 'id' | 'created_at'>) => {
    const match = lots.find((l) => sameKey(lot, l));
    let next: StockLot[];
    if (match) {
      next = lots.map((l) =>
        l.id === match.id
          ? { ...l, scu: roundStockQuantity(l.scu + lot.scu), deposited_at: new Date().toISOString(), note: lot.note || l.note }
          : l,
      );
    } else {
      next = [...lots, { ...lot, id: 'st_' + Date.now(), created_at: new Date().toISOString() }];
    }
    setLots(next);
    saveLocal(next);
  };

  const resetForm = () => {
    setName('');
    setCommodityUuid('');
    setScu('');
    setNote('');
    setQuality('');
    setEditing(null);
    setShowForm(false);
  };

  const openEdit = (l: StockLot) => {
    setEditing(l);
    setName(l.name);
    setCommodityUuid(l.commodity_uuid);
    setOwner(l.owner);
    setLocation(l.location);
    setQuality(l.quality != null ? String(l.quality) : '');
    setScu(String(l.scu));
    setQuantityError(false);
    setNote(l.note ?? '');
    setShowForm(true);
  };

  const ownsLot = (lot: StockLot) => useLocal || Boolean(member && (
    lot.owner_id ? lot.owner_id === member.id : stockKeyPart(lot.owner) === stockKeyPart(member.handle)
  ));

  const sendDeposit = async (current: StockDraft) => {
    setDraft({ lot: current.lot, restored: current.restored });
    try {
      const { item: saved, removedId } = await addStockLot(current.lot);
      if (saved) setLots((rows) => [saved, ...rows.filter((lot) => lot.id !== saved.id)]);
      else if (removedId) setLots((rows) => rows.filter((lot) => lot.id !== removedId));
      try {
        const stored = JSON.parse(localStorage.getItem(draftKey) || 'null') as StockLot | null;
        if (stored?.id === current.lot.id) localStorage.removeItem(draftKey);
      } catch { /* Retrying the saved ID remains safe. */ }
      setDraft(null);
    } catch (err) {
      setDraft({ ...current, error: err instanceof Error ? err.message : 'Impossible d’enregistrer le dépôt.' });
    }
  };

  const onSubmit = async (e: FormEvent) => {
    e.preventDefault();
    const qty = parseStockQuantity(scu);
    if (qty === null) {
      setQuantityError(true);
      return;
    }
    const com = commodities.find((c) => c.name === name || c.uuid === commodityUuid);
    if (!com || !location.trim()) return;
    const lot = {
      owner: member?.handle ?? owner,
      owner_id: member?.id,
      commodity_uuid: com.uuid,
      name: com.name,
      location: location.trim(),
      quality: quality === '' ? null : Number(quality),
      scu: qty,
      deposited_at: new Date().toISOString(),
      note: note.trim(),
    };
    if (!useLocal && !editing) {
      if (draft || !draftKey) return;
      const pending = { ...lot, id: `st_${crypto.randomUUID()}`, created_at: lot.deposited_at };
      try {
        localStorage.setItem(draftKey, JSON.stringify(pending));
      } catch {
        setError('Impossible de conserver le dépôt à réessayer sur ce poste.');
        return;
      }
      resetForm();
      setError(null);
      void sendDeposit({ lot: pending });
      return;
    }
    try {
      if (useLocal) {
        if (editing) {
          // édition : retirer l'ancien, puis fusionner ou recréer
          const rest = lots.filter((l) => l.id !== editing.id);
          const match = rest.find((l) => sameKey(lot, l));
          let next: StockLot[];
          if (match) {
            next = rest.map((l) =>
              l.id === match.id
                ? { ...l, scu: roundStockQuantity(l.scu + qty), deposited_at: new Date().toISOString(), note: lot.note || l.note }
                : l,
            );
          } else {
            next = [...rest, { ...lot, id: editing.id, created_at: editing.created_at }];
          }
          setLots(next);
          saveLocal(next);
        } else {
          addLocal(lot);
        }
      } else {
        if (editing) {
          const existing = await getStockLots();
          const match = existing.find((l) => l.id !== editing.id && sameKey(lot, l));
          if (match) {
            await updateStockLot(match.id, {
              scu: roundStockQuantity(match.scu + qty),
              deposited_at: new Date().toISOString(),
              note: lot.note || match.note,
            });
            await deleteStockLot(editing.id);
          } else {
            await updateStockLot(editing.id, lot);
          }
          await load();
        }
      }
      resetForm();
      setError(null);
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Erreur');
    }
  };

  const onDelete = async (id: string) => {
    if (!confirm('Supprimer ce lot ?')) return;
    try {
      if (useLocal) {
        const next = lots.filter((l) => l.id !== id);
        setLots(next);
        saveLocal(next);
      } else {
        await deleteStockLot(id);
        await load();
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Erreur');
    }
  };

  // fusionne les lots de même clé (owner + marchandise + lieu + qualité)
  const mergeKey = (l: { owner: string; commodity_uuid: string; location: string; quality: number | null }) =>
    `${l.owner.toLowerCase()}|${l.commodity_uuid}|${l.location.trim().toLowerCase()}|${l.quality ?? ''}`;

  const mergeDuplicates = (list: StockLot[]): StockLot[] => {
    const map = new Map<string, StockLot>();
    for (const l of list) {
      const key = mergeKey(l);
      const cur = map.get(key);
      if (cur) {
        map.set(key, {
          ...cur,
          scu: roundStockQuantity(cur.scu + l.scu),
          deposited_at: l.deposited_at > cur.deposited_at ? l.deposited_at : cur.deposited_at,
          note: l.note || cur.note,
        });
      } else {
        map.set(key, l);
      }
    }
    return [...map.values()];
  };

  // Relocalisation : déplace tous les lots filtrés vers le lieu cible, puis fusionne
  const relocalize = async () => {
    const target = relocTarget.trim();
    const movable = filtered.filter(ownsLot);
    if (!target || !movable.length || draft) return;
    const ids = new Set(movable.map((l) => l.id));
    if (!confirm(`Déplacer ${movable.length} lot(s) vers « ${target} » ? (les doublons fusionneront)`)) return;
    try {
      if (useLocal) {
        const moved = lots.map((l) =>
          ids.has(l.id) ? { ...l, location: target, deposited_at: new Date().toISOString() } : l,
        );
        const next = mergeDuplicates(moved);
        setLots(next);
        saveLocal(next);
      } else {
        for (const l of movable) {
          await updateStockLot(l.id, { location: target, deposited_at: new Date().toISOString() });
        }
        const all = (await getStockLots()).filter(ownsLot);
        const merged = mergeDuplicates(all);
        // supprime les lots en trop et met à jour les fusionnés
        const byId = new Map(all.map((l) => [l.id, l]));
        for (const m of merged) {
          const orig = byId.get(m.id);
          if (orig && (orig.scu !== m.scu || orig.deposited_at !== m.deposited_at)) {
            await updateStockLot(m.id, { scu: m.scu, deposited_at: m.deposited_at, note: m.note });
          }
        }
        const mergedIds = new Set(merged.map((m) => m.id));
        for (const l of all) {
          if (!mergedIds.has(l.id)) await deleteStockLot(l.id);
        }
        await load();
      }
      setRelocTarget('');
      setRelocMode(false);
      setError(null);
    } catch (err) {
      setError(err instanceof Error ? err.message : 'Erreur');
    }
  };

  // agrégations pour les vues par lieu / par membre (fusionne les doublons mêmes clés)
  const aggregate = (keyFn: (l: StockLot) => string) => {
    const map = new Map<string, { key: string; lots: StockLot[]; total: number }>();
    for (const l of filtered) {
      const k = keyFn(l);
      const cur = map.get(k);
      if (cur) {
        cur.total = roundStockQuantity(cur.total + l.scu);
        cur.lots.push(l);
      } else {
        map.set(k, { key: k, lots: [l], total: l.scu });
      }
    }
    return [...map.values()].sort((a, b) => b.total - a.total);
  };

  const byLocation = useMemo(() => aggregate((l) => l.location.trim().toLowerCase()), [filtered]);
  const byOwner = useMemo(() => aggregate((l) => l.owner.toLowerCase()), [filtered]);

  const totalScu = useMemo(() => lots.reduce((s, l) => s + l.scu, 0), [lots]);
  const movableCount = filtered.filter(ownsLot).length;

  const depositIndicator = (lot: StockLot) => draft && lot.id === draftRowId && (
    draft.error ? <span className="muted" title={draft.error}> · À confirmer</span> :
      <span className="stock-sync-spinner" role="status" aria-label="Dépôt en cours" title="Dépôt en cours" />
  );

  const lotActions = (lot: StockLot) => !draft && ownsLot(lot) && (
    <>
      <button className="btn btn-ghost btn-sm" onClick={() => openEdit(lot)}>Modifier</button>{' '}
      <button className="btn btn-danger btn-sm" onClick={() => onDelete(lot.id)}>Suppr.</button>
    </>
  );

  const lotRow = (l: StockLot) => (
    <li key={l.id} className="list-row">
      <span>
        {tr(l.name)} <span className="muted">· {formatStockQuantity(l.scu)} SCU{l.quality != null ? ` · q${l.quality}` : ''}</span>
        {depositIndicator(l)}
      </span>
      <span className="muted" style={{ fontSize: 12 }}>
        <strong style={{ color: 'var(--accent)' }}>{l.owner}</strong> · {l.location} ·{' '}
        {new Date(l.deposited_at).toLocaleDateString('fr-FR')}{' '}
        {lotActions(l)}
      </span>
    </li>
  );

  return (
    <div className="page">
      <header className="page-header">
        <h1>Stockage</h1>
        <p className="muted">
          Ce que chacun a en soute, et où. Les dépôts identiques (même personne, marchandise, lieu, qualité)
          fusionnent automatiquement.
          {useLocal ? ' · mode local' : ''}
        </p>
      </header>
      {error && <div className="alert">{error}</div>}
      {draft && (
        <div className="toolbar" role="status">
          {draft.error ? (
            <>
              <span className="alert">Dépôt de {formatStockQuantity(draft.lot.scu)} SCU en attente. {draft.error}</span>
              <button className="btn btn-sm" disabled={loading} onClick={() => void sendDeposit(draft)}>Réessayer</button>
            </>
          ) : <span className="muted">Enregistrement du dépôt de {formatStockQuantity(draft.lot.scu)} SCU…</span>}
        </div>
      )}

      <div className="stats">
        <div className="stat">
          <div className="stat-value">{loading && lots.length === 0 ? <Skeleton width="8ch" /> : <>{formatStockQuantity(totalScu)} SCU</>}</div>
          <div className="stat-label">Total stocké</div>
        </div>
        <div className="stat">
          <div className="stat-value">{loading && lots.length === 0 ? <Skeleton width="3ch" /> : lots.length}</div>
          <div className="stat-label">Lots</div>
        </div>
        <div className="stat">
          <div className="stat-value">{loading && lots.length === 0 ? <Skeleton width="3ch" /> : owners.length}</div>
          <div className="stat-label">Membres</div>
        </div>
        <div className="stat">
          <div className="stat-value">{loading && lots.length === 0 ? <Skeleton width="3ch" /> : locations.length}</div>
          <div className="stat-label">Lieux</div>
        </div>
      </div>

      <div className="toolbar">
        <button className="btn btn-primary" disabled={loading || !!draft} onClick={() => { setEditing(null); setQuantityError(false); setShowForm(true); }}>+ Ajouter un lot</button>
        <input placeholder="Rechercher (marchandise, membre, lieu)…" value={query} onChange={(e) => setQuery(e.target.value)} />
        <select value={filterOwner} onChange={(e) => setFilterOwner(e.target.value)}>
          <option value="">Tous les membres</option>
          {owners.map((o) => <option key={o}>{o}</option>)}
        </select>
        <select value={filterLoc} onChange={(e) => setFilterLoc(e.target.value)}>
          <option value="">Tous les lieux</option>
          {locations.map((l) => <option key={l}>{l}</option>)}
        </select>
        <button className="btn btn-ghost" disabled={loading || !!draft || !movableCount} onClick={() => setRelocMode((v) => !v)}>
          ⇄ Relocaliser
        </button>
      </div>

      {relocMode && (
        <div className="card form-inline" style={{ alignItems: 'end' }}>
          <label style={{ flex: 1 }}>
            Nouveau lieu pour les {movableCount} lot(s) à déplacer
            <input
              list="reloc-locations"
              placeholder="Lieu cible (ex : nouveau hangar)…"
              value={relocTarget}
              onChange={(e) => setRelocTarget(e.target.value)}
            />
            <datalist id="reloc-locations">
              {locations.map((l) => <option key={l} value={l} />)}
            </datalist>
          </label>
          <button className="btn btn-primary" onClick={relocalize} disabled={loading || !!draft || !movableCount || !relocTarget.trim()}>
            Tout déplacer ici
          </button>
          <button className="btn btn-ghost" onClick={() => { setRelocMode(false); setRelocTarget(''); }}>
            Annuler
          </button>
        </div>
      )}

      <div className="tabs-row">
        <button className={`tab${tab === 'lieu' ? ' active' : ''}`} onClick={() => setTab('lieu')}>Par lieu</button>
        <button className={`tab${tab === 'membre' ? ' active' : ''}`} onClick={() => setTab('membre')}>Par membre</button>
        <button className={`tab${tab === 'tableau' ? ' active' : ''}`} onClick={() => setTab('tableau')}>Tableau</button>
      </div>

      {tab !== 'tableau' && (
        <div className="op-grid">
          {loading && lots.length === 0 && [0, 1].map((index) => (
            <section className="card" key={index}>
              <div className="card-head"><Skeleton width="48%" /><Skeleton width="4rem" /></div>
              <ul className="list"><SkeletonList label="Chargement des lots" /></ul>
            </section>
          ))}
          {(tab === 'lieu' ? byLocation : byOwner).map((g) => (
            <section className="card" key={g.key}>
              <div className="card-head">
                <h2>{tab === 'lieu' ? g.key : g.key}</h2>
                <span className="badge badge-planned">{formatStockQuantity(g.total)} SCU</span>
              </div>
              <ul className="list">{g.lots.map(lotRow)}</ul>
            </section>
          ))}
          {!loading && filtered.length === 0 && <p className="muted">Aucun lot.</p>}
        </div>
      )}

      {tab === 'tableau' && (
        <div className="table-wrap">
          <table className="table">
            <thead>
              <tr>
                <th>Propriétaire</th>
                <th>Marchandise</th>
                <th>Lieu</th>
                <th>Qualité</th>
                <th>SCU</th>
                <th>Dernier dépôt</th>
                <th></th>
              </tr>
            </thead>
            <tbody>
              {filtered.map((l) => (
                <tr key={l.id}>
                  <td>{l.owner}</td>
                  <td>{tr(l.name)}{depositIndicator(l)}</td>
                  <td className="muted">{l.location}</td>
                  <td className="mono">{l.quality ?? '—'}</td>
                  <td className="mono" style={{ color: 'var(--accent)' }}>{formatStockQuantity(l.scu)}</td>
                  <td className="muted">{new Date(l.deposited_at).toLocaleString('fr-FR')}</td>
                  <td>
                    {lotActions(l)}
                  </td>
                </tr>
              ))}
              {loading && lots.length === 0 && <SkeletonRows widths={['82%', '75%', '78%', '55%', '58%', '70%', '50%']} label="Chargement des lots" />}
              {!loading && filtered.length === 0 && (
                <tr><td colSpan={7} className="muted center">Aucun lot.</td></tr>
              )}
            </tbody>
          </table>
        </div>
      )}

      <p className="hint">
        Règle de fusion : même propriétaire + marchandise + lieu + qualité → les SCU s'additionnent et la date
        passe au dernier dépôt (ex : 1 SCU d'or à Orison lundi, puis 1 SCU jeudi = un lot de 2 SCU).
      </p>

      {showForm && (
        <div className="side-overlay" onClick={() => setShowForm(false)}>
          <aside className="side-panel" onClick={(e) => e.stopPropagation()}>
            <div className="modal-head">
              <h2>{editing ? 'Modifier le lot' : 'Ajouter un lot'}</h2>
              <button className="btn btn-ghost btn-sm" onClick={resetForm}>Fermer</button>
            </div>
            <form className="form" onSubmit={onSubmit}>
              <label>
                Marchandise
                <input
                  list="commodities"
                  required
                  placeholder="ex : Gold (Ore)…"
                  value={name}
                  onChange={(e) => {
                    setName(e.target.value);
                    const c = commodities.find((x) => x.name.toLowerCase() === e.target.value.toLowerCase());
                    setCommodityUuid(c?.uuid ?? '');
                  }}
                />
                <datalist id="commodities">
                  {commodities.map((c) => (
                    <option key={c.uuid} value={c.name}>{tr(c.name)}</option>
                  ))}
                </datalist>
              </label>
              <label>
                Propriétaire
                {useLocal ? (
                  <select value={owner} onChange={(e) => setOwner(e.target.value)} required>
                    {handles.map((h) => <option key={h}>{h}</option>)}
                  </select>
                ) : <input value={member?.handle ?? ''} readOnly />}
              </label>
              <label>
                Lieu de stockage
                <input
                  list="locations"
                  required
                  placeholder="ex : Orison, Hangar perso…"
                  value={location}
                  onChange={(e) => setLocation(e.target.value)}
                />
                <datalist id="locations">
                  {locations.map((l) => <option key={l} value={l} />)}
                </datalist>
              </label>
              <div className="form-inline">
                <label>
                  Quantité (SCU)
                  <input type="text" inputMode="decimal" required value={scu} placeholder="ex : 1,125"
                    aria-invalid={quantityError || undefined} aria-describedby={quantityError ? 'stock-quantity-error' : undefined}
                    onChange={(e) => { setScu(e.target.value); setQuantityError(false); }} />
                  {quantityError && <span id="stock-quantity-error" className="hint" role="alert">
                    Saisis une quantité positive avec au plus trois décimales, séparées par un point ou une virgule.
                  </span>}
                </label>
                <label>
                  Qualité (optionnel)
                  <input type="number" min="0" value={quality} onChange={(e) => setQuality(e.target.value)} placeholder="ex : 245" />
                </label>
              </div>
              <label>
                Note
                <input placeholder="Optionnel" value={note} onChange={(e) => setNote(e.target.value)} />
              </label>
              <p className="hint">
                Si un lot identique existe déjà (même membre + marchandise + lieu + qualité), les quantités fusionnent.
              </p>
              <button className="btn btn-primary" type="submit">
                {editing ? 'Enregistrer la modification' : 'Ajouter au stock'}
              </button>
              {editing && (
                <button type="button" className="btn btn-ghost" onClick={resetForm}>
                  Annuler (retour à l'ajout)
                </button>
              )}
            </form>
          </aside>
        </div>
      )}
    </div>
  );
}
