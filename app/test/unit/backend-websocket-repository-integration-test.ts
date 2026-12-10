// @vitest-environment node
import { execFileSync, spawn, spawnSync } from 'node:child_process'
import { mkdtemp, readFile, writeFile } from 'node:fs/promises'
import { tmpdir } from 'node:os'
import path from 'node:path'
import { createInterface } from 'node:readline'
import { describe, expect, it, vi } from 'vitest'
import { BackendClient } from '../../src/backend/client'
import {
  bounded,
  createBackendWebSocketHarness,
  enabled,
  JSDOM,
} from '../helpers/backend-websocket-harness'

const route = vi.hoisted(() => ({
  client: undefined as BackendClient | undefined,
}))
vi.mock('../../src/lib/custom-integration', () => ({}))
vi.mock('../../src/backend/client', async importOriginal => ({
  ...(await importOriginal<typeof import('../../src/backend/client')>()),
  backend: () => {
    if (!route.client) throw new Error('No integration backend selected')
    return route.client
  },
}))
const { state, connectHooksShell } = createBackendWebSocketHarness(route)

describe.skipIf(!enabled || process.platform === 'win32')(
  'real Rust WebSocket bridge',
  () => {
    it('skips the selection event only for the client that refreshes itself', async () => {
      const directory = await mkdtemp(path.join(tmpdir(), 'desktop-selection-'))
      state.directory = directory
      const client = await connectHooksShell(directory, '/bin/sh')
      const observer = new BackendClient()
      state.clients.push(observer)
      await bounded(observer.waitReady())

      const first = path.join(directory, 'first')
      const second = path.join(directory, 'second')
      for (const repository of [first, second]) {
        execFileSync('git', ['init', '-q', repository])
      }
      const [clientChange, observerChange] = [client, observer].map(
        connection =>
          new Promise(resolve =>
            connection.subscribe('repository_changed', resolve)
          )
      )

      await client.selectBrowserRepositoryAtPath(first)
      const firstSnapshot = await bounded(observerChange)
      await client.selectBrowserRepository(second)
      const secondSnapshot = await bounded(clientChange)
      expect(firstSnapshot).toMatchObject({ root_id: expect.any(String) })
      expect(secondSnapshot).toMatchObject({ root_id: expect.any(String) })
      expect(secondSnapshot).not.toEqual(firstSnapshot)
    })

    it('reads last fetch time from the selected repository', async () => {
      state.directory = await mkdtemp(
        path.join(tmpdir(), 'desktop-last-fetch-bridge-')
      )
      state.server = spawn(
        path.resolve('rust/target/debug/desktop-rs'),
        [
          '--config',
          path.join(state.directory, 'registry.json'),
          'serve',
          '--empty',
          '--port',
          '0',
        ],
        {
          env: {
            ...process.env,
            HOME: state.directory,
            GIT_CONFIG_NOSYSTEM: '1',
          },
          stdio: ['ignore', 'ignore', 'pipe'],
        }
      )
      const lines = createInterface({ input: state.server.stderr! })
      const line = await bounded(
        new Promise<string>((resolve, reject) => {
          lines.once('line', resolve)
          state.server!.once('error', reject)
          state.server!.once('exit', code =>
            reject(new Error(`bridge exited before startup: ${code}`))
          )
        })
      )
      state.dom = new JSDOM('', {
        url: line.slice(5),
      })
      vi.stubGlobal('window', state.dom.window)
      vi.stubGlobal('sessionStorage', state.dom.window.sessionStorage)
      vi.stubGlobal('WebSocket', state.dom.window.WebSocket)
      vi.stubGlobal('location', state.dom.window.location)
      const client = new BackendClient()
      state.clients.push(client)
      await bounded(client.waitReady())
      route.client = client
      const repository = path.join(state.directory, 'repository')
      const remote = path.join(state.directory, 'remote.git')
      execFileSync('git', ['init', '--bare', '-q', remote])
      await client.request('init_repository', { path: repository })
      await client.selectBrowserRepository(repository)
      await expect(client.repositoryLastFetch(repository)).resolves.toEqual({
        kind: 'unavailable',
      })
      await writeFile(path.join(repository, '.git', 'FETCH_HEAD'), '')
      await expect(client.repositoryLastFetch(repository)).resolves.toEqual({
        kind: 'empty',
      })
      // Git writes FETCH_HEAD only after an actual remote reference is fetched.
      execFileSync('git', [
        '-C',
        repository,
        '-c',
        'user.name=Test',
        '-c',
        'user.email=test@example.invalid',
        '-c',
        'commit.gpgsign=false',
        'commit',
        '--allow-empty',
        '-qm',
        'initial',
      ])
      execFileSync('git', [
        '-C',
        repository,
        'push',
        '-q',
        remote,
        'HEAD:refs/heads/main',
      ])
      execFileSync('git', [
        '-C',
        repository,
        'fetch',
        '-q',
        remote,
        'refs/heads/main',
      ])
      const fetched = await client.repositoryLastFetch(repository)
      expect(fetched.kind).toBe('fetched')
      if (fetched.kind === 'fetched')
        expect(Math.abs(Date.now() - fetched.time)).toBeLessThan(30_000)
    }, 90_000)
    it('reads progress for a real apply-backend rebase conflict', async () => {
      state.directory = await mkdtemp(
        path.join(tmpdir(), 'desktop-apply-rebase-bridge-')
      )
      state.server = spawn(
        path.resolve('rust/target/debug/desktop-rs'),
        [
          '--config',
          path.join(state.directory, 'registry.json'),
          'serve',
          '--empty',
          '--port',
          '0',
        ],
        {
          env: {
            ...process.env,
            HOME: state.directory,
            GIT_CONFIG_NOSYSTEM: '1',
          },
          stdio: ['ignore', 'ignore', 'pipe'],
        }
      )
      const lines = createInterface({ input: state.server.stderr! })
      const line = await bounded(
        new Promise<string>((resolve, reject) => {
          lines.once('line', resolve)
          state.server!.once('error', reject)
          state.server!.once('exit', code =>
            reject(new Error(`bridge exited before startup: ${code}`))
          )
        })
      )
      state.dom = new JSDOM('', {
        url: line.slice(5),
      })
      vi.stubGlobal('window', state.dom.window)
      vi.stubGlobal('sessionStorage', state.dom.window.sessionStorage)
      vi.stubGlobal('WebSocket', state.dom.window.WebSocket)
      vi.stubGlobal('location', state.dom.window.location)
      const client = new BackendClient()
      state.clients.push(client)
      await bounded(client.waitReady())
      route.client = client
      const repository = path.join(state.directory, 'repository')
      await client.initializeDesktopRepository(repository, 'main')
      const git = (args: string[]) =>
        execFileSync('git', ['-C', repository, ...args], {
          encoding: 'utf8',
          env: {
            ...process.env,
            HOME: state.directory,
            GIT_CONFIG_NOSYSTEM: '1',
            GIT_CONFIG_GLOBAL: path.join(
              state.directory!,
              'empty-global-config'
            ),
          },
          stdio: ['ignore', 'pipe', 'pipe'],
        }).trim()
      git(['config', 'user.name', 'Test'])
      git(['config', 'user.email', 'test@example.invalid'])
      git(['config', 'commit.gpgsign', 'false'])
      await writeFile(path.join(repository, 'file'), 'base\n')
      git(['add', '--', 'file'])
      git(['commit', '-qm', 'base'])
      git(['switch', '-qc', 'topic'])
      await writeFile(path.join(repository, 'file'), 'topic\n')
      git(['commit', '-qam', 'topic'])
      const original = git(['rev-parse', 'HEAD'])
      git(['switch', '-q', 'main'])
      await writeFile(path.join(repository, 'file'), 'main\n')
      git(['commit', '-qam', 'main'])
      const onto = git(['rev-parse', 'HEAD'])
      git(['switch', '-q', 'topic'])
      expect(() => git(['rebase', '--apply', 'main'])).toThrow()
      await client.selectBrowserRepository(repository)
      await expect(client.repositoryRebaseState(repository)).resolves.toEqual({
        head: original,
        backend: 'apply',
        progress: {
          original: `${original}\n`,
          branch: 'refs/heads/topic\n',
          onto: `${onto}\n`,
          current: '1\n',
          total: '1\n',
        },
      })
      await expect(
        client.repositoryStatusContext(repository)
      ).resolves.toMatchObject({
        rebaseInternalState: {
          originalBranchTip: original,
          targetBranch: 'topic',
          baseBranchTip: onto,
        },
      })
      await writeFile(path.join(repository, 'file'), 'resolved\n')
      git(['add', '--', 'file'])
      await expect(
        client.continueRepositoryRebase(repository, original, false, false)
      ).rejects.toThrow()
    }, 90_000)
    it('reviews and recovers remote and combined branch deletions', async () => {
      state.directory = await mkdtemp(
        path.join(tmpdir(), 'desktop-delete-bridge-')
      )
      state.server = spawn(
        path.resolve('rust/target/debug/desktop-rs'),
        [
          '--config',
          path.join(state.directory, 'registry.json'),
          'serve',
          '--empty',
          '--port',
          '0',
        ],
        {
          env: {
            ...process.env,
            HOME: state.directory,
            GIT_CONFIG_NOSYSTEM: '1',
          },
          stdio: ['ignore', 'ignore', 'pipe'],
        }
      )
      const lines = createInterface({ input: state.server.stderr! })
      const line = await bounded(
        new Promise<string>((resolve, reject) => {
          lines.once('line', resolve)
          state.server!.once('error', reject)
          state.server!.once('exit', code =>
            reject(new Error(`bridge exited before startup: ${code}`))
          )
        })
      )
      state.dom = new JSDOM('', {
        url: line.slice(5),
      })
      vi.stubGlobal('window', state.dom.window)
      vi.stubGlobal('sessionStorage', state.dom.window.sessionStorage)
      vi.stubGlobal('WebSocket', state.dom.window.WebSocket)
      vi.stubGlobal('location', state.dom.window.location)
      const client = new BackendClient()
      state.clients.push(client)
      await bounded(client.waitReady())
      route.client = client
      const repository = path.join(state.directory, 'repository')
      const first = path.join(state.directory, 'first.git')
      const second = path.join(state.directory, 'second.git')
      execFileSync('git', ['init', '--bare', '-q', first])
      execFileSync('git', ['init', '--bare', '-q', second])
      await client.request('init_repository', { path: repository })
      await client.selectBrowserRepository(repository)
      const git = (...args: string[]) =>
        execFileSync('git', ['-C', repository, ...args], {
          encoding: 'utf8',
        }).trim()
      git('config', 'user.name', 'Test')
      git('config', 'user.email', 'test@example.invalid')
      git('config', 'commit.gpgsign', 'false')
      git('commit', '--allow-empty', '-qm', 'initial')
      git('branch', '-m', 'main')
      git('remote', 'add', 'origin', first)
      git('remote', 'set-url', '--add', '--push', 'origin', first)
      git('remote', 'set-url', '--add', '--push', 'origin', second)
      for (const remote of [first, second])
        git('push', '-q', remote, 'HEAD:refs/heads/topic')
      const review = await client.previewRemoteBranchDeletion(
        repository,
        'origin',
        'topic'
      )
      expect(review.endpoints).toHaveLength(2)
      const { receipt } = await client.applyRemoteBranchDeletion(
        repository,
        review
      )
      git('config', '--unset-all', 'remote.origin.pushurl')
      git(
        'config',
        '--add',
        'remote.origin.pushurl',
        path.join(state.directory, 'changed.git')
      )
      const history = await client.remoteBranchDeletionHistory(repository)
      expect(
        history
          .find(record => record.id === receipt)
          ?.endpoints.map(endpoint => endpoint.phase)
      ).toEqual(['deleted', 'deleted'])
      expect(
        history
          .find(record => record.id === receipt)
          ?.endpoints.map(endpoint => endpoint.destination)
      ).toEqual([
        'Push destination 1 (URL hidden)',
        'Push destination 2 (URL hidden)',
      ])
      await client.restoreRemoteBranchTip(
        repository,
        receipt,
        0,
        'recovered-topic'
      )
      expect(git('rev-parse', 'refs/heads/recovered-topic')).toBe(
        git('rev-parse', 'HEAD')
      )
      git('config', '--unset-all', 'remote.origin.pushurl')
      git('config', '--add', 'remote.origin.pushurl', first)
      git('config', '--add', 'remote.origin.pushurl', second)
      git('checkout', '-qb', 'feature')
      const tip = git('rev-parse', 'HEAD')
      for (const remote of [first, second])
        git('push', '-q', remote, 'HEAD:refs/heads/feature')
      git('config', 'branch.feature.remote', 'origin')
      git('config', 'branch.feature.merge', 'refs/heads/feature')
      const combined = await client.previewCombinedBranchDeletion(
        repository,
        'feature',
        tip,
        'main',
        'origin',
        'feature'
      )
      expect(combined.endpoints).toHaveLength(2)
      await client.applyRemoteBranchDeletion(repository, combined)
      expect(git('symbolic-ref', '--short', 'HEAD')).toBe('main')
      expect(
        spawnSync('git', [
          '-C',
          repository,
          'show-ref',
          '--verify',
          '--quiet',
          'refs/heads/feature',
        ]).status
      ).not.toBe(0)
    }, 90_000)
    it('reviews worktree lifecycle and relocates the selected saved record', async () => {
      state.directory = await mkdtemp(
        path.join(tmpdir(), 'desktop-worktree-bridge-')
      )
      const registryPath = path.join(state.directory, 'registry.json')
      state.server = spawn(
        path.resolve('rust/target/debug/desktop-rs'),
        ['--config', registryPath, 'serve', '--empty', '--port', '0'],
        {
          env: {
            ...process.env,
            HOME: state.directory,
            GIT_CONFIG_NOSYSTEM: '1',
          },
          stdio: ['ignore', 'ignore', 'pipe'],
        }
      )
      const lines = createInterface({ input: state.server.stderr! })
      const line = await bounded(
        new Promise<string>((resolve, reject) => {
          lines.once('line', resolve)
          state.server!.once('error', reject)
          state.server!.once('exit', code =>
            reject(new Error(`bridge exited before startup: ${code}`))
          )
        })
      )
      const sessionUrl = line.startsWith('Open ') ? line.slice(5) : ''
      state.dom = new JSDOM('', { url: sessionUrl })
      vi.stubGlobal('window', state.dom.window)
      vi.stubGlobal('sessionStorage', state.dom.window.sessionStorage)
      vi.stubGlobal('WebSocket', state.dom.window.WebSocket)
      vi.stubGlobal('location', state.dom.window.location)
      const client = new BackendClient()
      state.clients.push(client)
      await bounded(client.waitReady())
      route.client = client
      const main = path.join(state.directory, 'main')
      const linked = path.join(state.directory, 'linked')
      const moved = path.join(state.directory, 'moved')
      await client.request('init_repository', { path: main })
      await client.selectBrowserRepository(main)
      const git = (...args: string[]) =>
        execFileSync('git', ['-C', main, ...args], { encoding: 'utf8' }).trim()
      git('config', 'user.name', 'Test')
      git('config', 'user.email', 'test@example.invalid')
      git('config', 'commit.gpgsign', 'false')
      git('commit', '--allow-empty', '-qm', 'initial')
      await client.mutateRepositoryWorktree(main, {
        kind: 'add',
        path: linked,
        create_branch: 'feature',
        commitish: null,
      })
      await client.selectBrowserRepository(linked)
      const before = JSON.parse(await readFile(registryPath, 'utf8'))
      const saved = before.records.find(
        (entry: { path: string }) => entry.path === linked
      )
      expect(saved).toBeDefined()
      await client.mutateRepositoryWorktree(linked, {
        kind: 'move',
        from: linked,
        to: moved,
      })
      const after = JSON.parse(await readFile(registryPath, 'utf8'))
      expect(
        after.records.find((entry: { id: string }) => entry.id === saved.id)
          .path
      ).toBe(moved)
      await client.selectBrowserRepository(main)
      await writeFile(path.join(moved, 'untracked'), 'keep')
      await expect(
        client.mutateRepositoryWorktree(main, {
          kind: 'remove',
          path: moved,
          force: false,
        })
      ).rejects.toMatchObject({ code: 'git_error' })
      expect(await readFile(path.join(moved, 'untracked'), 'utf8')).toBe('keep')
      await client.mutateRepositoryWorktree(main, {
        kind: 'remove',
        path: moved,
        force: true,
      })
      await expect(
        readFile(path.join(moved, 'untracked'))
      ).rejects.toMatchObject({ code: 'ENOENT' })
    }, 90_000)
  }
)
