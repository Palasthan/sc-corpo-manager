import { Skeleton, SkeletonRows } from '../components/LoadingPlaceholder';
import { useCallback, useEffect, useMemo, useState } from 'react';
import { listRefinables, type Refinable } from '../lib/refapi';
import { bestSell, computeRoutes, getMarket, listCommodityIds, type Market, type Route } from '../lib/market';
import { findVehicle, listVehicleNames } from '../lib/vehapi';
import { tr } from '../lib/i18n';

const auec = (n: number) => `${Math.round(n).toLocaleString('fr-FR')} aUEC`;

interface MiningRow {
  ore: Refinable;
  sellPrice: number;
  terminal: string;
  perScu: number; // aUEC / SCU de minerai
  perHour: number; // aUEC / h
}

export default function Economy() {
  const [refinables, setRefinables] = useState<Refinable[]>([]);
  const [mining, setMining] = useState<MiningRow[]>([]);
  const [routes, setRoutes] = useState<Route[]>([]);
  const [loading, setLoading] = useState(false);
  const [progress, setProgress] = useState(0);
  const [error, setError] = useState<string | null>(null);
  const [query, setQuery] = useState('');

  // vaisseau choisi pour les calculs de capacité cargo
  const [vehicleNames, setVehicleNames] = useState<string[]>([]);
  const [shipName, setShipName] = useState(() => localStorage.getItem('cm_eco_ship') || '');
  const [cargoScu, setCargoScu] = useState(() => Number(localStorage.getItem('cm_eco_cargo') || 0));

  useEffect(() => {
    listVehicleNames().then(setVehicleNames).catch(() => setVehicleNames([]));
  }, []);

  useEffect(() => {
    localStorage.setItem('cm_eco_ship', shipName);
  }, [shipName]);

  useEffect(() => {
    localStorage.setItem('cm_eco_cargo', String(cargoScu));
  }, [cargoScu]);

  // récupère la capacité cargo du vaisseau choisi via l'API
  useEffect(() => {
    if (!shipName.trim()) return;
    findVehicle(shipName).then((v) => {
      if (v.found && v.cargo && v.cargo !== '—') {
        const m = v.cargo.match(/([\d.]+)/);
        if (m) setCargoScu(parseFloat(m[1]));
      }
    });
  }, [shipName]);

  const yieldPct = Number(localStorage.getItem('cm_ref_yield') ?? 80);
  const minPerScu = Number(localStorage.getItem('cm_ref_min') ?? 5);

  useEffect(() => {
    listRefinables().then(setRefinables).catch(() => setRefinables([]));
  }, []);

  const loadPrices = useCallback(async () => {
    setLoading(true);
    setError(null);
    setProgress(0);
    try {
      const ids = await listCommodityIds(2);
      const targets = [
        ...refinables.map((r) => r.refinedUuid),
        ...ids.map((c) => c.uuid),
      ];
      const unique = [...new Set(targets)];
      const markets: Market[] = [];
      let done = 0;
      // par paquets de 12 pour rester gentil avec l'API
      for (let i = 0; i < unique.length; i += 12) {
        const chunk = await Promise.all(unique.slice(i, i + 12).map((u) => getMarket(u)));
        markets.push(...chunk.filter((m): m is Market => m !== null));
        done += chunk.length;
        setProgress(Math.round((done / unique.length) * 100));
      }
      // minage : revenu du raffiné vendu au meilleur prix
      const rows: MiningRow[] = [];
      for (const r of refinables) {
        const m = markets.find((x) => x.uuid === r.refinedUuid);
        const sell = m ? bestSell(m) : null;
        if (!sell) continue;
        const perScu = sell.price_buy * (yieldPct / 100);
        rows.push({
          ore: r,
          sellPrice: sell.price_buy,
          terminal: `${sell.terminal_name} (${sell.location})`,
          perScu,
          perHour: minPerScu > 0 ? perScu / (minPerScu / 60) : 0,
        });
      }
      setMining(rows.sort((a, b) => b.perHour - a.perHour));
      // routes de hauling sur toutes les commodities chargées
      setRoutes(computeRoutes(markets).slice(0, 60));
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Erreur API');
    } finally {
      setLoading(false);
    }
  }, [refinables, yieldPct, minPerScu]);

  const filteredRoutes = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return routes;
    return routes.filter(
      (r) =>
        r.name.toLowerCase().includes(q) ||
        r.from.terminal_name.toLowerCase().includes(q) ||
        r.to.terminal_name.toLowerCase().includes(q),
    );
  }, [routes, query]);

  const bestMining = mining[0] ?? null;
  const bestRoute = routes[0] ?? null;

  return (
    <div className="page">
      <header className="page-header">
        <h1>Économie</h1>
        <p className="muted">
          Prix UEX en direct (star-citizen.wiki) — rentabilité du minage et meilleures routes de hauling.
          Rendement fonderie : {yieldPct}% · {minPerScu} min/SCU (modifiables dans Fonderie).
        </p>
      </header>
      <div className="toolbar">
        <button className="btn btn-primary" onClick={loadPrices} disabled={loading}>
          {loading ? `Chargement… ${progress}%` : 'Charger / rafraîchir les prix UEX'}
        </button>
        <input
          list="eco-ships"
          placeholder="Vaisseau pour les calculs (ex : C2 Hercules)…"
          value={shipName}
          onChange={(e) => setShipName(e.target.value)}
          style={{ maxWidth: 300 }}
        />
        <datalist id="eco-ships">
          {vehicleNames.map((n) => (
            <option key={n} value={n} />
          ))}
        </datalist>
        <label className="chk">
          Cargo (SCU)
          <input
            type="number"
            min="0"
            value={cargoScu || ''}
            placeholder="auto"
            onChange={(e) => setCargoScu(Number(e.target.value) || 0)}
            style={{ width: 90 }}
          />
        </label>
        {cargoScu > 0 && <span className="muted">→ calculs avec {cargoScu} SCU de soute</span>}
        {loading && (
          <div style={{ flex: 1, minWidth: 200, background: 'var(--bg-soft)', borderRadius: 99, height: 8, overflow: 'hidden' }}>
            <div style={{ width: `${progress}%`, height: '100%', background: 'var(--accent)', boxShadow: '0 0 8px var(--accent)' }} />
          </div>
        )}
      </div>
      {error && <div className="alert">{error}</div>}

      <div className="stats">
        <div className="stat">
          <div className="stat-value">{bestMining ? auec(bestMining.perHour) + '/h' : loading ? <Skeleton width="9ch" /> : '—'}</div>
          <div className="stat-label">Meilleur minage {bestMining ? `(${bestMining.ore.oreName})` : ''}</div>
        </div>
        <div className="stat">
          <div className="stat-value">
            {bestRoute ? auec(bestRoute.profit) + '/SCU' : loading ? <Skeleton width="9ch" /> : '—'}
            {bestRoute && cargoScu > 0 ? ` (${auec(bestRoute.profit * cargoScu)}/route)` : ''}
          </div>
          <div className="stat-label">Meilleure route {bestRoute ? `(${bestRoute.name})` : ''}</div>
        </div>
        <div className="stat">
          <div className="stat-value">{loading && routes.length === 0 ? <Skeleton width="3ch" /> : routes.length}</div>
          <div className="stat-label">Routes rentables trouvées</div>
        </div>
      </div>

      <h2 className="section-title">⛏ Rentabilité du minage (raffinage + vente)</h2>
      <div className="table-wrap">
        <table className="table">
          <thead>
            <tr>
              <th>Minerai</th>
              <th>→ Raffiné</th>
              <th>Vendu à</th>
              <th>Prix vente (max)</th>
              <th>Revenu / SCU miné</th>
              <th>Revenu / heure</th>
              {cargoScu > 0 && <th>Revenu / run ({cargoScu} SCU)</th>}
            </tr>
          </thead>
          <tbody>
            {loading && mining.length === 0 && <SkeletonRows widths={['70%', '73%', '82%', '60%', '73%', '65%', ...(cargoScu > 0 ? ['60%'] : [])]} label="Chargement des prix du raffinage" />}
            {mining.slice(0, 20).map((r) => (
              <tr key={r.ore.oreUuid}>
                <td>{r.ore.oreName}</td>
                <td className="muted">{r.ore.refinedName}</td>
                <td className="muted">{r.terminal}</td>
                <td className="mono">{auec(r.sellPrice)}</td>
                <td className="mono" style={{ color: 'var(--ok)' }}>{auec(r.perScu)}</td>
                <td className="mono" style={{ color: 'var(--accent)' }}>{auec(r.perHour)}</td>
                {cargoScu > 0 && <td className="mono" style={{ color: 'var(--ok)' }}>{auec(r.perScu * cargoScu)}</td>}
              </tr>
            ))}
            {mining.length === 0 && !loading && (
              <tr>
                <td colSpan={7} className="muted center">Charge les prix UEX pour voir le classement.</td>
              </tr>
            )}
          </tbody>
        </table>
      </div>

      <h2 className="section-title">🚚 Routes de hauling (acheter bas → vendre haut)</h2>
      <div className="toolbar">
        <input placeholder="Rechercher marchandise ou terminal…" value={query} onChange={(e) => setQuery(e.target.value)} />
      </div>
      <div className="table-wrap">
        <table className="table">
          <thead>
            <tr>
              <th>Marchandise</th>
              <th>Acheter à</th>
              <th>Prix achat</th>
              <th>Vendre à</th>
              <th>Prix vente</th>
              <th>Profit / SCU</th>
              <th>Marge</th>
              {cargoScu > 0 && <th>Profit / route ({cargoScu} SCU)</th>}
            </tr>
          </thead>
          <tbody>
            {loading && filteredRoutes.length === 0 && <SkeletonRows widths={['80%', '77%', '55%', '72%', '57%', '62%', '52%', ...(cargoScu > 0 ? ['60%'] : [])]} label="Chargement des routes commerciales" />}
            {filteredRoutes.map((r, i) => (
              <tr key={i}>
                <td>{tr(r.name)}</td>
                <td className="muted">{r.from.terminal_name} <span className="muted">({r.from.location})</span></td>
                <td className="mono">{auec(r.from.price_sell)}</td>
                <td className="muted">{r.to.terminal_name} <span className="muted">({r.to.location})</span></td>
                <td className="mono">{auec(r.to.price_buy)}</td>
                <td className="mono" style={{ color: 'var(--ok)' }}>+{auec(r.profit)}</td>
                <td className="mono">{r.margin.toFixed(0)}%</td>
                {cargoScu > 0 && <td className="mono" style={{ color: 'var(--ok)' }}>+{auec(r.profit * cargoScu)}</td>}
              </tr>
            ))}
            {filteredRoutes.length === 0 && !loading && (
              <tr>
                <td colSpan={8} className="muted center">Aucune route — charge les prix UEX.</td>
              </tr>
            )}
          </tbody>
        </table>
      </div>
      <p className="hint">
        Prix UEX du jour via star-citizen.wiki. Le profit/SCU ne tient pas compte du carburant ni du temps de
        trajet — trie par marge pour les longues routes, par profit/SCU pour les courtes.
      </p>
    </div>
  );
}
