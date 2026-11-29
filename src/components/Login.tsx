import { useState, type FormEvent } from 'react';
import { useAuth } from '../context/AuthContext';

export default function Login() {
  const { signIn, enterLocalMode, hasBackend, sessionError } = useAuth();
  const [token, setToken] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);

  const onSubmit = async (event: FormEvent) => {
    event.preventDefault();
    setError('');
    setBusy(true);
    try {
      await signIn(token);
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : 'Impossible de se connecter.');
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="login-wrap">
      <form className="login-card" onSubmit={onSubmit}>
        <h1>Corpo Manager</h1>
        {hasBackend ? (
          <>
            <label htmlFor="member-token">Jeton membre</label>
            <input id="member-token" type="password" autoComplete="off" spellCheck={false} required
              value={token} onChange={(event) => setToken(event.target.value)} disabled={busy} autoFocus />
            <button className="btn btn-primary" type="submit" disabled={busy || !token.trim()}>
              {busy ? 'Connexion…' : 'Se connecter'}
            </button>
          </>
        ) : <p className="muted">Configure l’URL Apps Script dans les paramètres pour te connecter.</p>}
        {(error || sessionError) && <p className="alert" role="alert">{error || sessionError}</p>}
        <button className="btn btn-ghost btn-sm" type="button" onClick={enterLocalMode} disabled={busy}>
          Continuer en mode local
        </button>
      </form>
    </div>
  );
}
