import { afterEach, describe, expect, it, vi } from 'vitest'
import { BackendClient } from '../../src/backend/client'
import { installWryBridge } from '../helpers/backend-client-session'

describe('backend client session commit-operations', () => {
  afterEach(() => {
    Reflect.deleteProperty(window, '__desktop')
  })

  it('routes application branch creation, rename and deletion through Rust', async () => {
    vi.resetModules()
    const invoke = vi
      .fn()
      .mockResolvedValueOnce({ basis: 'a'.repeat(64) })
      .mockResolvedValueOnce({
        code: 0,
        created: true,
        checked_out: false,
        receipt_id: '12345678-1234-4234-8234-123456789abc',
      })
    installWryBridge({ invoke })
    const legacyGit = vi.fn()
    vi.doMock('../../src/lib/git/core', () => ({
      git: legacyGit,
      isGitError: vi.fn(),
    }))
    vi.doMock('../../src/lib/git/repository-operation', () => ({
      withRepositoryGitOperation: (
        _path: string,
        _kind: string,
        run: () => unknown
      ) => run(),
    }))
    vi.doMock('../../src/lib/git/environment', () => ({
      envForRemoteOperation: vi.fn(),
    }))
    vi.doMock('../../src/lib/git/update-ref', () => ({ deleteRef: vi.fn() }))
    const { createBranch, renameBranch, deleteLocalBranch } = await import(
      '../../src/lib/git/branch'
    )
    await createBranch({ path: '/repo' } as any, 'feature', 'origin/main', true)
    const oid = 'b'.repeat(40)
    const id = '12345678-1234-4234-8234-123456789abc'
    invoke
      .mockResolvedValueOnce({
        basis: 'c'.repeat(64),
        name: 'feature',
        new_name: 'renamed',
        oid,
      })
      .mockResolvedValueOnce({
        code: 0,
        receipt: {
          id,
          name: 'feature',
          new_name: 'renamed',
          oid,
          phase: 'complete',
        },
      })
    await renameBranch(
      { path: '/repo' } as any,
      { name: 'feature', ref: 'refs/heads/feature', tip: { sha: oid } } as any,
      'renamed'
    )
    invoke
      .mockResolvedValueOnce({
        basis: 'c'.repeat(64),
        branch: { ref: 'refs/heads/feature', oid },
        current: false,
        checkout: null,
        in_use_worktree: null,
      })
      .mockResolvedValueOnce({
        code: 0,
        receipt_id: id,
        backup_ref: `refs/desktop/deleted-branches/${id}`,
      })
    await expect(
      deleteLocalBranch({ path: '/repo' } as any, 'feature', oid)
    ).resolves.toBe(true)
    expect(invoke).toHaveBeenCalledTimes(6)
    expect(legacyGit).not.toHaveBeenCalled()
  })

  it('routes trailer requests and rejects malformed output', async () => {
    const invoke = vi.fn(
      async (): Promise<unknown> => 'Summary\n\nReviewed-by: Test\n'
    )
    installWryBridge({ invoke })
    const client = new BackendClient()
    await expect(
      client.repositoryInterpretTrailers(
        '/repo',
        'Summary\n',
        [{ token: 'Reviewed-by', value: 'Test' }],
        false,
        false
      )
    ).resolves.toContain('Reviewed-by: Test')
    expect(invoke).toHaveBeenCalledWith(
      'desktop.backend.git_info',
      expect.objectContaining({
        operation: expect.objectContaining({
          type: 'interpret_trailers',
          repository_path: '/repo',
          operation: expect.objectContaining({ method: 'interpret_trailers' }),
        }),
      })
    )
    await client.repositoryInterpretTrailers(
      '/repo',
      'Summary\n',
      [],
      false,
      false,
      { GIT_CONFIG_GLOBAL: '/isolated', GIT_CONFIG: undefined }
    )
    expect(invoke).toHaveBeenLastCalledWith(
      'desktop.backend.git_info',
      expect.objectContaining({
        operation: expect.objectContaining({
          operation: expect.objectContaining({
            environment: { GIT_CONFIG_GLOBAL: '/isolated', GIT_CONFIG: null },
          }),
        }),
      })
    )
    invoke.mockResolvedValueOnce({ output: 'bad' })
    await expect(
      client.repositoryInterpretTrailers('/repo', 'Summary\n', [], true, false)
    ).rejects.toMatchObject({ code: 'invalid_response' })
  })

  it('requires complete resource discovery before protecting a repository', async () => {
    const value = {
      paths: [
        '/repo',
        '/repo/.git',
        '/repo/.git',
        '/shared/objects',
        '/repo',
        '/repo/.git',
        '/repo/.git',
        '/shared/objects',
      ],
      object_directories: ['/shared/objects'],
      object_routing_diagnostics: '',
    }
    const invoke = vi.fn(async (): Promise<unknown> => value)
    installWryBridge({ invoke })
    const client = new BackendClient()
    await expect(client.repositoryProtectedResources('/repo')).resolves.toEqual(
      {
        paths: value.paths,
        objectDirectories: value.object_directories,
        objectRoutingDiagnostics: '',
      }
    )
    invoke.mockResolvedValueOnce({ ...value, paths: value.paths.slice(0, -1) })
    await expect(
      client.repositoryProtectedResources('/repo')
    ).rejects.toMatchObject({ code: 'invalid_response' })
    invoke.mockResolvedValueOnce({
      ...value,
      object_directories: ['/other/objects'],
    })
    await expect(
      client.repositoryProtectedResources('/repo')
    ).rejects.toMatchObject({ code: 'invalid_response' })
  })

  it('validates selected commit review without staging', async () => {
    const value = {
      basis: 'a'.repeat(64),
      tree: 'c'.repeat(40),
      head: 'b'.repeat(40),
      branch: 'refs/heads/main',
      review: {
        threshold_bytes: 100 * 1024 * 1024,
        staged_count: 1,
        files: ['selected'],
        large_files: [],
      },
    }
    const invoke = vi.fn(async (): Promise<unknown> => value)
    installWryBridge({ invoke })
    const client = new BackendClient()
    await expect(
      client.repositorySelectedCommitPreview('/repo', { paths: ['selected'] })
    ).resolves.toEqual(value)
    expect(invoke).toHaveBeenCalledWith(
      'desktop.backend.git_info',
      expect.objectContaining({
        operation: expect.objectContaining({
          type: 'selected_commit_preview',
          repository_path: '/repo',
          operation: expect.objectContaining({
            method: 'selected_commit_preview',
            paths: ['selected'],
          }),
        }),
      })
    )
    invoke.mockResolvedValueOnce({ ...value, basis: 'bad' })
    await expect(
      client.repositorySelectedCommitPreview('/repo', { paths: ['selected'] })
    ).rejects.toMatchObject({ code: 'invalid_response' })
    invoke.mockResolvedValueOnce({ ...value, tree: 'bad' })
    await expect(
      client.repositorySelectedCommitPreview('/repo', { paths: ['selected'] })
    ).rejects.toMatchObject({ code: 'invalid_response' })
    invoke.mockResolvedValueOnce({
      ...value,
      review: { ...value.review, staged_count: 2 },
    })
    await expect(
      client.repositorySelectedCommitPreview('/repo', { paths: ['selected'] })
    ).rejects.toMatchObject({ code: 'invalid_response' })
    invoke.mockResolvedValueOnce({
      ...value,
      review: {
        ...value.review,
        large_files: [
          {
            path: 'other',
            display_path: 'other',
            oid: 'c'.repeat(40),
            size: 100 * 1024 * 1024 + 1,
            tracked_by_lfs: false,
          },
        ],
      },
    })
    await expect(
      client.repositorySelectedCommitPreview('/repo', { paths: ['selected'] })
    ).rejects.toMatchObject({ code: 'invalid_response' })
  })

  it('reports a commit checkpoint timeout with guidance once', async () => {
    const message =
      'Commit operation timed out; inspect commit checkpoints before retrying'
    installWryBridge({
      invoke: vi.fn().mockRejectedValue({ code: 'ETIMEDOUT', message }),
    })
    const client = new BackendClient()
    await expect(
      client.prepareSelectedCommit('/repo', { paths: ['file'] }, 'a'.repeat(64))
    ).rejects.toMatchObject({ message, retryable: false })
  })

  it('validates commit checkpoint preparation and history', async () => {
    const id = '12345678-1234-4234-8234-123456789abc'
    const basis = 'a'.repeat(64)
    const invoke = vi.fn(
      async (_channel: string, ..._args: unknown[]): Promise<unknown> => ({
        id,
        state: 'prepared',
        basis,
      })
    )
    const invokeWithProgress = vi.fn((channel, _callback, ...args) =>
      invoke(channel, ...args)
    )
    installWryBridge({
      invoke,
      invokeWithProgress,
      supportsCommitRequestProgress: true,
    })
    const client = new BackendClient()
    await expect(
      client.prepareSelectedCommit('/repo', { paths: ['file'] }, basis)
    ).resolves.toBe(id)
    expect(invoke).toHaveBeenCalledWith(
      'desktop.backend.git_info',
      expect.objectContaining({
        operation: expect.objectContaining({
          type: 'commit_checkpoint',
          operation: expect.objectContaining({
            method: 'prepare_selected_commit',
            basis,
          }),
        }),
      })
    )
    invoke.mockResolvedValueOnce({
      id,
      state: 'complete',
      oid: 'b'.repeat(40),
      stdout: 'done',
      stderr: 'hook output',
      output_truncated: false,
    })
    await expect(
      client.publishSelectedCommit('/repo', id, 'message\n', {
        noVerify: true,
        signOff: true,
      })
    ).resolves.toEqual({
      oid: 'b'.repeat(40),
      stdout: 'done',
      stderr: 'hook output',
      outputTruncated: false,
    })
    expect(invokeWithProgress).toHaveBeenCalledWith(
      'desktop.backend.git_info',
      expect.any(Function),
      expect.objectContaining({
        operation: expect.objectContaining({
          type: 'commit_checkpoint',
          operation: expect.objectContaining({
            method: 'publish_selected_commit',
          }),
        }),
      })
    )
    expect(invoke).toHaveBeenCalledWith(
      'desktop.backend.git_info',
      expect.objectContaining({
        operation: expect.objectContaining({
          type: 'commit_checkpoint',
          operation: expect.objectContaining({
            method: 'publish_selected_commit',
            checkpoint_id: id,
            no_verify: true,
            sign_off: true,
            allow_large_files: false,
          }),
        }),
      })
    )
    invoke.mockResolvedValueOnce({ id, state: 'complete', oid: 'bad' })
    await expect(
      client.publishSelectedCommit('/repo', id, 'message')
    ).rejects.toMatchObject({ code: 'invalid_response' })
    await expect(
      client.publishSelectedCommit('/repo', id, '')
    ).rejects.toMatchObject({ code: 'invalid_request' })
    invoke.mockResolvedValueOnce({
      checkpoints: [
        { id, state: 'prepared', head: null, branch: 'refs/heads/main' },
      ],
    })
    await expect(client.listCommitCheckpoints('/repo')).resolves.toHaveLength(1)
    invoke.mockResolvedValueOnce({
      checkpoints: [
        { id, state: 'published', head: null, branch: 'refs/heads/main' },
      ],
    })
    await expect(client.listCommitCheckpoints('/repo')).resolves.toEqual([
      expect.objectContaining({ state: 'published' }),
    ])
    invoke.mockResolvedValueOnce({
      checkpoints: [{ id: '../bad', state: 'prepared' }],
    })
    await expect(client.listCommitCheckpoints('/repo')).rejects.toMatchObject({
      code: 'invalid_response',
    })
    const inspection = {
      id,
      state: 'prepared',
      basis,
      prepared_oid: null,
      recorded_files_verified: true,
      index_coverage_verified: true,
      objects_verified: 1,
      lfs_verified: 0,
      shared_indexes_verified: 0,
      head_matches: true,
      branch_matches: true,
      index_matches: true,
      operation_matches: true,
    }
    invoke.mockResolvedValueOnce(inspection)
    await expect(client.inspectCommitCheckpoint('/repo', id)).resolves.toEqual(
      inspection
    )
    invoke.mockResolvedValueOnce({ ...inspection, state: 'publishing' })
    await expect(
      client.inspectCommitCheckpoint('/repo', id)
    ).resolves.toMatchObject({ state: 'publishing' })
    invoke.mockResolvedValueOnce({ ...inspection, prepared_oid: 'bad' })
    await expect(
      client.inspectCommitCheckpoint('/repo', id)
    ).rejects.toMatchObject({ code: 'invalid_response' })
    invoke.mockResolvedValueOnce({
      ...inspection,
      recorded_files_verified: false,
    })
    await expect(
      client.inspectCommitCheckpoint('/repo', id)
    ).rejects.toMatchObject({ code: 'invalid_response' })
    invoke.mockResolvedValueOnce({ id, basis, matches: true })
    await expect(
      client.revalidateCommitCheckpoint('/repo', id)
    ).resolves.toEqual({ basis, matches: true })
    invoke.mockResolvedValueOnce({ id, basis, matches: 'true' })
    await expect(
      client.revalidateCommitCheckpoint('/repo', id)
    ).rejects.toMatchObject({ code: 'invalid_response' })
    invoke.mockResolvedValueOnce({ id, state: 'complete', oid: 'b'.repeat(40) })
    await expect(
      client.recoverPublishedCommitCheckpoint('/repo', id)
    ).resolves.toBe('b'.repeat(40))
    expect(invoke).toHaveBeenCalledWith(
      'desktop.backend.git_info',
      expect.objectContaining({
        operation: expect.objectContaining({
          type: 'commit_checkpoint',
          operation: {
            method: 'recover_published_commit_checkpoint',
            checkpoint_id: id,
          },
        }),
      })
    )
    invoke.mockResolvedValueOnce({ id, state: 'complete', oid: 'bad' })
    await expect(
      client.recoverPublishedCommitCheckpoint('/repo', id)
    ).rejects.toMatchObject({ code: 'invalid_response' })
    invoke.mockResolvedValueOnce({ id, state: 'closed' })
    await expect(
      client.closeUnchangedCommitCheckpoint('/repo', id)
    ).resolves.toBeUndefined()
    expect(invoke).toHaveBeenCalledWith(
      'desktop.backend.git_info',
      expect.objectContaining({
        operation: expect.objectContaining({
          type: 'commit_checkpoint',
          operation: {
            method: 'close_unchanged_commit_checkpoint',
            checkpoint_id: id,
          },
        }),
      })
    )
    invoke.mockResolvedValueOnce({ id, forgotten: true })
    await expect(
      client.forgetCommitCheckpoint('/repo', id)
    ).resolves.toBeUndefined()
    await expect(
      client.forgetCommitCheckpoint('/repo', '../bad')
    ).rejects.toMatchObject({ code: 'invalid_request' })
  })

  it('validates submodule status responses', async () => {
    const invoke = vi.fn(async (): Promise<unknown> => ' abc path (v1)\n')
    installWryBridge({ invoke })
    const client = new BackendClient()
    await expect(client.repositorySubmoduleStatus('/repo')).resolves.toBe(
      ' abc path (v1)\n'
    )
    expect(invoke).toHaveBeenCalledWith(
      'desktop.backend.git_info',
      expect.objectContaining({
        operation: {
          type: 'submodule_status',
          repository_path: '/repo',
          operation: { method: 'renderer_submodule_status' },
        },
      })
    )
    invoke.mockResolvedValueOnce(null)
    await expect(
      client.repositorySubmoduleStatus('/repo')
    ).rejects.toMatchObject({ code: 'invalid_response' })
  })

  it('validates submodule update outcomes', async () => {
    const invoke = vi.fn(
      async (): Promise<unknown> => ({ code: 0, stdout: '', stderr: '' })
    )
    installWryBridge({ invoke })
    const client = new BackendClient()
    await expect(
      client.repositoryUpdateSubmodules('/repo', true)
    ).resolves.toBeUndefined()
    expect(invoke).toHaveBeenCalledWith(
      'desktop.backend.git_info',
      expect.objectContaining({
        operation: {
          type: 'update_submodules',
          repository_path: '/repo',
          operation: {
            method: 'renderer_update_submodules',
            allow_file_protocol: true,
          },
        },
      })
    )
    invoke.mockRejectedValueOnce(new Error('disconnected'))
    await expect(
      client.repositoryUpdateSubmodules('/repo', false)
    ).rejects.toThrow('inspect submodules')
    invoke.mockResolvedValueOnce({
      code: 1,
      stdout: '',
      stderr: 'update failed',
    })
    await expect(
      client.repositoryUpdateSubmodules('/repo', false)
    ).rejects.toThrow('update failed')
  })

  it('validates submodule reset results and treats interruptions as uncertain', async () => {
    const invoke = vi.fn(
      async (): Promise<unknown> => ({ code: 0, stdout: '', stderr: '' })
    )
    installWryBridge({ invoke })
    const client = new BackendClient()
    await expect(
      client.repositoryResetSubmodules('/repo', ['*-module'])
    ).resolves.toBeUndefined()
    expect(invoke).toHaveBeenCalledWith(
      'desktop.backend.git_info',
      expect.objectContaining({
        operation: {
          type: 'reset_submodules',
          repository_path: '/repo',
          operation: {
            method: 'renderer_reset_submodules',
            paths: ['*-module'],
          },
        },
      })
    )
    invoke.mockRejectedValueOnce(new Error('disconnected'))
    await expect(
      client.repositoryResetSubmodules('/repo', ['*-module'])
    ).rejects.toThrow('inspect the selected submodules')
    invoke.mockResolvedValueOnce({
      code: 1,
      stdout: '',
      stderr: 'reset failed',
    })
    await expect(
      client.repositoryResetSubmodules('/repo', ['*-module'])
    ).rejects.toThrow('reset failed')
    await expect(
      client.repositoryResetSubmodules('/repo', ['same', 'same'])
    ).rejects.toMatchObject({ code: 'invalid_request' })
  })

  it('validates merge-base requests and responses', async () => {
    const oid = 'a'.repeat(40)
    const invoke = vi.fn(async (): Promise<unknown> => oid)
    installWryBridge({ invoke })
    const client = new BackendClient()
    await expect(
      client.repositoryMergeBase('/repo', 'HEAD', 'topic')
    ).resolves.toBe(oid)
    expect(invoke).toHaveBeenCalledWith(
      'desktop.backend.git_info',
      expect.objectContaining({
        operation: {
          type: 'merge_base',
          repository_path: '/repo',
          operation: { method: 'merge_base', first: 'HEAD', second: 'topic' },
        },
      })
    )
    invoke.mockResolvedValueOnce(null)
    await expect(
      client.repositoryMergeBase('/repo', 'missing', 'HEAD')
    ).resolves.toBeNull()
    invoke.mockResolvedValueOnce('invalid')
    await expect(
      client.repositoryMergeBase('/repo', 'HEAD', 'topic')
    ).rejects.toMatchObject({ code: 'invalid_response' })
    await expect(
      client.repositoryMergeBase('/repo', '', 'HEAD')
    ).rejects.toMatchObject({ code: 'invalid_request' })
  })

  it('validates merge preview requests and responses', async () => {
    const invoke = vi.fn(
      async (): Promise<unknown> => ({ kind: 'conflicts', conflicted_files: 2 })
    )
    installWryBridge({ invoke })
    const client = new BackendClient()
    const ours = 'a'.repeat(40)
    const theirs = 'b'.repeat(40)
    await expect(
      client.repositoryMergeTreePreview('/repo', ours, theirs)
    ).resolves.toEqual({ kind: 'conflicts', conflictedFiles: 2 })
    expect(invoke).toHaveBeenCalledWith(
      'desktop.backend.git_info',
      expect.objectContaining({
        operation: expect.objectContaining({
          type: 'merge_tree_preview',
          operation: { method: 'merge_tree_preview', ours, theirs },
        }),
      })
    )
    invoke.mockResolvedValueOnce({ kind: 'conflicts', conflicted_files: 0 })
    await expect(
      client.repositoryMergeTreePreview('/repo', ours, theirs)
    ).rejects.toMatchObject({ code: 'invalid_response' })
    await expect(
      client.repositoryMergeTreePreview('/repo', '--bad', theirs)
    ).rejects.toMatchObject({ code: 'invalid_request' })
  })
})
