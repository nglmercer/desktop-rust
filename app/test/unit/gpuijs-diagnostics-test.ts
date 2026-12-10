import { mkdtemp, rm } from 'node:fs/promises'
import { createServer, type Socket } from 'node:net'
import { tmpdir } from 'node:os'
import { createInterface } from 'node:readline'
import path from 'node:path'
import { expect, it } from 'vitest'
import { createBenchClient } from '../../../native/gpuijs-linux/bench-client'
import { summarizeTimings } from '../../../native/gpuijs-linux/timings'

async function withSocket(
  respond: (socket: Socket, id: number, command: string) => void,
  run: (socket: string) => Promise<void>
) {
  const directory = await mkdtemp(path.join(tmpdir(), 'gpuijs-bench-'))
  const socketPath = path.join(directory, 'bench.sock')
  const server = createServer(socket => {
    createInterface({ input: socket }).on('line', line => {
      const { id, cmd } = JSON.parse(line) as { id: number; cmd: string }
      respond(socket, id, cmd)
    })
  })
  try {
    await new Promise<void>((resolve, reject) => {
      server.once('error', reject)
      server.listen(socketPath, resolve)
    })
    await run(socketPath)
  } finally {
    await new Promise<void>(resolve => server.close(() => resolve()))
    await rm(directory, { recursive: true, force: true })
  }
}

it.skipIf(process.platform === 'win32')(
  'reads a native latency reply that arrives in multiple chunks',
  async () => {
    await withSocket(
      (socket, id) => {
        socket.write(`{"id":${id + 1},"ms":999}\n{"id":${id},`)
        setTimeout(() => socket.end('"ms":3.25}\n'), 10)
      },
      async socket => {
        await expect(
          createBenchClient(socket, 1_000).wheel(5, 10, 100)
        ).resolves.toBe(3.25)
      }
    )
  }
)

it.skipIf(process.platform === 'win32')(
  'reports a native screenshot error and bounds the wait for an unresponsive host',
  async () => {
    await withSocket(
      (socket, id) =>
        socket.end(
          `{"id":${id},"error":"frame capture is not supported on this platform"}\n`
        ),
      async socket => {
        await expect(
          createBenchClient(socket, 1_000).screenshot('/tmp/frame.png')
        ).rejects.toThrow('frame capture is not supported')
      }
    )
    await withSocket(
      () => {},
      async socket => {
        await expect(
          createBenchClient(socket, 100).query('.diff-container', 0)
        ).rejects.toThrow('Timed out waiting for native query reply')
      }
    )
  }
)

it.skipIf(process.platform === 'win32')(
  'uses the layout reply without waiting for GPU completion on Linux',
  async () => {
    const commands: string[] = []
    const rect = {
      x: 5,
      y: 10,
      width: 100,
      height: 200,
      scrollTop: 50,
      scrollHeight: 350,
    }
    await withSocket(
      (socket, id, command) => {
        commands.push(command)
        if (command === 'query') {
          socket.end(JSON.stringify({ id, rect }) + '\n')
        }
      },
      async socket => {
        await expect(
          createBenchClient(socket, 500).wheelAndQuery(
            5,
            10,
            50,
            '.diff-container',
            0
          )
        ).resolves.toEqual(rect)
      }
    )
    expect(commands).toEqual(['input', 'query'])
  }
)

it('summarizes frame durations without inventing values for an empty sample', async () => {
  expect(summarizeTimings([44, 16, 18, 17])).toEqual({
    count: 4,
    medianMs: 17,
    p95Ms: 44,
    maxMs: 44,
  })
  expect(summarizeTimings([])).toEqual({
    count: 0,
    medianMs: null,
    p95Ms: null,
    maxMs: null,
  })
})
