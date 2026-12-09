import { Account, IAccountIdentity } from '../../models/account'
import { Author } from '../../models/author'
import { Branch } from '../../models/branch'
import { BranchesTab } from '../../models/branches-tab'
import { CloneRepositoryTab } from '../../models/clone-repository-tab'
import { PullRequest } from '../../models/pull-request'
import {
  Repository,
  isForkedRepositoryContributingToParent,
} from '../../models/repository'
import { TipState } from '../../models/tip'
import {
  isRepositoryGitPaused,
  withRepositoryGitOperation,
} from '../git/repository-operation'
import { IRevertProgress } from '../../models/progress'
import { PopupType } from '../../models/popup'
import {
  ApplicationTheme,
  setPersistedTheme,
} from '../../ui/lib/application-theme'
import { SelectionType } from '../app-state'
import { findEditorOrDefault } from '../editors'
import { getRepositoryType, RepositoryType } from '../git'
import {
  installGlobalLFSFilters,
  installLFSHooks,
  isUsingLFS,
} from '../git/lfs'
import {
  chooseAccountForRemoteRepository,
  isAccessibleRepository,
  matchGitHubRepository,
  toAnonymousMatch,
  matchExistingRepository,
} from '../repository-matching'
import { setNumber, setBoolean, getBoolean } from '../local-storage'
import { ManualConflictResolution } from '../../models/manual-conflict-resolution'
import { findAssociatedPullRequest } from '../helpers/pull-request-matching'
import { MultiCommitOperationStepKind } from '../../models/multi-commit-operation'
import { externalEditorKey, tabSizeKey } from './app-store-constants'
import { AppStoreOperations06 } from './app-store-operations-06'

/**
 * Dependency-ordered implementation slice of `AppStore`. These layers keep
 * the former single-file store modular without changing method behavior.
 */
export class AppStoreOperations07 extends AppStoreOperations06 {
  protected updateSelectedExternalEditor(
    selectedEditor: string | null
  ): Promise<void> {
    this.selectedExternalEditor = selectedEditor

    // Make sure we keep the resolved (cached) editor
    // in sync when the user changes their editor choice.
    return this._resolveCurrentEditor()
  }

  /**
   * Refresh indicator in repository list for a specific repository
   */
  protected refreshIndicatorForRepository = async (repository: Repository) => {
    if (isRepositoryGitPaused(repository.path)) {
      this.assistedCommits.readers.deferRefresh(repository)
      return
    }
    return withRepositoryGitOperation(repository.path, 'read', () =>
      this.refreshIndicatorForRepositoryCore(repository)
    )
  }

  public _setExternalEditor(selectedEditor: string) {
    const promise = this.updateSelectedExternalEditor(selectedEditor)
    localStorage.setItem(externalEditorKey, selectedEditor)
    this.emitUpdate()

    this.updateMenuLabelsForSelectedRepository()
    return promise
  }

  public async _setAppFocusState(isFocused: boolean): Promise<void> {
    if (this.appIsFocused !== isFocused) {
      this.appIsFocused = isFocused
      this.emitUpdate()
    }

    if (this.appIsFocused) {
      this.repositoryIndicatorUpdater.resume()
      if (this.selectedRepository instanceof Repository) {
        this.startPullRequestUpdater(this.selectedRepository)
        // if we're in the tutorial and we don't have an editor yet, check for one!
        if (this.tutorialState.isPickEditorStep()) {
          await this._resolveCurrentEditor()
        }
      }
    } else {
      this.repositoryIndicatorUpdater.pause()
      this.stopPullRequestUpdater()
    }
  }

  public async _addRepositories(
    paths: ReadonlyArray<string>
  ): Promise<ReadonlyArray<Repository>> {
    const addedRepositories = new Array<Repository>()
    const lfsRepositories = new Array<Repository>()
    const invalidPaths = new Array<string>()

    for (const path of paths) {
      const clonedAssignment =
        this.cloningRepositoriesStore.takeCompletedAssignment(path)
      const repositoryType = await getRepositoryType(path).catch(e => {
        log.error('Could not determine repository type', e)
        return { kind: 'missing' } as RepositoryType
      })

      if (repositoryType.kind === 'unsafe') {
        const repository = await this.repositoriesStore.addRepository(
          path,
          undefined,
          { missing: true }
        )

        addedRepositories.push(repository)
        continue
      }

      if (repositoryType.kind === 'regular') {
        const validatedPath = repositoryType.topLevelWorkingDirectory
        log.info(`[AppStore] adding repository at ${validatedPath} to store`)

        const repositories = await this.repositoriesStore.getAll()
        const existing = matchExistingRepository(repositories, validatedPath)

        // We don't have to worry about repositoryWithRefreshedGitHubRepository
        // and isUsingLFS if the repo already exists in the app.
        if (existing !== undefined) {
          addedRepositories.push(existing)
          continue
        }

        const addedRepo = await this.repositoriesStore.addRepository(
          validatedPath,
          repositoryType.gitDir
        )

        // initialize the remotes for this new repository to ensure it can fetch
        // it's GitHub-related details using the GitHub API (if applicable)
        const gitStore = this.gitStoreCache.get(addedRepo)
        await gitStore.loadRemotes()

        const remote = gitStore.defaultRemote
        const accounts = await this.accountsStore.getAll()
        const assignment =
          clonedAssignment !== undefined
            ? clonedAssignment
            : remote === null
              ? null
              : await chooseAccountForRemoteRepository(
                  accounts,
                  remote.url,
                  validatedPath,
                  (repository, candidates) =>
                    this._chooseRepositoryAccount(repository, candidates)
                ).catch(e => {
                  // Add the repository unassigned rather than leaving it
                  // half-added.
                  this.emitError(e)
                  return null
                })
        let refreshedRepo = addedRepo
        if (assignment != null) {
          const gitHubRepository = isAccessibleRepository(assignment)
            ? await this.repositoriesStore.upsertGitHubRepository(
                assignment.account.endpoint,
                assignment.apiRepository,
                assignment.account.login
              )
            : await this.repositoriesStore.upsertGitHubRepositoryFromMatch(
                assignment
              )
          refreshedRepo = await this.repositoriesStore.setGitHubRepository(
            addedRepo,
            gitHubRepository,
            assignment.account.login
          )
        } else if (remote !== null) {
          const match = matchGitHubRepository(accounts, remote.url)
          if (match !== null) {
            const { account, owner, name } = match
            const gitHubRepository =
              await this.repositoriesStore.upsertGitHubRepositoryFromMatch(
                toAnonymousMatch(account.endpoint, owner, name)
              )
            refreshedRepo = await this.repositoriesStore.setGitHubRepository(
              addedRepo,
              gitHubRepository
            )
          }
        }
        this.adoptRepository(refreshedRepo)
        const usingLFS = await this.isUsingLFS(refreshedRepo)
        addedRepositories.push(refreshedRepo)

        if (usingLFS) {
          lfsRepositories.push(refreshedRepo)
        }
      } else {
        invalidPaths.push(path)
      }
    }

    if (invalidPaths.length > 0) {
      this.emitError(new Error(this.getInvalidRepoPathsMessage(invalidPaths)))
    }

    if (lfsRepositories.length > 0) {
      this._showPopup({
        type: PopupType.InitializeLFS,
        repositories: lfsRepositories,
      })
    }

    return addedRepositories
  }

  protected updateRevertProgress(
    repository: Repository,
    progress: IRevertProgress | null
  ) {
    this.repositoryStateCache.update(repository, () => ({
      revertProgress: progress,
    }))

    if (this.isSelectedRepository(repository)) {
      this.emitUpdate()
    }
  }

  /** This shouldn't be called directly. See `Dispatcher`. */

  public async _installGlobalLFSFilters(force: boolean): Promise<void> {
    try {
      await installGlobalLFSFilters(force)
    } catch (error) {
      this.emitError(error)
    }
  }

  protected async isUsingLFS(repository: Repository): Promise<boolean> {
    try {
      return await isUsingLFS(repository)
    } catch {
      return false
    }
  }

  public async _installLFSHooks(
    repositories: ReadonlyArray<Repository>
  ): Promise<void> {
    for (const repo of repositories) {
      try {
        // At this point we've asked the user if we should install them, so
        // force installation.
        await installLFSHooks(repo, true)
      } catch (error) {
        this.emitError(error)
      }
    }
  }

  public _changeCloneRepositoriesTab(tab: CloneRepositoryTab): Promise<void> {
    this.selectedCloneRepositoryTab = tab

    this.emitUpdate()

    return Promise.resolve()
  }

  /** This shouldn't be called directly. See `Dispatcher`. */

  public _changeCloneRepositoriesAccount(account: IAccountIdentity): void {
    this.selectedCloneAccount = {
      endpoint: account.endpoint,
      login: account.login,
    }
    this.emitUpdate()
  }

  /**
   * Request a refresh of the list of repositories that
   * the provided account has explicit permissions to access.
   * See ApiRepositoriesStore for more details.
   */
  public _refreshApiRepositories(account: Account) {
    return this.apiRepositoriesStore.loadRepositories(account)
  }

  public _changeBranchesTab(tab: BranchesTab): Promise<void> {
    this.selectedBranchesTab = tab

    this.emitUpdate()

    return Promise.resolve()
  }

  public async _showGitHubExplore(repository: Repository): Promise<void> {
    const { gitHubRepository } = repository
    if (!gitHubRepository || gitHubRepository.htmlURL === null) {
      return
    }

    const url = new URL(gitHubRepository.htmlURL)
    url.pathname = '/explore'

    await this._openInBrowser(url.toString())
  }

  public async _createPullRequest(
    repository: Repository,
    baseBranch?: Branch
  ): Promise<void> {
    const gitHubRepository = repository.gitHubRepository
    if (!gitHubRepository) {
      return
    }

    const state = this.repositoryStateCache.get(repository)
    const tip = state.branchesState.tip

    if (tip.kind !== TipState.Valid) {
      return
    }

    const compareBranch = tip.branch
    const aheadBehind = state.aheadBehind

    if (aheadBehind == null) {
      this._showPopup({
        type: PopupType.PushBranchCommits,
        repository,
        branch: compareBranch,
      })
    } else if (aheadBehind.ahead > 0) {
      this._showPopup({
        type: PopupType.PushBranchCommits,
        repository,
        branch: compareBranch,
        unPushedCommits: aheadBehind.ahead,
      })
    } else {
      await this._openCreatePullRequestInBrowser(
        repository,
        compareBranch,
        baseBranch
      )
    }
  }

  public async _showPullRequest(repository: Repository): Promise<void> {
    // no pull requests from non github repos
    if (repository.gitHubRepository === null) {
      return
    }

    const currentPullRequest =
      this.repositoryStateCache.get(repository).branchesState.currentPullRequest

    if (currentPullRequest === null) {
      return
    }

    return this._showPullRequestByPR(currentPullRequest)
  }

  public async _showPullRequestByPR(pr: PullRequest): Promise<void> {
    const { htmlURL: baseRepoUrl } = pr.base.gitHubRepository

    if (baseRepoUrl === null) {
      return
    }

    const showPrUrl = `${baseRepoUrl}/pull/${pr.pullRequestNumber}`

    await this._openInBrowser(showPrUrl)
  }

  protected async onPullRequestChanged(
    repository: Repository,
    openPullRequests: ReadonlyArray<PullRequest>
  ) {
    // Pull requests loaded for a previous account or GitHub repository
    if (!this.isCurrentAssociation(repository)) {
      return
    }

    this.repositoryStateCache.updateBranchesState(repository, () => {
      return { openPullRequests }
    })

    this.updateCurrentPullRequest(repository)
    // Background cleanup: a failure is reported, not left unhandled.
    this.gitStoreCache
      .get(repository)
      .pruneForkedRemotes(openPullRequests)
      .catch(error => log.warn('Could not prune forked remotes', error))

    const selectedState = this.getSelectedState()

    // Update menu labels if the currently selected repository is the
    // repository for which we received an update.
    if (selectedState && selectedState.type === SelectionType.Repository) {
      if (selectedState.repository.id === repository.id) {
        this.updateMenuLabelsForSelectedRepository()
      }
    }
    this.emitUpdate()
  }

  protected updateCurrentPullRequest(repository: Repository) {
    const gitHubRepository = repository.gitHubRepository

    if (!gitHubRepository) {
      return
    }

    this.repositoryStateCache.updateBranchesState(repository, state => {
      let currentPullRequest: PullRequest | null = null

      const { remote } = this.repositoryStateCache.get(repository)

      if (state.tip.kind === TipState.Valid && remote) {
        currentPullRequest = findAssociatedPullRequest(
          state.tip.branch,
          state.openPullRequests,
          remote
        )
      }

      return { currentPullRequest }
    })

    this.emitUpdate()
  }

  public async _openCreatePullRequestInBrowser(
    repository: Repository,
    compareBranch: Branch,
    baseBranch?: Branch
  ): Promise<void> {
    const gitHubRepository = repository.gitHubRepository
    if (!gitHubRepository) {
      return
    }

    const { parent, owner, name, htmlURL } = gitHubRepository
    const isForkContributingToParent =
      isForkedRepositoryContributingToParent(repository)

    const baseForkPreface =
      isForkContributingToParent && parent !== null
        ? `${parent.owner.login}:${parent.name}:`
        : ''
    const encodedBaseBranch =
      baseBranch !== undefined
        ? baseForkPreface +
          encodeURIComponent(baseBranch.nameWithoutRemote) +
          '...'
        : ''

    const compareForkPreface = isForkContributingToParent
      ? `${owner.login}:${name}:`
      : ''

    const encodedCompareBranch =
      compareForkPreface +
      encodeURIComponent(
        compareBranch.upstreamWithoutRemote ?? compareBranch.nameWithoutRemote
      )

    const compareString = `${encodedBaseBranch}${encodedCompareBranch}`
    const baseURL = `${htmlURL}/pull/new/${compareString}`

    await this._openInBrowser(baseURL)
  }

  protected getIgnoreExistingUpstreamRemoteKey(repository: Repository): string {
    return `repository/${repository.id}/ignoreExistingUpstreamRemote`
  }

  public _ignoreExistingUpstreamRemote(repository: Repository): Promise<void> {
    const key = this.getIgnoreExistingUpstreamRemoteKey(repository)
    setBoolean(key, true)

    return Promise.resolve()
  }

  protected getIgnoreExistingUpstreamRemote(
    repository: Repository
  ): Promise<boolean> {
    const key = this.getIgnoreExistingUpstreamRemoteKey(repository)
    return Promise.resolve(getBoolean(key, false))
  }

  protected async addUpstreamRemoteIfNeeded(repository: Repository) {
    const gitStore = this.gitStoreCache.get(repository)
    const ignored = await this.getIgnoreExistingUpstreamRemote(repository)
    if (ignored) {
      return
    }

    return gitStore.addUpstreamRemoteIfNeeded()
  }

  /**
   * Set whether the user has chosen to hide or show the
   * co-authors field in the commit message component
   */
  public _setShowCoAuthoredBy(
    repository: Repository,
    showCoAuthoredBy: boolean
  ) {
    this.assistedCommits.state.assertAvailable(repository)
    this.gitStoreCache.get(repository).setShowCoAuthoredBy(showCoAuthoredBy)
    return Promise.resolve()
  }

  /**
   * Update the per-repository co-authors list
   *
   * @param repository Co-author settings are per-repository
   * @param coAuthors  Zero or more authors
   */
  public _setCoAuthors(
    repository: Repository,
    coAuthors: ReadonlyArray<Author>
  ) {
    this.assistedCommits.state.assertAvailable(repository)
    this.gitStoreCache.get(repository).setCoAuthors(coAuthors)
    return Promise.resolve()
  }

  /**
   * Set the application-wide theme
   */
  public _setSelectedTheme(theme: ApplicationTheme) {
    setPersistedTheme(theme)
    this.selectedTheme = theme
    // An explicit Light/Dark choice is the applied theme right away; don't wait for
    // the native theme round trip (which shells without a nativeTheme equivalent
    // may answer from the OS preference alone) to catch up. System still resolves
    // through `themeChangeMonitor`.
    if (theme !== ApplicationTheme.System) {
      this.currentTheme = theme
    }
    this.emitUpdate()

    return Promise.resolve()
  }

  /**
   * Set the application-wide tab indentation
   */
  public _setSelectedTabSize(tabSize: number) {
    if (!isNaN(tabSize)) {
      this.selectedTabSize = tabSize
      setNumber(tabSizeKey, tabSize)
      this.emitUpdate()
    }

    return Promise.resolve()
  }

  public async _resolveCurrentEditor() {
    const match = await findEditorOrDefault(this.selectedExternalEditor)
    const resolvedExternalEditor = match != null ? match.editor : null
    if (this.resolvedExternalEditor !== resolvedExternalEditor) {
      this.resolvedExternalEditor = resolvedExternalEditor

      // Make sure we let the tutorial assessor know that we have a new editor
      // in case it's stuck waiting for one to be selected.
      if (this.tutorialState.isPickEditorStep()) {
        if (this.selectedRepository instanceof Repository) {
          this.tutorialState.updateCurrentStep(this.selectedRepository)
        }
      }

      this.emitUpdate()
    }
  }

  public getResolvedExternalEditor = () => {
    return this.resolvedExternalEditor
  }

  /** This shouldn't be called directly. See `Dispatcher`. */

  public _updateManualConflictResolution(
    repository: Repository,
    path: string,
    manualResolution: ManualConflictResolution | null
  ) {
    this.repositoryStateCache.updateChangesState(repository, state => {
      const { conflictState } = state

      if (conflictState === null) {
        // not currently in a conflict, whatever
        return { conflictState }
      }

      const updatedManualResolutions = new Map(conflictState.manualResolutions)

      if (manualResolution !== null) {
        updatedManualResolutions.set(path, manualResolution)
      } else {
        updatedManualResolutions.delete(path)
      }

      return {
        conflictState: {
          ...conflictState,
          manualResolutions: updatedManualResolutions,
        },
      }
    })

    this.updateMultiCommitOperationStateAfterManualResolution(repository)

    this.emitUpdate()
  }

  /**
   * Updates the multi commit operation conflict step state as the manual
   * resolutions have been changed.
   */
  protected updateMultiCommitOperationStateAfterManualResolution(
    repository: Repository
  ): void {
    const currentState = this.repositoryStateCache.get(repository)

    const { changesState, multiCommitOperationState } = currentState

    if (
      changesState.conflictState === null ||
      multiCommitOperationState === null ||
      (multiCommitOperationState.step.kind !==
        MultiCommitOperationStepKind.ShowConflicts &&
        multiCommitOperationState.step.kind !==
          MultiCommitOperationStepKind.ShowCopilotConflicts)
    ) {
      return
    }
    const { step } = multiCommitOperationState

    const { manualResolutions } = changesState.conflictState
    const conflictState = { ...step.conflictState, manualResolutions }
    this.repositoryStateCache.updateMultiCommitOperationState(
      repository,
      () => ({
        step: { ...step, conflictState },
      })
    )
  }
}
