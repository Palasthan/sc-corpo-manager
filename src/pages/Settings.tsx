import { useState } from 'react';
import PerformancePanel from '../components/PerformancePanel';
import { backendConfigured, getBaseUrl, probeBackend, setBaseUrl, setToken } from '../lib/api';

const ACCENTS: { name: string; value: string }[] = [
  { name: 'Cyan (défaut)', value: '#35c8ff' },
  { name: 'Ambre', value: '#ffb020' },
  { name: 'Violet', value: '#7c5cff' },
  { name: 'Vert', value: '#3ddc97' },
  { name: 'Rose', value: '#ff5da2' },
  { name: 'Rouge', value: '#ff5d6c' },
];

export default function Settings() {
  const [accent, setAccent] = useState(() => localStorage.getItem('cm_accent') || '#35c8ff');
  const [backendUrl, setBackendUrl] = useState(() => getBaseUrl() || '');
  const [backendState, setBackendState] = useState<'idle' | 'testing' | 'ok' | 'ko'>('idle');
  const [backendMsg, setBackendMsg] = useState('');
  const [msg, setMsg] = useState<string | null>(null);

  const errMsg = (error: unknown) => error instanceof Error ? error.message : String(error);

  const applyAccent = (value: string) => {
    setAccent(value);
    localStorage.setItem('cm_accent', value);
    document.documentElement.style.setProperty('--accent', value);
    document.documentElement.style.setProperty('--accent-soft', `${value}22`);
  };

  const saveUrl = () => {
    const previousUrl = getBaseUrl();
    setBaseUrl(backendUrl);
    const now = backendConfigured();
    setBackendState('idle');
    setBackendMsg('');
    if (previousUrl !== getBaseUrl()) {
      setToken('');
      setMsg('URL enregistrée — rechargement pour appliquer le mode connexion…');
      setTimeout(() => location.reload(), 800);
    } else {
      setMsg(now ? 'URL du backend enregistrée.' : 'URL du backend effacée (retour à .env.local).');
    }
  };

  const testBackend = async () => {
    const url = backendUrl.trim();
    if (!url || url.includes('xxxxx')) {
      setBackendState('ko');
      setBackendMsg('Colle l’URL /exec de ton déploiement Apps Script commun.');
      return;
    }
    setBackendState('testing');
    setBackendMsg('Test en cours…');
    try {
      const version = await probeBackend(url);
      setBackendState('ok');
      setBackendMsg(`Corpo Manager API v${version} prête. Enregistre l’URL pour l’utiliser.`);
    } catch (error) {
      setBackendState('ko');
      setBackendMsg(errMsg(error));
    }
  };

  return (
    <div className="page">
      <header className="page-header">
        <h1>Paramètres</h1>
        <p className="muted">Connexion au classeur, apparence et performances.</p>
      </header>
      {msg && <div className="alert">{msg}</div>}

      <div className="grid-2">
        <section className="card">
          <div className="card-head"><h2>Backend (Apps Script)</h2></div>
          <form id="apps-script"
            onSubmit={(e) => {
              e.preventDefault();
              saveUrl();
            }}
          >
            <input
              style={{ width: '100%', fontFamily: 'monospace', fontSize: 12, boxSizing: 'border-box' }}
              placeholder="https://script.google.com/macros/s/…/exec"
              value={backendUrl}
              onChange={(e) => { setBackendUrl(e.target.value); setBackendState('idle'); setBackendMsg(''); }}
              disabled={backendState === 'testing'}
            />
            <div className="toolbar" style={{ marginTop: 8 }}>
              <button className="btn btn-primary btn-sm" type="submit" disabled={backendState === 'testing'}>Enregistrer l'URL</button>
              <button className="btn btn-ghost btn-sm" type="button" onClick={testBackend} disabled={backendState === 'testing'}>Tester la connexion</button>
              <span className={`badge ${backendState === 'ok' ? 'badge-gain' : backendState === 'ko' ? 'badge-cancelled' : 'badge-planned'}`}>
                {backendState === 'ok' ? 'compatible' : backendState === 'ko' ? 'à vérifier' : backendState === 'testing' ? 'test en cours' : 'non testé'}
              </span>
            </div>
          </form>
          {backendMsg && <p className="muted" style={{ fontSize: 12, marginTop: 6 }}>{backendMsg}</p>}
          <p className="hint">
            Colle l’URL <code>…/exec</code> du déploiement commun, teste la connexion, puis enregistre l’URL.
          </p>
        </section>

        <section className="card">
          <div className="card-head"><h2>Apparence</h2></div>
          <label className="chk" style={{ textTransform: 'uppercase', letterSpacing: '0.1em' }}>
            Couleur d'accent
            <select value={accent} onChange={(e) => applyAccent(e.target.value)}>
              {ACCENTS.map((a) => <option key={a.value} value={a.value}>{a.name}</option>)}
            </select>
          </label>
          <div style={{ display: 'flex', gap: 6, marginTop: 10 }}>
            {ACCENTS.map((a) => (
              <button
                key={a.value}
                title={a.name}
                onClick={() => applyAccent(a.value)}
                style={{
                  width: 26, height: 26, borderRadius: '50%',
                  background: a.value, border: accent === a.value ? '2px solid #fff' : '1px solid var(--border)',
                  boxShadow: `0 0 10px ${a.value}`, cursor: 'pointer',
                }}
              />
            ))}
          </div>
        </section>

      </div>

      <PerformancePanel />

      <section className="card">
        <div className="card-head"><h2>À propos</h2></div>
        <ul className="list">
          <li className="list-row"><span>Application</span><span className="muted">Corpo Manager v0.1.0 — Tauri v2 + React</span></li>
          <li className="list-row"><span>APIs utilisées</span><span className="muted">api.star-citizen.wiki (blueprints, vaisseaux, prix UEX, lieux de minage, comm-links)</span></li>
          <li className="list-row"><span>3D vaisseaux</span><span className="muted">RSI Holoviewer (robertsspaceindustries.com) + myfleet.gg</span></li>
          <li className="list-row"><span>Backend</span><span className="muted">Google Apps Script + Sheet (google-sheet/Code.gs)</span></li>
        </ul>
      </section>
    </div>
  );
}
