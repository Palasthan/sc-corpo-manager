const SCU_PRECISION = 1000;
const scuFormatter = new Intl.NumberFormat('fr-FR', { maximumFractionDigits: 3 });

export function parseStockQuantity(input: string): number | null {
  const text = input.trim();
  if (!/^(?:\d+(?:[.,]\d{1,3})?|[.,]\d{1,3})$/.test(text)) return null;

  const value = Number(text.replace(',', '.'));
  return value > 0 && Number.isSafeInteger(Math.round(value * SCU_PRECISION)) ? value : null;
}

export function roundStockQuantity(value: number): number {
  return Math.round(value * SCU_PRECISION) / SCU_PRECISION;
}

export function formatStockQuantity(value: number): string {
  return scuFormatter.format(value);
}
