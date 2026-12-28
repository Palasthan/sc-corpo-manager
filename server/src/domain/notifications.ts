import { unprocessable } from "../errors";
import { cleanText } from "./text";

export interface NotificationTypeDef {
  id: string;
  label: string;
  description: string;
  default_enabled: boolean;
}

export const NOTIFICATION_TYPES: readonly NotificationTypeDef[] = [
  {
    id: "planning_invite",
    label: "Invitations aux opérations",
    description: "Quand tu es invité dans une opération du planning.",
    default_enabled: true,
  },
  {
    id: "planning_message",
    label: "Messages du planning",
    description:
      "Quand un message est posté sur une opération où tu es Invité, Peut-être ou Confirmé.",
    default_enabled: true,
  },
  {
    id: "tricount_entry",
    label: "Tricount (dépenses et gains)",
    description: "Quand une dépense ou un gain est créé avec toi comme participant.",
    default_enabled: true,
  },
  {
    id: "tricount_settlement",
    label: "Tricount (règlements reçus)",
    description: "Quand un membre confirme avoir reçu ton règlement Tricount.",
    default_enabled: true,
  },
  {
    id: "blueprint_acquired",
    label: "Acquisition d’un blueprint",
    description: "Quand tu acquiers un nouveau blueprint détecté en jeu.",
    default_enabled: true,
  },
  {
    id: "blueprint_wishlist_unlocked",
    label: "Blueprints en wishlist",
    description: "Quand un membre de la corporation débloque un blueprint de ta wishlist.",
    default_enabled: true,
  },
  {
    id: "member_incapacitated",
    label: "Incapacité d’un membre",
    description: "Quand un autre membre est incapacité dans l’univers persistant.",
    default_enabled: true,
  },
  {
    id: "member_dead",
    label: "Mort d’un membre",
    description: "Quand un autre membre meurt dans l’univers persistant.",
    default_enabled: true,
  },
  {
    id: "announcement",
    label: "Annonces de la corporation",
    description: "Annonces générales envoyées par un modérateur ou un administrateur.",
    default_enabled: true,
  },
];

export const DEFAULT_NOTIFICATION_SOUND = "03-balise";

export const NOTIFICATION_SOUNDS = [
  "02-echo",
  "03-balise",
  "04-cascade",
  "05-pulsar",
  "06-aurore",
  "blueprint-acquired",
  "incapacitated",
  "dead",
] as const;

export interface NotificationEvent {
  type: "notification";
  check_for_update?: true;
  id: string;
  category: string;
  badge: string;
  title: string;
  body: string;
  color: string | null;
  sound: boolean;
  sound_name: string | null;
  icon: string | null;
  image_url: string | null;
  created_at: string;
}

export type NotificationTargets = "all" | string[] | { exceptMemberId: string };

export type NotificationSink = (targets: NotificationTargets, event: NotificationEvent) => number;

export type SyncResource =
  | "ships"
  | "operations"
  | "participants"
  | "operation_messages"
  | "expenses"
  | "refinery"
  | "stock"
  | "component_stock"
  | "salvage"
  | "reputations"
  | "blueprints"
  | "wishlist_bp";

export interface SyncInvalidation {
  resources: SyncResource[];
  actor_id?: string;
  operation_id?: string;
}

export type InvalidationSink = (event: SyncInvalidation) => void;

const HEX_COLOR = /^#[0-9a-fA-F]{6}$/;
const SOUND_NAME_PATTERN = /^[a-z0-9._-]{1,64}$/;

export function normalizeSoundName(raw: string): string | null {
  const cleaned = raw.trim().toLowerCase().replace(/\.wav$/i, "");
  if (!cleaned || !SOUND_NAME_PATTERN.test(cleaned)) {
    return null;
  }
  return cleaned;
}

export function truncateText(value: string, maxChars: number): string {
  const chars = [...value.trim()];
  if (chars.length <= maxChars) return chars.join("");
  return chars.slice(0, Math.max(1, maxChars - 1)).join("").trimEnd() + "…";
}

export function formatAuec(amount: number): string {
  const rounded = Math.max(0, Math.round(amount));
  return rounded.toString().replace(/\B(?=(\d{3})+(?!\d))/g, "\u202f") + "\u00a0aUEC";
}

export function formatOperationDateParis(iso: string | null): string {
  if (!iso) return "";
  const date = new Date(iso);
  if (!Number.isFinite(date.getTime())) return "";
  const parts = new Intl.DateTimeFormat("fr-FR", {
    timeZone: "Europe/Paris",
    day: "2-digit",
    month: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  }).formatToParts(date);
  const get = (t: string) => parts.find((p) => p.type === t)?.value ?? "";
  return `${get("day")}/${get("month")} à ${get("hour")}h${get("minute")}`;
}

export function normalizeImageUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed || trimmed.length > 512) return null;
  try {
    const parsed = new URL(trimmed);
    if (parsed.protocol !== "https:") return null;
    return parsed.toString();
  } catch {
    return null;
  }
}

export function createNotification(input: {
  category: string;
  badge: string;
  title: string;
  body: string;
  color?: string | null;
  sound?: boolean | string | null;
  sound_name?: string | null;
  icon?: string | null;
  image_url?: string | null;
}): NotificationEvent {
  let sound = true;
  let soundName: string | null = DEFAULT_NOTIFICATION_SOUND;

  if (input.sound === false) {
    sound = false;
    soundName = null;
  } else if (typeof input.sound === "string") {
    sound = true;
    soundName = normalizeSoundName(input.sound) ?? DEFAULT_NOTIFICATION_SOUND;
  } else if (typeof input.sound_name === "string") {
    sound = true;
    soundName = normalizeSoundName(input.sound_name) ?? DEFAULT_NOTIFICATION_SOUND;
  }

  return {
    type: "notification",
    id: "notif_" + crypto.randomUUID(),
    category: input.category,
    badge: truncateText(input.badge, 48),
    title: truncateText(input.title, 80),
    body: truncateText(input.body, 220),
    color: input.color && HEX_COLOR.test(input.color) ? input.color.toLowerCase() : null,
    sound,
    sound_name: soundName,
    icon: input.icon ?? null,
    image_url: input.image_url ? normalizeImageUrl(input.image_url) : null,
    created_at: new Date().toISOString(),
  };
}

export function validateAdminNotification(body: Record<string, unknown>): {
  targets: NotificationTargets;
  event: NotificationEvent;
} {
  const categoryRaw = body.category === undefined ? "announcement" : body.category;
  if (typeof categoryRaw !== "string" || !/^[a-z0-9_]{1,48}$/.test(categoryRaw)) {
    throw unprocessable("Catégorie de notification invalide.");
  }
  const badge = cleanText(body.badge ?? "Annonce", 48, true);
  const title = cleanText(body.title, 80, true);
  const text = cleanText(body.body ?? "", 220, false);

  let color: string | null = null;
  if (body.color !== undefined && body.color !== null && body.color !== "") {
    if (typeof body.color !== "string" || !HEX_COLOR.test(body.color)) {
      throw unprocessable("Couleur invalide (format attendu : #RRGGBB).");
    }
    color = body.color.toLowerCase();
  }

  let sound: boolean | string = true;
  let soundName: string | null = null;
  if (body.sound === false) {
    sound = false;
  } else if (typeof body.sound === "string" && body.sound.trim()) {
    const normalized = normalizeSoundName(body.sound);
    if (!normalized) {
      throw unprocessable("Nom de son invalide.");
    }
    sound = normalized;
  } else if (body.sound !== undefined && body.sound !== null && typeof body.sound !== "boolean") {
    throw unprocessable("Paramètre sound invalide.");
  }

  if (sound !== false && body.sound_name !== undefined && body.sound_name !== null && body.sound_name !== "") {
    if (typeof body.sound_name !== "string") {
      throw unprocessable("Nom de son invalide.");
    }
    const normalized = normalizeSoundName(body.sound_name);
    if (!normalized) {
      throw unprocessable("Nom de son invalide.");
    }
    soundName = normalized;
  }

  let icon: string | null = null;
  if (body.icon != null && body.icon !== "") {
    if (typeof body.icon !== "string" || !/^[a-z0-9][a-z0-9-]{0,63}$/.test(body.icon)) {
      throw unprocessable("Nom d’icône invalide.");
    }
    icon = body.icon;
  }

  let imageUrl: string | null = null;
  if (body.image_url !== undefined && body.image_url !== null && body.image_url !== "") {
    if (typeof body.image_url !== "string") {
      throw unprocessable("URL d’image invalide.");
    }
    const normalized = normalizeImageUrl(body.image_url);
    if (!normalized) {
      throw unprocessable("URL d’image invalide (HTTPS requis).");
    }
    imageUrl = normalized;
  }

  let targets: NotificationTargets = "all";
  if (body.member_ids !== undefined && body.member_ids !== null) {
    if (
      !Array.isArray(body.member_ids) ||
      body.member_ids.length === 0 ||
      body.member_ids.some((id) => typeof id !== "string" || !id.trim())
    ) {
      throw unprocessable("Liste member_ids invalide.");
    }
    targets = [...new Set(body.member_ids.map((id) => id.trim()))];
  }

  return {
    targets,
    event: createNotification({
      category: categoryRaw,
      badge,
      title,
      body: text,
      color,
      sound,
      sound_name: soundName,
      image_url: imageUrl,
      icon,
    }),
  };
}

export function validateModerationNotification(
  actorDisplayName: string,
  body: Record<string, unknown>
): {
  targets: NotificationTargets;
  event: NotificationEvent;
} {
  const defaultBadge = truncateText(`Annonce · ${actorDisplayName}`, 48);
  return validateAdminNotification({
    ...body,
    category: "announcement",
    badge:
      typeof body.badge === "string" && body.badge.trim()
        ? body.badge
        : defaultBadge,
  });
}
