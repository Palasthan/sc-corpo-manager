// Recherche de vaisseaux Star Citizen via api.star-citizen.wiki (images + specs)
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

export interface VehicleInfo {
  found: boolean;
  name: string;
  manufacturer: string;
  size: string;
  crew: string;
  cargo: string;
  msrp: string;
  image: string | null;
  webUrl: string | null;
  pledgeUrl: string | null;
}

// Normalise un champ de l'API en string sûre (certains champs sont des objets localisés)
function asStr(v: any): string {
  if (v == null) return '—';
  if (typeof v === 'string') return v;
  if (typeof v === 'number') return String(v);
  if (typeof v === 'object') {
    const loc = v.fr_FR ?? v.en_EN ?? v.label ?? v.name;
    return loc != null ? String(loc) : '—';
  }
  return '—';
}

export async function listVehicleNames(): Promise<string[]> {
  try {
    const j1 = await get('/vehicles?page%5Bnumber%5D=1&page%5Bsize%5D=100');
    const last: number = j1?.meta?.last_page ?? 1;
    const names: string[] = (j1?.data || []).map((v: any) => v.name);
    await Promise.all(
      Array.from({ length: Math.max(0, last - 1) }, (_, i) => i + 2).map(async (p) => {
        const j = await get(`/vehicles?page%5Bnumber%5D=${p}&page%5Bsize%5D=100`);
        names.push(...(j?.data || []).map((v: any) => v.name));
      }),
    );
    return [...new Set(names)].sort();
  } catch {
    return [];
  }
}

export async function findVehicle(name: string): Promise<VehicleInfo> {
  const q = name.trim();
  const notFound: VehicleInfo = {
    found: false, name: q, manufacturer: '', size: '', crew: '', cargo: '', msrp: '', image: null, webUrl: null, pledgeUrl: null,
  };
  try {
    const s = await get(`/search?filter%5Bquery%5D=${encodeURIComponent(q)}`);
    const group = (s?.data || []).find((g: any) => g.type === 'vehicles');
    const hit = group?.results?.[0];
    if (!hit?.api_url) return notFound;
    const path = new URL(hit.api_url).pathname.replace(/^\/api/, '');
    const v = (await get(path))?.data;
    if (!v) return notFound;
    return {
      found: true,
      name: v.name ?? q,
      manufacturer: asStr(v.manufacturer?.name),
      size: asStr(v.size) !== '—' ? asStr(v.size) : asStr(v.size_class),
      crew: v.crew != null ? String(v.crew) : '—',
      cargo: v.cargo_capacity != null ? `${v.cargo_capacity} SCU` : '—',
      msrp: v.msrp != null ? `$${Number(v.msrp).toLocaleString('en-US')}` : '—',
      image: v.images?.[0]?.thumbnail_url ?? null,
      webUrl: v.web_url ?? null,
      pledgeUrl: v.pledge_url ?? null,
    };
  } catch {
    return notFound;
  }
}
