/**
 * Commit-checkpoint and selected-commit publication endpoints. Extracted
 * from the commit backend; behavior and wire validation are unchanged.
 */

import {
  BackendError,
  CommitCheckpoint,
  CommitCheckpointInspection,
  SelectedCommitSelection,
  backendFailure,
  invalidResponse,
  isCommitCheckpointState,
  toBackendError,
} from './client-support'
import type {
  BackendRequestOptions,
  ICommitHookProgress,
  IPublishedSelectedCommit,
} from './client-support'
import { isRecord } from '../lib/is-record'
import type { CopilotTransportKind, CopilotRequestFn } from './client-copilot'
import type { RepositoryReadFn } from './client-branch'

function uncertainCheckpointOutcome(error: unknown): BackendError {
  const cause = toBackendError(error)
  const guidance = 'inspect commit checkpoints before retrying'
  return new BackendError({
    code: cause.code,
    message: cause.message.includes(guidance)
      ? cause.message
      : `${cause.message}; ${guidance}`,
    retryable: false,
  })
}

export class CommitCheckpointBackend {
  public constructor(
    private readonly transportKind: CopilotTransportKind,
    private readonly requestFn: CopilotRequestFn,
    private readonly repositoryReadFn: RepositoryReadFn,
    private readonly respondHookDecisionFn: (
      requestId: unknown,
      decisionId: string,
      ignore: boolean
    ) => void
  ) {}

  private async commitCheckpointRequest(
    repositoryPath: string,
    operation: Record<string, unknown>,
    options: Pick<
      BackendRequestOptions,
      'signal' | 'deadlineMs' | 'onCommitEvent'
    > = {}
  ): Promise<unknown> {
    return this.transportKind() === 'wry'
      ? this.requestFn(
          'git_info',
          {
            operation: {
              type: 'commit_checkpoint',
              repository_path: repositoryPath,
              operation,
            },
          },
          options
        )
      : this.repositoryReadFn(
          repositoryPath,
          operation.method as string,
          operation,
          options
        )
  }

  async prepareSelectedCommit(
    repositoryPath: string,
    selection: SelectedCommitSelection,
    basis: string,
    options: Pick<BackendRequestOptions, 'signal' | 'deadlineMs'> = {}
  ): Promise<string> {
    if (!/^[a-f0-9]{64}$/.test(basis))
      throw backendFailure('invalid_request', 'Invalid commit review basis')
    const operation = {
      method: 'prepare_selected_commit',
      paths: selection.paths ?? [],
      remove_paths: selection.remove_paths ?? [],
      partial_selections: selection.partial_selections ?? [],
      allow_empty: selection.allow_empty ?? false,
      amend_head: selection.amend_head ?? null,
      expected_head: selection.expected_head ?? null,
      basis,
    }
    const size = new TextEncoder().encode(
      JSON.stringify({
        ...operation,
        id: Number.MAX_SAFE_INTEGER,
        repository_id: 'f'.repeat(64),
      })
    ).length
    if (size > (this.transportKind() === 'ws' ? 65_536 : 1_048_576))
      throw backendFailure(
        'invalid_request',
        'Selected commit preparation exceeds the transport limit'
      )
    let value: unknown
    try {
      value = await this.commitCheckpointRequest(
        repositoryPath,
        operation,
        options
      )
    } catch (error) {
      throw uncertainCheckpointOutcome(error)
    }
    if (
      !isRecord(value) ||
      value.state !== 'prepared' ||
      value.basis !== basis ||
      typeof value.id !== 'string' ||
      !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(
        value.id
      )
    )
      throw invalidResponse(
        'Preparation outcome is uncertain; inspect commit checkpoints'
      )
    return value.id
  }

  async publishSelectedCommit(
    repositoryPath: string,
    id: string,
    message: string,
    options: {
      readonly noVerify?: boolean
      readonly signOff?: boolean
      readonly allowLargeFiles?: boolean
      readonly signal?: AbortSignal
      readonly deadlineMs?: number
      readonly onHookProgress?: (progress: ICommitHookProgress) => void
      readonly onHookFailure?: (
        hookName: string,
        output: Uint8Array
      ) => Promise<'abort' | 'ignore'>
      readonly onOutput?: (output: {
        readonly stream: 'stdout' | 'stderr'
        readonly bytes: Uint8Array
      }) => void
    } = {}
  ): Promise<IPublishedSelectedCommit> {
    if (
      !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(
        id
      ) ||
      message.trim().length === 0 ||
      message.includes('\0')
    )
      throw backendFailure(
        'invalid_request',
        'Invalid commit checkpoint or message'
      )
    if (
      this.transportKind() === 'wry' &&
      (window as any).__desktop?.supportsCommitRequestProgress !== true
    )
      throw new BackendError({
        code: 'unsupported',
        message:
          'Request-owned commit progress requires a matching desktop backend',
        retryable: false,
      })
    const operation = {
      method: 'publish_selected_commit',
      checkpoint_id: id,
      message,
      no_verify: options.noVerify ?? false,
      sign_off: options.signOff ?? false,
      allow_large_files: options.allowLargeFiles ?? false,
      ...(options.onHookFailure === undefined
        ? {}
        : { interactive_hook_decision: true }),
    }
    const size = new TextEncoder().encode(
      JSON.stringify({
        ...operation,
        id: Number.MAX_SAFE_INTEGER,
        repository_id: 'f'.repeat(64),
      })
    ).length
    if (size > (this.transportKind() === 'ws' ? 65_536 : 1_048_576))
      throw backendFailure(
        'invalid_request',
        'Commit message exceeds the transport limit'
      )
    const decisions = new Set<string>()
    let active = true
    const onCommitEvent =
      this.transportKind() !== 'wry' &&
      options.onHookProgress === undefined &&
      options.onHookFailure === undefined &&
      options.onOutput === undefined
        ? undefined
        : (event: unknown) => {
            if (!isRecord(event)) return
            if (event.event === 'hook_decision') {
              const decisionId = event.decision_id
              const requestId = event.request_id
              if (
                typeof decisionId !== 'string' ||
                !/^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(
                  decisionId
                ) ||
                decisions.has(decisionId)
              )
                return
              const respond = (ignore: boolean) => {
                if (!active) return
                this.respondHookDecisionFn(requestId, decisionId, ignore)
              }
              if (decisions.size >= 256) {
                respond(false)
                return
              }
              decisions.add(decisionId)
              const hookName = event.hook_name
              const output = event.output
              if (
                typeof hookName !== 'string' ||
                !['pre-commit', 'prepare-commit-msg', 'commit-msg'].includes(
                  hookName
                ) ||
                typeof output !== 'string' ||
                output.length > 32768 ||
                !/^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/.test(
                  output
                ) ||
                options.onHookFailure === undefined
              ) {
                respond(false)
                return
              }
              const bytes = Uint8Array.from(atob(output), char =>
                char.charCodeAt(0)
              )
              void Promise.resolve()
                .then(() =>
                  active ? options.onHookFailure?.(hookName, bytes) : 'abort'
                )
                .then(
                  choice => respond(choice === 'ignore'),
                  () => respond(false)
                )
                .catch(() => {
                  /* A closed transport cannot receive a decision. */
                })
              return
            }
            if (event.checkpoint_id !== id) return
            if (
              event.event === 'commit_hook_progress' &&
              typeof event.hook_name === 'string' &&
              [
                'pre-commit',
                'prepare-commit-msg',
                'commit-msg',
                'post-commit',
                'post-rewrite',
                'pre-auto-gc',
              ].includes(event.hook_name) &&
              (event.status === 'started' ||
                event.status === 'finished' ||
                event.status === 'failed')
            ) {
              options.onHookProgress?.({
                hookName: event.hook_name,
                status: event.status,
              })
            } else if (
              event.event === 'commit_output' &&
              (event.stream === 'stdout' || event.stream === 'stderr') &&
              typeof event.data === 'string' &&
              event.data.length <= 10924 &&
              /^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/.test(
                event.data
              )
            ) {
              const decoded = atob(event.data)
              options.onOutput?.({
                stream: event.stream,
                bytes: Uint8Array.from(decoded, character =>
                  character.charCodeAt(0)
                ),
              })
            }
          }
    let value: unknown
    try {
      value = await this.commitCheckpointRequest(repositoryPath, operation, {
        signal: options.signal,
        deadlineMs: options.deadlineMs,
        onCommitEvent,
      }).finally(() => {
        active = false
      })
    } catch (error) {
      throw uncertainCheckpointOutcome(error)
    }
    if (
      !isRecord(value) ||
      value.id !== id ||
      value.state !== 'complete' ||
      typeof value.oid !== 'string' ||
      !/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(value.oid) ||
      typeof value.stdout !== 'string' ||
      value.stdout.length > 131_072 ||
      typeof value.stderr !== 'string' ||
      value.stderr.length > 131_072 ||
      typeof value.output_truncated !== 'boolean'
    )
      throw invalidResponse(
        'Commit outcome is uncertain; inspect commit checkpoints'
      )
    return {
      oid: value.oid,
      stdout: value.stdout,
      stderr: value.stderr,
      outputTruncated: value.output_truncated,
    }
  }

  async listCommitCheckpoints(
    repositoryPath: string
  ): Promise<ReadonlyArray<CommitCheckpoint>> {
    const value = await this.commitCheckpointRequest(repositoryPath, {
      method: 'list_commit_checkpoints',
    })
    if (
      !isRecord(value) ||
      !Array.isArray(value.checkpoints) ||
      value.checkpoints.length > 1000
    )
      throw invalidResponse('Invalid commit checkpoint history')
    const ids = new Set<string>()
    for (const item of value.checkpoints) {
      if (
        !isRecord(item) ||
        typeof item.id !== 'string' ||
        !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(
          item.id
        ) ||
        (item.state !== 'invalid' &&
          (!isCommitCheckpointState(item.state) ||
            !(
              item.head === null ||
              (typeof item.head === 'string' &&
                /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(item.head))
            ) ||
            !(
              item.branch === null ||
              (typeof item.branch === 'string' &&
                item.branch.length <= 4096 &&
                !item.branch.includes('\0'))
            )))
      )
        throw invalidResponse('Invalid commit checkpoint history')
      if (ids.has(item.id))
        throw invalidResponse('Duplicate commit checkpoint ID')
      ids.add(item.id)
    }
    return value.checkpoints as CommitCheckpoint[]
  }

  async forgetCommitCheckpoint(
    repositoryPath: string,
    id: string
  ): Promise<void> {
    if (
      !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(id)
    )
      throw backendFailure('invalid_request', 'Invalid commit checkpoint ID')
    let value: unknown
    try {
      value = await this.commitCheckpointRequest(repositoryPath, {
        method: 'forget_commit_checkpoint',
        checkpoint_id: id,
      })
    } catch (error) {
      throw uncertainCheckpointOutcome(error)
    }
    if (!isRecord(value) || value.id !== id || value.forgotten !== true)
      throw new BackendError({
        code: 'invalid_response',
        message:
          'Checkpoint deletion outcome is uncertain; inspect commit checkpoints',
        retryable: false,
      })
  }

  async inspectCommitCheckpoint(
    repositoryPath: string,
    id: string
  ): Promise<CommitCheckpointInspection> {
    if (
      !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(id)
    )
      throw backendFailure('invalid_request', 'Invalid commit checkpoint ID')
    const value = await this.commitCheckpointRequest(repositoryPath, {
      method: 'inspect_commit_checkpoint',
      checkpoint_id: id,
    })
    if (
      !isRecord(value) ||
      value.id !== id ||
      !isCommitCheckpointState(value.state) ||
      typeof value.basis !== 'string' ||
      !/^[a-f0-9]{64}$/.test(value.basis) ||
      !(
        value.prepared_oid === null ||
        (typeof value.prepared_oid === 'string' &&
          /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(value.prepared_oid))
      ) ||
      value.recorded_files_verified !== true ||
      value.index_coverage_verified !== true ||
      ![
        value.objects_verified,
        value.lfs_verified,
        value.shared_indexes_verified,
      ].every(
        count =>
          typeof count === 'number' &&
          Number.isSafeInteger(count) &&
          count >= 0 &&
          count <= 65536
      ) ||
      ![
        value.head_matches,
        value.branch_matches,
        value.index_matches,
        value.operation_matches,
      ].every(flag => typeof flag === 'boolean')
    )
      throw invalidResponse('Invalid commit checkpoint inspection')
    return value as unknown as CommitCheckpointInspection
  }

  async recoverPublishedCommitCheckpoint(
    repositoryPath: string,
    id: string
  ): Promise<string> {
    if (
      !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(id)
    )
      throw backendFailure('invalid_request', 'Invalid commit checkpoint ID')
    let value: unknown
    try {
      value = await this.commitCheckpointRequest(repositoryPath, {
        method: 'recover_published_commit_checkpoint',
        checkpoint_id: id,
      })
    } catch (error) {
      throw uncertainCheckpointOutcome(error)
    }
    if (
      !isRecord(value) ||
      value.id !== id ||
      value.state !== 'complete' ||
      typeof value.oid !== 'string' ||
      !/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(value.oid)
    )
      throw invalidResponse(
        'Recovery outcome is uncertain; inspect commit checkpoints'
      )
    return value.oid
  }

  async closeUnchangedCommitCheckpoint(
    repositoryPath: string,
    id: string
  ): Promise<void> {
    if (
      !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(id)
    )
      throw backendFailure('invalid_request', 'Invalid commit checkpoint ID')
    let value: unknown
    try {
      value = await this.commitCheckpointRequest(repositoryPath, {
        method: 'close_unchanged_commit_checkpoint',
        checkpoint_id: id,
      })
    } catch (error) {
      throw uncertainCheckpointOutcome(error)
    }
    if (!isRecord(value) || value.id !== id || value.state !== 'closed')
      throw invalidResponse(
        'Checkpoint outcome is uncertain; inspect commit checkpoints'
      )
  }

  async revalidateCommitCheckpoint(
    repositoryPath: string,
    id: string
  ): Promise<{ readonly basis: string; readonly matches: boolean }> {
    if (
      !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(id)
    )
      throw backendFailure('invalid_request', 'Invalid commit checkpoint ID')
    const value = await this.commitCheckpointRequest(repositoryPath, {
      method: 'revalidate_commit_checkpoint',
      checkpoint_id: id,
    })
    if (
      !isRecord(value) ||
      value.id !== id ||
      typeof value.basis !== 'string' ||
      !/^[a-f0-9]{64}$/.test(value.basis) ||
      typeof value.matches !== 'boolean'
    )
      throw invalidResponse('Invalid commit checkpoint revalidation')
    return { basis: value.basis, matches: value.matches }
  }

  async revertReviewedCommit(
    repositoryPath: string,
    commit: string,
    expected: {
      readonly head: string
      readonly branch: string | null
      readonly merge: boolean
    }
  ): Promise<void> {
    const oid = /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/
    if (
      !oid.test(commit) ||
      !oid.test(expected.head) ||
      (expected.branch !== null && !expected.branch.startsWith('refs/heads/'))
    )
      throw backendFailure(
        'invalid_request',
        'A reviewed commit and current branch are required'
      )
    const call = (
      method: 'renderer_revert_preview' | 'renderer_revert',
      extra: Record<string, unknown> = {}
    ) =>
      this.transportKind() === 'wry'
        ? this.requestFn('git_info', {
            operation: {
              type: 'revert_commit',
              repository_path: repositoryPath,
              operation: { method, commit, ...extra },
            },
          })
        : this.repositoryReadFn(repositoryPath, method, { commit, ...extra })
    const preview = await call('renderer_revert_preview')
    if (
      !isRecord(preview) ||
      typeof preview.basis !== 'string' ||
      !/^[a-f0-9]{64}$/.test(preview.basis) ||
      preview.commit !== commit ||
      preview.head !== expected.head ||
      preview.branch !== expected.branch ||
      preview.mainline !== (expected.merge ? 1 : null)
    )
      throw new BackendError({
        code: 'revert_changed',
        message:
          'The selected commit or current branch changed; refresh before reverting',
        retryable: false,
      })
    let value: unknown
    try {
      value = await call('renderer_revert', { basis: preview.basis })
    } catch (error) {
      const cause = toBackendError(error)
      throw new BackendError({
        code: cause.code,
        message: `${cause.message}; inspect HEAD, conflicts and revert state before retrying`,
        retryable: false,
      })
    }
    if (
      !isRecord(value) ||
      !Number.isSafeInteger(value.code) ||
      value.commit !== commit ||
      value.head_before !== expected.head ||
      typeof value.head_after !== 'string' ||
      !oid.test(value.head_after) ||
      typeof value.stderr !== 'string' ||
      typeof value.stdout !== 'string' ||
      !['complete', 'conflict', 'failed'].includes(String(value.outcome))
    )
      throw invalidResponse(
        'Revert outcome is uncertain; inspect HEAD and revert state'
      )
    if (
      value.outcome === 'complete' &&
      value.code === 0 &&
      value.head_after !== expected.head
    )
      return
    if (
      value.outcome === 'conflict' &&
      value.code !== 0 &&
      value.head_after === expected.head
    )
      throw new BackendError({
        code: 'revert_conflict',
        message:
          'Revert has conflicts; resolve them or abort the revert before continuing',
        retryable: false,
      })
    throw backendFailure(
      'revert_failed',
      `${value.stderr || 'Revert did not complete'}; inspect HEAD and revert state before retrying`
    )
  }
}
