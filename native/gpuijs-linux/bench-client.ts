import { randomInt } from 'node:crypto'
import { createConnection } from 'node:net'
import { isRecord } from '../../app/src/lib/is-record'

type WheelCommand = {
  cmd: 'input'
  input: { kind: 'wheel'; x: number; y: number; dy: number }
}

type Command =
  | { cmd: 'query'; selector: string; index: number }
  | { cmd: 'screenshot'; path: string }
  | WheelCommand

function isFiniteNumber(value: unknown): value is number {
  return typeof value === 'number' && Number.isFinite(value)
}

interface IBenchRect {
  readonly x: number
  readonly y: number
  readonly width: number
  readonly height: number
  readonly scrollTop: number
  readonly scrollHeight: number
}

function isBenchRect(value: unknown): value is IBenchRect {
  return (
    isRecord(value) &&
    ['x', 'y', 'width', 'height', 'scrollTop', 'scrollHeight'].every(key =>
      isFiniteNumber(value[key])
    )
  )
}

/** Use the native benchmark protocol without exposing selector text in reports. */
export function createBenchClient(socketPath: string, timeoutMs: number) {
  function request(
    command: Command,
    input?: WheelCommand
  ): Promise<Readonly<Record<string, unknown>>> {
    return new Promise((resolve, reject) => {
      // The host can finish a command after its driver timed out and disconnected.
      const id = randomInt(1, 2 ** 48 - 1)
      const socket = createConnection(socketPath)
      const timer = setTimeout(() => {
        socket.destroy(
          new Error(`Timed out waiting for native ${command.cmd} reply`)
        )
      }, timeoutMs)
      let response = ''
      socket.setEncoding('utf8')
      socket.once('connect', () => {
        const query = JSON.stringify({ id, ...command })
        const prefix = input
          ? JSON.stringify({ id: id + 1, ...input }) + '\n'
          : ''
        socket.write(prefix + query + '\n')
      })
      socket.once('error', reject)
      socket.once('close', () => {
        clearTimeout(timer)
        reject(
          new Error(`Native benchmark socket closed during ${command.cmd}`)
        )
      })
      socket.on('data', (chunk: string) => {
        response += chunk
        if (response.length > 1024 * 1024) {
          socket.destroy(new Error('Native benchmark reply exceeds 1 MiB'))
          return
        }

        let newline: number
        while ((newline = response.indexOf('\n')) !== -1) {
          const line = response.slice(0, newline)
          response = response.slice(newline + 1)
          try {
            const reply: unknown = JSON.parse(line)
            if (!isRecord(reply) || !isFiniteNumber(reply.id)) {
              throw new Error('Invalid native benchmark reply')
            }
            if (reply.id !== id) {
              continue
            }
            if (typeof reply.error === 'string') {
              throw new Error(reply.error)
            }
            resolve(reply)
          } catch (error) {
            reject(error)
          }
          socket.destroy()
          return
        }
      })
    })
  }

  const wheelCommand = (x: number, y: number, dy: number): WheelCommand => ({
    cmd: 'input',
    input: { kind: 'wheel', x, y, dy },
  })

  async function query(
    selector: string,
    index: number,
    input?: WheelCommand
  ): Promise<IBenchRect | null> {
    const { rect } = await request({ cmd: 'query', selector, index }, input)
    if (rect === null || isBenchRect(rect)) {
      return rect
    }
    throw new Error('Native query did not return a valid layout rectangle')
  }

  return {
    query,
    wheelAndQuery(
      x: number,
      y: number,
      dy: number,
      selector: string,
      index: number
    ) {
      return query(selector, index, wheelCommand(x, y, dy))
    },
    async wheel(x: number, y: number, dy: number): Promise<number> {
      const { ms } = await request(wheelCommand(x, y, dy))
      if (isFiniteNumber(ms) && ms >= 0) {
        return ms
      }
      throw new Error(
        ms === null
          ? 'The native host did not observe GPU completion within its deadline'
          : 'Native input did not return a valid frame latency'
      )
    },
    async screenshot(file: string) {
      const { screenshot } = await request({ cmd: 'screenshot', path: file })
      if (
        !isRecord(screenshot) ||
        screenshot.path !== file ||
        !isFiniteNumber(screenshot.width) ||
        !isFiniteNumber(screenshot.height) ||
        screenshot.width <= 0 ||
        screenshot.height <= 0
      ) {
        throw new Error(
          'Native frame capture did not return a valid PNG result'
        )
      }
      return { path: file, width: screenshot.width, height: screenshot.height }
    },
  }
}
