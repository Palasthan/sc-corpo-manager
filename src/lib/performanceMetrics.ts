export type ServerTiming = { scriptMs: number; sheetReadMs: number; lockWaitMs: number; rowsRead: number };

type Metric =
  | { kind: 'request'; label: string; ms: number; ok: boolean; server?: ServerTiming }
  | { kind: 'load'; label: string; ms: number }
  | { kind: 'cache' };

const MAX_SAMPLES = 150;
let events: readonly Metric[] = [];
let resetAt = 0;
const subscribers = new Set<() => void>();

export function recordMetric(event: Metric, started = performance.now()): void {
  if (started < resetAt) return;
  events = [...events.slice(-(MAX_SAMPLES - 1)), event];
  for (const notify of subscribers) notify();
}

export function getMetrics() { return events; }

export function subscribeMetrics(notify: () => void) {
  subscribers.add(notify);
  return () => { subscribers.delete(notify); };
}

export function resetMetrics(): void {
  resetAt = performance.now();
  events = [];
  for (const notify of subscribers) notify();
}

export function parseServerTiming(input: unknown): ServerTiming | undefined {
  if (typeof input !== 'object' || input === null) return;
  const { scriptMs, sheetReadMs, lockWaitMs, rowsRead } = input as Record<string, unknown>;
  const isTiming = (value: unknown): value is number => typeof value === 'number' && Number.isFinite(value) && value >= 0;
  if (isTiming(scriptMs) && isTiming(sheetReadMs) && isTiming(lockWaitMs) && isTiming(rowsRead)) {
    return { scriptMs, sheetReadMs, lockWaitMs, rowsRead };
  }
}
