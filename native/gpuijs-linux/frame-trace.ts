import { appendFileSync } from 'node:fs'
import path from 'node:path'
import { summarizeTimings } from './timings'

/** Log startup milestones and sample the host's animation frame callbacks. */
export function createFrameTrace(directory: string | undefined) {
  const startedAt = performance.now()
  const output = directory && path.join(directory, 'frames.jsonl')

  function write(record: Record<string, unknown>) {
    if (output) {
      appendFileSync(
        output,
        JSON.stringify({
          elapsedMs: performance.now() - startedAt,
          ...record,
        }) + '\n'
      )
    }
  }

  return {
    mark(name: string) {
      write({ kind: 'startup', name })
    },
    sample(durationMs: number) {
      if (!output || durationMs === 0) {
        return
      }

      let frame = 0
      let previous: number | undefined
      let samples: number[] = []
      let bucketStartedAt = performance.now()

      function flush() {
        const now = performance.now()
        write({
          kind: 'raf',
          durationMs: now - bucketStartedAt,
          ...summarizeTimings(samples),
          over33ms: samples.filter(ms => ms > 33.34).length,
        })
        samples = []
        bucketStartedAt = now
      }

      function tick(timestamp: number) {
        if (previous !== undefined) {
          samples.push(timestamp - previous)
        }
        previous = timestamp
        frame = requestAnimationFrame(tick)
      }

      frame = requestAnimationFrame(tick)
      const interval = setInterval(flush, 1_000)
      setTimeout(() => {
        cancelAnimationFrame(frame)
        clearInterval(interval)
        flush()
      }, durationMs)
    },
  }
}
