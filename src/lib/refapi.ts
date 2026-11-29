// Catalogue de raffinage (fonderie) via api.star-citizen.wiki :
// commodities kind=mineable ayant une refined_version (minerai -> matériau raffiné)
import { tr } from './i18n';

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

export interface Refinable {
  oreName: string;
  oreUuid: string;
  refinedName: string;
  refinedUuid: string;
  tier: string;
}

export async function listRefinables(): Promise<Refinable[]> {
  const j = await get('/commodities?filter%5Bkind%5D=mineable&page%5Bsize%5D=100');
  return (j?.data || [])
    .filter((c: any) => c.refined_version)
    .map((c: any) => ({
      oreName: tr(c.name),
      oreUuid: c.uuid,
      refinedName: tr(c.refined_version.name),
      refinedUuid: c.refined_version.uuid,
      tier: c.tier ?? '—',
    }))
    .sort((a: Refinable, b: Refinable) => a.oreName.localeCompare(b.oreName));
}
