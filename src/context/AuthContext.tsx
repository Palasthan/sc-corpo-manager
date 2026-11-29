import { invoke } from '@tauri-apps/api/core';
import { createContext, useContext, useEffect, useState, type ReactNode } from 'react';
import { api, ApiError, backendConfigured, getBaseUrl, setToken } from '../lib/api';
import type { Member } from '../lib/types';

const LOCAL_USER = { id: 'u_skyse', handle: 'local', display_name: 'Mode local' };
const desktop = '__TAURI_INTERNALS__' in window;
const messageOf = (error: unknown) => error instanceof Error ? error.message : String(error);

interface AuthState {
  user: Pick<Member, 'id' | 'handle' | 'display_name'> | null;
  member: Member | null;
  loading: boolean;
  hasBackend: boolean;
  connected: boolean;
  sessionError: string;
  signIn: (token: string) => Promise<void>;
  signOut: () => void;
  enterLocalMode: () => void;
  refreshMember: () => Promise<void>;
}

const AuthContext = createContext<AuthState | undefined>(undefined);

export function AuthProvider({ children }: { children: ReactNode }) {
  const [hasBackend] = useState(backendConfigured);
  const [member, setMember] = useState<Member | null>(null);
  const [local, setLocal] = useState(false);
  const [loading, setLoading] = useState(true);
  const [sessionError, setSessionError] = useState('');

  useEffect(() => {
    let active = true;
    const endpoint = getBaseUrl();
    const restore = async () => {
      try {
        if (!desktop || !hasBackend) return;
        const saved = await invoke<string | null>('read_corpo_token', { endpoint });
        if (!saved || !active) return;
        const result = await api.me(saved);
        if (!active) return;
        if (!result.member?.id) throw new Error('La réponse du déploiement ne contient aucun profil membre.');
        setToken(saved);
        setMember(result.member);
      } catch (error) {
        if (!active) return;
        setSessionError(messageOf(error));
        if (error instanceof ApiError && error.code === 'invalid_token') {
          await invoke('forget_corpo_token', { endpoint }).catch(() => {});
        }
      } finally {
        if (active) setLoading(false);
      }
    };
    void restore();
    return () => { active = false; };
  }, [hasBackend]);

  const signIn = async (input: string) => {
    const token = input.trim();
    if (!/^[a-zA-Z0-9_-]{32,128}$/.test(token)) throw new Error('Vérifie le format de ton jeton membre.');
    if (!hasBackend) throw new Error('Configure d’abord l’URL du déploiement Apps Script.');
    const { member } = await api.me(token);
    if (!member?.id) throw new Error('La réponse du déploiement ne contient aucun profil membre.');
    if (desktop) {
      try {
        await invoke('remember_corpo_token', { endpoint: getBaseUrl(), token });
      } catch (error) {
        throw new Error('Connexion vérifiée, mais impossible de mémoriser le jeton sur ce poste : ' + messageOf(error));
      }
    }
    setToken(token);
    setMember(member);
    setLocal(false);
    setSessionError('');
  };

  useEffect(() => {
    const rejected = () => {
      setMember(null);
      setSessionError('Ton jeton a été refusé. Saisis un jeton membre valide.');
      if (desktop) {
        setLoading(true);
        void invoke('forget_corpo_token', { endpoint: getBaseUrl() }).catch(() => {}).finally(() => setLoading(false));
      }
    };
    window.addEventListener('corpo-token-rejected', rejected);
    return () => window.removeEventListener('corpo-token-rejected', rejected);
  }, []);

  const signOut = () => {
    setToken('');
    setMember(null);
    setLocal(false);
    setSessionError('');
    if (desktop && hasBackend && member) {
      setLoading(true);
      void invoke('forget_corpo_token', { endpoint: getBaseUrl() }).catch((error) => {
        setSessionError('Impossible d’effacer le jeton mémorisé : ' + messageOf(error));
      }).finally(() => setLoading(false));
    }
  };

  const enterLocalMode = () => {
    setToken('');
    setMember(null);
    setLocal(true);
  };

  const refreshMember = async () => {
    if (member) setMember((await api.me()).member);
  };

  return (
    <AuthContext.Provider value={{
      user: member ?? (local ? LOCAL_USER : null), member, loading, hasBackend,
      connected: Boolean(member), sessionError, signIn, signOut, enterLocalMode, refreshMember,
    }}>
      {children}
    </AuthContext.Provider>
  );
}

export function useAuth(): AuthState {
  const context = useContext(AuthContext);
  if (!context) throw new Error('useAuth must be used within AuthProvider');
  return context;
}
