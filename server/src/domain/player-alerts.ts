import type { DbContext } from "../db/helpers";
import { unprocessable } from "../errors";
import type { PublicMember } from "./members";
import { createNotification, type NotificationSink } from "./notifications";

export const INCAPACITATION_MESSAGES = [
  "a temporairement cessé d'être fonctionnel.",
  "a rejoint le mobilier.",
  "a subi une défaillance mécanique de son squelette.",
  "vient d'être désossé.",
  "a été transformé en puzzle anatomique.",
  "a découvert les limites de son intégrité physique.",
  "présente quelques fuites organiques.",
  "a besoin de pièces de rechange.",
  "a été démonté sans son autorisation.",
  "a subi une défaillance critique de son organisme.",
  "a atteint le stade de décoration d'intérieur.",
  "attend patiemment son service après-vente.",
  "a subi une réduction drastique de sa mobilité.",
  "a transformé son armure en cercueil provisoire.",
  "a quitté le combat sans quitter la pièce.",
  "vient d'ajouter une mission secondaire au groupe.",
  "a perdu contre quelques lignes de code.",
  "a amélioré le ratio éliminations/morts d'un PNJ.",
] as const;

export const DEATH_MESSAGES = [
  "a désormais besoin d'un nouveau corps.",
  "a été rappelé chez son fournisseur de clones.",
  "a laissé son équipement en libre-service.",
  "a épuisé toutes ses options de réparation.",
  "a procédé au renouvellement intégral de son organisme.",
  "a quitté la file d'attente des secours pour celle de la régénération.",
] as const;

export const RECEIPT_TTL_MS = 180_000;

const ALERTS = {
  incapacitation: {
    messages: INCAPACITATION_MESSAGES,
    category: "member_incapacitated",
    badge: "Incapacité",
    icon: "briefcase-medical",
    sound: "incapacitated",
  },
  death: {
    messages: DEATH_MESSAGES,
    category: "member_dead",
    badge: "Mort",
    icon: "ghost",
    sound: "dead",
  },
} as const;

// WS and HTTP share receipts, including after a Durable Object wakes up.
export function reportPlayerAlert(
  db: DbContext, member: PublicMember, kind: keyof typeof ALERTS,
  body: Record<string, unknown>, notify: NotificationSink
): void {
  const { request_id, occurred_at, telemetry } = body;
  const now = Date.now();
  const time = typeof occurred_at === "string" ? Date.parse(occurred_at) : NaN;
  if (typeof request_id !== "string" || !/^[a-zA-Z0-9_-]{1,64}$/.test(request_id) ||
      typeof telemetry !== "boolean" || !Number.isFinite(time) || time > now + 5000 || now - time > 15_000) {
    throw unprocessable("Signalement invalide ou expiré.");
  }
  // Only the incapacity HUD hint is repeated by the game two minutes later.
  const cooldown = kind === "incapacitation" && !telemetry ? 180_000 : 3_000;
  const accepted = db.transaction(() => {
    const duplicate = db.one(
      `SELECT 1 FROM player_alert_receipts
       WHERE member_id = ? AND kind = ? AND (request_id = ? OR received_at > ?) LIMIT 1`,
      member.id, kind, request_id, now - cooldown
    );
    if (duplicate) return false;
    db.run("INSERT INTO player_alert_receipts (member_id, kind, request_id, received_at) VALUES (?, ?, ?, ?)",
      member.id, kind, request_id, now);
    return true;
  });
  if (!accepted) return;

  const { messages, category, badge, icon, sound } = ALERTS[kind];
  const phrase = messages[Math.floor(Math.random() * messages.length)];
  notify({ exceptMemberId: member.id }, createNotification({
    category,
    badge,
    title: "",
    body: `${member.handle} ${phrase}`,
    color: "#ff5d6c",
    sound,
    icon,
  }));
}
