// Client pour l'API publique https://api.star-citizen.wiki (CORS ouvert : access-control-allow-origin: *)
// - liste paginée des blueprints
// - blueprint : recette de craft (output + ingrédients + quantités + temps)
// - items : image, tags (Caves, Lunar…)
// - commodities (minerais) : lieux de minage avec probabilités et qualité

const API = 'https://api.star-citizen.wiki/api';
const cache = new Map<string, Promise<any>>();

async function get(path: string): Promise<any> {
  if (!cache.has(path)) {
    cache.set(
      path,
      fetch(API + path).then(async (res) => {
        if (!res.ok) throw new Error(`SC Wiki HTTP ${res.status}`);
        return res.json();
      }),
    );
  }
  return cache.get(path)!;
}

interface MiningLocation {
  name: string;
  system: string;
  type: string;
  relative_probability_percent?: number;
  quality_min?: number;
  quality_max?: number;
}

interface IngredientInfo {
  name: string;
  quantity: number | null;
  quantity_scu: number | null;
  image: string | null;
  tags: string[];
  methods: string[];
  locations: MiningLocation[];
}

interface UnlockMission {
  title: string;
  reward_scope: string | null;
  chance: number | null;
  web_url: string | null;
}

export interface CraftInfo {
  found: boolean;
  outputName: string;
  image: string | null;
  craftTime: string | null;
  webUrl: string | null;
  isAvailableByDefault: boolean;
  unlockingMissions: UnlockMission[];
  ingredients: IngredientInfo[];
}

export interface BlueprintListItem {
  uuid: string;
  output_name: string;
  output_type_label: string | null;
  craft_time_label: string | null;
  ingredient_count: number;
}

interface BlueprintPage {
  items: BlueprintListItem[];
  total: number;
}

export function normName(s: string): string {
  return s.toLowerCase().replace(/["'«»]/g, '').replace(/\s+/g, ' ').trim();
}

export async function listBlueprints(page = 1, size = 100): Promise<BlueprintPage> {
  const j = await get(`/blueprints?page[number]=${page}&page[size]=${size}`);
  const items: BlueprintListItem[] = (j?.data || []).map((b: any) => ({
    uuid: b.uuid,
    output_name: b.output_name,
    output_type_label: b.output?.type_label ?? b.output?.sub_type ?? null,
    craft_time_label: b.craft_time_label ?? null,
    ingredient_count: b.ingredient_count ?? (b.ingredients || []).length,
  }));
  return {
    items,
    total: j?.meta?.total ?? items.length,
  };
}

async function searchImage(name: string): Promise<string | null> {
  try {
    const s = await get(`/search?filter%5Bquery%5D=${encodeURIComponent(name)}`);
    for (const g of s?.data ?? []) {
      const hit = (g.results || []).find((r: any) => String(r.api_url || '').includes('/items/'));
      if (hit?.api_url) {
        const path = new URL(hit.api_url).pathname.replace(/^\/api/, '');
        const it = await get(path);
        const url = it?.data?.images?.[0]?.thumbnail_url;
        if (url) return url;
      }
    }
  } catch {
    /* image optionnelle */
  }
  return null;
}

async function buildCraftInfo(bpIn: any): Promise<CraftInfo> {
  // recharge le blueprint complet avec les missions de déblocage
  let bp = bpIn;
  try {
    const full = (await get(`/blueprints/${bpIn.uuid}?include=unlocking_missions`))?.data;
    if (full) bp = full;
  } catch {
    /* garde la version sans include */
  }

  let image: string | null = null;
  try {
    const out = await get(`/items/${bp.output_item_uuid}`);
    image = out?.data?.images?.[0]?.thumbnail_url ?? null;
  } catch {
    /* image optionnelle */
  }

  const ingredients: IngredientInfo[] = await Promise.all(
    (bp.ingredients || []).map(async (ing: any): Promise<IngredientInfo> => {
      const base: IngredientInfo = {
        name: ing.name,
        quantity: ing.quantity ?? null,
        quantity_scu: ing.quantity_scu ?? null,
        image: null,
        tags: [],
        methods: [],
        locations: [],
      };
      try {
        if (ing.kind === 'item' && ing.item_uuid) {
          const it = (await get(`/items/${ing.item_uuid}`))?.data;
          base.image = it?.images?.[0]?.thumbnail_url ?? null;
          base.tags = (it?.entity_tag_map || []).map((t: any) => t.name);
        } else if (ing.link) {
          const path = new URL(ing.link).pathname.replace(/^\/api/, '');
          const c = (await get(path))?.data;
          if (c) {
            base.methods = c.methods || [];
            base.locations = (c.locations || [])
              .slice()
              .sort(
                (a: MiningLocation, b: MiningLocation) =>
                  (b.relative_probability_percent ?? 0) - (a.relative_probability_percent ?? 0),
              );
            base.image = await searchImage(c.name);
          }
        }
      } catch {
        /* ingrédient partiel */
      }
      return base;
    }),
  );

  return {
    found: true,
    outputName: bp.output_name,
    image,
    craftTime: bp.craft_time_label ?? null,
    webUrl: bp.web_url ?? null,
    isAvailableByDefault: !!bp.is_available_by_default,
    unlockingMissions: (bp.unlocking_missions || []).map((m: any) => ({
      title: m.title ?? m.debug_name ?? 'Mission',
      reward_scope: m.reward_scope ?? null,
      chance: m.chance ?? null,
      web_url: m.web_url ?? null,
    })),
    ingredients,
  };
}

const NOT_FOUND = (name: string): CraftInfo => ({
  found: false,
  outputName: name,
  image: null,
  craftTime: null,
  webUrl: null,
  isAvailableByDefault: false,
  unlockingMissions: [],
  ingredients: [],
});

export async function findCraft(recette: string): Promise<CraftInfo> {
  const q = recette.trim();
  let bp: any = null;

  // 1. filtre direct : correspondance exacte normalisée uniquement
  try {
    const r = await get(`/blueprints?filter%5Boutput_name%5D=${encodeURIComponent(q)}&page[size]=10`);
    bp = (r?.data || []).find((b: any) => normName(b.output_name) === normName(q)) ?? null;
  } catch {
    /* essaie le search */
  }
  // 2. search full-text + correspondance exacte normalisée
  if (!bp) {
    try {
      const s = await get(`/search?filter%5Bquery%5D=${encodeURIComponent(q)}`);
      const bpGroup = (s?.data || []).find((g: any) => g.type === 'blueprints');
      const hit = (bpGroup?.results || []).find((r: any) => normName(r.name) === normName(q));
      if (hit?.api_url) {
        const path = new URL(hit.api_url).pathname.replace(/^\/api/, '');
        bp = (await get(path))?.data ?? null;
      }
    } catch {
      /* pas de blueprint */
    }
  }

  return bp ? buildCraftInfo(bp) : NOT_FOUND(q);
}

export async function findCraftByUuid(uuid: string): Promise<CraftInfo> {
  try {
    const bp = (await get(`/blueprints/${uuid}`))?.data;
    return bp ? buildCraftInfo(bp) : NOT_FOUND(uuid);
  } catch {
    return NOT_FOUND(uuid);
  }
}
