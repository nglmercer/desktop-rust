/** Summarize observed durations in milliseconds using nearest-rank percentiles. */
export function summarizeTimings(samples: readonly number[]) {
  const sorted = [...samples].sort((a, b) => a - b)
  const percentile = (fraction: number) =>
    sorted.length === 0 ? null : sorted[Math.ceil(sorted.length * fraction) - 1]
  return {
    count: sorted.length,
    medianMs: percentile(0.5),
    p95Ms: percentile(0.95),
    maxMs: sorted.at(-1) ?? null,
  }
}
