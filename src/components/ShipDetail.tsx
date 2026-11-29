import { useEffect, useState } from 'react';
import { openUrl } from '@tauri-apps/plugin-opener';
import { findVehicle, type VehicleInfo } from '../lib/vehapi';
import type { Ship } from '../lib/types';

const isTauri = '__TAURI_INTERNALS__' in window;

async function openExternal(url: string) {
  if (isTauri) {
    await openUrl(url); // navigateur externe du système
  } else {
    window.open(url, '_blank', 'noopener');
  }
}

export default function ShipDetail({
  ship,
  onClose,
}: {
  ship: Ship;
  onClose: () => void;
}) {
  const [info, setInfo] = useState<VehicleInfo | null>(null);
  const [err, setErr] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    setInfo(null);
    setErr(null);
    findVehicle(ship.model)
      .then((r) => alive && setInfo(r))
      .catch((e) => alive && setErr(e instanceof Error ? e.message : 'Erreur'));
    return () => {
      alive = false;
    };
  }, [ship.model]);

  const pledgeUrl = info?.pledgeUrl ?? null;

  return (
    <div className="side-overlay" onClick={onClose}>
      <aside className="side-panel" onClick={(e) => e.stopPropagation()}>
        <div className="modal-head">
          <h2>{ship.name} — {ship.model}</h2>
          <button className="btn btn-ghost btn-sm" onClick={onClose}>
            Fermer
          </button>
        </div>
        {err && <div className="alert">{err}</div>}
        {!info && !err && <p className="muted">Recherche du vaisseau…</p>}
        {info && (
          <>
            {info.image && (
              <img className="craft-img" style={{ width: '100%', height: 180 }} src={info.image} alt={info.name} />
            )}
            {!info.found && <p className="muted">Vaisseau non trouvé dans l'API star-citizen.wiki.</p>}
            {info.found && (
              <ul className="list" style={{ marginTop: 12 }}>
                <li className="list-row"><span className="muted">Fabricant</span><span>{info.manufacturer}</span></li>
                <li className="list-row"><span className="muted">Taille</span><span>{info.size}</span></li>
                <li className="list-row"><span className="muted">Équipage</span><span>{info.crew}</span></li>
                <li className="list-row"><span className="muted">Cargo</span><span>{info.cargo}</span></li>
                <li className="list-row"><span className="muted">Prix pledge</span><span>{info.msrp}</span></li>
              </ul>
            )}
            <h3>Modèle 3D officiel (RSI)</h3>
            {pledgeUrl ? (
              <>
                <iframe
                  className="rsi-frame"
                  src={pledgeUrl}
                  title={`Modèle 3D — ${info.name}`}
                  loading="lazy"
                />
                <div className="toolbar" style={{ marginTop: 8 }}>
                  <button
                    className="btn btn-primary btn-sm"
                    onClick={() => openExternal(pledgeUrl)}
                    title="Ouvrir la page RSI dans ton navigateur (plein écran)"
                  >
                    Plein écran (navigateur)
                  </button>
                  <button
                    className="btn btn-sm"
                    onClick={() => openExternal('https://myfleet.gg/')}
                    title="Viewer 3D communautaire de 241+ vaisseaux"
                  >
                    myfleet.gg
                  </button>
                </div>
              </>
            ) : (
              <>
                <p className="muted">Pas de page RSI connue pour ce vaisseau.</p>
                <div className="toolbar">
                  <button className="btn btn-primary btn-sm" onClick={() => openExternal('https://myfleet.gg/')}>
                    Voir en 3D sur myfleet.gg
                  </button>
                </div>
              </>
            )}
            {info.webUrl && (
              <p className="hint">
                <a href={info.webUrl} target="_blank" rel="noreferrer">Fiche wiki du vaisseau</a>
              </p>
            )}
          </>
        )}
      </aside>
    </div>
  );
}
