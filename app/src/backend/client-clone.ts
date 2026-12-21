/**
 * Clone domain endpoints for the backend client: destination probing,
 * plain and selected clones, and staging-preserving recovery — including
 * all input and response validation. Extracted from client.ts; behavior unchanged.
 */

import {
  backendFailure,
  invalidResponse,
  isBackendGitPath,
  validateRemoteProxy,
} from './client-support'
import type {
  BackendRequestOptions,
  INativeCloneCompletion,
  INativeCloneRecoveryRecord,
  INativeCloneRecoveryResult,
  INativeCloneRequest,
} from './client-support'
import { isRecord } from '../lib/is-record'
import type { CopilotTransportKind, CopilotRequestFn } from './client-copilot'

export class CloneBackend {
  public constructor(
    private readonly transportKind: CopilotTransportKind,
    private readonly requestFn: CopilotRequestFn
  ) {}

  async cloneDestinationStatus(
    path: string,
    url?: string
  ): Promise<
    | 'missing'
    | 'empty'
    | 'not_empty'
    | 'existing_clone'
    | 'not_directory'
    | 'dangling_symlink'
    | 'unreadable'
  > {
    const urlField = url === undefined ? {} : { url }
    const value =
      this.transportKind() === 'wry'
        ? await this.requestFn('git_info', {
            operation: { type: 'clone_destination_status', path, ...urlField },
          })
        : await this.requestFn('clone_destination_status', {
            path,
            ...urlField,
          })
    if (
      value !== 'missing' &&
      value !== 'empty' &&
      value !== 'not_empty' &&
      value !== 'existing_clone' &&
      value !== 'not_directory' &&
      value !== 'dangling_symlink' &&
      value !== 'unreadable'
    ) {
      throw invalidResponse('Invalid clone destination response')
    }
    return value
  }

  /** List pending selected-clone recoveries without exposing credentials. */
  async listNativeCloneRecoveries(): Promise<
    ReadonlyArray<INativeCloneRecoveryRecord>
  > {
    const value =
      this.transportKind() === 'wry'
        ? await this.requestFn('git_info', {
            operation: { type: 'list_clone_recoveries' },
          })
        : await this.requestFn('list_clone_recoveries', {
            report_recovery_status: true,
          })
    if (!Array.isArray(value) || value.length > 1024) {
      throw invalidResponse('Invalid clone recovery response')
    }
    return value.map(record => {
      if (
        !isRecord(record) ||
        typeof record.id !== 'string' ||
        !/^[a-f0-9-]{36}$/.test(record.id) ||
        !isBackendGitPath(record.destination) ||
        !isBackendGitPath(record.stage) ||
        typeof record.recoverable !== 'boolean'
      ) {
        throw invalidResponse('Invalid clone recovery response')
      }
      return {
        id: record.id,
        destination: record.destination,
        stage: record.stage,
        recoverable: record.recoverable,
      }
    })
  }

  /** Clone without a renderer-mediated account through the typed host operation. */
  async cloneRepository(
    input: {
      readonly url: string
      readonly path: string
      readonly branch?: string
      readonly default_branch?: string
      readonly proxy?: { readonly http?: string; readonly https?: string }
      readonly allow_protocol?: string
      readonly config_parameters?: string
      readonly account?: {
        readonly host: string
        readonly login: string
        readonly id: number
      }
    },
    options: BackendRequestOptions = {}
  ): Promise<void> {
    validateRemoteProxy(input.proxy, 'clone')
    if (
      input.account !== undefined &&
      (!isRecord(input.account) ||
        typeof input.account.host !== 'string' ||
        input.account.host.length === 0 ||
        input.account.host.length > 4096 ||
        /[\x00-\x1f\x7f-\x9f]/.test(input.account.host) ||
        typeof input.account.login !== 'string' ||
        input.account.login.length === 0 ||
        input.account.login.length > 256 ||
        /[\x00-\x1f\x7f-\x9f]/.test(input.account.login) ||
        !Number.isSafeInteger(input.account.id) ||
        input.account.id <= 0)
    ) {
      throw backendFailure('invalid_request', 'Invalid clone account')
    }
    if (
      input.allow_protocol !== undefined &&
      (input.allow_protocol.length > 4096 ||
        [...input.allow_protocol].some(character => {
          const code = character.codePointAt(0) ?? 0
          return code === 0 || code <= 31 || (code >= 127 && code <= 159)
        }))
    ) {
      throw new TypeError('Invalid clone protocol allowlist')
    }
    if (
      input.config_parameters !== undefined &&
      (input.config_parameters.length > 256 * 1024 ||
        input.config_parameters.includes('\0'))
    ) {
      throw backendFailure('invalid_request', 'Invalid clone config parameters')
    }
    const request = {
      ...input,
      recursive: true,
      report_progress: options.onProgress !== undefined,
    }
    if (this.transportKind() === 'wry') {
      await this.requestFn(
        'git_info',
        { operation: { type: 'clone', ...request } },
        options
      )
      return
    }
    await this.requestFn('clone_repository', request, options)
  }

  /** Clone into an unselected destination with the explicitly selected account. */
  async cloneSelectedRepository(
    input: INativeCloneRequest,
    options: BackendRequestOptions = {}
  ): Promise<INativeCloneCompletion> {
    const value =
      this.transportKind() === 'wry'
        ? await this.requestFn(
            'git_info',
            { operation: { type: 'clone_selected', ...input } },
            options
          )
        : await this.requestFn(
            'clone_repository',
            {
              ...input,
              recursive: false,
              report_progress: true,
              report_retained_staging: true,
            },
            options
          )
    if (
      !isRecord(value) ||
      value.kind !== 'clone_completed_unselected' ||
      !isRecord(value.record) ||
      !isBackendGitPath(value.record.path) ||
      !isBackendGitPath(value.retained_staging)
    ) {
      throw invalidResponse('Invalid clone completion response')
    }
    return {
      kind: 'clone_completed_unselected',
      record: { path: value.record.path },
      retained_staging: value.retained_staging,
    }
  }

  /** Recover a ready selected clone while retaining its staging path. */
  async recoverNativeClone(
    recoveryId: string,
    options: BackendRequestOptions = {}
  ): Promise<INativeCloneRecoveryResult> {
    const value =
      this.transportKind() === 'wry'
        ? await this.requestFn(
            'git_info',
            { operation: { type: 'recover_clone', recovery_id: recoveryId } },
            options
          )
        : await this.requestFn(
            'recover_clone',
            { recovery_id: recoveryId, report_retained_staging: true },
            options
          )
    if (
      !isRecord(value) ||
      !isBackendGitPath(value.path) ||
      !isBackendGitPath(value.retained_staging)
    ) {
      throw invalidResponse('Invalid clone recovery completion response')
    }
    return { path: value.path, retained_staging: value.retained_staging }
  }
}
