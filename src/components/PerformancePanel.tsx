import { useSyncExternalStore } from 'react';
import { getMetrics, resetMetrics, subscribeMetrics } from '../lib/performanceMetrics';

function median(values: number[]): string {
  if (!values.length) return '—';
  const sorted = [...values].sort((a, b) => a - b);
  const left = sorted[Math.floor((sorted.length - 1) / 2)];
  const right = sorted[Math.floor(sorted.length / 2)];
  return `${Math.round((left + right) / 2)} ms`;
}

export default function PerformancePanel() {
  const events = useSyncExternalStore(subscribeMetrics, getMetrics);
  const requests = events.filter((entry) => entry.kind === 'request');
  const loads = events.filter((entry) => entry.kind === 'load');
  const cacheHits = events.filter((entry) => entry.kind === 'cache').length;
  const errors = requests.filter((entry) => !entry.ok).length;
  const timings = requests.flatMap((entry) => entry.server ? [entry.server] : []);

  return (
    <section className="card" aria-labelledby="performance-title">
      <div className="card-head">
        <h2 id="performance-title">Performances du classeur</h2>
        <button className="btn btn-ghost btn-sm" onClick={resetMetrics} disabled={!events.length}>Remettre à zéro</button>
      </div>
      <p className="muted">Les 150 dernières mesures de cette session. Le diagnostic ne déclenche aucune requête.</p>
      <div className="toolbar">
        <span><strong>{requests.length}</strong> appels Apps Script</span>
        <span><strong>{errors}</strong> échecs</span>
        <span><strong>{cacheHits}</strong> lectures servies entièrement par le cache</span>
      </div>
      {requests.length > 0 && (
        <div className="table-wrap">
          <table className="table">
            <thead>
              <tr><th>Action</th><th>Appels</th><th>HTTP médian</th><th>Script médian</th><th>Lecture de corpo</th><th>Attente du verrou</th><th>Lignes lues</th></tr>
            </thead>
            <tbody>
              {[...new Set(requests.map((entry) => entry.label))].map((action) => {
                const sample = requests.filter((entry) => entry.label === action);
                const server = sample.flatMap((entry) => entry.server ? [entry.server] : []);
                return (
                  <tr key={action}>
                    <td>{action}</td><td>{sample.length}</td><td>{median(sample.map((entry) => entry.ms))}</td>
                    <td>{median(server.map((entry) => entry.scriptMs))}</td>
                    <td>{median(server.map((entry) => entry.sheetReadMs))}</td>
                    <td>{median(server.map((entry) => entry.lockWaitMs))}</td>
                    <td>{server.at(-1)?.rowsRead ?? '—'}</td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
      {requests.length > 0 && !timings.length && <p className="hint">Publie le Code.gs mis à jour pour afficher les temps côté Apps Script.</p>}
      {loads.length > 0 && (
        <ul className="list" aria-label="Durée de chargement des données par écran">
          {[...new Set(loads.map((entry) => entry.label))].map((page) => {
            const sample = loads.filter((entry) => entry.label === page);
            return <li className="list-row" key={page}><span>{page}</span><span className="muted">{median(sample.map((entry) => entry.ms))} médiane · {sample.length} chargement(s)</span></li>;
          })}
        </ul>
      )}
    </section>
  );
}
