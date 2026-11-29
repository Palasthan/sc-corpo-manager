// Client HTTP vers le backend Google Apps Script.
// Toutes les requêtes passent en POST avec body JSON envoyé en text/plain
// (évite le preflight CORS ; Apps Script ne gère pas OPTIONS).

import type { Member } from './types';
import { parseServerTiming, recordMetric, type ServerTiming } from './performanceMetrics';

export class ApiError extends Error {
  readonly code?: string;

  constructor(message: string, code?: string) {
    super(message);
    this.code = code;
  }
}

export interface BlueprintImportPayload {
  version: 2;
  blueprints: { name: string; category: string }[];
}

interface BlueprintImportResult {
  player: string;
  added: number;
  existing: number;
}

const ENV_BASE = (import.meta.env.VITE_APPS_SCRIPT_URL as string | undefined)?.trim();
// Seule la configuration du serveur est stockée dans le navigateur.
let BASE = (localStorage.getItem('cm_appscript_url') || ENV_BASE || '').trim();

export function getBaseUrl(): string {
  return BASE;
}

export function setBaseUrl(url: string): void {
  const override = url.trim();
  if (BASE !== (override || ENV_BASE || '')) sessionVersion++;
  BASE = override || ENV_BASE || '';
  if (override) localStorage.setItem('cm_appscript_url', override);
  else localStorage.removeItem('cm_appscript_url');
}

export function backendConfigured(): boolean {
  return Boolean(BASE && !BASE.includes('xxxxx'));
}

export async function probeBackend(url: string): Promise<number> {
  let response: Response;
  try {
    response = await fetch(url, {
      method: 'POST',
      headers: { 'Content-Type': 'text/plain' },
      body: JSON.stringify({ action: 'ping' }),
      signal: AbortSignal.timeout(15000),
    });
  } catch {
    throw new ApiError('Impossible de joindre Apps Script. Vérifie l’URL /exec et l’accès du déploiement.');
  }
  if (!response.ok) throw new ApiError(`Apps Script a renvoyé HTTP ${response.status}.`);
  const result = await response.json().catch(() => null);
  if (result?.code === 'invalid_token') {
    throw new ApiError('Cette URL utilise encore le script OrgaBlueprint seul. Publie les scripts communs dans une nouvelle version du déploiement, ou utilise l’URL /exec de la version déjà publiée.');
  }
  if (result?.ok !== true || result.app !== 'Corpo Manager API' || typeof result.version !== 'number' || result.version < 3) {
    throw new ApiError('La connexion par jeton exige Corpo Manager API v3. Vérifie la version de ton déploiement /exec.');
  }
  return result.version;
}

let token = '';
let sessionVersion = 0;
localStorage.removeItem('cm_token');

export function setToken(t: string): void {
  if (token !== t) sessionVersion++;
  token = t;
}

export function getSessionVersion(): number {
  return sessionVersion;
}

async function call(payload: Record<string, unknown>): Promise<any> {
  if (!BASE) {
    throw new ApiError('Renseigne l’URL du déploiement Apps Script dans les paramètres.');
  }
  const started = performance.now();
  let server: ServerTiming | undefined;
  let ok = false;
  try {
    const res = await fetch(BASE, {
      method: 'POST',
      headers: { 'Content-Type': 'text/plain' },
      body: JSON.stringify({ ...payload, metrics: true }),
      signal: AbortSignal.timeout(30000),
    });
    const json = await res.json().catch(() => null);
    server = parseServerTiming(json?.metrics);
    if (!res.ok || json?.ok !== true) {
      if (json?.code === 'invalid_token' && token && payload.token === token) {
        setToken('');
        window.dispatchEvent(new Event('corpo-token-rejected'));
      }
      if (json?.error === 'Non authentifié' && !json.code) {
        throw new ApiError('Le déploiement utilise encore l’ancienne connexion. Publie la version avec jetons (API v3).');
      }
      throw new ApiError(json?.error || json?.message || `Requête échouée (HTTP ${res.status})`, json?.code);
    }
    ok = true;
    return json;
  } finally {
    recordMetric({ kind: 'request', label: String(payload.action ?? 'autre'), ms: performance.now() - started, ok, server }, started);
  }
}

export const api = {
  me: (candidate = token): Promise<{ member: Member }> => call({ action: 'me', token: candidate }),
  listBlueprints: () => call({ action: 'blueprints_list', token }),
  importBlueprints: (payload: BlueprintImportPayload): Promise<BlueprintImportResult> =>
    call({ ...payload, action: 'blueprints_import', token }),
  list: (table: string) => call({ action: 'list', table, token }),
  listMany: (tables: readonly string[]) => call({ action: 'list_many', tables, token }),
  depositStock: (requestId: string, data: object) => call({ action: 'stock_deposit', requestId, data, token }),
  upsert: (table: string, id: string | null, data: object, createOnly = false) =>
    call({ action: 'upsert', table, id, data, token, createOnly }),
  del: (table: string, id: string) => call({ action: 'del', table, id, token }),
};
