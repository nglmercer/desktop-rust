import { afterEach, describe, expect, it, vi } from 'vitest'
import {
  BackendClient,
  FetchPreviewUnsupported,
} from '../../src/backend/client'
import { installWryBridge } from '../helpers/backend-client-session'

describe('backend client session host', () => {
  afterEach(() => {
    Reflect.deleteProperty(window, '__desktop')
  })

  it('keeps a Wry assisted commit request pending after host cancellation is requested', async () => {
    let rejectHost: (error: unknown) => void = () => {}
    const invokeWithProgress = vi.fn(
      (_channel: string, _progress: (value: unknown) => void, _args: unknown) =>
        new Promise((_resolve, reject) => {
          rejectHost = reject
        })
    )
    const send = vi.fn()
    installWryBridge({ invoke: vi.fn(), invokeWithProgress, send })
    const client = new BackendClient()
    const controller = new AbortController()
    const pending = client.repositoryAssistedCommitCreate('/repo', 'message', {
      skipHooks: false,
      signOff: false,
      allowEmpty: false,
      signal: controller.signal,
    })
    let settled = false
    void pending.then(
      () => {
        settled = true
      },
      () => {
        settled = true
      }
    )
    const request = invokeWithProgress.mock.calls[0][2] as {
      readonly request_id: string
    }
    controller.abort()
    expect(send).toHaveBeenCalledWith('desktop.backend.cancel', {
      request_id: request.request_id,
    })
    for (let index = 0; index < 10; index++) {
      await Promise.resolve()
    }
    expect(settled).toBe(false)
    rejectHost({ code: 'cancelled', message: 'cancelled' })
    await expect(pending).rejects.toMatchObject({ code: 'cancelled' })
    expect(settled).toBe(true)
  })

  it('falls back on an older Wry host only when the pull preview is unsupported', async () => {
    const invoke = vi.fn()
    installWryBridge({ invoke })
    const client = new BackendClient()
    const reviewed = vi.fn()
    const request = {
      remote: 'origin',
      expected_url: '/source',
      no_verify: false,
      report_progress: false,
      require_hook_callbacks: false,
    }
    invoke.mockRejectedValueOnce({
      message: 'invalid ipc arguments: invalid Git identity request',
    })
    await expect(
      client.pullRepositoryRemote('/repo', request, undefined, reviewed)
    ).rejects.toBeInstanceOf(FetchPreviewUnsupported)
    expect(invoke).toHaveBeenCalledTimes(1)
    expect(reviewed).not.toHaveBeenCalled()
    invoke
      .mockResolvedValueOnce({ remote: 'origin', basis: 'a'.repeat(64) })
      .mockRejectedValueOnce({
        message: 'invalid ipc arguments: invalid Git identity request',
      })
    await expect(
      client.pullRepositoryRemote('/repo', request, undefined, reviewed)
    ).rejects.toMatchObject({
      message: expect.stringContaining('outcome is uncertain'),
      retryable: false,
    })
    expect(reviewed).toHaveBeenCalledTimes(1)
    expect(invoke).toHaveBeenCalledTimes(3)
    await expect(
      client.pullRepositoryRemote('/repo', {
        ...request,
        proxy: { http: 'http://proxy.invalid/\nforge' },
      })
    ).rejects.toMatchObject({ code: 'invalid_request' })
    expect(invoke).toHaveBeenCalledTimes(3)
  })

  it('routes Copilot runtime probes through Wry host git info', async () => {
    const capability = {
      available: true,
      reason: 'runtime at /runtime/copilot-runtime',
      runtime_path: '/runtime/copilot-runtime',
      sdk_version: '1.0.27-preview.1',
      min_protocol_version: 3,
    }
    const invoke = vi.fn().mockResolvedValueOnce(capability)
    installWryBridge({ invoke })
    await expect(new BackendClient().copilotProbe('/runtime')).resolves.toEqual(
      capability
    )
    expect(invoke).toHaveBeenCalledWith(
      'desktop.backend.git_info',
      expect.objectContaining({
        operation: { type: 'copilot_probe', runtime_root: '/runtime' },
      })
    )
  })

  it('rejects malformed Wry Copilot runtime probe responses', async () => {
    const invoke = vi.fn().mockResolvedValueOnce({
      available: true,
      reason: 'runtime',
      sdk_version: '1.0.27-preview.1',
    })
    installWryBridge({ invoke })
    await expect(new BackendClient().copilotProbe()).rejects.toMatchObject({
      code: 'invalid_response',
    })
  })

  it('routes Copilot model and quota metadata through Wry host git info', async () => {
    const account = { host: 'github.com', login: 'monalisa', id: 42 }
    const invoke = vi
      .fn()
      .mockResolvedValueOnce({ models: [{ id: 'model-a' }] })
      .mockResolvedValueOnce({
        quotaSnapshots: { chat: { usedRequests: 2 } },
      })
    installWryBridge({ invoke })
    const client = new BackendClient()
    await expect(client.copilotListModels(account)).resolves.toEqual([
      { id: 'model-a' },
    ])
    await expect(client.copilotQuotaSnapshots(account)).resolves.toEqual({
      chat: { usedRequests: 2 },
    })
    expect(invoke).toHaveBeenNthCalledWith(
      1,
      'desktop.backend.git_info',
      expect.objectContaining({
        operation: { type: 'copilot_list_models', account },
      })
    )
    expect(invoke).toHaveBeenNthCalledWith(
      2,
      'desktop.backend.git_info',
      expect.objectContaining({
        operation: { type: 'copilot_quota_snapshots', account },
      })
    )
  })

  it('rejects malformed Wry Copilot metadata responses', async () => {
    const account = { host: 'github.com', login: 'monalisa', id: 42 }
    const invoke = vi
      .fn()
      .mockResolvedValueOnce({ models: [{ name: 'missing id' }] })
      .mockResolvedValueOnce({ quotaSnapshots: { chat: null } })
    installWryBridge({ invoke })
    const client = new BackendClient()
    await expect(client.copilotListModels(account)).rejects.toMatchObject({
      code: 'invalid_response',
    })
    await expect(client.copilotQuotaSnapshots(account)).rejects.toMatchObject({
      code: 'invalid_response',
    })
  })

  it('discovers terminals and requests a repository subdirectory through Wry', async () => {
    const invoke = vi
      .fn()
      .mockResolvedValueOnce({
        terminals: [
          {
            name: 'Konsole',
            path: '/usr/bin/konsole',
            bundle_id: 'org.kde.konsole',
          },
        ],
      })
      .mockResolvedValueOnce({ launched: true })
      .mockResolvedValueOnce({ terminals: [{ name: 'Konsole', path: null }] })
    installWryBridge({ invoke })
    const client = new BackendClient()
    await expect(client.availableRustTerminals()).resolves.toEqual([
      {
        name: 'Konsole',
        path: '/usr/bin/konsole',
        bundleID: 'org.kde.konsole',
      },
    ])
    await client.openRepositoryTerminal('/repo', 'Konsole', '/repo/nested')
    expect(invoke).toHaveBeenLastCalledWith(
      'desktop.backend.git_info',
      expect.objectContaining({
        operation: {
          type: 'open_terminal',
          repository_path: '/repo',
          name: 'Konsole',
          directory: '/repo/nested',
        },
      })
    )
    await expect(client.availableRustTerminals()).rejects.toMatchObject({
      code: 'invalid_response',
    })
  })

  it('requests a custom terminal through Wry', async () => {
    const invoke = vi.fn().mockResolvedValueOnce({ launched: true })
    installWryBridge({ invoke })
    await new BackendClient().openCustomRepositoryTerminal(
      '/repo',
      '/repo/nested',
      {
        program: '/opt/custom-terminal',
        args: ['--open', '%TARGET_PATH%'],
        bundleID: 'com.example.terminal',
      }
    )
    expect(invoke).toHaveBeenCalledWith(
      'desktop.backend.git_info',
      expect.objectContaining({
        operation: {
          type: 'open_custom_terminal',
          repository_path: '/repo',
          directory: '/repo/nested',
          terminal: {
            program: '/opt/custom-terminal',
            args: ['--open', '%TARGET_PATH%'],
            bundle_id: 'com.example.terminal',
          },
        },
      })
    )
  })

  it('reports an interrupted terminal launch as uncertain and non-retryable', async () => {
    const invoke = vi.fn().mockRejectedValue({
      code: 'cancelled',
      message: 'interrupted',
      retryable: true,
    })
    installWryBridge({ invoke })
    await expect(
      new BackendClient().openRepositoryTerminal('/repo', 'Konsole', '/repo')
    ).rejects.toMatchObject({
      code: 'cancelled',
      retryable: false,
      message: expect.stringContaining('may have launched'),
    })
  })

  it('discovers graphical editors and launches the selected name through Wry', async () => {
    const invoke = vi
      .fn()
      .mockResolvedValueOnce({
        editors: [
          {
            name: 'Visual Studio Code',
            program: '/usr/bin/code',
            terminal: false,
            directories: true,
          },
          {
            name: 'Visual Studio Code Insiders',
            program: '/usr/bin/code-insiders',
            terminal: false,
            directories: true,
          },
          {
            name: 'Vim',
            program: '/usr/bin/vim',
            terminal: true,
            directories: true,
          },
        ],
      })
      .mockResolvedValue({ code: 0, stdout: '', stderr: '' })
    installWryBridge({ invoke })
    const client = new BackendClient()
    await expect(client.availableRustEditors()).resolves.toEqual([
      { editor: 'Visual Studio Code', path: '/usr/bin/code' },
      {
        editor: 'Visual Studio Code (Insiders)',
        path: '/usr/bin/code-insiders',
      },
    ])
    await client.openNamedRepositoryEditor(
      '/repo',
      'file.txt',
      'Visual Studio Code'
    )
    expect(invoke).toHaveBeenLastCalledWith(
      'desktop.backend.git_info',
      expect.objectContaining({
        operation: {
          type: 'open_named_editor',
          repository_path: '/repo',
          path: 'file.txt',
          name: 'Visual Studio Code',
        },
      })
    )
    await client.openNamedRepositoryEditor(
      '/repo',
      null,
      'Visual Studio Code (Insiders)'
    )
    expect(invoke).toHaveBeenLastCalledWith(
      'desktop.backend.git_info',
      expect.objectContaining({
        operation: {
          type: 'open_named_editor',
          repository_path: '/repo',
          path: null,
          name: 'Visual Studio Code Insiders',
        },
      })
    )
    await client.openGlobalGitConfigEditor('Visual Studio Code')
    expect(invoke).toHaveBeenLastCalledWith(
      'desktop.backend.git_info',
      expect.objectContaining({
        operation: {
          type: 'open_global_git_config_editor',
          name: 'Visual Studio Code',
        },
      })
    )
  })

  it('does not mark interrupted editor launches retryable', async () => {
    const invoke = vi.fn().mockRejectedValue({
      code: 'cancelled',
      message: 'interrupted',
      retryable: true,
    })
    installWryBridge({ invoke })
    await expect(
      new BackendClient().openNamedRepositoryEditor(
        '/repo',
        null,
        'Visual Studio Code'
      )
    ).rejects.toMatchObject({ code: 'cancelled', retryable: false })
    await expect(
      new BackendClient().openGlobalGitConfigEditor('Visual Studio Code')
    ).rejects.toMatchObject({
      code: 'cancelled',
      retryable: false,
      message: expect.stringContaining('may have launched'),
    })
  })

  it('uses typed Wry operations for host integrations and launches', async () => {
    const invoke = vi
      .fn()
      .mockResolvedValueOnce({ is_valid: true, bundle_id: null })
      .mockResolvedValueOnce(['--line', '%TARGET_PATH%'])
      .mockResolvedValueOnce({ code: 0 })
      .mockResolvedValueOnce({ code: 0 })
    installWryBridge({ invoke })
    const client = new BackendClient()
    await expect(
      client.validateCustomIntegrationPath('/opt/editor')
    ).resolves.toEqual({ isValid: true, bundleID: undefined })
    expect(invoke).toHaveBeenLastCalledWith(
      'desktop.backend.git_info',
      expect.objectContaining({
        operation: { type: 'validate_custom_integration', path: '/opt/editor' },
      })
    )
    await expect(
      client.parseWindowsIntegrationArguments('--line %TARGET_PATH%')
    ).resolves.toEqual(['--line', '%TARGET_PATH%'])
    const editor = {
      program: '/opt/editor',
      args: ['--line', '%TARGET_PATH%'],
      macosApp: false,
    }
    await client.openCustomRepositoryEditor('/repo', 'file.txt', editor)
    expect(invoke).toHaveBeenLastCalledWith(
      'desktop.backend.git_info',
      expect.objectContaining({
        operation: {
          type: 'open_custom_editor',
          repository_path: '/repo',
          path: 'file.txt',
          editor: {
            program: '/opt/editor',
            args: ['--line', '%TARGET_PATH%'],
            macos_app: false,
          },
        },
      })
    )
    await client.openCustomGlobalGitConfigEditor(editor)
    expect(invoke).toHaveBeenLastCalledWith(
      'desktop.backend.git_info',
      expect.objectContaining({
        operation: {
          type: 'open_custom_global_git_config_editor',
          editor: {
            program: '/opt/editor',
            args: ['--line', '%TARGET_PATH%'],
            macos_app: false,
          },
        },
      })
    )
  })

  it('does not retry a custom editor launch when its outcome is uncertain', async () => {
    const invoke = vi.fn().mockRejectedValue({
      code: 'cancelled',
      message: 'interrupted',
      retryable: true,
    })
    installWryBridge({ invoke })
    const editor = {
      program: '/opt/editor',
      args: ['%TARGET_PATH%'],
      macosApp: false,
    }
    await expect(
      new BackendClient().openCustomRepositoryEditor('/repo', null, editor)
    ).rejects.toMatchObject({
      code: 'cancelled',
      retryable: false,
      message: expect.stringContaining('may have launched'),
    })
  })

  it.each([
    ['timeout', 'timed out'],
    ['ETIMEDOUT', 'timed out'],
    ['disconnected', 'connection dropped'],
  ])(
    'marks a custom editor launch interrupted with %s as uncertain',
    async (code, message) => {
      const invoke = vi.fn().mockRejectedValue({ code, message })
      installWryBridge({ invoke })
      const editor = {
        program: '/opt/editor',
        args: ['%TARGET_PATH%'],
        macosApp: false,
      }
      await expect(
        new BackendClient().openCustomRepositoryEditor('/repo', null, editor)
      ).rejects.toMatchObject({
        code,
        retryable: false,
        message: `${message}. The editor may have launched; check before retrying.`,
      })
    }
  )

  it('does not rewrite a completed custom editor launch failure', async () => {
    const invoke = vi.fn().mockRejectedValue({
      code: 'spawn_failed',
      message: 'spawn failed',
      retryable: false,
    })
    installWryBridge({ invoke })
    const editor = {
      program: '/opt/editor',
      args: ['%TARGET_PATH%'],
      macosApp: false,
    }
    await expect(
      new BackendClient().openCustomRepositoryEditor('/repo', null, editor)
    ).rejects.toMatchObject({
      code: 'spawn_failed',
      message: 'spawn failed',
      retryable: false,
    })
  })

  it('does not duplicate the terminal uncertainty annotation', async () => {
    const invoke = vi.fn().mockRejectedValue({
      code: 'cancelled',
      message: 'interrupted',
      retryable: true,
    })
    installWryBridge({ invoke })
    await expect(
      new BackendClient().openRepositoryTerminal('/repo', 'Konsole', '/repo')
    ).rejects.toMatchObject({
      code: 'cancelled',
      retryable: false,
      message:
        'interrupted. The terminal may have launched; check before retrying.',
    })
  })

  it('marks an interrupted file manager reveal as uncertain', async () => {
    const invoke = vi.fn().mockRejectedValue({
      code: 'cancelled',
      message: 'interrupted',
      retryable: true,
    })
    installWryBridge({ invoke })
    await expect(
      new BackendClient().revealRegisteredRepository('/repo')
    ).rejects.toMatchObject({
      code: 'cancelled',
      retryable: false,
      message:
        'interrupted. The file manager may have opened; check before retrying.',
    })
  })

  it('validates lowercase object ids before assisted commit verification', async () => {
    const invoke = vi.fn()
    installWryBridge({ invoke })
    const client = new BackendClient()
    await expect(
      client.repositoryAssistedCommitVerifyCreatedCommit(
        '/repo',
        'A'.repeat(40),
        null,
        'b'.repeat(40)
      )
    ).rejects.toMatchObject({ code: 'invalid_request' })
    expect(invoke).not.toHaveBeenCalled()
  })

  it('validates assisted commit verification object ids in responses', async () => {
    const invoke = vi
      .fn()
      .mockResolvedValueOnce({
        replacement_or_graft: false,
        object_base64: Buffer.from('object').toString('base64'),
        hook_index_tree: 'c'.repeat(40),
      })
      .mockResolvedValueOnce({
        replacement_or_graft: false,
        object_base64: Buffer.from('object').toString('base64'),
        hook_index_tree: 'C'.repeat(40),
      })
    installWryBridge({ invoke })
    const client = new BackendClient()
    const result = await client.repositoryAssistedCommitVerifyCreatedCommit(
      '/repo',
      'a'.repeat(40),
      null,
      'b'.repeat(40)
    )
    expect(result.hookIndexTree).toBe('c'.repeat(40))
    expect(result.object.toString()).toBe('object')
    await expect(
      client.repositoryAssistedCommitVerifyCreatedCommit(
        '/repo',
        'a'.repeat(40),
        null,
        'b'.repeat(40)
      )
    ).rejects.toMatchObject({ code: 'invalid_response' })
  })

  it('resolves browser selection paths before binding the WebSocket repository', async () => {
    const client = new BackendClient()
    ;(client as unknown as { transport: 'ws' }).transport = 'ws'
    const repositoryType = vi
      .spyOn(client, 'repositoryType')
      .mockResolvedValue({
        kind: 'regular',
        topLevelWorkingDirectory: '/repo',
        gitDir: '/repo/.git',
      })
    const select = vi
      .spyOn(client, 'selectBrowserRepository')
      .mockResolvedValue()
    await client.selectBrowserRepositoryAtPath('/repo/nested')
    expect(repositoryType).toHaveBeenCalledWith('/repo/nested')
    expect(select).toHaveBeenLastCalledWith('/repo', true)
    repositoryType.mockResolvedValue({ kind: 'missing' })
    await client.selectBrowserRepositoryAtPath('/missing')
    expect(select).toHaveBeenLastCalledWith(null, true)

    const detached = new BackendClient()
    const detachedSelect = vi
      .spyOn(detached, 'selectBrowserRepository')
      .mockResolvedValue()
    await detached.selectBrowserRepositoryAtPath('/repo/nested')
    expect(detachedSelect).not.toHaveBeenCalled()
  })
})
