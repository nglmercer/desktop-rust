import path from 'node:path'
import { setTimeout as delay } from 'node:timers/promises'
import { parseArgs } from 'node:util'
import { createBenchClient } from './bench-client'
import { summarizeTimings } from './timings'

const usage = `Usage: pnpm gpui:diagnostics --session <directory> screenshot [file.png]
       pnpm gpui:diagnostics --session <directory> query [--selector <css>] [--index <n>]
       pnpm gpui:diagnostics --session <directory> scroll [--selector <css>] [--index <n>]
                             [--samples <n>] [--warmup <n>] [--delta <css pixels>] [--gpu]

Use --socket <path> (or GPUIJS_BENCH_SOCKET) for an existing benchmark session.
--timeout sets the deadline in milliseconds for each native request (default 5000).
By default scroll times the observed layout update. --gpu requires GPU completion support.`

function integer(value: string, name: string, min: number, max: number) {
  const number = Number(value)
  if (!/^\d+$/.test(value) || number < min || number > max) {
    throw new Error(`--${name} must be an integer between ${min} and ${max}`)
  }
  return number
}

async function main() {
  const { values, positionals } = parseArgs({
    allowPositionals: true,
    options: {
      session: { type: 'string' },
      socket: { type: 'string' },
      selector: {
        type: 'string',
        default: '.diff-container .ReactVirtualized__Grid',
      },
      index: { type: 'string', default: '0' },
      samples: { type: 'string', default: '20' },
      warmup: { type: 'string', default: '2' },
      delta: { type: 'string', default: '180' },
      timeout: { type: 'string', default: '5000' },
      gpu: { type: 'boolean' },
      help: { type: 'boolean', short: 'h' },
    },
  })
  if (values.help) {
    console.log(usage)
    return
  }

  const [command, file, ...extra] = positionals
  if (
    extra.length ||
    (command !== 'screenshot' &&
      ((command !== 'scroll' && command !== 'query') || file))
  ) {
    throw new Error(usage)
  }
  const socket =
    values.socket ??
    (values.session
      ? path.join(values.session, 'bench.sock')
      : process.env.GPUIJS_BENCH_SOCKET)
  if (!socket) {
    throw new Error(
      'Pass --session or --socket to connect to a running benchmark session'
    )
  }

  const timeoutMs = integer(values.timeout, 'timeout', 100, 60_000)
  const bench = createBenchClient(socket, timeoutMs)
  if (command === 'screenshot') {
    const output = path.resolve(
      file ?? path.join(values.session ?? '.', 'frame.png')
    )
    console.log(JSON.stringify(await bench.screenshot(output), null, 2))
    return
  }

  const selector = values.selector
  const index = integer(values.index, 'index', 0, 1_000)
  if (command === 'query') {
    const rect = await bench.query(selector, index)
    const geometry = rect && {
      x: rect.x,
      y: rect.y,
      width: rect.width,
      height: rect.height,
      scrollTop: rect.scrollTop,
      scrollHeight: rect.scrollHeight,
    }
    console.log(JSON.stringify({ selector, index, rect: geometry }, null, 2))
    return
  }
  const count = integer(values.samples, 'samples', 1, 500)
  const warmup = integer(values.warmup, 'warmup', 0, 50)
  const delta = integer(values.delta, 'delta', 1, 2_000)
  const samples: number[] = []
  let movedSamples = 0
  let complete = false
  try {
    const initialRect = await bench.query(selector, index)
    if (
      !initialRect ||
      initialRect.width <= 0 ||
      initialRect.height <= 0 ||
      initialRect.scrollHeight <= initialRect.height
    ) {
      throw new Error(
        `The selected element is not a visible scroll surface: ${selector} [${index}]`
      )
    }
    let rect = initialRect
    let direction =
      rect.scrollTop < (rect.scrollHeight - rect.height) / 2 ? 1 : -1
    for (let i = 0; i < warmup + count; i++) {
      const x = rect.x + rect.width / 2
      const y = rect.y + rect.height / 2
      const dy = direction * delta
      const startedAt = performance.now()
      const gpuMs = values.gpu ? await bench.wheel(x, y, dy) : undefined
      let next = values.gpu
        ? await bench.query(selector, index)
        : await bench.wheelAndQuery(x, y, dy, selector, index)

      while (!values.gpu && next && next.scrollTop === rect.scrollTop) {
        if (performance.now() - startedAt >= timeoutMs) {
          throw new Error(
            'The selected surface did not scroll after native wheel input'
          )
        }
        await delay(16)
        next = await bench.query(selector, index)
      }
      if (!next) {
        throw new Error('The native scroll surface disappeared during the run')
      }
      if (i >= warmup) {
        samples.push(gpuMs ?? performance.now() - startedAt)
        if (next.scrollTop !== rect.scrollTop) {
          movedSamples++
        }
      }
      direction *= -1
      rect = next
    }
    complete = true
  } finally {
    console.log(
      JSON.stringify(
        {
          metric: values.gpu
            ? 'input-to-gpu-ms'
            : 'input-to-observed-scroll-ms',
          selector,
          index,
          requestedSamples: count,
          warmup,
          delta,
          complete,
          movedSamples,
          ...summarizeTimings(samples),
          samples,
        },
        null,
        2
      )
    )
  }
}

await main().catch(error => {
  console.error(error instanceof Error ? error.message : String(error))
  process.exitCode = 1
})
