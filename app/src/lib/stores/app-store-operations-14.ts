import { type IRepositoryGitScope } from '../git/repository-operation'
import {
  backend,
  type IRemoteBranchDeletionReview,
  type IRemoteBranchDeletionResult,
} from '../../backend/client'
import { reviewSelectedCommit } from '../git/selected-commit-review'
import { Branch } from '../../models/branch'
import { getPreferAbsoluteDates } from '../../models/formatting-preferences'
import {
  Commit,
  ICommitContext,
  CommitOneLine,
  shortenSHA,
} from '../../models/commit'
import { DiffSelectionType } from '../../models/diff'
import {
  defaultPullRequestSuggestedNextAction,
  PullRequestSuggestedNextAction,
} from '../../models/pull-request'
import { Repository } from '../../models/repository'
import { TipState } from '../../models/tip'
import { DefaultCommitMessage } from '../../models/commit-message'
import { withRepositoryGitOperation } from '../git/repository-operation'
import { PopupType } from '../../models/popup'
import { themeChangeMonitor } from '../../ui/lib/theme-change-monitor'
import {
  ApplicationTheme,
  getCurrentlyAppliedTheme,
  getPersistedThemeName,
  setPersistedTheme,
} from '../../ui/lib/application-theme'
import { RepositorySectionTab } from '../app-state'
import { formatCommitMessage } from '../format-commit-message'
import { getAvailableEditors } from '../editors'
import { createCommit, renameBranch } from '../git'
import * as ipcRenderer from '../ipc-renderer'
import { Default as DefaultShell, parse as parseShell } from '../shells'
import {
  setNumber,
  setBoolean,
  getBoolean,
  getNumber,
  getEnum,
  getObject,
} from '../local-storage'
import { enableCustomIntegration } from '../feature-flag'
import {
  UncommittedChangesStrategy,
  defaultUncommittedChangesStrategy,
} from '../../models/uncommitted-changes-strategy'
import { getShowSideBySideDiff } from '../../ui/lib/diff-mode'
import { useExternalCredentialHelper } from '../use-external-credential-helper'
import {
  ICustomIntegration,
  migratedCustomIntegration,
} from '../custom-integration'
import {
  askToMoveToApplicationsFolderDefault,
  confirmRepoRemovalDefault,
  showCommitLengthWarningDefault,
  confirmDiscardChangesDefault,
  confirmDiscardChangesPermanentlyDefault,
  confirmDiscardStashDefault,
  confirmCheckoutCommitDefault,
  askForConfirmationOnForcePushDefault,
  confirmUndoCommitDefault,
  confirmCommitFilteredChangesDefault,
  confirmCommitMessageOverrideDefault,
  confirmWorktreeRemovalDefault,
  askToMoveToApplicationsFolderKey,
  confirmRepoRemovalKey,
  showCommitLengthWarningKey,
  confirmDiscardChangesKey,
  confirmDiscardStashKey,
  confirmCheckoutCommitKey,
  confirmDiscardChangesPermanentlyKey,
  confirmForcePushKey,
  confirmUndoCommitKey,
  confirmCommitFilteredChangesKey,
  confirmCommitMessageOverrideKey,
  confirmWorktreeRemovalKey,
  uncommittedChangesStrategyKey,
  imageDiffTypeDefault,
  imageDiffTypeKey,
  hideWhitespaceInChangesDiffKey,
  hideWhitespaceInHistoryDiffKey,
  hideWhitespaceInPullRequestDiffKey,
  commitSpellcheckEnabledDefault,
  commitSpellcheckEnabledKey,
  tabSizeDefault,
  tabSizeKey,
  shellKey,
  pullRequestSuggestedNextActionKey,
  useCustomEditorKey,
  externalEditorKey,
  customEditorKey,
  copilotAppPathKey,
  useCustomShellKey,
  customShellKey,
  underlineLinksKey,
  underlineLinksDefault,
  showDiffCheckMarksDefault,
  showDiffCheckMarksKey,
  alwaysShowWorktreeListKey,
  commitMessageGenerationDisclaimerLastSeenKey,
  commitMessageGenerationButtonClickedKey,
  copilotConflictResolutionDisclaimerLastSeenKey,
  copilotConflictResolutionClickCountKey,
  alwaysUseCopilotForConflictResolutionKey,
  showChangesFilterKey,
  showChangesFilterDefault,
} from './app-store-constants'
import { AppStoreOperations13 } from './app-store-operations-13'

/**
 * Dependency-ordered implementation slice of `AppStore`. These layers keep
 * the former single-file store modular without changing method behavior.
 */
export class AppStoreOperations14 extends AppStoreOperations13 {
  protected override wireupIpcEventHandlers() {
    super.wireupIpcEventHandlers()
    ipcRenderer.on('repository_changed', () => {
      const repository = this.selectedRepository
      if (repository instanceof Repository) {
        this._refreshRepository(repository).catch(error =>
          this.emitError(error)
        )
      }
    })
  }

  public async loadInitialState() {
    const [accounts, persistedIdentities] = await Promise.all([
      this.accountsStore.getAll(),
      this.accountsStore.getPersistedIdentities(),
    ])
    await this.repositoriesStore.migrateAccountAssignments(persistedIdentities)
    const repositories = await this.repositoriesStore.getAll()

    log.info(
      `[AppStore] loading ${repositories.length} repositories from store`
    )
    accounts.forEach(a => {
      log.info(`[AppStore] found account: ${a.login} (${a.name})`)
    })

    this.accounts = accounts
    this.setRepositories(repositories)
    this.statsStore.setUsesShortLivedToken(
      accounts.some(account => this.accountsStore.isRefreshable(account))
    )
    this.alwaysShowWorktreeList = getBoolean(alwaysShowWorktreeListKey, false)

    this.updateRepositorySelectionAfterRepositoriesChanged()

    this.resizableWidths.loadPersistedWidths()

    this.updateResizableConstraints()
    // TODO: Initiliaze here for now... maybe move to dialog mounting
    this.updatePullRequestResizableConstraints()

    this.askToMoveToApplicationsFolderSetting = getBoolean(
      askToMoveToApplicationsFolderKey,
      askToMoveToApplicationsFolderDefault
    )

    this.useExternalCredentialHelper = useExternalCredentialHelper()

    this.askForConfirmationOnRepositoryRemoval = getBoolean(
      confirmRepoRemovalKey,
      confirmRepoRemovalDefault
    )

    // We're planning to flip the default value to false. As such we'll
    // start persisting the current behavior to localstorage, so we
    // can change the default in the future without affecting current
    // users by removing this if statement.
    if (getBoolean(showCommitLengthWarningKey) === undefined) {
      setBoolean(showCommitLengthWarningKey, true)
    }

    this.showCommitLengthWarning = getBoolean(
      showCommitLengthWarningKey,
      showCommitLengthWarningDefault
    )

    this.confirmDiscardChanges = getBoolean(
      confirmDiscardChangesKey,
      confirmDiscardChangesDefault
    )

    this.confirmDiscardChangesPermanently = getBoolean(
      confirmDiscardChangesPermanentlyKey,
      confirmDiscardChangesPermanentlyDefault
    )

    this.confirmDiscardStash = getBoolean(
      confirmDiscardStashKey,
      confirmDiscardStashDefault
    )

    this.confirmCheckoutCommit = getBoolean(
      confirmCheckoutCommitKey,
      confirmCheckoutCommitDefault
    )

    this.askForConfirmationOnForcePush = getBoolean(
      confirmForcePushKey,
      askForConfirmationOnForcePushDefault
    )

    this.confirmUndoCommit = getBoolean(
      confirmUndoCommitKey,
      confirmUndoCommitDefault
    )

    this.confirmCommitFilteredChanges = getBoolean(
      confirmCommitFilteredChangesKey,
      confirmCommitFilteredChangesDefault
    )

    this.confirmCommitMessageOverride = getBoolean(
      confirmCommitMessageOverrideKey,
      confirmCommitMessageOverrideDefault
    )

    this.confirmWorktreeRemoval = getBoolean(
      confirmWorktreeRemovalKey,
      confirmWorktreeRemovalDefault
    )

    this.uncommittedChangesStrategy =
      getEnum(uncommittedChangesStrategyKey, UncommittedChangesStrategy) ??
      defaultUncommittedChangesStrategy

    const shellValue = localStorage.getItem(shellKey)
    this.selectedShell = shellValue ? parseShell(shellValue) : DefaultShell

    this.updateMenuLabelsForSelectedRepository()

    const imageDiffTypeValue = localStorage.getItem(imageDiffTypeKey)
    this.imageDiffType =
      imageDiffTypeValue === null
        ? imageDiffTypeDefault
        : parseInt(imageDiffTypeValue)

    this.hideWhitespaceInChangesDiff = getBoolean(
      hideWhitespaceInChangesDiffKey,
      false
    )
    this.hideWhitespaceInHistoryDiff = getBoolean(
      hideWhitespaceInHistoryDiffKey,
      false
    )
    this.hideWhitespaceInPullRequestDiff = getBoolean(
      hideWhitespaceInPullRequestDiffKey,
      false
    )
    this.commitSpellcheckEnabled = getBoolean(
      commitSpellcheckEnabledKey,
      commitSpellcheckEnabledDefault
    )
    this.showSideBySideDiff = getShowSideBySideDiff()

    this.selectedTheme = getPersistedThemeName()
    // Make sure the persisted theme is applied
    setPersistedTheme(this.selectedTheme)

    // An explicit persisted Light/Dark theme is the applied one; only System needs
    // resolving against the OS preference.
    this.currentTheme =
      this.selectedTheme !== ApplicationTheme.System
        ? this.selectedTheme
        : await getCurrentlyAppliedTheme()

    this.selectedTabSize = getNumber(tabSizeKey, tabSizeDefault)

    themeChangeMonitor.onThemeChanged(theme => {
      this.currentTheme = theme
      this.emitUpdate()
    })

    this.uiChrome.loadLastThankYou()

    this.useCustomEditor =
      enableCustomIntegration() && getBoolean(useCustomEditorKey, false)
    this.customEditor = getObject<ICustomIntegration>(customEditorKey) ?? null
    this.copilotAppPath = localStorage.getItem(copilotAppPathKey)

    this.useCustomShell =
      enableCustomIntegration() && getBoolean(useCustomShellKey, false)
    this.customShell = getObject<ICustomIntegration>(customShellKey) ?? null

    // Migrate custom editor and shell to the new format if needed. This
    // will persist the new format to local storage.
    // Hopefully we can remove this migration in the future.
    const migratedCustomEditor = migratedCustomIntegration(this.customEditor)
    if (migratedCustomEditor !== null) {
      this._setCustomEditor(migratedCustomEditor)
    }
    const migratedCustomShell = migratedCustomIntegration(this.customShell)
    if (migratedCustomShell !== null) {
      this._setCustomShell(migratedCustomShell)
    }

    this.pullRequestSuggestedNextAction =
      getEnum(
        pullRequestSuggestedNextActionKey,
        PullRequestSuggestedNextAction
      ) ?? defaultPullRequestSuggestedNextAction

    // Always false if the feature flag is disabled.
    this.underlineLinks = getBoolean(underlineLinksKey, underlineLinksDefault)

    this.showDiffCheckMarks = getBoolean(
      showDiffCheckMarksKey,
      showDiffCheckMarksDefault
    )

    this.preferAbsoluteDates = getPreferAbsoluteDates()

    this.commitMessageGenerationDisclaimerLastSeen =
      getNumber(commitMessageGenerationDisclaimerLastSeenKey) ?? null
    this.assistedCommits.dialogs.loadConsent()

    this.commitMessageGenerationButtonClicked = getBoolean(
      commitMessageGenerationButtonClickedKey,
      false
    )

    this.copilotConflictResolutionDisclaimerLastSeen =
      getNumber(copilotConflictResolutionDisclaimerLastSeenKey) ?? null

    // The key was originally a boolean; migrate old `true` values to 1.
    const rawClickCount = localStorage.getItem(
      copilotConflictResolutionClickCountKey
    )
    if (rawClickCount === 'true' || rawClickCount === '1') {
      this.copilotConflictResolutionClickCount = 1
      setNumber(copilotConflictResolutionClickCountKey, 1)
    } else {
      this.copilotConflictResolutionClickCount =
        getNumber(copilotConflictResolutionClickCountKey) ?? 0
    }

    this.alwaysUseCopilotForConflictResolution = getBoolean(
      alwaysUseCopilotForConflictResolutionKey,
      false
    )

    this.showChangesFilter = getBoolean(
      showChangesFilterKey,
      showChangesFilterDefault
    )

    this.copilotSelections.initialize()
    this.copilotByok.initialize()

    this.emitUpdateNow()

    // Editor discovery can require filesystem and desktop-entry inspection.
    // It is not needed to paint the first frame, so resolve it after the
    // initial state has been emitted. If the user changes the setting before
    // discovery completes, keep their explicit choice.
    const startupExternalEditor = localStorage.getItem(externalEditorKey)
    void getAvailableEditors()
      .then(editors => {
        if (localStorage.getItem(externalEditorKey) !== startupExternalEditor) {
          return
        }

        const editor =
          (
            editors.find(found => found.editor === startupExternalEditor) ??
            editors[0]
          )?.editor ?? null
        if (editor !== null && editor !== startupExternalEditor) {
          localStorage.setItem(externalEditorKey, editor)
        }

        this.selectedExternalEditor = editor
        this.setResolvedExternalEditor(editor)
      })
      .catch(e => log.error('Failed resolving current editor at startup', e))

    this.accountsStore.refresh()

    this.updateMenuLabelsForSelectedRepository()
  }

  public async _changeRepositorySection(
    repository: Repository,
    selectedSection: RepositorySectionTab,
    forceButtonFocus: boolean = false
  ): Promise<void> {
    return withRepositoryGitOperation(repository.path, 'read', () =>
      this.changeRepositorySectionReadCore(
        repository,
        selectedSection,
        forceButtonFocus
      )
    )
  }

  protected async changeRepositorySectionReadCore(
    repository: Repository,
    selectedSection: RepositorySectionTab,
    forceButtonFocus: boolean = false
  ): Promise<void> {
    this.repositoryStateCache.update(repository, state => {
      if (state.selectedSection !== selectedSection) {
        this.statsStore.increment('repositoryViewChangeCount')
      }
      return { selectedSection }
    })
    this.emitUpdate()

    if (selectedSection === RepositorySectionTab.History) {
      await this.refreshHistorySection(repository)
    } else if (selectedSection === RepositorySectionTab.Changes) {
      await this.refreshChangesSection(repository, {
        includingStatus: true,
        clearPartialState: false,
      })
    }

    if (forceButtonFocus) {
      const repoSideBar = document.getElementById('repository-sidebar')
      const button = repoSideBar?.querySelector(
        '.tab-bar-item.selected'
      ) as HTMLButtonElement
      button?.focus()
    }
  }

  protected async refreshAssistedCommitRepositoryCore(
    repository: Repository,
    clearPartialState: boolean,
    scope?: IRepositoryGitScope
  ): Promise<void> {
    const status = await this._loadStatus(
      repository,
      clearPartialState,
      true,
      scope
    )
    if (status === null) {
      throw new Error('Could not refresh the repository after assisted commits')
    }
    if (clearPartialState) {
      this.repositoryStateCache.updateChangesState(repository, changes => ({
        workingDirectory: changes.workingDirectory.withIncludeAllFiles(false),
      }))
    }
    await this.refreshChangesSection(repository, {
      includingStatus: false,
      clearPartialState: false,
      scope,
    })
    await this._refreshRepository(repository, scope)
    if (clearPartialState) {
      this.repositoryStateCache.updateChangesState(repository, changes => ({
        workingDirectory: changes.workingDirectory.withIncludeAllFiles(false),
      }))
    }
  }

  /** This shouldn't be called directly. See 'Dispatcher'. */

  public async _commitIncludedChanges(
    repository: Repository,
    context: ICommitContext
  ): Promise<boolean> {
    this.assistedCommits.state.assertAvailable(repository)
    await this.assistedCommits.readers.read(repository, undefined, () =>
      this.assistedCommits.selections.verifyRestored(repository)
    )
    const state = this.repositoryStateCache.get(repository)
    const files = state.changesState.workingDirectory.files
    const selectedFiles = files.filter(file => {
      return file.selection.getSelectionType() !== DiffSelectionType.None
    })

    const gitStore = this.gitStoreCache.get(repository)
    let selectedReview:
      | Awaited<ReturnType<typeof reviewSelectedCommit>>
      | undefined
    if (
      selectedFiles.length > 0 ||
      context.amend === true ||
      state.allowEmptyCommit
    ) {
      const reviewed = await gitStore.performFailableOperation(
        async operationScope => {
          const certifiedPartialDiffs =
            await this.assistedCommits.selections.verifyManual(
              repository,
              selectedFiles,
              operationScope
            )
          const restored = selectedFiles
            .map(file =>
              this.assistedCommits.selections.getRestored(file.selection)
            )
            .filter(value => value !== undefined)
          const head = restored[0]?.head
          if (
            head !== undefined &&
            restored.some(
              value =>
                value.head.ref !== head.ref || value.head.sha !== head.sha
            )
          ) {
            throw new Error(
              'Restored selections belong to different repository states. Review and reselect the changes.'
            )
          }
          const amendHead =
            context.amend === true ? state.commitToAmend?.sha : undefined
          if (context.amend === true && amendHead === undefined) {
            throw new Error(
              'The commit to amend is no longer available. Refresh and try again.'
            )
          }
          const review = await reviewSelectedCommit(
            repository,
            selectedFiles,
            file =>
              certifiedPartialDiffs.get(file.id) ??
              this.assistedCommits.selections.getBasis(file.selection)
                ?.displayedDiff ??
              this.assistedCommits.selections.getRestored(file.selection)
                ?.displayedDiff,
            amendHead,
            head,
            state.allowEmptyCommit
          )
          const oversized = review.review.large_files
            .filter(file => !file.tracked_by_lfs)
            .map(file => file.display_path)
          if (
            oversized.length > 0 &&
            context.allowedLargeFileReviewBasis !== review.basis
          ) {
            await this._showPopup({
              type: PopupType.OversizedFiles,
              oversizedFiles: oversized,
              context,
              repository,
              reviewBasis: review.basis,
            })
            return undefined
          }
          return review
        },
        { gitContext: { kind: 'commit' }, repository }
      )
      if (reviewed === undefined) return false
      selectedReview = reviewed
    }

    return this.withIsCommitting(repository, selectedFiles, async () => {
      const result = await gitStore.performFailableOperation(
        async operationScope => {
          const certifiedPartialDiffs =
            await this.assistedCommits.selections.verifyManual(
              repository,
              selectedFiles,
              operationScope
            )
          const message = await formatCommitMessage(repository, context)
          let aborted = false
          return createCommit(repository, message, selectedFiles, {
            certifiedPartialDiffs,
            selectedReview,
            amend: context.amend,
            onHookProgress: this.onHookProgress(repository),
            onHookFailure: this.onHookFailure(() => (aborted = true)),
            onTerminalOutputAvailable: subscribeToCommitOutput => {
              this.repositoryStateCache.update(repository, state => ({
                ...state,
                subscribeToCommitOutput,
              }))
            },
            noVerify: state.skipCommitHooks,
            signOff: state.signOffCommits,
            allowEmpty: state.allowEmptyCommit,
            allowLargeFiles:
              selectedReview !== undefined &&
              context.allowedLargeFileReviewBasis === selectedReview.basis,
          }).catch(err => (aborted ? undefined : Promise.reject(err)))
        },
        { gitContext: { kind: 'commit' }, repository }
      )

      if (result !== undefined) {
        this.assistedCommits.selections.retire(repository, selectedFiles)
      }
      this.assistedCommits.readers.finishManual(repository)
      if (result !== undefined) {
        try {
          await this._recordCommitStats(
            gitStore,
            repository,
            state,
            context,
            selectedFiles,
            context.amend === true
          )
        } catch (error) {
          log.error(
            'Commit succeeded, but usage statistics could not be recorded',
            error
          )
        }

        this.repositoryStateCache.update(repository, () => {
          return {
            commitToAmend: null,
            allowEmptyCommit: false,
          }
        })

        // Clear the commit message in the git store so that if the user
        // switched away from the Changes tab while the commit was in progress,
        // the persisted message (saved on unmount) doesn't reappear when they
        // return to the Changes tab.
        await gitStore.setCommitMessage(DefaultCommitMessage)

        await this.refreshChangesSection(repository, {
          includingStatus: true,
          clearPartialState: true,
        })

        // Do not await for refreshing the repository, otherwise this will block
        // the commit button unnecessarily for a long time in big repos.
        this._refreshRepositoryAfterCommit(
          repository,
          result,
          state.commitToAmend
        )
      } else {
        // The commit failed, but we should still refresh to ensure we
        // accurately reflect the repository state post failure. See
        // https://github.com/desktop/desktop/issues/21229
        this._refreshRepository(repository).catch(error =>
          log.warn('Background refresh after a failed commit failed', error)
        )
      }

      return result !== undefined
    })
  }

  protected async _refreshRepositoryAfterCommit(
    repository: Repository,
    newCommitSha: string,
    amendedCommit: Commit | null
  ) {
    await this._refreshRepository(repository)

    const amendedCommitSha = amendedCommit?.sha

    if (amendedCommitSha !== undefined && newCommitSha !== amendedCommitSha) {
      const newState = this.repositoryStateCache.get(repository)
      const newTip = newState.branchesState.tip
      if (newTip.kind === TipState.Valid) {
        this._addBranchToForcePushList(repository, newTip, amendedCommitSha)
      }
    }
  }

  public async _refreshOrRecoverRepository(
    repository: Repository
  ): Promise<void> {
    // if repository is missing, try checking if it has been restored
    if (repository.missing) {
      const updatedRepository = await this.recoverMissingRepository(repository)
      if (!updatedRepository.missing) {
        // repository has been restored, attempt to refresh it now.
        return this._refreshRepository(updatedRepository)
      }
    } else {
      return this._refreshRepository(repository)
    }
  }

  /**
   * @param commitish A branch name or a commit hash
   */
  protected async refreshAfterCheckout(
    repository: Repository,
    commitish: string
  ) {
    this.updateCheckoutProgress(repository, {
      kind: 'checkout',
      title: `Refreshing ${__DARWIN__ ? 'Repository' : 'repository'}`,
      description: 'Checking out',
      value: 1,
      target: commitish,
    })

    await this._refreshRepository(repository)
    return repository
  }

  /**
   * Checkout the given commit, ignoring any local changes.
   *
   * Note: This shouldn't be called directly. See `Dispatcher`.
   */
  public async _checkoutCommit(
    repository: Repository,
    commit: CommitOneLine
  ): Promise<Repository> {
    return this.withAssistedCommitMutationResources(repository, async () => {
      this.assistedCommits.state.assertAvailable(repository)
      return withRepositoryGitOperation(repository.path, 'mutation', () =>
        this.checkoutCommitCore(repository, commit)
      )
    })
  }

  protected async checkoutCommitCore(
    repository: Repository,
    commit: CommitOneLine
  ): Promise<Repository> {
    const repositoryState = this.repositoryStateCache.get(repository)
    const { branchesState } = repositoryState
    const { tip } = branchesState
    const { currentRemote } = this.gitStoreCache.get(repository)

    // No point in checking out the currently checked out commit.
    if (
      (tip.kind === TipState.Valid && tip.branch.tip.sha === commit.sha) ||
      (tip.kind === TipState.Detached && tip.currentSha === commit.sha)
    ) {
      return repository
    }

    return this.withRefreshedGitHubRepository(repository, repository => {
      // We always want to end with refreshing the repository regardless of
      // whether the checkout succeeded or not in order to present the most
      // up-to-date information to the user.
      return this.checkoutCommitDefaultBehaviour(
        repository,
        commit,
        currentRemote
      )
        .catch(e => this.emitError(new Error(e)))
        .then(() =>
          this.refreshAfterCheckout(repository, shortenSHA(commit.sha))
        )
        .finally(() => this.updateCheckoutProgress(repository, null))
    })
  }

  /**
   * Creates a stash associated to the current checked out branch.
   *
   * @param repository
   * @param showConfirmationDialog  Whether to show a confirmation
   *                                dialog if an existing stash exists.
   */
  public async _createStashForCurrentBranch(
    repository: Repository,
    showConfirmationDialog: boolean
  ): Promise<boolean> {
    return this.withAssistedCommitMutationResources(repository, async () => {
      this.assistedCommits.state.assertAvailable(repository)
      return withRepositoryGitOperation(repository.path, 'mutation', () =>
        this.createStashForCurrentBranchCore(repository, showConfirmationDialog)
      )
    })
  }

  protected async createStashForCurrentBranchCore(
    repository: Repository,
    showConfirmationDialog: boolean
  ): Promise<boolean> {
    const repositoryState = this.repositoryStateCache.get(repository)
    const tip = repositoryState.branchesState.tip
    const currentBranch = tip.kind === TipState.Valid ? tip.branch : null
    const hasExistingStash = repositoryState.changesState.stashEntry !== null

    if (currentBranch === null) {
      return false
    }

    if (showConfirmationDialog && hasExistingStash) {
      this._showPopup({
        type: PopupType.ConfirmOverwriteStash,
        branchToCheckout: null,
        repository,
      })
      return false
    }

    if (await this.createStashAndDropPreviousEntry(repository, currentBranch)) {
      this.statsStore.increment('stashCreatedOnCurrentBranchCount')
      await this._refreshRepository(repository)
      return true
    }

    return false
  }

  public async _renameBranch(
    repository: Repository,
    branch: Branch,
    newName: string
  ): Promise<void> {
    return this.withAssistedCommitMutationResources(repository, async () => {
      this.assistedCommits.state.assertAvailable(repository)
      return withRepositoryGitOperation(repository.path, 'mutation', () =>
        this.renameBranchCore(repository, branch, newName)
      )
    })
  }

  protected async renameBranchCore(
    repository: Repository,
    branch: Branch,
    newName: string
  ): Promise<void> {
    const gitStore = this.gitStoreCache.get(repository)
    await gitStore.performFailableOperation(async () => {
      await renameBranch(repository, branch, newName)
    })

    return this._refreshRepository(repository)
  }

  /** This shouldn't be called directly. See `Dispatcher`. */

  public async _deleteReviewedRemoteBranch(
    repository: Repository,
    review: IRemoteBranchDeletionReview
  ): Promise<IRemoteBranchDeletionResult> {
    let receipt: IRemoteBranchDeletionResult
    try {
      receipt = await this.withAssistedCommitMutationResources(repository, () =>
        backend().applyRemoteBranchDeletion(repository.path, review)
      )
    } catch (error) {
      // A combined operation can switch or delete the local branch before a
      // later remote push fails. Refresh without masking the original error.
      await this._refreshRepository(repository).catch(refreshError =>
        log.warn(
          'Could not refresh after partial branch deletion',
          refreshError
        )
      )
      throw error
    }
    await this._refreshRepository(repository)
    return receipt
  }

  /** This shouldn't be called directly. See `Dispatcher`. */
}
