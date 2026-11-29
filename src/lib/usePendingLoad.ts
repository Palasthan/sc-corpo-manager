import { useCallback, useState } from 'react';
import { recordMetric } from './performanceMetrics';

export function usePendingLoad(page?: string) {
  const [pending, setPending] = useState<number | null>(null);
  const trackLoad = useCallback(async <T,>(load: () => Promise<T>) => {
    const started = performance.now();
    setPending((count) => (count ?? 0) + 1);
    try {
      return await load();
    } finally {
      if (page) recordMetric({ kind: 'load', label: page, ms: performance.now() - started }, started);
      setPending((count) => (count ?? 1) - 1);
    }
  }, [page]);
  return { loading: pending !== 0, trackLoad };
}
