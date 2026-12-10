import { afterEach, expect, it, vi } from 'vitest'

function mockWorker() {
  let reply: ((event: { data: object }) => void) | undefined
  const terminate = vi.fn()
  vi.stubGlobal(
    'Worker',
    class {
      public terminate = terminate
      public postMessage() {}
      public set onmessage(listener: (event: { data: object }) => void) {
        reply = listener
      }
    }
  )
  return { terminate, reply: () => reply?.({ data: { 0: [] } }) }
}

afterEach(() => {
  vi.restoreAllMocks()
  vi.useRealTimers()
  vi.unstubAllGlobals()
  vi.resetModules()
})

it('accepts a queued reply when the renderer fires the deadline late', async () => {
  const { highlight } = await import('../../src/lib/highlighter/worker')
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
  const clock = vi.spyOn(performance, 'now').mockReturnValue(0)
  const worker = mockWorker()
  const job = highlight(['const x = 1'], 'file.ts', '.ts', 4, [0])

  clock.mockReturnValue(5_500)
  await vi.advanceTimersByTimeAsync(5_000)
  worker.reply()
  await expect(job).resolves.toEqual({ 0: [] })
  await vi.advanceTimersByTimeAsync(100)
  expect(worker.terminate).not.toHaveBeenCalled()
})

it('terminates an unanswered worker when the renderer meets the deadline', async () => {
  const { highlight } = await import('../../src/lib/highlighter/worker')
  vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
  const clock = vi.spyOn(performance, 'now').mockReturnValue(0)
  const worker = mockWorker()
  const job = highlight(['const x = 1'], 'file.ts', '.ts', 4, [0])
  const rejected = expect(job).rejects.toThrow('timed out')

  clock.mockReturnValue(5_000)
  await vi.advanceTimersByTimeAsync(5_000)
  await rejected
  expect(worker.terminate).toHaveBeenCalledOnce()
})
