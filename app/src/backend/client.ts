/**
 * Typed frontend client for Rust application operations. Owns transports (Wry via
 * `window.__desktop` and WebSocket via `desktop-rs serve`), error/cancel
 * semantics, subscriptions and reconnection.
 *
 * Transport selection is automatic:
 * - When `window.__desktop.invoke` exists (Tao/Wry shell with injected
 *   `web/ipc-shim.ts`), use Wry IPC. The shim already implements
 *   correlated `{__rpc,id,channel,args}` / `%RpcResult` and
 *   profile-dependent `PENDING_LIMIT`.
 * - Otherwise, when the page was served by the loopback bridge (Termux /
 *   `desktop-rs serve`, URL contains `#token=`), connect a WebSocket to
 *   `/ws`, authenticate with the session token and speak the bridge JSON
 *   protocol (`{id,method,request}` / `{id,result|error,error_code}`).
 *
 * Wry exposes typed repository reads and explicit trust requests; renderer
 * workflows still use existing shims until the remaining operations migrate.
 */

import { Capabilities, ReadyPayload } from './contracts'
import { isRecord } from '../lib/is-record'
import type { ReleaseMetadata } from '../models/release-notes'

/** Host-reported lstat fields for bounded filesystem reads. */

import {
  AskpassPromptHandler,
  BackendError,
  BackendRequestOptions,
  FetchFailure,
  FetchProgressChunk,
  ICommitHookProgress,
  PullFailure,
  PushFailure,
  RemoteProxy,
  WebSocketTransport,
  WryBridge,
  WryTransport,
  bridgeToken,
  registerAskpassPromptHandler,
  invalidResponse,
  backendFailure,
} from './client-support'
import { CopilotBackend } from './client-copilot'
import { CloneBackend } from './client-clone'
import { BranchBackend } from './client-branch'
import { IndexBackend } from './client-index'
import { RendererBackend } from './client-renderer'
import { CommitBackend } from './client-commit'
import { HostIntegrationBackend } from './client-host-integration'
import { RepositoryInfoBackend } from './client-repository-info'
import { RepositoryMutationBackend } from './client-repository-mutations'
import { OperationStateBackend } from './client-operation-state'
import { ConflictResolutionBackend } from './client-conflict-resolution'
import { RepositoryLifecycleBackend } from './client-repository-lifecycle'
import { ComparisonSession } from './client-comparison-session'
import { RemoteBackend } from './client-remote'
import { RebaseBackend } from './client-rebase'
import { MergeBackend } from './client-merge'
import { CheckoutBackend } from './client-checkout'
import { StashBackend } from './client-stash'
import { BlobBackend } from './client-blob'
import { RepositoryPathBackend } from './client-repository-paths'
import { RepositoryRefsBackend } from './client-repository-refs'
import { RefMutationBackend } from './client-ref-mutations'
import { DiscardRecoveryBackend } from './client-discard-recovery'
import {
  assertReleaseChangelogLimit,
  parseReleaseChangelog,
  revealRegisteredRepository,
} from './client-release-host'
import {
  ForwardedBackendMethods,
  forwardMethods,
  hostIntegrationBackendMethods,
  repositoryInfoBackendMethods,
  commitBackendMethods,
  checkoutBackendMethods,
  repositoryLifecycleBackendMethods,
  remoteBackendMethods,
  rendererBackendMethods,
  repositoryRefsBackendMethods,
  repositoryPathBackendMethods,
  cloneBackendMethods,
  refMutationBackendMethods,
  conflictResolutionBackendMethods,
  indexBackendMethods,
  repositoryMutationBackendMethods,
  mergeBackendMethods,
  branchBackendMethods,
  stashBackendMethods,
  blobBackendMethods,
  discardRecoveryBackendMethods,
  rebaseBackendMethods,
  operationStateBackendMethods,
  copilotBackendMethods,
} from './client-facade-forwarding'
export * from './client-support'
/** Domain methods forwarded to extracted backends; see `client-facade-forwarding`. */
// oxlint-disable-next-line typescript/no-empty-object-type -- Declaration merging adds the forwarded methods to the class type.
export interface BackendClient extends ForwardedBackendMethods {}

export class BackendClient {
  private wry: WryTransport | null = null
  private ws: WebSocketTransport | null = null
  private wsChangelog: WebSocketTransport | null = null
  private changelogRequests = 0
  private transport: 'wry' | 'ws' | 'none' = 'none'

  constructor() {
    const w =
      typeof window === 'undefined'
        ? undefined
        : ((window as any).__desktop as WryBridge | undefined)
    if (
      w &&
      w.__transport === undefined &&
      typeof w.invoke === 'function' &&
      typeof w.on === 'function'
    ) {
      this.wry = new WryTransport(w)
      this.transport = 'wry'
    } else {
      const token = typeof window === 'undefined' ? null : bridgeToken()
      if (token) {
        this.ws = new WebSocketTransport(token)
        this.transport = 'ws'
      }
    }
  }

  get transportKind(): 'wry' | 'ws' | 'none' {
    return this.transport
  }

  get isReady(): boolean {
    return this.transport === 'wry' || (this.ws?.ready ?? false)
  }

  /** Bind the browser bridge to the selected local repository. */
  async selectBrowserRepository(
    path: string | null,
    requesterRefreshes = false
  ): Promise<void> {
    if (this.transport !== 'ws') return
    const result =
      path === null
        ? await this.request('clear_repository', {})
        : await this.request('open_repository', {
            path,
            ...(requesterRefreshes && { requester_refreshes: true }),
          })
    if (path === null) {
      if (result !== null)
        throw invalidResponse('Invalid repository clear response')
    } else if (
      !isRecord(result) ||
      typeof result.root_id !== 'string' ||
      !/^[a-f0-9]{64}$/.test(result.root_id)
    ) {
      throw invalidResponse('Invalid repository selection response')
    }
  }

  /** Bind the browser bridge before the app refreshes the selected repository. */
  async selectBrowserRepositoryAtPath(path: string | null): Promise<void> {
    if (this.transport !== 'ws') return
    if (path === null) {
      await this.selectBrowserRepository(null)
      return
    }
    const type = await this.repositoryType(path)
    await this.selectBrowserRepository(
      type.kind === 'regular' ? type.topLevelWorkingDirectory : null,
      true
    )
  }

  async waitReady(): Promise<ReadyPayload> {
    if (this.transport === 'wry') {
      return { ready: true, version: 3, capabilities: this.wry!.capabilities() }
    }
    if (this.transport === 'ws') {
      return this.ws!.connect()
    }
    throw new BackendError({
      code: 'no_transport',
      message:
        'no backend transport attached (run via desktop-rs serve or Tao/Wry shell)',
      retryable: false,
    })
  }

  capabilities(): Capabilities {
    if (this.transport === 'wry') return this.wry!.capabilities()
    if (this.transport === 'ws') return this.ws!.capabilities()
    return { cancel: false, max_pending: 32 }
  }

  async request<T = unknown>(
    method: string,
    params: unknown,
    opts: BackendRequestOptions = {}
  ): Promise<T> {
    if (this.transport === 'wry')
      return this.wry!.request(method, params, opts) as Promise<T>
    if (this.transport === 'ws')
      return this.ws!.request(method, params, opts) as Promise<T>
    throw backendFailure('no_transport', 'no backend transport attached')
  }

  cancel(requestId: string): void {
    if (this.transport === 'wry') this.wry!.cancel(requestId)
    else if (this.transport === 'ws') this.ws!.cancel(requestId)
  }

  sendHookDecision(
    requestId: number,
    decisionId: string,
    ignoreFailure: boolean
  ): void {
    if (this.transport === 'ws') {
      this.ws!.hookDecision(requestId, decisionId, ignoreFailure)
    }
  }

  /** Dual-realm hook-decision dispatch — the single home for both branches. */
  private respondHookDecision(
    requestId: unknown,
    decisionId: string,
    ignore: boolean
  ): void {
    if (this.transport === 'wry') this.wry!.hookDecision(decisionId, ignore)
    else if (this.transport === 'ws' && typeof requestId === 'number')
      this.sendHookDecision(requestId, decisionId, ignore)
  }

  sendAskpassReply(
    requestId: number | undefined,
    promptId: string,
    secret: string | null
  ): void {
    if (this.transport === 'wry') this.wry!.askpassReply(promptId, secret)
    else if (this.transport === 'ws' && typeof requestId === 'number')
      this.ws!.askpassReply(requestId, promptId, secret)
  }

  /**
   * Register the single interactive SSH askpass handler. When no handler is
   * registered, prompts are refused immediately so ssh children never hang.
   */
  public setAskpassPromptHandler(handler: AskpassPromptHandler | null): void {
    registerAskpassPromptHandler(handler)
  }

  subscribe(event: string, listener: (...args: unknown[]) => void): () => void {
    if (this.transport === 'wry') return this.wry!.subscribe(event, listener)
    if (this.transport === 'ws') return this.ws!.subscribe(event, listener)
    return () => {}
  }

  close(): void {
    this.ws?.close()
    this.wsChangelog?.close()
  }

  /** Snapshot of current repository (ws) or health/capabilities (wry). */
  async snapshot(opts: BackendRequestOptions = {}): Promise<unknown> {
    if (this.transport === 'ws') return this.request('snapshot', {}, opts)
    if (this.transport === 'wry') {
      const health = (window as any).__desktop as
        | { health?: () => unknown }
        | undefined
      if (typeof health?.health === 'function') return health.health()
      return { version: 3, capabilities: this.wry!.capabilities() }
    }
    throw backendFailure('no_transport', 'no backend transport attached')
  }

  /** Read a specific repository through the native shell's Rust core. */
  async readRepositoryState(
    repositoryPath: string,
    method: 'snapshot' | 'status'
  ): Promise<unknown> {
    if (this.transport !== 'wry') {
      throw backendFailure(
        'unsupported',
        'repository-scoped Wry reads require the desktop shell'
      )
    }
    return this.wry!.request(
      'read',
      { repository_path: repositoryPath, method },
      {}
    )
  }

  private async repositoryRead(
    repositoryPath: string,
    method: string,
    params: Record<string, unknown>,
    options: BackendRequestOptions = {}
  ): Promise<unknown> {
    if (this.transport === 'wry') {
      return this.wry!.request(
        'read',
        { ...params, repository_path: repositoryPath, method },
        options
      )
    } else if (this.transport === 'ws') {
      // The request names its repository, so the server resolves it for this
      // request alone; no selection is read or changed in between.
      return this.request(method, params, {
        ...options,
        repositoryPath,
      })
    } else {
      throw backendFailure(
        'unsupported',
        'repository-scoped reads require a backend transport'
      )
    }
  }

  // Host-integration domain — delegated to the extracted HostIntegrationBackend module.
  private readonly hostIntegrationBackend = new HostIntegrationBackend(
    () => this.transport,
    (method, params, opts) => this.request(method, params, opts),
    (repositoryPath, method, params, options) =>
      this.repositoryRead(repositoryPath, method, params, options)
  )

  // Comparison-session machinery — mutex + snapshot upload/decode protocol.
  private readonly comparisonSession = new ComparisonSession(
    () => this.transport,
    (method, params) => this.request(method, params),
    (repositoryPath, method, params) =>
      this.repositoryRendererRequest(
        repositoryPath,
        method as 'renderer_resolution_begin',
        params
      )
  )

  private readonly blobBackend = new BlobBackend(
    this.comparisonSession,
    (repositoryPath, method, params) =>
      this.repositoryRendererRequest(repositoryPath, method, params)
  )

  /** Reveal a saved repository with the host's fixed file manager command. */
  async revealRegisteredRepository(
    repositoryPath: string,
    options: BackendRequestOptions = {}
  ): Promise<void> {
    return revealRegisteredRepository(
      this.transport,
      (method, params, opts) => this.request(method, params, opts),
      repositoryPath,
      options
    )
  }

  /** Read the public Desktop changelog through the Rust host. */
  async releaseChangelog(
    channel: 'beta' | 'test' | null,
    limit?: number
  ): Promise<ReadonlyArray<ReleaseMetadata>> {
    assertReleaseChangelogLimit(limit)

    let value: unknown
    if (this.transport === 'wry') {
      value = await this.request(
        'git_info',
        {
          operation: {
            type: 'release_changelog',
            channel,
            limit: limit ?? null,
          },
        },
        { deadlineMs: 40_000 }
      )
    } else if (this.transport === 'ws') {
      // Release notes can take up to 30 seconds over the network. The bridge
      // serializes each connection, so use a separate authenticated connection
      // to keep repository operations responsive.
      const changelog = (this.wsChangelog ??= this.ws!.auxiliary())
      this.changelogRequests++
      try {
        value = await changelog.request(
          'release_changelog',
          {
            channel,
            limit: limit ?? null,
          },
          { deadlineMs: 40_000 }
        )
      } finally {
        this.changelogRequests--
        if (this.changelogRequests === 0 && this.wsChangelog === changelog) {
          this.wsChangelog = null
          changelog.close()
        }
      }
    } else {
      throw backendFailure(
        'unsupported',
        'Changelog requires a Rust backend transport'
      )
    }
    return parseReleaseChangelog(value)
  }

  // Repository metadata, Git configuration, LFS and creation-file domain.
  private readonly repositoryInfoBackend = new RepositoryInfoBackend(
    () => this.transport,
    (method, params, opts) => this.request(method, params, opts),
    (repositoryPath, method, params, options) =>
      this.repositoryRead(repositoryPath, method, params, options)
  )

  // Commit domain — delegated to the extracted CommitBackend module.
  private readonly commitBackend = new CommitBackend(
    () => this.transport,
    (method, params, opts) => this.request(method, params, opts),
    (repositoryPath, method, params, options) =>
      this.repositoryRead(repositoryPath, method, params, options),
    (repositoryPath, method, params) =>
      this.repositoryRendererRequest(
        repositoryPath,
        method as 'renderer_resolution_begin',
        params
      ),
    (requestId, decisionId, ignore) =>
      this.respondHookDecision(requestId, decisionId, ignore),
    this.comparisonSession
  )

  // Repository initialization and effective-identity domain.
  private readonly repositoryLifecycleBackend = new RepositoryLifecycleBackend(
    () => this.transport,
    (method, params, opts) => this.request(method, params, opts),
    (repositoryPath, method, params, options) =>
      this.repositoryRead(repositoryPath, method, params, options)
  )

  // Remote domain — delegated to the extracted RemoteBackend module.
  private readonly remoteBackend = new RemoteBackend(
    () => this.transport,
    (method, params, opts) => this.request(method, params, opts),
    (repositoryPath, method, params, options) =>
      this.repositoryRead(repositoryPath, method, params, options),
    (requestId, decisionId, ignoreFailure) =>
      this.sendHookDecision(requestId, decisionId, ignoreFailure),
    (decisionId, ignore) => this.wry!.hookDecision(decisionId, ignore)
  )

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
    return this.remoteBackend.pullRepositoryRemote(
      repositoryPath,
      request,
      onProgress,
      onReviewed
    )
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
    return this.remoteBackend.fetchRepositoryRemote(
      repositoryPath,
      remote,
      expectedUrl,
      recurseSubmodules,
      isBackgroundTask,
      expectedSamlOwner,
      onProgress,
      refspec,
      proxy
    )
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
    return this.remoteBackend.pushRepositoryRemote(
      repositoryPath,
      request,
      onProgress,
      checkDestinations,
      onHookProgress,
      signal,
      onHookFailure,
      onSpawnVerification
    )
  }

  // renderer domain — delegated to the extracted RendererBackend module.
  private readonly rendererBackend = new RendererBackend(
    () => this.transport,
    (method, params, opts) => this.request(method, params, opts),
    (repositoryPath, method, params, options) =>
      this.repositoryRead(repositoryPath, method, params, options),
    this.comparisonSession
  )

  private async repositoryRendererRequest(
    repositoryPath: string,
    method:
      | 'renderer_commit_diff'
      | 'renderer_compare_diff'
      | 'renderer_compare_changes'
      | 'renderer_staged_diff'
      | 'renderer_resolution_begin'
      | 'renderer_resolution_append'
      | 'renderer_resolution_diff'
      | 'renderer_compare_diff_chunk'
      | 'renderer_compare_diff_release'
      | 'renderer_blob_prefix'
      | 'renderer_blob_snapshot'
      | 'renderer_blob_chunk'
      | 'renderer_working_diff'
      | 'renderer_working_file'
      | 'renderer_working_file_metadata'
      | 'renderer_write_working_file'
      | 'diff_detail'
      | 'select_diff'
      | 'select_renamed_diff'
      | 'discard_preview'
      | 'discard'
      | 'undo_discard'
      | 'list_discards'
      | 'forget_discard'
      | 'discard_batch_preview'
      | 'discard_batch'
      | 'conflict_detail'
      | 'stage_conflict'
      | 'resolve_conflict',
    params: Record<string, unknown>
  ): Promise<unknown> {
    return this.rendererBackend.repositoryRendererRequest(
      repositoryPath,
      method,
      params
    )
  }

  // Ref, identity and branch-query domain — delegated to the extracted RepositoryRefsBackend module.
  private readonly repositoryRefsBackend = new RepositoryRefsBackend(
    () => this.transport,
    (method, params, opts) => this.request(method, params, opts),
    (repositoryPath, method, params, options) =>
      this.repositoryRead(repositoryPath, method, params, options)
  )

  // Repository path and classification domain — delegated to the extracted RepositoryPathBackend module.
  private readonly repositoryPathBackend = new RepositoryPathBackend(
    () => this.transport,
    (method, params, opts) => this.request(method, params, opts),
    (repositoryPath, method, params, options) =>
      this.repositoryRead(repositoryPath, method, params, options)
  )

  // Clone domain — delegated to the extracted CloneBackend module.
  private readonly cloneBackend = new CloneBackend(
    () => this.transport,
    (method, params, opts) => this.request(method, params, opts)
  )

  // Worktree, tag and reset domain — delegated to the extracted RefMutationBackend module.
  private readonly refMutationBackend = new RefMutationBackend(
    () => this.transport,
    (method, params, opts) => this.request(method, params, opts),
    (repositoryPath, method, params, options) =>
      this.repositoryRead(repositoryPath, method, params, options)
  )

  // Checkout domain — delegated to the extracted CheckoutBackend module.
  private readonly checkoutBackend = new CheckoutBackend(
    () => this.transport,
    (method, params, opts) => this.request(method, params, opts),
    (repositoryPath, method, params, options) =>
      this.repositoryRead(repositoryPath, method, params, options),
    (repositoryPath, paths, action) =>
      this.repositoryMutateIndex(repositoryPath, paths, action)
  )

  // Working-file, conflict-resolution snapshot and index-verification domain.
  private readonly conflictResolutionBackend = new ConflictResolutionBackend(
    () => this.transport,
    (method, params, opts) => this.request(method, params, opts),
    (repositoryPath, method, params, options) =>
      this.repositoryRead(repositoryPath, method, params, options),
    (repositoryPath, method, params) =>
      this.repositoryRendererRequest(
        repositoryPath,
        method as 'renderer_resolution_begin',
        params
      ),
    this.comparisonSession
  )

  // index domain — delegated to the extracted IndexBackend module.
  private readonly indexBackend = new IndexBackend(
    () => this.transport,
    (method, params, opts) => this.request(method, params, opts),
    (repositoryPath, method, params, options) =>
      this.repositoryRead(repositoryPath, method, params, options),
    (repositoryPath, method, params) =>
      this.repositoryRendererRequest(
        repositoryPath,
        method as 'renderer_resolution_begin',
        params
      ),
    (repositoryPath, paths, action) =>
      this.repositoryMutateIndex(repositoryPath, paths, action)
  )

  private async repositoryClearIndex(
    repositoryPath: string,
    remove: boolean
  ): Promise<void> {
    return this.indexBackend.repositoryClearIndex(repositoryPath, remove)
  }

  async repositoryRemoveIndexAll(repositoryPath: string): Promise<void> {
    return this.repositoryClearIndex(repositoryPath, true)
  }

  // Guarded repository mutation domain — ref transactions, index reset/checkout,
  // initial HEAD deletion and submodules.
  private readonly repositoryMutationBackend = new RepositoryMutationBackend(
    () => this.transport,
    (method, params, opts) => this.request(method, params, opts),
    (repositoryPath, method, params, options) =>
      this.repositoryRead(repositoryPath, method, params, options),
    (requestId, decisionId, ignore) =>
      this.respondHookDecision(requestId, decisionId, ignore)
  )

  /** Run a prepared ref transaction while the owning renderer verifies state. */
  async repositoryUpdateRefWithVerification(
    repositoryPath: string,
    input: {
      readonly reference: string
      readonly old_value: string
      readonly new_value: string | null
      readonly reason?: string
      readonly environment?: Record<string, string | undefined>
    },
    verify: () => Promise<void>,
    options: BackendRequestOptions = {}
  ): Promise<void> {
    return this.repositoryMutationBackend.repositoryUpdateRefWithVerification(
      repositoryPath,
      input,
      verify,
      options
    )
  }

  private async repositoryMutateIndex(
    repositoryPath: string,
    paths: ReadonlyArray<string>,
    action: 'checkout' | 'reset' | 'head'
  ): Promise<void> {
    return this.repositoryMutationBackend.repositoryMutateIndex(
      repositoryPath,
      paths,
      action
    )
  }

  // Merge domain — delegated to the extracted MergeBackend module.
  private readonly mergeBackend = new MergeBackend(
    () => this.transport,
    (method, params, opts) => this.request(method, params, opts),
    (repositoryPath, method, params, options) =>
      this.repositoryRead(repositoryPath, method, params, options)
  )

  // Branch-lifecycle domain — delegated to the extracted BranchBackend module.
  private readonly branchBackend = new BranchBackend(
    () => this.transport,
    (method, params, opts) => this.request(method, params, opts),
    (repositoryPath, method, params, options) =>
      this.repositoryRead(repositoryPath, method, params, options)
  )

  // Stash domain — delegated to the extracted StashBackend module.
  private readonly stashBackend = new StashBackend(
    () => this.transport,
    (method, params, opts) => this.request(method, params, opts),
    (repositoryPath, method, params, options) =>
      this.repositoryRead(repositoryPath, method, params, options)
  )

  // Discard-recovery domain — delegated to the extracted DiscardRecoveryBackend module.
  private readonly discardRecoveryBackend = new DiscardRecoveryBackend(
    (repositoryPath, method, params) =>
      this.repositoryRendererRequest(repositoryPath, method, params)
  )

  // Rebase domain — delegated to the extracted RebaseBackend module.
  private readonly rebaseBackend = new RebaseBackend(
    () => this.transport,
    (method, params, opts) => this.request(method, params, opts),
    (repositoryPath, method, params, options) =>
      this.repositoryRead(repositoryPath, method, params, options)
  )

  // Cherry-pick operation state and repository status domain.
  private readonly operationStateBackend = new OperationStateBackend(
    () => this.transport,
    (method, params, opts) => this.request(method, params, opts),
    (repositoryPath, method, params, options) =>
      this.repositoryRead(repositoryPath, method, params, options)
  )

  // ---------------------------------------------------------------------------
  // Copilot — typed operations exposed by the Rust service. The existing
  // renderer assistant flows still use the SDK until their account, model,
  // provider, rules and diff-selection behavior has migrated.
  // ---------------------------------------------------------------------------

  private async repositoryCopilot(
    repositoryPath: string,
    method: 'copilot_commit_diff_detail' | 'copilot_generate_commit_message',
    params: Record<string, unknown>,
    options: BackendRequestOptions
  ): Promise<unknown> {
    if (this.transport === 'wry') {
      return this.request(
        'copilot',
        { repository_path: repositoryPath, operation: { ...params, method } },
        options
      )
    }
    return this.repositoryRead(repositoryPath, method, params, options)
  }

  // Copilot domain — delegated to the extracted CopilotBackend module.
  private readonly copilotBackend = new CopilotBackend(
    () => this.transport,
    (method, params, opts) => this.request(method, params, opts),
    (repositoryPath, method, params, options) =>
      this.repositoryCopilot(repositoryPath, method, params, options)
  )

  static {
    forwardMethods(
      this.prototype,
      (client: BackendClient) => client.hostIntegrationBackend,
      hostIntegrationBackendMethods
    )
    forwardMethods(
      this.prototype,
      (client: BackendClient) => client.repositoryInfoBackend,
      repositoryInfoBackendMethods
    )
    forwardMethods(
      this.prototype,
      (client: BackendClient) => client.commitBackend,
      commitBackendMethods
    )
    forwardMethods(
      this.prototype,
      (client: BackendClient) => client.checkoutBackend,
      checkoutBackendMethods
    )
    forwardMethods(
      this.prototype,
      (client: BackendClient) => client.repositoryLifecycleBackend,
      repositoryLifecycleBackendMethods
    )
    forwardMethods(
      this.prototype,
      (client: BackendClient) => client.remoteBackend,
      remoteBackendMethods
    )
    forwardMethods(
      this.prototype,
      (client: BackendClient) => client.rendererBackend,
      rendererBackendMethods
    )
    forwardMethods(
      this.prototype,
      (client: BackendClient) => client.repositoryRefsBackend,
      repositoryRefsBackendMethods
    )
    forwardMethods(
      this.prototype,
      (client: BackendClient) => client.repositoryPathBackend,
      repositoryPathBackendMethods
    )
    forwardMethods(
      this.prototype,
      (client: BackendClient) => client.cloneBackend,
      cloneBackendMethods
    )
    forwardMethods(
      this.prototype,
      (client: BackendClient) => client.refMutationBackend,
      refMutationBackendMethods
    )
    forwardMethods(
      this.prototype,
      (client: BackendClient) => client.conflictResolutionBackend,
      conflictResolutionBackendMethods
    )
    forwardMethods(
      this.prototype,
      (client: BackendClient) => client.indexBackend,
      indexBackendMethods
    )
    forwardMethods(
      this.prototype,
      (client: BackendClient) => client.repositoryMutationBackend,
      repositoryMutationBackendMethods
    )
    forwardMethods(
      this.prototype,
      (client: BackendClient) => client.mergeBackend,
      mergeBackendMethods
    )
    forwardMethods(
      this.prototype,
      (client: BackendClient) => client.branchBackend,
      branchBackendMethods
    )
    forwardMethods(
      this.prototype,
      (client: BackendClient) => client.stashBackend,
      stashBackendMethods
    )
    forwardMethods(
      this.prototype,
      (client: BackendClient) => client.blobBackend,
      blobBackendMethods
    )
    forwardMethods(
      this.prototype,
      (client: BackendClient) => client.discardRecoveryBackend,
      discardRecoveryBackendMethods
    )
    forwardMethods(
      this.prototype,
      (client: BackendClient) => client.rebaseBackend,
      rebaseBackendMethods
    )
    forwardMethods(
      this.prototype,
      (client: BackendClient) => client.operationStateBackend,
      operationStateBackendMethods
    )
    forwardMethods(
      this.prototype,
      (client: BackendClient) => client.copilotBackend,
      copilotBackendMethods
    )
  }
}

// Singleton — shared by all stores; renderer subscribes/proxies once.
let singleton: BackendClient | null = null
export function backend(): BackendClient {
  if (!singleton) singleton = new BackendClient()
  return singleton
}

/**
 * Test seam: route `backend()` to a specific client (for example one attached
 * to a real Rust server), or restore the default with `null`.
 */
export function overrideBackendForTests(client: BackendClient | null): void {
  singleton = client
}
