import { Channel, invoke } from '@tauri-apps/api/core';
import { useEffect, useMemo, useState, type FormEvent } from 'react';
import { Link } from 'react-router-dom';
import { useAuth } from '../context/AuthContext';
import { api, backendConfigured, type BlueprintImportPayload } from '../lib/api';

interface Recipe {
  key: string;
  name: string;
  category: string;
}

interface PendingRecipe {
  key: string;
  name: string;
  source: string;
  line: number;
}

interface Analysis {
  catalog: Recipe[];
  recipes: string[];
  pending: PendingRecipe[];
  files_read: number;
  unknown: number;
  unread: string[];
  profile_warning: string | null;
}

const messageOf = (error: unknown) => error instanceof Error ? error.message : String(error);

export default function BlueprintImport({ connected, onImported }: {
  connected: boolean;
  onImported: () => Promise<void>;
}) {
  if (!('__TAURI_INTERNALS__' in window)) {
    return <p className="muted">Ouvre Corpo Manager sur le bureau pour analyser les journaux du jeu.</p>;
  }
  return <DesktopImport connected={connected} onImported={onImported} />;
}

function DesktopImport({ connected, onImported }: {
  connected: boolean;
  onImported: () => Promise<void>;
}) {
  const { signOut } = useAuth();
  const [folder, setFolder] = useState('');
  const [analysis, setAnalysis] = useState<Analysis | null>(null);
  const [selected, setSelected] = useState<string[]>([]);
  const [review, setReview] = useState<PendingRecipe | null>(null);
  const [query, setQuery] = useState('');
  const [working, setWorking] = useState(false);
  const [progress, setProgress] = useState('');
  const [status, setStatus] = useState('');
  const [error, setError] = useState('');

  useEffect(() => {
    let active = true;
    invoke<string>('blueprint_folder').then((saved) => {
      if (active) setFolder((current) => current || saved);
    }).catch((reason) => {
      if (active) setError(messageOf(reason));
    });
    return () => { active = false; };
  }, []);

  const byKey = useMemo(() => new Map(analysis?.catalog.map((recipe) => [recipe.key, recipe])), [analysis]);
  const search = query.trim().normalize('NFC').toLowerCase();
  const matches = search && analysis
    ? analysis.catalog.filter((recipe) => recipe.key.includes(search) || recipe.category.toLowerCase().includes(search)).slice(0, 12)
    : [];

  const run = async (task: () => Promise<void>) => {
    setError('');
    setWorking(true);
    try {
      await task();
    } catch (reason) {
      setError(messageOf(reason));
    } finally {
      setWorking(false);
      setProgress('');
    }
  };

  const chooseFolder = () => run(async () => {
    const chosen = await invoke<string | null>('choose_blueprint_folder', { folder });
    if (chosen) setFolder(chosen);
  });

  const analyze = (path: string | null) => run(async () => {
    const onProgress = new Channel<string>();
    onProgress.onmessage = setProgress;
    setProgress('Préparation de l’analyse…');
    setStatus('');
    const result = await invoke<Analysis>('scan_blueprints', { folder: path, progress: onProgress });
    setAnalysis(result);
    setSelected(result.recipes);
    setQuery('');
    setReview(null);
    setStatus(path
      ? `Journaux lus · ${result.files_read} — Recettes reconnues · ${result.recipes.length} — Notifications non reconnues · ${result.unknown}`
      : `${result.catalog.length} recette(s) dans le référentiel.`);
  });

  const selectRecipe = (recipe: Recipe) => run(async () => {
    if (review) await invoke('associate_blueprint', { source: review.key, target: recipe.key });
    setAnalysis((current) => current && ({
      ...current,
      recipes: current.recipes.includes(recipe.key) ? current.recipes : [...current.recipes, recipe.key],
      pending: review ? current.pending.filter((entry) => entry.key !== review.key) : current.pending,
    }));
    setSelected((current) => current.includes(recipe.key) ? current : [...current, recipe.key]);
    setReview(null);
    setQuery('');
  });

  const send = () => run(async () => {
    setProgress('Envoi de la sélection au classeur…');
    const payload = await invoke<BlueprintImportPayload>('prepare_blueprint_import', { keys: selected });
    const result = await api.importBlueprints(payload);
    setStatus(`${result.player} · ${result.added} ajoutée(s) · ${result.existing} déjà présente(s).`);
    await onImported();
  });

  return (
    <div className="blueprint-import">
      <section className="card">
        <h2>Journaux Star Citizen</h2>
        <form className="toolbar" onSubmit={(event: FormEvent) => { event.preventDefault(); void analyze(folder); }}>
          <input className="url-input" aria-label="Dossier Star Citizen" placeholder="Dossier StarCitizen ou LIVE" value={folder} onChange={(event) => setFolder(event.target.value)} disabled={working} />
          <button className="btn" type="button" disabled={working} onClick={chooseFolder}>Parcourir…</button>
          <button className="btn btn-primary" disabled={working || !folder.trim()}>Analyser les journaux</button>
          {!analysis && <button className="btn btn-ghost" type="button" disabled={working} onClick={() => analyze(null)}>Ouvrir le catalogue pour un ajout manuel</button>}
        </form>
        <p role="status">{progress || status}</p>
        {error && <p className="alert" role="alert">{error}</p>}
        {analysis?.profile_warning && <p className="muted">{analysis.profile_warning}</p>}
        {analysis?.unread.length ? <p className="muted">Fichiers absents ou illisibles · {analysis.unread.join(', ')}</p> : null}
      </section>

      {analysis && (
        <>
          {analysis.pending.length > 0 && (
            <section className="card">
              <h2>À identifier ({analysis.pending.length})</h2>
              <ul className="list">
                {analysis.pending.map((entry) => (
                  <li className="list-row" key={entry.key}>
                    <span>{entry.name} <span className="muted">· {entry.source}:{entry.line}</span></span>
                    <button className="btn btn-sm" disabled={working} onClick={() => { setReview(entry); setQuery(''); }}>Identifier</button>
                  </li>
                ))}
              </ul>
            </section>
          )}

          <section className="card">
            <h2>{review ? `Identifier « ${review.name} »` : 'Ajouter une recette du catalogue'}</h2>
            <div className="toolbar">
              <input aria-label="Rechercher dans le catalogue" placeholder="Nom ou catégorie" value={query} onChange={(event) => setQuery(event.target.value)} disabled={working} />
              {review && <button className="btn btn-ghost" disabled={working} onClick={() => { setReview(null); setQuery(''); }}>Annuler l’identification</button>}
            </div>
            {search && matches.length === 0 && <p className="muted">Aucune recette correspondante.</p>}
            <ul className="list">
              {matches.map((recipe) => (
                <li className="list-row" key={recipe.key}>
                  <span>{recipe.name} · {recipe.category || 'Non classée'}</span>
                  <button className="btn btn-sm" disabled={working} onClick={() => selectRecipe(recipe)}>{review ? 'Associer' : 'Ajouter'}</button>
                </li>
              ))}
            </ul>
          </section>

          <section className="card">
            <h2>Recettes à partager ({selected.length}/{analysis.recipes.length})</h2>
            <div className="toolbar">
              <button className="btn" disabled={working || !analysis.recipes.length} onClick={() => setSelected(analysis.recipes)}>Tout sélectionner</button>
              <button className="btn btn-ghost" disabled={working || !selected.length} onClick={() => setSelected([])}>Tout désélectionner</button>
              <button className="btn btn-primary" disabled={working || !connected || !selected.length} onClick={send}>Envoyer à la corpo</button>
            </div>
            {!connected && (backendConfigured() ? (
              <div className="toolbar">
                <span className="hint">Tu es en mode local.</span>
                <button className="btn btn-ghost btn-sm" onClick={signOut} disabled={working}>Revenir à la connexion</button>
              </div>
            ) : (
              <p className="hint">Le déploiement Apps Script commun doit être configuré avant l’envoi. <Link to="/settings#apps-script">Configurer l’URL dans les paramètres</Link>.</p>
            ))}
            {connected && !selected.length && <p className="hint">Sélectionne au moins une recette à envoyer.</p>}
            <ul className="list">
              {analysis.recipes.map((key) => {
                const recipe = byKey.get(key);
                return <li className="list-row" key={key}>
                  <label className="chk">
                    <input type="checkbox" checked={selected.includes(key)} disabled={working} onChange={(event) => {
                      const checked = event.target.checked;
                      setSelected((current) => checked ? [...current, key] : current.filter((item) => item !== key));
                    }} />
                    {recipe?.name ?? key} · {recipe?.category || 'Non classée'}
                  </label>
                </li>;
              })}
            </ul>
          </section>
        </>
      )}
    </div>
  );
}
