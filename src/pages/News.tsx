import { Skeleton } from '../components/LoadingPlaceholder';
import { useCallback, useEffect, useMemo, useState } from 'react';
import { getNews, listChannels, listNews, type NewsDetail, type NewsItem } from '../lib/newsapi';
import { openUrl } from '@tauri-apps/plugin-opener';

const isTauri = '__TAURI_INTERNALS__' in window;

export default function News() {
  const [items, setItems] = useState<NewsItem[]>([]);
  const [channels, setChannels] = useState<string[]>([]);
  const [channel, setChannel] = useState('');
  const [query, setQuery] = useState('');
  const [page, setPage] = useState(1);
  const [total, setTotal] = useState(0);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [selected, setSelected] = useState<NewsDetail | null>(null);
  const [selLoading, setSelLoading] = useState(false);

  const load = useCallback(async (p: number, ch: string) => {
    setLoading(true);
    setError(null);
    try {
      const r = await listNews(p, 30, ch || undefined);
      setItems(r.items);
      setTotal(r.total);
      setPage(p);
    } catch (e) {
      setError(e instanceof Error ? e.message : 'Erreur API');
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    load(1, channel);
  }, [channel, load]);

  useEffect(() => {
    listChannels().then(setChannels).catch(() => {});
  }, []);

  const openDetail = async (item: NewsItem) => {
    setSelLoading(true);
    setSelected(null);
    try {
      const d = await getNews(item.id);
      setSelected(d);
    } catch {
      setSelected(null);
    } finally {
      setSelLoading(false);
    }
  };

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return items;
    return items.filter((i) => i.title.toLowerCase().includes(q) || i.channel.toLowerCase().includes(q));
  }, [items, query]);

  return (
    <div className="page">
      <header className="page-header">
        <h1>News</h1>
        <p className="muted">Comm-Links et annonces officielles Star Citizen (via star-citizen.wiki).</p>
      </header>
      <div className="toolbar">
        <input placeholder="Rechercher un titre…" value={query} onChange={(e) => setQuery(e.target.value)} />
        <select value={channel} onChange={(e) => setChannel(e.target.value)}>
          <option value="">Tous les canaux</option>
          {channels.map((c) => (
            <option key={c}>{c}</option>
          ))}
        </select>
        <button className="btn btn-ghost btn-sm" onClick={() => load(page, channel)} disabled={loading}>
          Rafraîchir
        </button>
      </div>
      {error && <div className="alert">{error}</div>}
      <ul className="list" style={{ gap: 0 }}>
        {loading && items.length === 0 && [0, 1, 2, 3].map((index) => (
          <li className="list-row loading-news-row" key={index}>
            <Skeleton width="5rem" label={index === 0 ? 'Chargement des actualités' : undefined} />
            <Skeleton width={index % 2 ? '45%' : '62%'} />
            <Skeleton width="6rem" />
          </li>
        ))}
        {filtered.map((n) => (
          <li
            key={n.id}
            className="list-row clickable"
            style={{ justifyContent: 'flex-start', cursor: 'pointer' }}
            onClick={() => openDetail(n)}
          >
            <span className={`badge badge-planned`} style={{ flex: 'none' }}>{n.channel}</span>
            <span style={{ flex: 1 }}>{n.title}</span>
            <span className="muted" style={{ fontSize: 12 }}>{n.created_at_human}</span>
          </li>
        ))}
        {filtered.length === 0 && !loading && !error && <li className="muted">Aucune news.</li>}
      </ul>
      <div className="toolbar">
        <button className="btn btn-ghost btn-sm" onClick={() => load(Math.max(1, page - 1), channel)} disabled={page <= 1 || loading}>
          ‹ Précédent
        </button>
        <span className="muted">Page {page} — {total.toLocaleString('fr-FR')} comm-links au total</span>
        <button className="btn btn-ghost btn-sm" onClick={() => load(page + 1, channel)} disabled={loading || items.length < 30}>
          Suivant ›
        </button>
      </div>

      {(selected || selLoading) && (
        <div className="side-overlay" onClick={() => setSelected(null)}>
          <aside className="side-panel" onClick={(e) => e.stopPropagation()}>
            <div className="modal-head">
              <h2>{selected?.title ?? <Skeleton width="16ch" label="Chargement du titre" />}</h2>
              <button className="btn btn-ghost btn-sm" onClick={() => setSelected(null)}>Fermer</button>
            </div>
            {selLoading && <div className="loading-card-content"><Skeleton label="Chargement du texte" /><Skeleton width="85%" /><Skeleton width="68%" /></div>}
            {selected && (
              <>
                <p className="muted" style={{ fontSize: 13 }}>
                  {selected.channel} · {selected.category} · {selected.created_at_human}
                </p>
                <div className="news-text">
                  {selected.text.split(/\n+/).map((p, i) => (
                    <p key={i}>{p}</p>
                  ))}
                </div>
                <div className="toolbar" style={{ marginTop: 12 }}>
                  <button
                    className="btn btn-primary btn-sm"
                    onClick={() => (isTauri ? openUrl(selected.rsi_url) : window.open(selected.rsi_url, '_blank', 'noopener'))}
                  >
                    Ouvrir sur RSI
                  </button>
                </div>
              </>
            )}
          </aside>
        </div>
      )}
    </div>
  );
}
