import { sha256Hex, timingSafeEqualSecret } from "./crypto";
import type { DbContext } from "./db/helpers";
import { cleanText } from "./domain/text";
import { forbidden, unauthorized } from "./errors";

export const MEMBER_TOKEN_FORMAT = /^[a-zA-Z0-9_-]{32,128}$/;
export const MEMBER_HASH_FORMAT = /^sha256:[a-f0-9]{64}$/;

export function memberTokenHash(token: string): string {
  return "sha256:" + sha256Hex(token);
}

export function extractBearerToken(header: string | undefined): string | null {
  if (!header) return null;
  const match = header.match(/^Bearer\s+(\S+)$/i);
  return match ? match[1] : null;
}

export function authenticateMemberHandle(db: DbContext, authHeader: string | undefined): string {
  const token = extractBearerToken(authHeader);
  if (!token || !MEMBER_TOKEN_FORMAT.test(token)) {
    throw unauthorized();
  }
  const hash = memberTokenHash(token);
  const row = db.one<{ handle: string }>(
    "SELECT handle FROM member_tokens WHERE token_hash = ? AND revoked_at IS NULL",
    hash
  );
  if (!row || typeof row.handle !== "string" || !row.handle.trim()) {
    throw unauthorized();
  }
  return cleanText(row.handle, 100, true);
}

export function requireAdmin(authHeader: string | undefined, expectedKey: string | undefined): void {
  if (!expectedKey || !expectedKey.trim()) {
    throw forbidden("Clé d’administration non configurée.");
  }
  const token = extractBearerToken(authHeader);
  if (!token || !timingSafeEqualSecret(token, expectedKey)) {
    throw forbidden("Accès administrateur refusé.");
  }
}
