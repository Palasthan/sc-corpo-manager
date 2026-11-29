import { Skeleton, SkeletonRows } from '../components/LoadingPlaceholder';
import { useCallback, useEffect, useMemo, useRef, useState, type ChangeEvent } from 'react';
import embeddedData from '../data/blueprints.json';
import CraftDetail from '../components/CraftDetail';
import BlueprintImport from '../components/BlueprintImport';
import { api } from '../lib/api';
import { useAuth } from '../context/AuthContext';
import { listBlueprints, normName, type BlueprintListItem } from '../lib/scapi';

interface BlueprintRow {
  categorie: string;
  recette: string;
  nb: string;
  detenteurs: string;
}

type Source = 'embarqué' | 'csv' | 'url' | 'partagé';
type Tab = 'corpo' | 'all' | 'import';

interface Selected {
  recette: string;
  detenteurs: string;
  uuid?: string;
}

const EMBEDDED: BlueprintRow[] = embeddedData as BlueprintRow[];

function normalize(raw: Record<string, unknown>): BlueprintRow {
  return {
    categorie: String(raw.categorie ?? raw['catégorie'] ?? raw.category ?? 'Non classée'),
    recette: String(raw.recette ?? raw.recipe ?? raw.name ?? ''),
    nb: String(raw.nb ?? raw.nb_détenteurs ?? raw['nb détenteurs'] ?? raw.count ?? raw.nombre ?? '—'),
    detenteurs: String(raw.détenteurs ?? raw.detenteurs ?? raw.holders ?? '—'),
  };
}

/** Parser CSV minimal (gère guillemets et virgules échappées) */
function parseCSV(text: string): string[][] {
  const rows: string[][] = [];
  let row: string[] = [];
  let field = '';
  let inQuotes = false;
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (inQuotes) {
      if (c === '"') {
        if (text[i + 1] === '"') {
          field += '"';
          i++;
        } else inQuotes = false;
      } else field += c;
    } else if (c === '"') inQuotes = true;
    else if (c === ',') {
      row.push(field);
      field = '';
    } else if (c === '\n' || c === '\r') {
      if (c === '\r' && text[i + 1] === '\n') i++;
      row.push(field);
      field = '';
      if (row.some((v) => v !== '')) rows.push(row);
      row = [];
    } else field += c;
  }
  if (field !== '' || row.length) {
    row.push(field);
    rows.push(row);
  }
  return rows;
}

function csvToRows(text: string): BlueprintRow[] {
  const rows = parseCSV(text);
  const hi = rows.findIndex((r) => r[0] === 'Catégorie' || r[0] === 'Categorie');
  const body = hi >= 0 ? rows.slice(hi + 1) : rows;
  return body
    .filter((r) => r[1])
    .map((r) => ({
      categorie: r[0] || 'Non classée',
      recette: r[1],
      nb: r[2] || '0',
      detenteurs: r[3] || '',
    }));
}

export default function Blueprints() {
  const [tab, setTab] = useState<Tab>('corpo');
  const [importOpened, setImportOpened] = useState(false);
  const { connected: shared } = useAuth();

  // --- données corpo (embarquées / CSV / URL) ---
  const [url, setUrl] = useState(
    () =>
      localStorage.getItem('cm_blueprints_url') ??
      ((import.meta.env.VITE_BLUEPRINTS_URL as string | undefined) || ''),
  );
  const [rows, setRows] = useState<BlueprintRow[]>(() => {
    if (shared) return [];
    try {
      const saved = localStorage.getItem('cm_blueprints_rows');
      if (saved) {
        const parsed = JSON.parse(saved) as BlueprintRow[];
        if (Array.isArray(parsed) && parsed.length > 0) return parsed;
      }
    } catch {
      /* ignore */
    }
    return EMBEDDED;
  });
  const [source, setSource] = useState<Source>(shared ? 'partagé' : 'embarqué');
  const [loading, setLoading] = useState(() => shared || Boolean(url.trim()));
  const [sharedError, setSharedError] = useState('');
  const [query, setQuery] = useState('');
  const [cat, setCat] = useState('');
  const [selected, setSelected] = useState<Selected | null>(null);
  const fileRef = useRef<HTMLInputElement>(null);

  // --- liste API (tous les blueprints) ---
  const [apiItems, setApiItems] = useState<BlueprintListItem[]>([]);
  const [apiPage, setApiPage] = useState(0);
  const [apiTotal, setApiTotal] = useState(0);
  const [apiLoading, setApiLoading] = useState(false);
  const [apiErr, setApiErr] = useState<string | null>(null);
  const [apiQuery, setApiQuery] = useState('');
  const [onlyOwned, setOnlyOwned] = useState(false);

  const persist = (next: BlueprintRow[], src: Source) => {
    setRows(next);
    setSource(src);
    try {
      localStorage.setItem('cm_blueprints_rows', JSON.stringify(next));
    } catch {
      /* quota */
    }
  };

  const load = useCallback(async (u: string) => {
    if (!u.trim()) return;
    setLoading(true);
    try {
      const res = await fetch(u.trim(), { cache: 'no-store' });
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      const json = await res.json();
      const items: unknown[] = Array.isArray(json) ? json : (json.blueprints ?? json.items ?? []);
      persist(items.map((it) => normalize(it as Record<string, unknown>)), 'url');
      localStorage.setItem('cm_blueprints_url', u.trim());
    } catch (e) {
      alert(e instanceof Error ? e.message : 'Erreur');
    } finally {
      setLoading(false);
    }
  }, []);

  const loadShared = useCallback(async () => {
    setLoading(true);
    setSharedError('');
    try {
      const { blueprints } = await api.listBlueprints();
      if (!Array.isArray(blueprints)) throw new Error('Catalogue partagé indisponible sur ce déploiement.');
      setRows(blueprints.map(normalize));
    } catch (error) {
      setSharedError(error instanceof Error ? error.message : 'Impossible de lire le catalogue partagé.');
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    if (shared) void loadShared();
    else if (url.trim()) void load(url);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const loadApiPage = useCallback(async (page: number) => {
    setApiLoading(true);
    setApiErr(null);
    try {
      const r = await listBlueprints(page, 100);
      setApiItems((prev) => (page === 1 ? r.items : [...prev, ...r.items]));
      setApiPage(page);
      setApiTotal(r.total);
    } catch (e) {
      setApiErr(e instanceof Error ? e.message : 'Erreur API');
    } finally {
      setApiLoading(false);
    }
  }, []);

  useEffect(() => {
    if (tab === 'all' && apiPage === 0) loadApiPage(1);
  }, [tab, apiPage, loadApiPage]);

  const onImportCSV = (e: ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    if (!file) return;
    const reader = new FileReader();
    reader.onload = () => {
      const parsed = csvToRows(String(reader.result ?? ''));
      if (parsed.length > 0) persist(parsed, 'csv');
    };
    reader.readAsText(file, 'utf-8');
    e.target.value = '';
  };

  // détenteurs connus (corpo) indexés par nom normalisé
  const holdersByName = useMemo(() => {
    const m = new Map<string, string>();
    for (const r of rows) m.set(normName(r.recette), r.detenteurs);
    return m;
  }, [rows]);

  // --- filtres onglet corpo ---
  const categories = useMemo(() => [...new Set(rows.map((r) => r.categorie))].sort(), [rows]);
  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return rows.filter(
      (r) =>
        (cat === '' || r.categorie === cat) &&
        (q === '' || r.recette.toLowerCase().includes(q) || r.detenteurs.toLowerCase().includes(q)),
    );
  }, [rows, query, cat]);
  const totalPossessions = useMemo(
    () => rows.reduce((sum, r) => sum + (parseInt(r.nb, 10) || 0), 0),
    [rows],
  );

  // --- filtres onglet API (blueprints possédés par la corpo en priorité) ---
  const apiFiltered = useMemo(() => {
    const q = apiQuery.trim().toLowerCase();
    return apiItems
      .filter((b) => {
        if (onlyOwned && !holdersByName.has(normName(b.output_name))) return false;
        if (q === '') return true;
        return (
          b.output_name.toLowerCase().includes(q) ||
          (b.output_type_label ?? '').toLowerCase().includes(q)
        );
      })
      .sort((a, b) => {
        const pa = holdersByName.has(normName(a.output_name)) ? 0 : 1;
        const pb = holdersByName.has(normName(b.output_name)) ? 0 : 1;
        if (pa !== pb) return pa - pb;
        return a.output_name.localeCompare(b.output_name);
      });
  }, [apiItems, apiQuery, onlyOwned, holdersByName]);

  return (
    <div className="page">
      <header className="page-header">
        <h1>Blueprints</h1>
        <p className="muted">Référentiel de la corpo + catalogue complet des blueprints craftables (star-citizen.wiki).</p>
      </header>

      <div className="tabs-row">
        <button className={`tab${tab === 'corpo' ? ' active' : ''}`} onClick={() => setTab('corpo')}>
          Corpo{(!loading || rows.length > 0) && ` (${rows.length})`}
        </button>
        <button className={`tab${tab === 'all' ? ' active' : ''}`} onClick={() => setTab('all')}>
          Tous les blueprints (API)
        </button>
        <button className={`tab${tab === 'import' ? ' active' : ''}`} onClick={() => { setImportOpened(true); setTab('import'); }}>
          Importer depuis le jeu
        </button>
      </div>

      {importOpened && (
        <div hidden={tab !== 'import'}>
          <BlueprintImport connected={shared} onImported={loadShared} />
        </div>
      )}

      {tab === 'corpo' && (
        <>
          {shared ? (
            <div className="toolbar">
              <button className="btn btn-primary" onClick={loadShared} disabled={loading}>
                {loading ? 'Chargement…' : 'Actualiser'}
              </button>
            </div>
          ) : <div className="toolbar">
            <input
              className="url-input"
              placeholder="URL Apps Script (optionnel) : https://script.google.com/macros/s/…/exec?action=blueprints"
              value={url}
              onChange={(e) => setUrl(e.target.value)}
            />
            <button className="btn btn-primary" onClick={() => load(url)} disabled={loading || !url.trim()}>
              {loading ? 'Chargement…' : 'Charger'}
            </button>
            <button className="btn" onClick={() => fileRef.current?.click()}>
              Importer un CSV…
            </button>
            <input ref={fileRef} type="file" accept=".csv,text/csv" hidden onChange={onImportCSV} />
            {rows.length > 0 && (
              <button
                className="btn btn-ghost"
                onClick={() => {
                  localStorage.removeItem('cm_blueprints_rows');
                  persist(EMBEDDED, 'embarqué');
                }}
              >
                Données embarquées
              </button>
            )}
          </div>}
          {sharedError && <p className="alert">{sharedError}</p>}
          <p className="hint">
            Source : <strong>{source === 'embarqué' ? 'données embarquées (export du Sheet)' : source === 'csv' ? 'CSV importé' : 'Apps Script'}</strong>
            {' '}— clique sur une ligne pour voir le blueprint, les matériaux, les lieux de minage et les détenteurs.
          </p>
          {(rows.length > 0 || loading) && (
            <>
              <div className="stats">
                <div className="stat">
                  <div className="stat-value">{loading && rows.length === 0 ? <Skeleton width="3ch" /> : rows.length}</div>
                  <div className="stat-label">Recettes recensées</div>
                </div>
                <div className="stat">
                  <div className="stat-value">{loading && rows.length === 0 ? <Skeleton width="3ch" /> : totalPossessions}</div>
                  <div className="stat-label">Possessions déclarées</div>
                </div>
                <div className="stat">
                  <div className="stat-value">{loading && rows.length === 0 ? <Skeleton width="3ch" /> : categories.length}</div>
                  <div className="stat-label">Catégories</div>
                </div>
              </div>
              <div className="toolbar">
                <input
                  placeholder="Rechercher une recette ou un détenteur…"
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                />
                <select value={cat} onChange={(e) => setCat(e.target.value)}>
                  <option value="">Toutes les catégories</option>
                  {categories.map((c) => (
                    <option key={c}>{c}</option>
                  ))}
                </select>
              </div>
              <div className="table-wrap">
                <table className="table">
                  <thead>
                    <tr>
                      <th>Catégorie</th>
                      <th>Recette</th>
                      <th>Nb détenteurs</th>
                      <th>Détenteurs</th>
                    </tr>
                  </thead>
                  <tbody>
                    {loading && rows.length === 0 && <SkeletonRows widths={['63%', '80%', '35%', '77%']} label="Chargement des possessions" />}
                    {filtered.map((r, i) => (
                      <tr
                        key={i}
                        className="clickable"
                        onClick={() => setSelected({ recette: r.recette, detenteurs: r.detenteurs })}
                        title="Voir le blueprint, les matériaux et les lieux de minage"
                      >
                        <td className="muted">{r.categorie}</td>
                        <td>{r.recette}</td>
                        <td>{r.nb}</td>
                        <td className="muted">{r.detenteurs}</td>
                      </tr>
                    ))}
                    {filtered.length === 0 && !loading && (
                      <tr>
                        <td colSpan={4} className="muted center">Aucun résultat.</td>
                      </tr>
                    )}
                  </tbody>
                </table>
              </div>
            </>
          )}
        </>
      )}

      {tab === 'all' && (
        <>
          <div className="toolbar">
            <input
              placeholder="Rechercher un blueprint…"
              value={apiQuery}
              onChange={(e) => setApiQuery(e.target.value)}
            />
            <label className="chk">
              <input type="checkbox" checked={onlyOwned} onChange={(e) => setOnlyOwned(e.target.checked)} />
              Possédés par la corpo uniquement
            </label>
            <span className="muted">
              {apiItems.length} / {apiTotal || '…'} chargés
            </span>
          </div>
          {apiErr && <div className="alert">{apiErr}</div>}
          <div className="table-wrap">
            <table className="table">
              <thead>
                <tr>
                  <th>Blueprint</th>
                  <th>Type</th>
                  <th>Craft</th>
                  <th>Ingrédients</th>
                  <th>Détenteurs (corpo)</th>
                </tr>
              </thead>
              <tbody>
                {apiItems.length === 0 && (apiLoading || (apiPage === 0 && !apiErr)) && <SkeletonRows widths={['80%', '61%', '55%', '36%', '72%']} label="Chargement du catalogue Wiki" />}
                {apiFiltered.map((b) => (
                  <tr
                    key={b.uuid}
                    className="clickable"
                    onClick={() =>
                      setSelected({
                        recette: b.output_name,
                        uuid: b.uuid,
                        detenteurs: holdersByName.get(normName(b.output_name)) ?? '',
                      })
                    }
                    title="Voir le blueprint, les matériaux et les lieux de minage"
                  >
                    <td>
                      {b.output_name}
                      {holdersByName.has(normName(b.output_name)) && (
                        <span className="badge badge-gain" style={{ marginLeft: 8 }}>Corpo</span>
                      )}
                    </td>
                    <td className="muted">{b.output_type_label ?? '—'}</td>
                    <td className="muted">{b.craft_time_label ?? '—'}</td>
                    <td>{b.ingredient_count}</td>
                    <td className="muted" style={holdersByName.has(normName(b.output_name)) ? { color: 'var(--accent)' } : undefined}>
                      {holdersByName.get(normName(b.output_name)) ?? '—'}
                    </td>
                  </tr>
                ))}
                {apiFiltered.length === 0 && apiPage > 0 && !apiLoading && !apiErr && (
                  <tr>
                    <td colSpan={5} className="muted center">Aucun résultat.</td>
                  </tr>
                )}
              </tbody>
            </table>
          </div>
          {apiPage > 0 && apiItems.length < apiTotal && (
            <button className="btn" onClick={() => loadApiPage(apiPage + 1)} disabled={apiLoading}>
              Charger plus (100 de plus)
            </button>
          )}
        </>
      )}

      {selected && (
        <CraftDetail
          recette={selected.recette}
          blueprintUuid={selected.uuid}
          detenteurs={selected.detenteurs}
          onClose={() => setSelected(null)}
        />
      )}
    </div>
  );
}
