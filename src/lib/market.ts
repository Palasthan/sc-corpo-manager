// Prix UEX des commodities via api.star-citizen.wiki (uex_prices par terminal)
const API = 'https://api.star-citizen.wiki/api';
const cache = new Map<string, Promise<any>>();

async function get(path: string): Promise<any> {
  if (!cache.has(path)) {
    cache.set(
      path,
      fetch(API + path).then(async (res) => {
        if (!res.ok) throw new Error(`HTTP ${res.status}`);
        return res.json();
      }),
    );
  }
  return cache.get(path)!;
}

interface TerminalPrice {
  terminal_code: string;
  terminal_name: string;
  price_buy: number; // prix auquel le terminal ACHÈTE (on vend ici)
  price_sell: number; // prix auquel le terminal VEND (on achète ici)
  location: string;
}

export interface Market {
  uuid: string;
  name: string;
  buys: TerminalPrice[]; // terminaux qui achètent
  sells: TerminalPrice[]; // terminaux qui vendent
}

export async function getMarket(uuid: string): Promise<Market | null> {
  try {
    const c = (await get(`/commodities/${uuid}`))?.data;
    if (!c) return null;
    // uex_prices.purchase = tous les terminaux, chacun avec price_buy (rachète) et/ou price_sell (vend)
    const rows: TerminalPrice[] = (c.uex_prices?.purchase || []).map((x: any) => ({
      terminal_code: x.terminal_code ?? '',
      terminal_name: x.terminal_name ?? '',
      price_buy: x.price_buy ?? 0,
      price_sell: x.price_sell ?? 0,
      location: x.starmap_location?.name ?? '',
    }));
    return {
      uuid,
      name: c.name,
      buys: rows.filter((r) => r.price_buy > 0), // on vend ici
      sells: rows.filter((r) => r.price_sell > 0), // on achète ici
    };
  } catch {
    return null;
  }
}

export async function listCommodityIds(pages = 2): Promise<{ uuid: string; name: string }[]> {
  const out: { uuid: string; name: string }[] = [];
  for (let p = 1; p <= pages; p++) {
    const j = await get(`/commodities?page%5Bnumber%5D=${p}&page%5Bsize%5D=50`);
    for (const c of j?.data || []) out.push({ uuid: c.uuid, name: c.name });
    const last = j?.meta?.last_page ?? p;
    if (p >= last) break;
  }
  return out;
}

/** Meilleur terminal pour VENDRE (price_buy max) */
export function bestSell(m: Market): TerminalPrice | null {
  return m.buys.length ? m.buys.reduce((a, b) => (b.price_buy > a.price_buy ? b : a)) : null;
}

/** Meilleur terminal pour ACHETER (price_sell min) */
function bestBuy(m: Market): TerminalPrice | null {
  return m.sells.length ? m.sells.reduce((a, b) => (b.price_sell < a.price_sell ? b : a)) : null;
}

/** Retrouve l'uuid d'une commodity par son nom (search API) */
export async function findCommodityUuid(name: string): Promise<string | null> {
  try {
    const s = await get(`/search?filter%5Bquery%5D=${encodeURIComponent(name)}`);
    const g = (s?.data || []).find((x: any) => x.type === 'commodities');
    const hit = g?.results?.[0];
    if (!hit?.api_url) return null;
    const parts = new URL(hit.api_url).pathname.split('/');
    return parts[parts.length - 1];
  } catch {
    return null;
  }
}

export interface Route {
  name: string;
  from: TerminalPrice; // acheter ici
  to: TerminalPrice; // vendre ici
  profit: number; // aUEC / SCU
  margin: number; // %
}

export function computeRoutes(markets: Market[]): Route[] {
  const routes: Route[] = [];
  for (const m of markets) {
    const buy = bestBuy(m);
    const sell = bestSell(m);
    if (!buy || !sell || buy.terminal_code === sell.terminal_code) continue;
    const profit = sell.price_buy - buy.price_sell;
    if (profit <= 0) continue;
    routes.push({
      name: m.name,
      from: buy,
      to: sell,
      profit,
      margin: buy.price_sell > 0 ? (profit / buy.price_sell) * 100 : 0,
    });
  }
  return routes.sort((a, b) => b.profit - a.profit);
}
