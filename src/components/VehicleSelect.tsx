import { useEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';

const API = 'https://api.star-citizen.wiki/api';

interface VehicleHit {
  name: string;
  api_url: string;
}

interface Pos {
  top: number;
  left: number;
  width: number;
}

// Menu déroulant de vaisseaux, rendu via portal (document.body) en fixed :
// comme ça il passe au-dessus de tout, même des cartes en backdrop-filter.
export default function VehicleSelect({
  value,
  onChange,
  onPick,
}: {
  value: string;
  onChange: (name: string) => void;
  onPick?: (name: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const [all, setAll] = useState<VehicleHit[]>([]);
  const [err, setErr] = useState<string | null>(null);
  const [pos, setPos] = useState<Pos | null>(null);
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    let alive = true;
    (async () => {
      try {
        // page 1 pour lire last_page (per_page est clampé à 50), puis toutes les pages
        const r1 = await fetch(`${API}/vehicles?page%5Bnumber%5D=1&page%5Bsize%5D=100`);
        if (!r1.ok) throw new Error(`HTTP ${r1.status}`);
        const j1 = await r1.json();
        const lastPage: number = j1?.meta?.last_page ?? 1;
        const rest = await Promise.all(
          Array.from({ length: Math.max(0, lastPage - 1) }, (_, i) =>
            fetch(`${API}/vehicles?page%5Bnumber%5D=${i + 2}&page%5Bsize%5D=100`).then((r) => r.json()),
          ),
        );
        if (!alive) return;
        const data = [...(j1.data || []), ...rest.flatMap((j) => j.data || [])];
        setAll(data.map((v: any) => ({ name: v.name, api_url: v.link })));
      } catch (e) {
        if (alive) setErr(e instanceof Error ? e.message : String(e));
      }
    })();
    return () => {
      alive = false;
    };
  }, []);

  const updatePos = () => {
    const el = inputRef.current;
    if (!el) return;
    const r = el.getBoundingClientRect();
    setPos({ top: r.bottom + 4, left: r.left, width: r.width });
  };

  useEffect(() => {
    if (!open) return;
    updatePos();
    window.addEventListener('resize', updatePos);
    window.addEventListener('scroll', updatePos, true);
    return () => {
      window.removeEventListener('resize', updatePos);
      window.removeEventListener('scroll', updatePos, true);
    };
  }, [open]);

  const results = useMemo(() => {
    const q = value.trim().toLowerCase();
    const list = q ? all.filter((v) => v.name.toLowerCase().includes(q)) : all;
    return list.slice(0, 12);
  }, [all, value]);

  return (
    <div className="veh-select">
      <input
        ref={inputRef}
        required
        placeholder="Modèle (ex : Drake Cutlass Black)…"
        value={value}
        onChange={(e) => {
          onChange(e.target.value);
          setOpen(true);
        }}
        onFocus={() => setOpen(true)}
        onBlur={() => window.setTimeout(() => setOpen(false), 150)}
      />
      {open &&
        pos &&
        createPortal(
          <ul
            className="veh-dropdown-fixed"
            style={{ top: pos.top, left: pos.left, width: pos.width }}
          >
            {err && (
              <li className="alert" style={{ margin: 4 }}>
                Erreur API : {err}
              </li>
            )}
            {!err && all.length === 0 && <li className="muted">Chargement des vaisseaux…</li>}
            {!err && all.length > 0 && results.length === 0 && (
              <li className="muted">Aucun vaisseau pour « {value} » — saisie libre.</li>
            )}
            {results.map((r) => (
              <li
                key={r.api_url}
                onMouseDown={(e) => {
                  e.preventDefault();
                  onChange(r.name);
                  onPick?.(r.name);
                  setOpen(false);
                }}
              >
                {r.name}
              </li>
            ))}
            {!err && all.length > 0 && (
              <li className="muted" style={{ cursor: 'default', fontSize: 11 }}>
                {all.length} vaisseaux chargés — {results.length} affiché(s)
              </li>
            )}
          </ul>,
          document.body,
        )}
    </div>
  );
}
