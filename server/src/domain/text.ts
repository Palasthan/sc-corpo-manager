import { unprocessable } from "../errors";

export const FRENCH_COLLATOR = new Intl.Collator("fr", {
  numeric: true,
  sensitivity: "accent",
});

export function cleanText(value: unknown, maximum: number, required: boolean): string {
  if (typeof value !== "string") {
    throw unprocessable("Champ texte invalide.");
  }
  const text = value.trim().normalize("NFC");
  if (
    (required && !text) ||
    text.length > maximum ||
    /[\u0000-\u001f\u007f-\u009f\ufffd]/u.test(text)
  ) {
    throw unprocessable("Un nom, un pseudo ou une catégorie est invalide.");
  }
  return text;
}

export function normalizeKey(value: unknown): string {
  return typeof value === "string" ? value.normalize("NFC").trim().toLowerCase() : "";
}

export function recipeName(name: string): string {
  return name.replace(/\s*\[BP\]\s*$/iu, "");
}

export function recipeKey(name: string): string {
  return recipeName(name.normalize("NFC")).trim().replace(/\s+/gu, " ").toLowerCase();
}

export function isGenericId(value: unknown): value is string {
  return typeof value === "string" && /^[a-zA-Z0-9_.-]{1,160}$/.test(value);
}

export function isUuid(value: unknown): value is string {
  return (
    typeof value === "string" &&
    /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i.test(value)
  );
}

export function formatDateParis(date: Date): string {
  const parts = new Intl.DateTimeFormat("fr-FR", {
    timeZone: "Europe/Paris",
    day: "2-digit",
    month: "2-digit",
    year: "numeric",
  }).formatToParts(date);
  const day = parts.find((p) => p.type === "day")?.value ?? "01";
  const month = parts.find((p) => p.type === "month")?.value ?? "01";
  const year = parts.find((p) => p.type === "year")?.value ?? "1970";
  return `${day}/${month}/${year}`;
}
