import { Component, type ReactNode } from 'react';
import { BrowserRouter, Navigate, Route, Routes } from 'react-router-dom';
import { AuthProvider, useAuth } from './context/AuthContext';
import Starfield from './components/Starfield';

// Attrape les erreurs de rendu pour éviter l'écran noir
class ErrorBoundary extends Component<{ children: ReactNode }, { error: string | null }> {
  state = { error: null as string | null };
  static getDerivedStateFromError(error: Error) {
    return { error: error.message };
  }
  render() {
    if (this.state.error) {
      return (
        <div className="login-wrap">
          <div className="login-card">
            <h2>Une erreur est survenue</h2>
            <p className="alert">{this.state.error}</p>
            <button className="btn btn-primary" onClick={() => window.location.reload()}>
              Recharger
            </button>
          </div>
        </div>
      );
    }
    return this.props.children;
  }
}
import Layout from './components/Layout';
import Login from './components/Login';
import Dashboard from './pages/Dashboard';
import Members from './pages/Members';
import Fleet from './pages/Fleet';
import Operations from './pages/Operations';
import Blueprints from './pages/Blueprints';
import Planning from './pages/Planning';
import Tricount from './pages/Tricount';
import Refinery from './pages/Refinery';
import Hangar from './pages/Hangar';
import Economy from './pages/Economy';
import Stock from './pages/Stock';
import News from './pages/News';
import Salvage from './pages/Salvage';
import Settings from './pages/Settings';

function PrivateRoutes() {
  const { loading, user } = useAuth();

  if (loading) {
    return (
      <div className="login-wrap">
        <p className="muted">Chargement…</p>
      </div>
    );
  }

  if (!user) {
    return <Login />;
  }

  return (
    <Routes>
      <Route element={<Layout />}>
        <Route path="/" element={<Dashboard />} />
        <Route path="/members" element={<Members />} />
        <Route path="/fleet" element={<Fleet />} />
        <Route path="/operations" element={<Operations />} />
        <Route path="/blueprints" element={<Blueprints />} />
        <Route path="/planning" element={<Planning />} />
        <Route path="/tricount" element={<Tricount />} />
        <Route path="/refinery" element={<Refinery />} />
        <Route path="/hangar" element={<Hangar />} />
        <Route path="/economy" element={<Economy />} />
        <Route path="/stock" element={<Stock />} />
        <Route path="/news" element={<News />} />
        <Route path="/salvage" element={<Salvage />} />
        <Route path="/settings" element={<Settings />} />
        <Route path="/admin" element={<Navigate to="/settings" replace />} />
        <Route path="*" element={<Navigate to="/" replace />} />
      </Route>
    </Routes>
  );
}

export default function App() {
  return (
    <>
      <Starfield />
      <AuthProvider>
      <BrowserRouter>
        <Routes>
          <Route
            path="/*"
            element={
              <ErrorBoundary>
                <PrivateRoutes />
              </ErrorBoundary>
            }
          />
        </Routes>
      </BrowserRouter>
      </AuthProvider>
    </>
  );
}
