import { useEffect, useRef, type MouseEvent } from 'react';
import { NavLink, Outlet, useLocation, useNavigate } from 'react-router-dom';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { useAuth } from '../context/AuthContext';

const isTauri = '__TAURI_INTERNALS__' in window;

const NAV = [
  { to: '/hangar', label: 'Mon hangar', ico: '⌂' },
  { to: '/', label: 'Tableau de bord', ico: '◈', end: true },
  { to: '/members', label: 'Membres', ico: '◉' },
  { to: '/fleet', label: 'Flotte', ico: '▲' },
  { to: '/operations', label: 'Opérations', ico: '✦' },
  { to: '/planning', label: 'Planning', ico: '▦' },
  { to: '/tricount', label: 'Tricount', ico: '¤' },
  { to: '/refinery', label: 'Fonderie', ico: '⚒' },
  { to: '/economy', label: 'Économie', ico: '⇄' },
  { to: '/stock', label: 'Stockage', ico: '▤' },
  { to: '/news', label: 'News', ico: '✧' },
  { to: '/salvage', label: 'Salvage', ico: '♻' },
  { to: '/blueprints', label: 'Blueprints', ico: '⌬' },
  { to: '/settings', label: 'Paramètres', ico: '⚙' },
];

export default function Layout() {
  const { user, connected, signOut } = useAuth();
  const navigate = useNavigate();
  const location = useLocation();

  useEffect(() => {
    if (!isTauri) return;
    const win = getCurrentWindow();
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'F11') return;
      event.preventDefault();
      win.isFullscreen().then((fullscreen) => win.setFullscreen(!fullscreen)).catch(() => {});
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  const onLogout = async () => {
    await signOut();
    navigate('/');
  };

  // Effet dock macOS : magnification des icônes selon la distance au curseur
  const itemRefs = useRef<(HTMLAnchorElement | null)[]>([]);
  const onDockMove = (e: MouseEvent) => {
    const x = e.clientX;
    itemRefs.current.forEach((el) => {
      if (!el) return;
      const r = el.getBoundingClientRect();
      const d = Math.abs(x - (r.left + r.width / 2));
      const scale = Math.max(1, 1.65 - d / 85);
      el.style.transform = `translateY(${-7 * (scale - 1)}px) scale(${scale})`;
    });
  };
  const onDockLeave = () => {
    itemRefs.current.forEach((el) => {
      if (el) el.style.transform = '';
    });
  };

  return (
    <div className="app-shell">
      <main className="content" key={location.pathname}>
        <Outlet />
      </main>
      <nav className="dock" onMouseMove={onDockMove} onMouseLeave={onDockLeave}>
        <div className="dock-items">
          {NAV.map((item, i) => (
            <NavLink
              key={item.to}
              to={item.to}
              end={item.end}
              ref={(el) => {
                itemRefs.current[i] = el;
              }}
              className={({ isActive }) => `dock-item${isActive ? ' active' : ''}`}
              title={item.label}
            >
              <span className="dock-ico">{item.ico}</span>
              <span className="dock-label">{item.label}</span>
            </NavLink>
          ))}
        </div>
        <div className="dock-user">
          {user && (
            <span className="dock-me" title={connected ? `Connecté : ${user.handle}` : 'Mode local'}>
              {user.display_name}
            </span>
          )}
          {user && (
            <button className="dock-logout" onClick={onLogout} title={connected ? 'Déconnexion' : 'Revenir à la connexion'}>
              ⏻
            </button>
          )}
        </div>
      </nav>
    </div>
  );
}
