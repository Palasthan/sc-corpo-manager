import { useEffect, useState } from 'react';
import { findCraft, findCraftByUuid, type CraftInfo } from '../lib/scapi';
import { tr } from '../lib/i18n';

export default function CraftDetail({
  recette,
  blueprintUuid,
  detenteurs,
  onClose,
}: {
  recette: string;
  blueprintUuid?: string;
  detenteurs: string;
  onClose: () => void;
}) {
  const [info, setInfo] = useState<CraftInfo | null>(null);
  const [err, setErr] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    setInfo(null);
    setErr(null);
    const p = blueprintUuid ? findCraftByUuid(blueprintUuid) : findCraft(recette);
    p.then((r) => alive && setInfo(r)).catch((e) => alive && setErr(e instanceof Error ? e.message : 'Erreur'));
    return () => {
      alive = false;
    };
  }, [recette, blueprintUuid]);

  return (
    <div className="side-overlay" onClick={onClose}>
      <aside className="side-panel" onClick={(e) => e.stopPropagation()}>
        <div className="modal-head">
          <h2>{recette}</h2>
          <button className="btn btn-ghost btn-sm" onClick={onClose}>
            Fermer
          </button>
        </div>
        {err && <div className="alert">{err}</div>}
        {!info && !err && <p className="muted">Recherche du blueprint sur star-citizen.wiki…</p>}
        {info && (
          <>
            {!info.found && (
              <p className="muted">
                Aucun blueprint de craft trouvé pour « {info.outputName} » (l'item n'est peut-être pas
                craftable en jeu).
              </p>
            )}
            {info.found && (
              <div className="craft-head">
                {info.image && <img className="craft-img" src={info.image} alt={info.outputName} />}
                <div>
                  <div className="craft-title">{info.outputName}</div>
                  {info.craftTime && <div className="muted">Temps de craft : {info.craftTime}</div>}
                  {info.webUrl && (
                    <a className="muted" href={info.webUrl} target="_blank" rel="noreferrer">
                      Voir sur star-citizen.wiki
                    </a>
                  )}
                </div>
              </div>
            )}
            <h3>Où obtenir le blueprint</h3>
            {info.isAvailableByDefault ? (
              <p>Disponible par défaut — aucune mission de déblocage requise.</p>
            ) : info.unlockingMissions.length > 0 ? (
              <ul className="loc-list">
                {info.unlockingMissions.map((m, i) => (
                  <li key={i}>
                    <strong>{m.title}</strong>
                    {m.reward_scope ? ` (${m.reward_scope})` : ''}
                    {m.chance != null && m.chance < 1 ? ` — ${Math.round(m.chance * 100)}% de chance` : ''}
                    {m.web_url && (
                      <>
                        {' '}
                        <a href={m.web_url} target="_blank" rel="noreferrer">wiki</a>
                      </>
                    )}
                  </li>
                ))}
              </ul>
            ) : (
              <p className="muted">Aucune mission de déblocage listée pour ce blueprint.</p>
            )}
            {info.ingredients.length > 0 && (
              <>
                <h3>Matériaux nécessaires</h3>
                <ul className="ing-list">
                  {info.ingredients.map((ing, i) => (
                    <li className="ing" key={i}>
                      {ing.image && <img className="ing-img" src={ing.image} alt={ing.name} />}
                      <div className="ing-main">
                        <div className="ing-name">{tr(ing.name)}</div>
                        <div className="muted">
                          {ing.quantity != null && `${ing.quantity} unité(s)`}
                          {ing.quantity_scu != null && ` · ${ing.quantity_scu} SCU`}
                          {ing.methods.length > 0 && ` · minage : ${ing.methods.join(', ')}`}
                        </div>
                        {ing.tags.length > 0 && <div className="muted">Tags : {ing.tags.join(', ')}</div>}
                        {ing.locations.length > 0 && (
                          <details className="loc-details">
                            <summary>Où miner ({ing.locations.length} lieux — top 8 par chance)</summary>
                            <ul className="loc-list">
                              {ing.locations.slice(0, 8).map((l, j) => (
                                <li key={j}>
                                  <strong>{l.name}</strong> — {l.system} ({l.type})
                                  {l.relative_probability_percent != null &&
                                    ` · ${l.relative_probability_percent}% du gisement`}
                                  {l.quality_min != null && ` · qualité ${l.quality_min}–${l.quality_max}`}
                                </li>
                              ))}
                            </ul>
                          </details>
                        )}
                      </div>
                    </li>
                  ))}
                </ul>
              </>
            )}
            <h3>Qui peut le crafter (corpo)</h3>
            <p>{detenteurs || 'Aucun détenteur déclaré'}</p>
          </>
        )}
      </aside>
    </div>
  );
}
