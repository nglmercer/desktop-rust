import { Account, CopilotLicenseTypeNoAccess } from '../../models/account'
import { Branch } from '../../models/branch'
import { CloningRepository } from '../../models/cloning-repository'
import { Commit } from '../../models/commit'
import {
  nameOf,
  Repository,
  isRepositoryWithGitHubRepository,
  getNonForkGitHubRepository,
} from '../../models/repository'
import { TipState } from '../../models/tip'
import {
  isRepositoryGitPaused,
  withoutRepositoryGitAccess,
  withRepositoryGitOperation,
  isRepositoryAffectedByAssistedCommit,
} from '../git/repository-operation'
import { PopupType } from '../../models/popup'
import {
  getCurrentWindowState,
  getCurrentWindowZoomFactor,
  setWindowZoomFactor,
} from '../../ui/main-process-proxy'
import { IAPIRepoRuleset } from '../api'
import {
  HistoryTabMode,
  FoldoutType,
  IAppState,
  ICompareFormUpdate,
  PossibleSelections,
  SelectionType,
  ICompareState,
} from '../app-state'
import { getAvailableEditors } from '../editors'
import { getAccountForRepository } from '../get-account-for-repository'
import { updateMenuState } from '../menu-update'
import { merge } from '../merge'
import { promiseWithMinimumTimeout } from '../promise'
import { readEmoji } from '../read-emoji'
import {
  setNumber,
  getNumberArray,
  setNumberArray,
  getFloatNumber,
} from '../local-storage'
import {
  enableCopilotSdkCommitMessageGeneration,
  enableWorktreeSupport,
} from '../feature-flag'
import { isGHES } from '../endpoint-capabilities'
import { getNotificationsEnabled } from './notifications-store'
import { determineMergeability } from '../git/merge-tree'
import { RepoRulesInfo } from '../../models/repo-rules'
import { updateStore } from '../../ui/lib/update-store'
import { shouldShowWorktreeDropdown } from '../worktree-dropdown'
import {
  RecentRepositoriesKey,
  RecentRepositoriesLength,
  externalEditorKey,
  BackgroundFetchMinimumInterval,
} from './app-store-constants'
import { AppStoreState } from './app-store-state'

/**
 * Dependency-ordered implementation slice of `AppStore`. These layers keep
 * the former single-file store modular without changing method behavior.
 */
export class AppStoreOperations01 extends AppStoreState {
  protected initializeWindowState = async () => {
    const currentWindowState = await getCurrentWindowState()
    if (currentWindowState === undefined) {
      return
    }

    this.windowState = currentWindowState
  }

  protected initializeZoomFactor = async () => {
    const zoomFactor = await this.getWindowZoomFactor()
    if (zoomFactor === undefined) {
      return
    }
    this.onWindowZoomFactorChanged(zoomFactor)
  }

  /**
   * On Windows OS, whenever a user toggles their zoom factor, chromium stores it
   * in their `%AppData%/Roaming/GitHub Desktop/Preferences.js` denoted by the
   * file path to the application. That file path contains the apps version.
   * Thus, on every update, the users set zoom level gets reset as there is not
   * defined value for the current app version.
   * */

  protected async getWindowZoomFactor() {
    const zoomFactor = await getCurrentWindowZoomFactor()
    // One is the default value, we only care about checking the locally stored
    // value if it is one because that is the default value after an
    // update
    if (zoomFactor !== 1 || !__WIN32__) {
      return zoomFactor
    }

    const locallyStoredZoomFactor = getFloatNumber('zoom-factor')
    if (
      locallyStoredZoomFactor !== undefined &&
      locallyStoredZoomFactor !== zoomFactor
    ) {
      setWindowZoomFactor(locallyStoredZoomFactor)
      return locallyStoredZoomFactor
    }

    return zoomFactor
  }

  public async _resumeTutorial(repository: Repository) {
    return this.tutorialState.resume(repository)
  }

  public async _pauseTutorial(repository: Repository) {
    return this.tutorialState.pause(repository)
  }

  /** Call via `Dispatcher` when the user opts to skip the pick editor step of the onboarding tutorial */

  public async _skipPickEditorTutorialStep(repository: Repository) {
    return this.tutorialState.skipPickEditor(repository)
  }

  /**
   * Call  via `Dispatcher` when the user has either created a pull request or opts to
   * skip the create pull request step of the onboarding tutorial
   */
  public async _markPullRequestTutorialStepAsComplete(repository: Repository) {
    return this.tutorialState.markPullRequestStepAsComplete(repository)
  }

  public async _markTutorialCompletionAsAnnounced(repository: Repository) {
    return this.tutorialState.markCompletionAsAnnounced(repository)
  }

  protected getCopilotSettingsAccounts(): ReadonlyArray<Account> {
    return this.accounts.filter(
      account =>
        !isGHES(account.endpoint) &&
        enableCopilotSdkCommitMessageGeneration(account) &&
        account.isCopilotDesktopEnabled === true &&
        account.copilotLicenseType !== undefined &&
        account.copilotLicenseType !== CopilotLicenseTypeNoAccess
    )
  }

  /** Load the emoji from the bundled database. */

  public async loadEmoji() {
    readEmoji()
      .then(emoji => {
        this.emoji = emoji
        this.emitUpdate()
      })
      .catch(err => {
        log.warn(`Unexpected issue when trying to read emoji into memory`, err)
      })
  }

  protected emitUpdate() {
    withoutRepositoryGitAccess(() => this.queueUpdate())
  }

  protected queueUpdate() {
    // If the window is hidden then we won't get an animation frame, but there
    // may still be work we wanna do in response to the state change. So
    // immediately emit the update.
    if (this.windowState === 'hidden') {
      this.emitUpdateNow()
      return
    }

    if (this.emitQueued) {
      return
    }

    this.emitQueued = true

    window.requestAnimationFrame(() => {
      this.emitUpdateNow()
    })
  }

  protected emitError(error: Error) {
    withoutRepositoryGitAccess(() => super.emitError(error))
  }

  protected emitUpdateNow() {
    this.emitQueued = false
    const state = this.getState()

    super.emitUpdate(state)
    updateMenuState(state, this.uiChrome.appMenu)
  }

  /**
   * Called when we have reason to suspect that the zoom factor
   * has changed. Note that this doesn't necessarily mean that it
   * has changed with regards to our internal state which is why
   * we double check before emitting an update.
   */
  protected onWindowZoomFactorChanged(zoomFactor: number) {
    const current = this.windowZoomFactor
    this.windowZoomFactor = zoomFactor

    if (zoomFactor !== current) {
      setNumber('zoom-factor', zoomFactor)
      this.updateResizableConstraints()
      this.emitUpdate()
    }
  }

  protected getSelectedState(): PossibleSelections | null {
    const repository = this.selectedRepository
    if (!repository) {
      return null
    }

    if (repository instanceof CloningRepository) {
      const progress =
        this.cloningRepositoriesStore.getRepositoryState(repository)
      if (!progress) {
        return null
      }

      return {
        type: SelectionType.CloningRepository,
        repository,
        progress,
      }
    }

    if (repository.missing) {
      return { type: SelectionType.MissingRepository, repository }
    }

    return {
      type: SelectionType.Repository,
      repository,
      state: this.repositoryStateCache.get(repository),
    }
  }

  public getState(): IAppState {
    const repositories = [
      ...this.repositories,
      ...this.cloningRepositoriesStore.repositories,
    ]

    return {
      accounts: this.accounts,
      repositories,
      recentRepositories: this.recentRepositories,
      localRepositoryStateLookup: this.localRepositoryStateLookup,
      windowState: this.windowState,
      windowZoomFactor: this.windowZoomFactor,
      appIsFocused: this.appIsFocused,
      selectedState: this.getSelectedState(),
      signInState: this.signInStore.getState(),
      currentPopup: this.popupManager.currentPopup,
      allPopups: this.popupManager.allPopups,
      currentFoldout: this.uiChrome.currentFoldout,
      errorCount: this.popupManager.getPopupsOfType(PopupType.Error).length,
      showWelcomeFlow: this.uiChrome.showWelcomeFlow,
      focusCommitMessage: this.uiChrome.focusCommitMessage,
      emoji: this.emoji,
      sidebarWidth: this.resizableWidths.sidebar,
      branchDropdownWidth: this.resizableWidths.branchDropdown,
      worktreeDropdownWidth: this.resizableWidths.worktreeDropdown,
      pushPullButtonWidth: this.resizableWidths.pushPullButton,
      commitSummaryWidth: this.resizableWidths.commitSummary,
      stashedFilesWidth: this.resizableWidths.stashedFiles,
      pullRequestFilesListWidth: this.resizableWidths.pullRequestFileList,
      appMenuState: this.uiChrome.appMenu
        ? this.uiChrome.appMenu.openMenus
        : [],
      highlightAccessKeys: this.uiChrome.highlightAccessKeys,
      isUpdateAvailableBannerVisible:
        this.uiChrome.isUpdateAvailableBannerVisible,
      isUpdateShowcaseVisible: this.uiChrome.isUpdateShowcaseVisible,
      currentBanner: this.uiChrome.currentBanner,
      askToMoveToApplicationsFolderSetting:
        this.askToMoveToApplicationsFolderSetting,
      useExternalCredentialHelper: this.useExternalCredentialHelper,
      askForConfirmationOnRepositoryRemoval:
        this.askForConfirmationOnRepositoryRemoval,
      askForConfirmationOnDiscardChanges: this.confirmDiscardChanges,
      askForConfirmationOnDiscardChangesPermanently:
        this.confirmDiscardChangesPermanently,
      askForConfirmationOnDiscardStash: this.confirmDiscardStash,
      askForConfirmationOnCheckoutCommit: this.confirmCheckoutCommit,
      askForConfirmationOnForcePush: this.askForConfirmationOnForcePush,
      askForConfirmationOnUndoCommit: this.confirmUndoCommit,
      askForConfirmationOnCommitFilteredChanges:
        this.confirmCommitFilteredChanges,
      askForConfirmationOnCommitMessageOverride:
        this.confirmCommitMessageOverride,
      askForConfirmationOnWorktreeRemoval: this.confirmWorktreeRemoval,
      uncommittedChangesStrategy: this.uncommittedChangesStrategy,
      selectedExternalEditor: this.selectedExternalEditor,
      imageDiffType: this.imageDiffType,
      hideWhitespaceInChangesDiff: this.hideWhitespaceInChangesDiff,
      hideWhitespaceInHistoryDiff: this.hideWhitespaceInHistoryDiff,
      hideWhitespaceInPullRequestDiff: this.hideWhitespaceInPullRequestDiff,
      showSideBySideDiff: this.showSideBySideDiff,
      selectedShell: this.selectedShell,
      repositoryFilterText: this.repositoryFilterText,
      resolvedExternalEditor: this.resolvedExternalEditor,
      selectedCloneRepositoryTab: this.selectedCloneRepositoryTab,
      selectedCloneAccount: this.selectedCloneAccount,
      selectedBranchesTab: this.selectedBranchesTab,
      selectedTheme: this.selectedTheme,
      currentTheme: this.currentTheme,
      selectedTabSize: this.selectedTabSize,
      apiRepositories: this.apiRepositoriesStore.getState(),
      useWindowsOpenSSH: this.useWindowsOpenSSH,
      showCommitLengthWarning: this.showCommitLengthWarning,
      optOutOfUsageTracking: this.statsStore.getOptOut(),
      currentOnboardingTutorialStep: this.tutorialState.currentStep,
      repositoryIndicatorsEnabled: this.repositoryIndicatorsEnabled,
      commitSpellcheckEnabled: this.commitSpellcheckEnabled,
      currentDragElement: this.uiChrome.currentDragElement,
      lastThankYou: this.uiChrome.lastThankYou,
      useCustomEditor: this.useCustomEditor,
      customEditor: this.customEditor,
      useCustomShell: this.useCustomShell,
      customShell: this.customShell,
      copilotAppPath: this.copilotAppPath,
      showCIStatusPopover: this.showCIStatusPopover,
      notificationsEnabled: getNotificationsEnabled(),
      pullRequestSuggestedNextAction: this.pullRequestSuggestedNextAction,
      resizablePaneActive: this.uiChrome.resizablePaneActive,
      cachedRepoRulesets: this.cachedRepoRulesets,
      underlineLinks: this.underlineLinks,
      showDiffCheckMarks: this.showDiffCheckMarks,
      alwaysShowWorktreeList: this.alwaysShowWorktreeList,
      preferAbsoluteDates: this.preferAbsoluteDates,
      updateState: updateStore.state,
      commitMessageGenerationDisclaimerLastSeen:
        this.commitMessageGenerationDisclaimerLastSeen,
      commitMessageGenerationButtonClicked:
        this.commitMessageGenerationButtonClicked,
      copilotConflictResolutionDisclaimerLastSeen:
        this.copilotConflictResolutionDisclaimerLastSeen,
      copilotConflictResolutionClickCount:
        this.copilotConflictResolutionClickCount,
      alwaysUseCopilotForConflictResolution:
        this.alwaysUseCopilotForConflictResolution,
      showChangesFilter: this.showChangesFilter,
      selectedCopilotModelsByAccount: this.copilotSelections.byAccount,
      copilotModelsByAccount: this.copilotModelsProjection.byAccount,
      copilotQuotaSnapshotsByAccount: this.copilotQuotaProjection.byAccount,
      byokProviders: this.copilotByok.all,
    }
  }

  protected clearBranchProtectionState(repository: Repository) {
    this.repositoryStateCache.updateChangesState(repository, () => ({
      currentBranchProtected: false,
      currentRepoRulesInfo: new RepoRulesInfo(),
    }))
    this.emitUpdate()
  }

  public _updateCachedRepoRulesets(rulesets: Array<IAPIRepoRuleset | null>) {
    for (const rs of rulesets) {
      if (rs !== null) {
        this.cachedRepoRulesets.set(rs.id, rs)
      }
    }
  }

  protected clearSelectedCommit(repository: Repository) {
    this.repositoryStateCache.updateCommitSelection(repository, () => ({
      shas: [],
      file: null,
      changesetData: { files: [], linesAdded: 0, linesDeleted: 0 },
      diff: null,
    }))
  }

  /** This shouldn't be called directly. See `Dispatcher`. */

  protected recordMultiCommitDiff(
    shas: ReadonlyArray<string>,
    shasInDiff: ReadonlyArray<string>,
    compareState: ICompareState
  ) {
    const isHistoryTab = compareState.formState.kind === HistoryTabMode.History

    if (isHistoryTab) {
      this.statsStore.increment('multiCommitDiffFromHistoryCount')
    } else {
      this.statsStore.increment('multiCommitDiffFromCompareCount')
    }

    const hasUnreachableCommitWarning = !shas.every(s => shasInDiff.includes(s))

    if (hasUnreachableCommitWarning) {
      this.statsStore.increment(
        'multiCommitDiffWithUnreachableCommitWarningCount'
      )
    }
  }

  /** This shouldn't be called directly. See `Dispatcher`. */

  public async _updateShasToHighlight(
    repository: Repository,
    shasToHighlight: ReadonlyArray<string>
  ) {
    this.repositoryStateCache.updateCompareState(repository, () => ({
      shasToHighlight,
    }))
    this.emitUpdate()
  }

  /**
   * When multiple commits are selected, the diff is created using the rev range
   * of firstSha^..lastSha in the selected shas. Thus comparing the trees of the
   * the lastSha and the first parent of the first sha. However, our history
   * list shows commits in chronological order. Thus, when a branch is merged,
   * the commits from that branch are injected in their chronological order into
   * the history list. Therefore, given a branch history of A, B, C, D,
   * MergeCommit where B and C are from the merged branch, diffing on the
   * selection of A through D would not have the changes from B an C.
   *
   * This method traverses the ancestral path from the last commit in the
   * selection back to the first commit via checking the parents. The
   * commits on this path are the commits whose changes will be seen in the
   * diff. This is equivalent to doing `git rev-list firstSha^..lastSha`.
   */
  protected getShasInDiff(
    selectedShas: ReadonlyArray<string>,
    isContiguous: boolean,
    commitLookup: Map<string, Commit>
  ) {
    if (selectedShas.length <= 1 || !isContiguous) {
      return selectedShas
    }

    const shasInDiff = new Set<string>()
    const selected = new Set(selectedShas)
    const shasToTraverse = [selectedShas.at(-1)]
    let sha

    while ((sha = shasToTraverse.pop()) !== undefined) {
      if (!shasInDiff.has(sha)) {
        shasInDiff.add(sha)

        commitLookup.get(sha)?.parentSHAs?.forEach(parentSha => {
          if (selected.has(parentSha) && !shasInDiff.has(parentSha)) {
            shasToTraverse.push(parentSha)
          }
        })
      }
    }

    return Array.from(shasInDiff)
  }

  protected setupMergabilityPromise(
    repository: Repository,
    baseBranch: Branch,
    compareBranch: Branch
  ) {
    return promiseWithMinimumTimeout(
      () => determineMergeability(repository, baseBranch, compareBranch),
      500
    ).catch(err => {
      log.warn(
        `Error occurred while trying to merge ${baseBranch.name} (${baseBranch.tip.sha}) and ${compareBranch.name} (${compareBranch.tip.sha})`,
        err
      )
      return null
    })
  }

  /** This shouldn't be called directly. See `Dispatcher`. */

  public _updateCompareForm<K extends keyof ICompareFormUpdate>(
    repository: Repository,
    newState: Pick<ICompareFormUpdate, K>
  ) {
    this.repositoryStateCache.updateCompareState(repository, state => {
      return merge(state, newState)
    })

    this.emitUpdate()
  }

  /** This shouldn't be called directly. See `Dispatcher`. */

  public async _loadNextCommitBatch(repository: Repository): Promise<void> {
    return withRepositoryGitOperation(repository.path, 'read', () =>
      this.loadNextCommitBatchReadCore(repository)
    )
  }

  protected async loadNextCommitBatchReadCore(
    repository: Repository
  ): Promise<void> {
    const gitStore = this.gitStoreCache.get(repository)

    const state = this.repositoryStateCache.get(repository)
    const { formState } = state.compareState
    if (formState.kind === HistoryTabMode.History) {
      const commits = state.compareState.commitSHAs

      const tip = state.branchesState.tip

      let newCommits: string[] | null = null

      // Prioritize pulling from the local commits if the last one we pulled is local
      if (
        commits.length > 0 &&
        tip.kind === TipState.Valid &&
        gitStore.localCommitSHAs.includes(commits[commits.length - 1])
      ) {
        newCommits = await gitStore.loadLocalCommits(tip.branch, commits.length)
      }

      if (!newCommits || newCommits.length === 0) {
        newCommits = await gitStore.loadCommitBatch('HEAD', commits.length)
      }

      if (!newCommits) {
        return
      }

      this.repositoryStateCache.updateCompareState(repository, () => ({
        commitSHAs: commits.concat(newCommits),
      }))
      this.emitUpdate()
    }
  }

  /** This shouldn't be called directly. See `Dispatcher`. */

  public async _setRepositoryFilterText(text: string): Promise<void> {
    this.repositoryFilterText = text
    this.emitUpdate()
  }

  /** This shouldn't be called directly. See `Dispatcher`. */

  // update the stored list of recently opened repositories
  protected updateRecentRepositories(
    previousRepositoryId: number | null,
    currentRepositoryId: number
  ) {
    // No need to update the recent repositories if the selected repository is
    // the same as the old one (this could happen when the alias of the selected
    // repository is changed).
    if (previousRepositoryId === currentRepositoryId) {
      return
    }

    const recentRepositories = getNumberArray(RecentRepositoriesKey).filter(
      el => el !== currentRepositoryId && el !== previousRepositoryId
    )
    if (previousRepositoryId !== null) {
      recentRepositories.unshift(previousRepositoryId)
    }
    const slicedRecentRepositories = recentRepositories.slice(
      0,
      RecentRepositoriesLength
    )
    setNumberArray(RecentRepositoriesKey, slicedRecentRepositories)
    this.recentRepositories = slicedRecentRepositories
    this.notificationsStore.setRecentRepositories(
      this.repositories.filter(r => this.recentRepositories.includes(r.id))
    )
    this.emitUpdate()
  }

  protected stopBackgroundPruner() {
    const pruner = this.currentBranchPruner

    if (pruner !== null) {
      pruner.stop()
      this.currentBranchPruner = null
    }
  }

  public async _refreshIssues(repository: Repository) {
    const user = getAccountForRepository(this.accounts, repository)
    if (!user || !isRepositoryWithGitHubRepository(repository)) {
      return
    }

    const gitHubRepository = getNonForkGitHubRepository(repository)
    try {
      await this.issuesStore.refreshIssues(gitHubRepository, user)
    } catch (e) {
      log.warn(`Unable to fetch issues for ${gitHubRepository.fullName}`, e)
    }
  }

  protected stopBackgroundFetching() {
    const backgroundFetcher = this.currentBackgroundFetcher
    if (backgroundFetcher) {
      backgroundFetcher.stop()
      this.currentBackgroundFetcher = null
    }
  }

  protected refreshMentionables(repository: Repository) {
    const account = getAccountForRepository(this.accounts, repository)
    if (!account || !isRepositoryWithGitHubRepository(repository)) {
      return
    }

    this.gitHubUserStore.updateMentionables(
      getNonForkGitHubRepository(repository),
      account
    )
  }

  protected startPullRequestUpdater(repository: Repository) {
    // We don't want to run the pull request updater when the app is in
    // the background.
    if (this.appIsFocused && isRepositoryWithGitHubRepository(repository)) {
      const account = getAccountForRepository(this.accounts, repository)
      if (account !== null) {
        return this.pullRequestCoordinator.startPullRequestUpdater(
          repository,
          account
        )
      }
    }
    // we always want to stop the current one, to be safe
    this.pullRequestCoordinator.stopPullRequestUpdater()
  }

  protected stopPullRequestUpdater() {
    this.pullRequestCoordinator.stopPullRequestUpdater()
  }

  protected async shouldBackgroundFetch(
    repository: Repository,
    lastPush: Date | null
  ): Promise<boolean> {
    if (
      isRepositoryGitPaused(repository.path) ||
      isRepositoryAffectedByAssistedCommit(repository.path)
    ) {
      return false
    }
    const gitStore = this.gitStoreCache.get(repository)
    const lastFetched = await gitStore.updateLastFetched()

    if (lastFetched === null) {
      return true
    }

    const now = new Date()
    const timeSinceFetch = now.getTime() - lastFetched.getTime()
    const repoName = nameOf(repository)
    if (timeSinceFetch < BackgroundFetchMinimumInterval) {
      const timeInSeconds = Math.floor(timeSinceFetch / 1000)

      log.debug(
        `Skipping background fetch as '${repoName}' was fetched ${timeInSeconds}s ago`
      )
      return false
    }

    if (lastPush === null) {
      return true
    }

    // we should fetch if the last push happened after the last fetch
    if (lastFetched < lastPush) {
      return true
    }

    log.debug(
      `Skipping background fetch since nothing has been pushed to '${repoName}' since the last fetch at ${lastFetched}`
    )

    return false
  }

  /**
   * Determine whether the worktree dropdown is currently shown in the toolbar.
   *
   * Shares the render condition in `App.renderWorktreeToolbarButton` so that
   * the toolbar reserves space for the dropdown whenever it is visible.
   */
  protected isWorktreeDropdownVisible(): boolean {
    if (!enableWorktreeSupport()) {
      return false
    }

    const repository = this.selectedRepository
    if (!(repository instanceof Repository)) {
      return false
    }

    return shouldShowWorktreeDropdown(
      this.repositoryStateCache.get(repository).worktrees.length,
      this.uiChrome.currentFoldout?.type === FoldoutType.Worktree,
      this.alwaysShowWorktreeList
    )
  }

  /**
   * Calculate the constraints of our resizable panes whenever the window
   * dimensions change.
   */
  protected updateResizableConstraints() {
    this.resizableWidths.updateConstraints()
  }

  /**
   * Calculate the constraints of the resizable pane in the pull request dialog
   * whenever the window dimensions change.
   */
  protected updatePullRequestResizableConstraints() {
    this.resizableWidths.updatePullRequestConstraints()
  }

  protected async lookupSelectedExternalEditor(
    persistDefault: boolean = true
  ): Promise<string | null> {
    const editors = (await getAvailableEditors()).map(found => found.editor)

    const value = localStorage.getItem(externalEditorKey)
    // ensure editor is still installed
    if (value && editors.includes(value)) {
      return value
    }

    if (editors.length) {
      const value = editors[0]
      // store this value to avoid the lookup next time
      if (persistDefault) {
        localStorage.setItem(externalEditorKey, value)
      }
      return value
    }

    return null
  }
}
