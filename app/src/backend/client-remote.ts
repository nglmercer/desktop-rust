/**
 * Remote domain endpoints for the backend client: remote management,
 * pull/fetch/push and head refreshes — including validation. Extracted from client.ts; behavior unchanged.
 */

import {
  BackendError,
  backendFailure,
  invalidResponse,
  toBackendError,
  validateRemoteProxy,
} from './client-support'
import type {
  FetchErrorKind,
  FetchFailure,
  FetchProgressChunk,
  PullFailure,
  PushErrorKind,
  PushFailure,
  RemoteProxy,
  ICommitHookProgress,
} from './client-support'
import { isRecord } from '../lib/is-record'
import type { CopilotTransportKind, CopilotRequestFn } from './client-copilot'
import {
  fetchErrorKinds,
  FetchPreviewUnsupported,
  NativePushHooksUnsupported,
  pushErrorKinds,
  serializeGitEnvironment,
} from './client-support'
import type { RepositoryReadFn } from './client-branch'

export type RepositoryMutateIndexFn = (
  repositoryPath: string,
  paths: ReadonlyArray<string>,
  action: 'checkout' | 'reset' | 'head'
) => Promise<void>

export class RemoteBackend {
  public constructor(
    private readonly transportKind: CopilotTransportKind,
    private readonly requestFn: CopilotRequestFn,
    private readonly repositoryReadFn: RepositoryReadFn,
    private readonly sendHookDecisionFn: (
      requestId: number,
      decisionId: string,
      ignoreFailure: boolean
    ) => void,
    private readonly wryHookDecisionFn: (
      decisionId: string,
      ignore: boolean
    ) => void
  ) {}

  async repositorySafeFetchRemotes(
    repositoryPath: string
  ): Promise<ReadonlyArray<{
    readonly name: string
    readonly url: string
  }> | null> {
    const value =
      this.transportKind() === 'wry'
        ? await this.repositoryReadFn(repositoryPath, 'safe_fetch_remotes', {})
        : await this.requestFn('repository_safe_fetch_remotes', {
            path: repositoryPath,
          })
    if (value === null) return null
    if (
      !Array.isArray(value) ||
      value.length > 1000 ||
      !value.every(
        remote =>
          isRecord(remote) &&
          typeof remote.name === 'string' &&
          remote.name.length > 0 &&
          typeof remote.url === 'string' &&
          remote.url.length > 0
      )
    ) {
      throw invalidResponse('Invalid remote discovery response')
    }
    return value as Array<{ name: string; url: string }>
  }

  async repositorySafeRemoteUrl(
    repositoryPath: string,
    name: string
  ): Promise<
    | { readonly kind: 'resolved'; readonly url: string }
    | { readonly kind: 'missing' | 'unsupported' }
  > {
    const value =
      this.transportKind() === 'wry'
        ? await this.repositoryReadFn(repositoryPath, 'safe_remote_url', {
            remote_name: name,
          })
        : await this.requestFn('repository_safe_remote_url', {
            path: repositoryPath,
            name,
          })
    if (
      isRecord(value) &&
      (value.kind === 'missing' || value.kind === 'unsupported')
    )
      return { kind: value.kind }
    if (
      isRecord(value) &&
      value.kind === 'resolved' &&
      typeof value.url === 'string' &&
      value.url.length > 0 &&
      value.url.length <= 16384
    )
      return { kind: 'resolved', url: value.url }
    throw invalidResponse('Invalid remote URL response')
  }

  async manageRepositoryRemote(
    repositoryPath: string,
    action:
      | {
          readonly type: 'add' | 'set_url'
          readonly name: string
          readonly url: string
        }
      | { readonly type: 'remove'; readonly name: string }
      | {
          readonly type: 'ensure_branch_fetch'
          readonly name: string
          readonly branch: string
        }
  ): Promise<'updated' | 'unsupported'> {
    const params = { path: repositoryPath, action }
    if (
      this.transportKind() !== 'wry' &&
      new TextEncoder().encode(
        JSON.stringify({
          ...params,
          method: 'manage_repository_remote',
          id: Number.MAX_SAFE_INTEGER,
        })
      ).length > 65536
    ) {
      throw backendFailure(
        'invalid_request',
        'Remote update exceeds the bridge request limit'
      )
    }
    const value =
      this.transportKind() === 'wry'
        ? await this.requestFn('git_info', {
            operation: {
              type: 'manage_remote',
              repository_path: repositoryPath,
              action,
            },
          })
        : await this.requestFn('manage_repository_remote', params)
    if (
      !isRecord(value) ||
      (value.kind !== 'updated' && value.kind !== 'unsupported')
    ) {
      throw new BackendError({
        code: 'invalid_response',
        message:
          'Invalid remote update response; inspect Git configuration before retrying',
        retryable: false,
      })
    }
    return value.kind
  }

  async repositoryAssistedCommitRemotePushUrls(
    repositoryPath: string,
    remote: string,
    all: boolean,
    environment?: Record<string, string | undefined>
  ): Promise<{ exitCode: number; stdout: string; stderr: string }> {
    if (remote.length === 0 || remote.length > 4096 || remote.includes('\0'))
      throw backendFailure('invalid_request', 'Invalid remote name')
    const value = await this.repositoryReadFn(
      repositoryPath,
      'assisted_commit_remote_push_urls',
      { remote, all, environment: serializeGitEnvironment(environment) }
    )
    if (
      isRecord(value) &&
      (value.exit_code === 0 || value.exit_code === 2) &&
      typeof value.stdout === 'string' &&
      value.stdout.length <= 16 * 1024 * 1024 &&
      typeof value.stderr === 'string' &&
      value.stderr.length <= 16 * 1024 * 1024
    ) {
      return {
        exitCode: value.exit_code,
        stdout: value.stdout,
        stderr: value.stderr,
      }
    }
    throw invalidResponse('Invalid remote push URL response')
  }

  async refreshRepositoryRemoteHead(
    repositoryPath: string,
    remote: string,
    expectedUrl: string,
    isBackgroundTask: boolean
  ): Promise<void | 'unsupported'> {
    const request = {
      remote,
      expected_url: expectedUrl,
      recurse_submodules: false,
      is_background_task: isBackgroundTask,
    }
    const call = (
      method: 'renderer_remote_head_preview' | 'renderer_remote_head',
      extra: Record<string, unknown> = {}
    ) =>
      this.transportKind() === 'wry'
        ? this.requestFn(
            'git_info',
            {
              operation: {
                type: 'fetch_remote',
                repository_path: repositoryPath,
                operation: { method, request, ...extra },
              },
            },
            method === 'renderer_remote_head' ? { deadlineMs: 3_600_000 } : {}
          )
        : this.repositoryReadFn(
            repositoryPath,
            method,
            { request, ...extra },
            method === 'renderer_remote_head' ? { deadlineMs: 3_600_000 } : {}
          )
    const preview = await call('renderer_remote_head_preview')
    if (isRecord(preview) && preview.kind === 'unsupported') {
      if (this.transportKind() === 'wry') return 'unsupported'
      throw backendFailure(
        'unsupported',
        'Remote HEAD cannot be reviewed by this backend'
      )
    }
    if (
      !isRecord(preview) ||
      preview.remote !== remote ||
      typeof preview.basis !== 'string' ||
      !/^[a-f0-9]{64}$/.test(preview.basis)
    )
      throw invalidResponse('Invalid remote HEAD review')
    let result: unknown
    try {
      result = await call('renderer_remote_head', { basis: preview.basis })
    } catch (error) {
      const cause = toBackendError(error)
      throw new BackendError({
        code: cause.code,
        message:
          'Remote HEAD outcome is uncertain; inspect the remote reference before retrying',
        retryable: false,
      })
    }
    if (
      !isRecord(result) ||
      !Number.isSafeInteger(result.code) ||
      ![0, 1, 128].includes(result.code as number)
    )
      throw new BackendError({
        code: 'git_error',
        message:
          'Unable to update remote HEAD; inspect the remote reference before retrying',
        retryable: false,
      })
  }

  async pullRepositoryRemote(
    repositoryPath: string,
    request: {
      readonly remote: string
      readonly expected_url: string
      readonly no_verify: boolean
      readonly report_progress: boolean
      readonly require_hook_callbacks: boolean
      readonly expected_saml_owner?: string
      readonly proxy?: RemoteProxy
      readonly move_submodules_aside?: boolean
    },
    onProgress?: (chunk: FetchProgressChunk) => void,
    onReviewed?: () => void
  ): Promise<PullFailure | undefined> {
    if (
      onProgress &&
      this.transportKind() === 'wry' &&
      typeof (window as any).__desktop?.invokeWithProgress !== 'function'
    ) {
      throw new FetchPreviewUnsupported('Native pull progress is unavailable')
    }
    validateRemoteProxy(request.proxy, 'pull')
    const call = (
      method: 'renderer_pull_preview' | 'renderer_pull',
      extra: Record<string, unknown> = {}
    ) => {
      const options =
        method === 'renderer_pull' ? { onProgress, deadlineMs: 3_600_000 } : {}
      return this.transportKind() === 'wry'
        ? this.requestFn(
            'git_info',
            {
              operation: {
                type: 'fetch_remote',
                repository_path: repositoryPath,
                operation: { method, request, ...extra },
              },
            },
            options
          )
        : this.repositoryReadFn(
            repositoryPath,
            method,
            { request, ...extra },
            options
          )
    }
    let preview: unknown
    try {
      preview = await call('renderer_pull_preview')
    } catch (error) {
      // Older Wry hosts reject an unknown operation while decoding this
      // read-only preview. No Git mutation has been admitted at this point.
      if (
        this.transportKind() === 'wry' &&
        toBackendError(error).message.endsWith('invalid Git identity request')
      ) {
        throw new FetchPreviewUnsupported(
          'Native pull is unavailable in this host'
        )
      }
      throw error
    }
    if (
      isRecord(preview) &&
      ['unsupported', 'unsupported_hooks'].includes(String(preview.kind))
    ) {
      throw new FetchPreviewUnsupported(
        'Pull requires functionality not available in the native backend'
      )
    }
    if (
      !isRecord(preview) ||
      preview.remote !== request.remote ||
      typeof preview.basis !== 'string' ||
      !/^[a-f0-9]{64}$/.test(preview.basis)
    ) {
      throw invalidResponse('Invalid pull review')
    }
    onReviewed?.()
    let result: unknown
    try {
      result = await call('renderer_pull', { basis: preview.basis })
    } catch (error) {
      const cause = toBackendError(error)
      throw new BackendError({
        code: cause.code,
        message:
          'Pull outcome is uncertain; inspect the repository before retrying',
        retryable: false,
      })
    }
    if (
      !isRecord(result) ||
      !Number.isSafeInteger(result.code) ||
      (result.error_kind !== null &&
        !(
          typeof result.error_kind === 'string' &&
          (fetchErrorKinds.includes(result.error_kind as FetchErrorKind) ||
            [
              'merge_conflicts',
              'rebase_conflicts',
              'merge_local_changes',
              'rebase_local_changes',
              'local_changes_overwritten',
              'unrelated_histories',
              'config_lock_exists',
              'no_matching_remote_branch',
              'no_existing_remote_branch',
              'missing_upstream',
            ].includes(result.error_kind))
        ))
    ) {
      throw invalidResponse('Pull outcome is uncertain; inspect the repository')
    }
    if (
      result.submodule_transitions !== undefined &&
      (!Array.isArray(result.submodule_transitions) ||
        result.submodule_transitions.length > 1000 ||
        !result.submodule_transitions.every(
          path =>
            typeof path === 'string' &&
            path.length > 0 &&
            path.length <= 4096 &&
            !path.includes('\0')
        ))
    ) {
      throw invalidResponse('Invalid pull submodule recovery metadata')
    }
    if (result.code === 0) {
      if (result.error_kind !== null)
        throw invalidResponse('Invalid pull result; inspect the repository')
      return
    }
    const submoduleTransitions = result.submodule_transitions as
      | ReadonlyArray<string>
      | undefined
    return {
      exitCode: result.code as number,
      errorKind: result.error_kind as PullFailure['errorKind'],
      ...(submoduleTransitions === undefined ? {} : { submoduleTransitions }),
    }
  }

  async fetchRepositoryRemote(
    repositoryPath: string,
    remote: string,
    expectedUrl: string,
    recurseSubmodules: boolean,
    isBackgroundTask = false,
    expectedSamlOwner?: string,
    onProgress?: (chunk: FetchProgressChunk) => void,
    refspec?: string,
    proxy?: RemoteProxy
  ): Promise<FetchFailure | undefined> {
    if (
      onProgress &&
      this.transportKind() === 'wry' &&
      typeof (window as any).__desktop?.invokeWithProgress !== 'function'
    ) {
      throw backendFailure(
        'unsupported',
        'Native fetch progress is unavailable'
      )
    }
    validateRemoteProxy(proxy, 'fetch')
    const request = {
      remote,
      expected_url: expectedUrl,
      recurse_submodules: recurseSubmodules,
      is_background_task: isBackgroundTask,
      report_progress: onProgress !== undefined,
      ...(expectedSamlOwner === undefined
        ? {}
        : { expected_saml_owner: expectedSamlOwner }),
      ...(refspec === undefined ? {} : { refspec }),
      ...(proxy === undefined ? {} : { proxy }),
    }
    const call = (
      method: 'renderer_fetch_preview' | 'renderer_fetch',
      extra: Record<string, unknown> = {}
    ) => {
      const options =
        method === 'renderer_fetch' ? { onProgress, deadlineMs: 3_600_000 } : {}
      return this.transportKind() === 'wry'
        ? this.requestFn(
            'git_info',
            {
              operation: {
                type: 'fetch_remote',
                repository_path: repositoryPath,
                operation: { method, request, ...extra },
              },
            },
            options
          )
        : this.repositoryReadFn(
            repositoryPath,
            method,
            { request, ...extra },
            options
          )
    }
    const preview = await call('renderer_fetch_preview')
    if (isRecord(preview) && preview.kind === 'unsupported')
      throw new FetchPreviewUnsupported('Fetch URL cannot be safely reviewed')
    if (
      !isRecord(preview) ||
      preview.remote !== remote ||
      preview.recurse_submodules !== recurseSubmodules ||
      (refspec !== undefined && preview.refspec !== refspec) ||
      typeof preview.basis !== 'string' ||
      !/^[a-f0-9]{64}$/.test(preview.basis)
    )
      throw invalidResponse('Invalid fetch review')
    let result: unknown
    try {
      result = await call('renderer_fetch', { basis: preview.basis })
    } catch (error) {
      const cause = toBackendError(error)
      throw new BackendError({
        code: cause.code,
        message:
          'Fetch outcome is uncertain; inspect remote refs and FETCH_HEAD before retrying',
        retryable: false,
      })
    }
    if (
      !isRecord(result) ||
      !Number.isSafeInteger(result.code) ||
      (result.error_kind !== null &&
        !(
          typeof result.error_kind === 'string' &&
          fetchErrorKinds.includes(result.error_kind as FetchErrorKind)
        ))
    )
      throw new BackendError({
        code: 'invalid_response',
        message:
          'Fetch outcome is uncertain; inspect remote refs and FETCH_HEAD',
        retryable: false,
      })
    if (result.code === 0) {
      if (result.error_kind !== null)
        throw invalidResponse('Invalid fetch result')
      return
    }
    return {
      exitCode: result.code as number,
      errorKind: result.error_kind as FetchErrorKind | null,
    }
  }

  async pushRepositoryRemote(
    repositoryPath: string,
    request: {
      readonly fence_ids?: ReadonlyArray<string>
      readonly remote: string
      readonly expected_url: string
      readonly local_branch: string
      readonly remote_branch: string | null
      readonly tags: ReadonlyArray<string>
      readonly force_with_lease: boolean
      readonly no_verify: boolean
      readonly report_progress: boolean
      readonly require_hook_callbacks: boolean
      readonly interactive_hook_decision?: boolean
      readonly proxy?: RemoteProxy
      readonly account?: {
        readonly host: string
        readonly login: string
        readonly id: number
      }
      readonly assisted?: {
        readonly expected_tip: string
        readonly remote_ref: string
        readonly raw_push_url: string
        readonly push_url_source: 'push-url' | 'fetch-url'
        readonly configured_url: string
        readonly config_parameters: string
      }
    },
    onProgress?: (chunk: FetchProgressChunk) => void,
    checkDestinations?: (destinations: ReadonlyArray<string>) => Promise<void>,
    onHookProgress?: (event: ICommitHookProgress) => void,
    signal?: AbortSignal,
    onHookFailure?: (output: Uint8Array) => Promise<'abort' | 'ignore'>,
    onSpawnVerification?: () => Promise<void>
  ): Promise<PushFailure | undefined> {
    if (
      (onProgress ||
        request.require_hook_callbacks ||
        onSpawnVerification !== undefined) &&
      this.transportKind() === 'wry' &&
      typeof (window as any).__desktop?.invokeWithProgress !== 'function'
    ) {
      throw backendFailure('unsupported', 'Native push progress is unavailable')
    }
    validateRemoteProxy(request.proxy, 'push')
    if (
      request.account !== undefined &&
      (!isRecord(request.account) ||
        typeof request.account.host !== 'string' ||
        request.account.host.length === 0 ||
        request.account.host.length > 4096 ||
        /[\x00-\x1f\x7f-\x9f]/.test(request.account.host) ||
        typeof request.account.login !== 'string' ||
        request.account.login.length === 0 ||
        request.account.login.length > 256 ||
        /[\x00-\x1f\x7f-\x9f]/.test(request.account.login) ||
        !Number.isSafeInteger(request.account.id) ||
        request.account.id <= 0)
    ) {
      throw backendFailure('invalid_request', 'Invalid push account')
    }
    if (request.account !== undefined && request.assisted !== undefined) {
      throw new BackendError({
        code: 'invalid_request',
        message:
          'Push account credentials cannot be combined with assisted publication',
        retryable: false,
      })
    }
    if (
      request.assisted !== undefined &&
      (!/^(?:[0-9a-f]{40}|[0-9a-f]{64})$/.test(request.assisted.expected_tip) ||
        !request.assisted.remote_ref.startsWith('refs/heads/') ||
        request.assisted.remote_ref.length > 4096 ||
        request.assisted.raw_push_url.length === 0 ||
        request.assisted.raw_push_url.length > 16 * 1024 ||
        request.assisted.raw_push_url.includes('\0') ||
        request.assisted.configured_url.length === 0 ||
        request.assisted.configured_url.length > 16 * 1024 ||
        request.assisted.configured_url.includes('\0') ||
        request.assisted.config_parameters.length > 256 * 1024 ||
        request.assisted.config_parameters.includes('\0'))
    ) {
      throw backendFailure('invalid_request', 'Invalid assisted push request')
    }
    let spawnVerificationSeen = false
    let spawnVerificationError: unknown
    const call = (
      method: 'renderer_push_preview' | 'renderer_push',
      extra: Record<string, unknown> = {}
    ) => {
      const options =
        method === 'renderer_push'
          ? {
              onProgress,
              signal,
              deadlineMs: 3_600_000,
              onCommitEvent:
                request.require_hook_callbacks ||
                onSpawnVerification !== undefined
                  ? (event: unknown) => {
                      if (
                        isRecord(event) &&
                        event.event === 'commit_hook_progress' &&
                        event.checkpoint_id === 'push' &&
                        event.hook_name === 'pre-push' &&
                        (event.status === 'started' ||
                          event.status === 'finished' ||
                          event.status === 'failed')
                      ) {
                        onHookProgress?.({
                          hookName: event.hook_name,
                          status: event.status,
                        })
                      } else if (
                        isRecord(event) &&
                        event.event === 'hook_decision' &&
                        typeof event.decision_id === 'string' &&
                        /^[0-9a-f-]{36}$/.test(event.decision_id)
                      ) {
                        const decisionId = event.decision_id
                        const requestId = event.request_id
                        const respond = (ignore: boolean) => {
                          if (this.transportKind() === 'wry') {
                            this.wryHookDecisionFn(decisionId, ignore)
                          } else if (
                            this.transportKind() === 'ws' &&
                            typeof requestId === 'number'
                          ) {
                            this.sendHookDecisionFn(
                              requestId,
                              decisionId,
                              ignore
                            )
                          }
                        }
                        try {
                          if (
                            onSpawnVerification !== undefined &&
                            !spawnVerificationSeen
                          ) {
                            spawnVerificationSeen = true
                            Promise.resolve()
                              .then(onSpawnVerification)
                              .then(
                                () => respond(true),
                                error => {
                                  spawnVerificationError = error
                                  respond(false)
                                }
                              )
                            return
                          }
                          if (
                            typeof event.output !== 'string' ||
                            event.output.length > 32768
                          ) {
                            respond(false)
                            return
                          }
                          const output = Uint8Array.from(
                            atob(event.output),
                            character => character.charCodeAt(0)
                          )
                          Promise.resolve(
                            onHookFailure?.(output) ?? 'abort'
                          ).then(
                            value => respond(value === 'ignore'),
                            () => respond(false)
                          )
                        } catch {
                          respond(false)
                        }
                      }
                    }
                  : undefined,
            }
          : {}
      return this.transportKind() === 'wry'
        ? this.requestFn(
            'git_info',
            {
              operation: {
                type: 'fetch_remote',
                repository_path: repositoryPath,
                operation: { method, request, ...extra },
              },
            },
            options
          )
        : this.repositoryReadFn(
            repositoryPath,
            method,
            { request, ...extra },
            options
          )
    }
    const preview = await call('renderer_push_preview')
    if (isRecord(preview) && preview.kind === 'unsupported')
      throw new FetchPreviewUnsupported('Push URL cannot be safely reviewed')
    if (isRecord(preview) && preview.kind === 'unsupported_hooks')
      throw new NativePushHooksUnsupported(
        'This push requires pre-push hook interaction, which is not yet supported in the Rust shell'
      )
    if (
      !isRecord(preview) ||
      !isRecord(preview.request) ||
      typeof preview.basis !== 'string' ||
      !/^[a-f0-9]{64}$/.test(preview.basis) ||
      !Array.isArray(preview.destinations) ||
      preview.destinations.length === 0 ||
      preview.destinations.length > 32 ||
      preview.destinations.some(value => typeof value !== 'string')
    ) {
      throw invalidResponse('Invalid push review')
    }
    const reviewedRequest = preview.request
    const normalize = (value: unknown): unknown => {
      if (value === undefined) return null
      if (Array.isArray(value)) return value.map(normalize)
      if (isRecord(value)) {
        return Object.fromEntries(
          Object.keys(value)
            .sort()
            .map(key => [key, normalize(value[key])])
        )
      }
      return value
    }
    if (
      Object.entries(request).some(
        ([key, value]) =>
          JSON.stringify(normalize(reviewedRequest[key])) !==
          JSON.stringify(normalize(value))
      )
    ) {
      throw invalidResponse('Invalid push review')
    }
    await checkDestinations?.(preview.destinations)
    let result: unknown
    try {
      result = await call('renderer_push', { basis: preview.basis })
    } catch (error) {
      if (spawnVerificationError !== undefined) throw spawnVerificationError
      if (
        spawnVerificationSeen &&
        error instanceof Error &&
        error.message.includes('Push entry verification was rejected')
      ) {
        throw error
      }
      throw new BackendError({
        code: 'push_outcome_uncertain',
        message:
          'Push outcome is uncertain; inspect the remote before retrying',
        retryable: false,
      })
    }
    if (
      !isRecord(result) ||
      !Number.isSafeInteger(result.code) ||
      (result.hook_failed !== undefined &&
        typeof result.hook_failed !== 'boolean') ||
      (result.error_kind !== null &&
        !(
          typeof result.error_kind === 'string' &&
          (fetchErrorKinds.includes(result.error_kind as FetchErrorKind) ||
            pushErrorKinds.includes(result.error_kind as PushErrorKind))
        ))
    )
      throw backendFailure(
        'push_outcome_uncertain',
        'Push outcome is uncertain; inspect the remote'
      )
    if (result.code === 0) {
      if (result.error_kind !== null || result.hook_failed === true)
        throw backendFailure(
          'push_outcome_uncertain',
          'Invalid push result; inspect the remote'
        )
      return
    }
    return {
      exitCode: result.code as number,
      errorKind: result.error_kind as FetchErrorKind | PushErrorKind | null,
      hookFailed: result.hook_failed === true,
    }
  }
}
