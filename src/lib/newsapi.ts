// Comm-Links / News Star Citizen via api.star-citizen.wiki (scraping officiel RSI)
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

export interface NewsItem {
  id: number;
  title: string;
  channel: string;
  created_at_human: string;
}

export interface NewsDetail extends NewsItem {
  rsi_url: string;
  category: string;
  text: string; // fr_FR si dispo, sinon en_EN
}

export async function listNews(page = 1, size = 30, channel?: string): Promise<{ items: NewsItem[]; total: number }> {
  const ch = channel ? `&filter%5Bchannel%5D=${encodeURIComponent(channel)}` : '';
  const j = await get(`/comm-links?page%5Bnumber%5D=${page}&page%5Bsize%5D=${size}${ch}`);
  const items: NewsItem[] = (j?.data || []).map((c: any) => ({
    id: c.id,
    title: c.title,
    channel: c.channel ?? '—',
    created_at_human: c.created_at_human ?? c.created_at,
  }));
  return { items, total: j?.meta?.total ?? items.length };
}

export async function listChannels(): Promise<string[]> {
  const j = await get('/comm-links?page%5Bsize%5D=200');
  const s = new Set<string>();
  for (const c of j?.data || []) {
    if (c.channel) s.add(String(c.channel));
  }
  return [...s].sort();
}

export async function getNews(id: number): Promise<NewsDetail | null> {
  try {
    const c = (await get(`/comm-links/${id}`))?.data;
    if (!c) return null;
    const tr = c.translations || {};
    const text = tr.fr_FR ?? tr.en_EN ?? '';
    return {
      id: c.id,
      title: c.title,
      rsi_url: c.rsi_url,
      channel: c.channel ?? '—',
      category: c.category ?? '—',
      created_at_human: c.created_at_human ?? c.created_at,
      text,
    };
  } catch {
    return null;
  }
}
