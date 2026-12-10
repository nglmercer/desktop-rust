import * as React from 'react'
import { classNames } from '../../lib/classnames'
import { AutocompletingTextArea, AutocompletingInput } from '../autocompletion'
import { DefaultCommitMessage } from '../../models/commit-message'
import { CommitMode } from '../../models/commit-mode'
import { ICopilotAssistedCommitRequest } from '../../models/copilot-assisted-commit'
import { isAssistedCommitRepositoryLocked } from '../../models/assisted-commit-run'
import {
  assistedCommitRequestsEqual,
  freezeAssistedCommitRequest,
} from '../../lib/assisted-commit-request'
import { Repository } from '../../models/repository'
import { Button } from '../lib/button'
import { Loading } from '../lib/loading'
import { AuthorInput } from '../lib/author-input/author-input'
import { FocusContainer } from '../lib/focus-container'
import { Octicon } from '../octicons'
import * as octicons from '../octicons/octicons.generated'
import { Author, UnknownAuthor, isKnownAuthor } from '../../models/author'
import { IMenuItem } from '../../lib/menu-item'
import { ICommitContext } from '../../models/commit'
import { startTimer } from '../lib/timing'
import { CommitOptions, FoldoutType } from '../../lib/app-state'
import { IAvatarUser, getAvatarUserFromAuthor } from '../../models/avatar'
import { showContextualMenu } from '../../lib/menu-item'
import { isEnterpriseAccount } from '../../models/account'
import { CommitMessageAvatar } from './commit-message-avatar'
import { lookupPreferredEmail } from '../../lib/email'
import { setGlobalConfigValue } from '../../lib/git/config'
import { PopupType } from '../../models/popup'
import { RepositorySettingsTab } from '../repository-settings/repository-settings'
import { IdealSummaryLength } from '../../lib/wrap-rich-text-commit-message'
import { isEmptyOrWhitespace } from '../../lib/is-empty-or-whitespace'
import { PreferencesTab } from '../../models/preferences'
import { RepoRulesMetadataFailures } from '../../models/repo-rules'
import {
  Popover,
  PopoverAnchorPosition,
  PopoverDecoration,
} from '../lib/popover'
import { RepoRulesMetadataFailureList } from '../repository-rules/repo-rules-failure-list'
import { formatCommitMessage } from '../../lib/format-commit-message'
import { useRepoRulesLogic } from '../../lib/helpers/repo-rules'
import {
  enableCommitMessageGeneration,
  enableHooksEnvironment,
} from '../../lib/feature-flag'
import {
  DropdownSelectButton,
  IDropdownSelectButtonOption,
} from '../dropdown-select-button'
import {
  ICommitMessageProps,
  ICommitMessageState,
  ICreateCommitOptions,
} from './commit-message-types'
import {
  canCancelCommitMessageGeneration,
  commitModeOptions,
  addAuthorIcon,
  findCoAuthorAutoCompleteProvider,
  findCommitMessageAutoCompleteProvider,
  getAvatarAccountEmails,
  getAvatarWarningType,
  getToggleCoAuthorsText,
  hasRepoRuleFailure,
  isCoAuthorInputEnabled,
  isCommitMessageBusy,
  isCopilotAssistedCommitAvailable,
  isCopilotButtonEnabled,
  isCopilotCommitMode,
  isCopilotGenerationLocked,
} from './commit-message-helpers'
import {
  getRepoRulesBranchNameFailures,
  getRepoRulesCommitAuthorFailures,
} from './commit-message-repo-rules'
import {
  getButtonText,
  getButtonTitle,
  getCommittingButtonText,
} from './commit-message-button-text'
import {
  renderAmendCommitNotice,
  renderAssistedAuthorRuleWarning,
  renderBranchProtectionsRepoRulesCommitWarning,
} from './commit-message-warnings'
import {
  renderCommitProgress,
  renderRepoRuleCommitMessageFailureHint,
  renderSummaryLengthHint,
} from './commit-message-hints'
import {
  renderCopilotButton,
  renderCopilotCommitPanel,
} from './commit-message-copilot-controls'

export class CommitMessage extends React.Component<
  ICommitMessageProps,
  ICommitMessageState
> {
  private descriptionComponent: AutocompletingTextArea | null = null

  private wrapperRef = React.createRef<HTMLDivElement>()
  private manualFieldsRef = React.createRef<HTMLDivElement>()
  private assistedOptionsRef = React.createRef<HTMLDivElement>()
  private copilotPanelContainerRef = React.createRef<HTMLDivElement>()
  private commitModeButtonRef = React.createRef<DropdownSelectButton>()
  private summaryGroupRef = React.createRef<HTMLDivElement>()
  private summaryTextInput: HTMLInputElement | null = null

  private descriptionTextArea: HTMLTextAreaElement | null = null
  private descriptionTextAreaScrollDebounceId: number | null = null

  private coAuthorInputRef = React.createRef<AuthorInput>()
  private shouldRestoreCommitModeFocus = false
  private mounted = false

  private readonly COMMIT_MSG_ERROR_BTN_ID = 'commit-message-failure-hint'

  public constructor(props: ICommitMessageProps) {
    super(props)
    const { commitMessage } = this.props

    this.state = {
      commitMessage: commitMessage ?? DefaultCommitMessage,
      commitMessageAutocompletionProviders:
        findCommitMessageAutoCompleteProvider(props.autocompletionProviders),
      coAuthorAutocompletionProvider: findCoAuthorAutoCompleteProvider(
        props.autocompletionProviders
      ),
      descriptionObscured: false,
      isCommittingStatusMessage: '',
      repoRulesEnabled: false,
      isRuleFailurePopoverOpen: false,
      repoRuleCommitMessageFailures: new RepoRulesMetadataFailures(),
      repoRuleCommitAuthorFailures: new RepoRulesMetadataFailures(),
      repoRuleBranchNameFailures: new RepoRulesMetadataFailures(),
    }
  }

  // Persist our current commit message if the caller wants to
  public componentWillUnmount() {
    this.mounted = false
    const { props, state } = this
    props.onPersistCommitMessage?.(state.commitMessage)
    window.removeEventListener('keydown', this.onKeyDown)
    this.onDescriptionTextAreaRef(null)
  }

  public async componentDidMount() {
    this.mounted = true
    window.addEventListener('keydown', this.onKeyDown)
    if (this.props.focusCommitMessage) {
      this.focusSummary()
    }
    await this.updateRepoRuleFailures(undefined, undefined, true)
  }

  /**
   * Measure whether focus is inside fields that are about to be hidden before
   * React mutates the DOM for a commit-mode transition.
   */
  public getSnapshotBeforeUpdate(): boolean {
    const wasCopilotMode =
      this.wrapperRef.current?.classList.contains('copilot-commit-mode') ===
      true
    const nextCopilotMode =
      this.props.commitMode === 'copilot' &&
      isCopilotAssistedCommitAvailable(this.props)
    const hiddenFields = nextCopilotMode
      ? this.manualFieldsRef.current
      : this.assistedOptionsRef.current

    this.shouldRestoreCommitModeFocus =
      wasCopilotMode !== nextCopilotMode &&
      document.activeElement !== null &&
      hiddenFields?.contains(document.activeElement) === true
    return this.shouldRestoreCommitModeFocus
  }

  public async componentDidUpdate(
    prevProps: ICommitMessageProps,
    prevState: ICommitMessageState
  ) {
    const shouldRestoreFocus = this.shouldRestoreCommitModeFocus
    this.shouldRestoreCommitModeFocus = false

    const { commitMessage } = this.props

    if (
      commitMessage &&
      commitMessage !== prevProps.commitMessage &&
      commitMessage.timestamp > this.state.commitMessage.timestamp
    ) {
      this.setState({ commitMessage })
    }

    if (
      this.props.autocompletionProviders !== prevProps.autocompletionProviders
    ) {
      this.setState({
        commitMessageAutocompletionProviders:
          findCommitMessageAutoCompleteProvider(
            this.props.autocompletionProviders
          ),
        coAuthorAutocompletionProvider: findCoAuthorAutoCompleteProvider(
          this.props.autocompletionProviders
        ),
      })
    }

    if (
      shouldRestoreFocus ||
      (this.props.focusCommitMessage &&
        this.props.focusCommitMessage !== prevProps.focusCommitMessage)
    ) {
      this.focusSummary()
    } else if (
      prevProps.showCoAuthoredBy === false &&
      this.isCoAuthorInputVisible &&
      // The co-author input could be also shown when switching between repos,
      // but in that case we don't want to give the focus to the input.
      prevProps.repository.id === this.props.repository.id &&
      !!prevProps.commitToAmend === !!this.props.commitToAmend
    ) {
      this.coAuthorInputRef.current?.focus()
    }

    if (
      prevProps.isCommitting !== this.props.isCommitting &&
      this.props.isCommitting &&
      this.state.isCommittingStatusMessage === ''
    ) {
      this.setState({ isCommittingStatusMessage: getButtonTitle(this.props) })
    }

    if (
      !this.isCopilotCommitMode &&
      (prevProps.assistedCommitState === undefined ||
        !isAssistedCommitRepositoryLocked(prevProps.assistedCommitState)) &&
      prevProps.mostRecentLocalCommit?.sha !==
        this.props.mostRecentLocalCommit?.sha &&
      this.props.mostRecentLocalCommit !== null
    ) {
      this.setState({
        isCommittingStatusMessage: `Committed Just now - ${this.props.mostRecentLocalCommit.summary} (Sha: ${this.props.mostRecentLocalCommit.shortSha})`,
      })
    }

    await this.updateRepoRuleFailures(prevProps, prevState)
  }

  private async updateRepoRuleFailures(
    prevProps?: ICommitMessageProps,
    prevState?: ICommitMessageState,
    forceUpdate: boolean = false
  ) {
    let repoRulesEnabled = this.state.repoRulesEnabled
    if (
      forceUpdate ||
      prevProps?.repository !== this.props.repository ||
      prevProps?.repositoryAccount !== this.props.repositoryAccount
    ) {
      repoRulesEnabled = useRepoRulesLogic(
        this.props.repositoryAccount,
        this.props.repository
      )
      this.setState({ repoRulesEnabled })
    }

    if (!repoRulesEnabled) {
      return
    }

    await this.updateRepoRulesCommitMessageFailures(
      prevProps,
      prevState,
      forceUpdate
    )
    this.updateRepoRulesCommitAuthorFailures(prevProps, forceUpdate)
    this.updateRepoRulesBranchNameFailures(prevProps, forceUpdate)
  }

  private async updateRepoRulesCommitMessageFailures(
    prevProps?: ICommitMessageProps,
    prevState?: ICommitMessageState,
    forceUpdate?: boolean
  ) {
    if (
      forceUpdate ||
      prevState?.commitMessage.summary !== this.state.commitMessage.summary ||
      prevState?.commitMessage.description !==
        this.state.commitMessage.description ||
      prevProps?.coAuthors !== this.props.coAuthors ||
      prevProps?.commitToAmend !== this.props.commitToAmend ||
      prevProps?.repository !== this.props.repository ||
      prevProps?.repoRulesInfo.commitMessagePatterns !==
        this.props.repoRulesInfo.commitMessagePatterns
    ) {
      let summary = this.state.commitMessage.summary
      if (!summary && !this.state.commitMessage.description) {
        summary = this.summaryOrPlaceholder
      }

      const context: ICommitContext = {
        summary,
        description: this.state.commitMessage.description,
        trailers: this.getCoAuthorTrailers(),
        amend: this.props.commitToAmend !== null,
        messageGeneratedByCopilot:
          this.state.commitMessage.generatedByCopilot ?? false,
      }

      const msg = await formatCommitMessage(this.props.repository, context)
      const failures =
        this.props.repoRulesInfo.commitMessagePatterns.getFailedRules(msg)

      this.setState({ repoRuleCommitMessageFailures: failures })
    }
  }

  private updateRepoRulesCommitAuthorFailures(
    prevProps?: ICommitMessageProps,
    forceUpdate?: boolean
  ) {
    const failures = getRepoRulesCommitAuthorFailures(
      this.props,
      prevProps,
      forceUpdate
    )
    if (failures !== null) {
      this.setState({ repoRuleCommitAuthorFailures: failures })
    }
  }

  private updateRepoRulesBranchNameFailures(
    prevProps?: ICommitMessageProps,
    forceUpdate?: boolean
  ) {
    const failures = getRepoRulesBranchNameFailures(
      this.props,
      prevProps,
      forceUpdate
    )
    if (failures !== null) {
      this.setState({ repoRuleBranchNameFailures: failures })
    }
  }

  private clearCommitMessage() {
    this.setState({ commitMessage: DefaultCommitMessage })
  }

  private focusSummary() {
    if (this.isCopilotCommitMode) {
      this.commitModeButtonRef.current?.focus()
      this.props.onCommitMessageFocusSet()
    } else if (this.summaryTextInput !== null) {
      this.summaryTextInput.focus()
      this.props.onCommitMessageFocusSet()
    }
  }

  private onSummaryChanged = (summary: string) => {
    if (this.isBusy || this.isCopilotCommitMode) {
      return
    }

    this.setState({
      commitMessage: {
        ...this.state.commitMessage,
        summary,
        // Since this method is called when the user types, we can assume
        // that the commit message was not generated by Copilot (anymore).
        generatedByCopilot: false,
        timestamp: Date.now(),
      },
    })
  }

  private onDescriptionChanged = (description: string) => {
    if (this.isBusy || this.isCopilotCommitMode) {
      return
    }

    this.setState({
      commitMessage: {
        ...this.state.commitMessage,
        description,
        // Since this method is called when the user types, we can assume
        // that the commit message was not generated by Copilot (anymore).
        generatedByCopilot: false,
        timestamp: Date.now(),
      },
    })
  }

  private onSubmit = () => {
    if (this.isCopilotCommitMode) {
      this.createCopilotAssistedCommits()
    } else {
      this.createCommit()
    }
  }

  private onCommitModeChanged = (option: IDropdownSelectButtonOption) => {
    if (this.isBusy || !this.isCopilotAssistedCommitAvailable) {
      return
    }

    const commitMode: CommitMode =
      option.id === 'copilot' ? 'copilot' : 'manual'
    this.props.onCommitModeChanged?.(commitMode)
  }

  /**
   * Whether the user can choose to let Copilot split their changes into
   * commits and write the commit messages.
   */
  private get isCopilotAssistedCommitAvailable() {
    return isCopilotAssistedCommitAvailable(this.props)
  }

  /** Whether Copilot will be creating the commits. */
  private get isCopilotCommitMode() {
    return isCopilotCommitMode(this.props)
  }

  private get isBusy() {
    return isCommitMessageBusy(this.props)
  }

  private canCreateCopilotAssistedCommits() {
    return (
      this.isCopilotCommitMode &&
      !(
        this.props.assistedCommitState?.kind === 'error' &&
        this.props.assistedCommitState.pushed === true
      ) &&
      this.isCopilotAssistedCommitAvailable &&
      this.props.repositoryMutationBlocked !== true &&
      (this.props.anyFilesSelected || this.props.allowEmptyCommit) &&
      !this.isBusy &&
      !this.hasRepoRuleFailure(false)
    )
  }

  private async createCopilotAssistedCommits(
    options?: ICreateCommitOptions,
    pending?: {
      readonly request: ICopilotAssistedCommitRequest
      readonly repository: Repository
      readonly authors: string
      readonly pushAfterAssistedCommit: boolean
    }
  ) {
    const currentRequest: ICopilotAssistedCommitRequest = {
      files: this.props.filesSelected,
      trailers: this.getCoAuthorTrailers(),
      skipCommitHooks: this.props.skipCommitHooks,
      signOffCommits: this.props.signOffCommits,
      allowEmptyCommit: this.props.allowEmptyCommit,
    }
    if (
      pending !== undefined &&
      (!this.mounted ||
        this.props.repository.id !== pending.repository.id ||
        this.props.repository.path !== pending.repository.path ||
        (this.props.pushAfterAssistedCommit === true) !==
          pending.pushAfterAssistedCommit ||
        !assistedCommitRequestsEqual(pending.request, currentRequest) ||
        JSON.stringify(this.props.coAuthors) !== pending.authors)
    ) {
      this.props.onShowPopup({
        type: PopupType.Error,
        error: new Error(
          'The selected changes or commit options changed. Review your selection and try again.'
        ),
      })
      return
    }
    if (!this.canCreateCopilotAssistedCommits()) {
      return
    }
    const original = pending ?? {
      request: freezeAssistedCommitRequest(currentRequest),
      repository: this.props.repository,
      authors: JSON.stringify(this.props.coAuthors),
      pushAfterAssistedCommit: this.props.pushAfterAssistedCommit === true,
    }
    let preflight = original
    if (
      pending === undefined &&
      this.props.onPrepareCopilotAssistedCommitRequest !== undefined
    ) {
      try {
        preflight = {
          ...original,
          request: await this.props.onPrepareCopilotAssistedCommitRequest(
            original.request
          ),
        }
      } catch (error) {
        this.props.onShowPopup({ type: PopupType.Error, error })
        return
      }
      if (
        !this.mounted ||
        this.props.repository.id !== original.repository.id ||
        (this.props.pushAfterAssistedCommit === true) !==
          original.pushAfterAssistedCommit ||
        !assistedCommitRequestsEqual(currentRequest, {
          files: this.props.filesSelected,
          trailers: this.getCoAuthorTrailers(),
          skipCommitHooks: this.props.skipCommitHooks,
          signOffCommits: this.props.signOffCommits,
          allowEmptyCommit: this.props.allowEmptyCommit,
        })
      ) {
        this.props.onShowPopup({
          type: PopupType.Error,
          error: new Error(
            'The selected changes or commit options changed. Review your selection and try again.'
          ),
        })
        return
      }
    }

    if (options?.warnUnknownAuthors !== false) {
      const unknownAuthors = this.props.coAuthors.filter(
        (author): author is UnknownAuthor => !isKnownAuthor(author)
      )
      if (unknownAuthors.length > 0) {
        this.props.onConfirmCommitWithUnknownCoAuthors(unknownAuthors, () =>
          this.createCopilotAssistedCommits(
            {
              warnUnknownAuthors: false,
              warnFilesNotVisible: options?.warnFilesNotVisible ?? true,
            },
            preflight
          )
        )
        return
      }
    }

    if (
      options?.warnFilesNotVisible !== false &&
      this.props.showPromptForCommittingFileHiddenByFilter === true &&
      this.props.onFilesToCommitNotVisible !== undefined
    ) {
      this.props.onFilesToCommitNotVisible(() =>
        this.createCopilotAssistedCommits(
          {
            warnUnknownAuthors: options?.warnUnknownAuthors ?? true,
            warnFilesNotVisible: false,
          },
          preflight
        )
      )
      return
    }

    await this.props.onCreateCopilotAssistedCommits?.(preflight.request)
  }

  private getCoAuthorTrailers() {
    const { coAuthors } = this.props
    const token = 'Co-Authored-By'
    return this.isCoAuthorInputEnabled
      ? coAuthors
          .filter(isKnownAuthor)
          .map(a => ({ token, value: `${a.name} <${a.email}>` }))
      : []
  }

  private get summaryOrPlaceholder() {
    return this.props.prepopulateCommitSummary &&
      !this.state.commitMessage.summary
      ? this.props.placeholder
      : this.state.commitMessage.summary
  }

  private async createCommit(options?: ICreateCommitOptions) {
    const { description } = this.state.commitMessage

    if (!this.isManualCommitButtonEnabled()) {
      return
    }

    if (options?.warnUnknownAuthors !== false) {
      const unknownAuthors = this.props.coAuthors.filter(
        (author): author is UnknownAuthor => !isKnownAuthor(author)
      )

      if (unknownAuthors.length > 0) {
        this.props.onConfirmCommitWithUnknownCoAuthors(unknownAuthors, () =>
          this.createCommit({
            warnUnknownAuthors: false,
            warnFilesNotVisible: options?.warnFilesNotVisible === true,
          })
        )
        return
      }
    }

    const trailers = this.getCoAuthorTrailers()

    const commitContext: ICommitContext = {
      summary: this.summaryOrPlaceholder,
      description,
      trailers,
      amend: this.props.commitToAmend !== null,
      messageGeneratedByCopilot:
        this.state.commitMessage.generatedByCopilot ?? false,
    }

    if (
      options?.warnFilesNotVisible !== false &&
      this.props.showPromptForCommittingFileHiddenByFilter === true &&
      this.props.onFilesToCommitNotVisible
    ) {
      this.props.onFilesToCommitNotVisible(() =>
        this.createCommit({
          warnUnknownAuthors: options?.warnUnknownAuthors === true,
          warnFilesNotVisible: false,
        })
      )
      return
    }

    const timer = startTimer('create commit', this.props.repository)
    const commitCreated = await this.props.onCreateCommit(commitContext)
    timer.done()

    if (commitCreated) {
      this.props.onSuccessfulCommitCreated?.()
      this.clearCommitMessage()
    }
  }

  private canCommit(): boolean {
    return (
      (((this.props.anyFilesSelected === true ||
        this.props.allowEmptyCommit === true) &&
        this.state.commitMessage.summary.length > 0) ||
        this.props.prepopulateCommitSummary) &&
      !this.hasRepoRuleFailure()
    )
  }

  private canAmend(): boolean {
    return (
      this.props.commitToAmend !== null &&
      (this.state.commitMessage.summary.length > 0 ||
        this.props.prepopulateCommitSummary) &&
      !this.hasRepoRuleFailure()
    )
  }

  /**
   * Whether the user will be prevented from pushing this commit due to a repo rule failure.
   */
  private hasRepoRuleFailure(checkCommitMessage: boolean = true): boolean {
    return hasRepoRuleFailure(this.props, this.state, checkCommitMessage)
  }

  private get hasCommitAuthorRuleFailure() {
    return (
      this.state.repoRulesEnabled &&
      this.state.repoRuleCommitAuthorFailures.status === 'fail'
    )
  }

  private get assistedAuthorWarningID() {
    return `assisted-author-rule-warning-${this.props.repository.id}`
  }

  private renderAssistedAuthorRuleWarning() {
    return renderAssistedAuthorRuleWarning(this.props, this.state, {
      isCopilotCommitMode: this.isCopilotCommitMode,
      warningID: this.assistedAuthorWarningID,
      isBusy: this.isBusy,
      onOpenRepositorySettings: this.onOpenRepositorySettings,
    })
  }

  private canExcecuteCommitShortcut(event: KeyboardEvent) {
    // Once upon a time the CommitMessage component was only ever used in the
    // changes view so it was safe to bind to the keyDown event of the Window in
    // order to allow users to hit CmdOrCtrl+Enter to commit from pretty much
    // anywhere in the app as long as the changes view was active and we weren't
    // showing a modal or foldout.
    //
    // Now that the CommitMessage component is used in other places, such as in
    // the squash dialog we still want the CmdOrCtrl+Enter shortcut to work
    // so we'll allow the shortcut even if a dialog is open as long as it's
    // coming from within the component itself.
    return (
      (event.target instanceof Node &&
        this.wrapperRef.current?.contains(event.target)) ||
      (!this.props.isShowingFoldout && !this.props.isShowingModal)
    )
  }

  private onKeyDown = (event: KeyboardEvent) => {
    if (event.defaultPrevented) {
      return
    }

    const isShortcutKey = __DARWIN__ ? event.metaKey : event.ctrlKey
    if (
      !isShortcutKey ||
      event.key !== 'Enter' ||
      !this.canExcecuteCommitShortcut(event)
    ) {
      return
    }

    if (this.isCopilotCommitMode) {
      if (this.canCreateCopilotAssistedCommits()) {
        this.createCopilotAssistedCommits()
        event.preventDefault()
      }
    } else if (this.isManualCommitButtonEnabled()) {
      this.createCommit()
      event.preventDefault()
    }
  }

  private renderAvatar() {
    const { commitAuthor, repository } = this.props
    const { gitHubRepository } = repository
    const avatarUser: IAvatarUser | undefined =
      commitAuthor !== null
        ? getAvatarUserFromAuthor(commitAuthor, gitHubRepository)
        : undefined

    const repositoryAccount = this.props.repositoryAccount
    const accountEmails = getAvatarAccountEmails(repositoryAccount)
    const warningType = getAvatarWarningType(
      commitAuthor?.email,
      repositoryAccount,
      this.state
    )

    return (
      <CommitMessageAvatar
        isActive={!this.isCopilotCommitMode}
        user={avatarUser}
        email={commitAuthor?.email}
        isEnterpriseAccount={
          repositoryAccount !== null && isEnterpriseAccount(repositoryAccount)
        }
        warningType={warningType}
        emailRuleFailures={this.state.repoRuleCommitAuthorFailures}
        branch={this.props.branch}
        accountEmails={accountEmails}
        preferredAccountEmail={
          repositoryAccount !== null && repositoryAccount !== undefined
            ? lookupPreferredEmail(repositoryAccount)
            : ''
        }
        onUpdateEmail={this.onUpdateUserEmail}
        onOpenRepositorySettings={this.onOpenRepositorySettings}
        onOpenGitSettings={this.onOpenGitSettings}
        repository={repository}
        accounts={this.props.accounts}
      />
    )
  }

  private onUpdateUserEmail = async (email: string) => {
    await setGlobalConfigValue('user.email', email)
    this.props.onRefreshAuthor()
  }

  private onOpenRepositorySettings = () => {
    this.props.onShowPopup({
      type: PopupType.RepositorySettings,
      repository: this.props.repository,
      initialSelectedTab: RepositorySettingsTab.GitConfig,
    })
  }

  private onOpenGitSettings = () => {
    this.props.onShowPopup({
      type: PopupType.Preferences,
      initialSelectedTab: PreferencesTab.Git,
    })
  }

  private get isCoAuthorInputEnabled() {
    return isCoAuthorInputEnabled(this.props)
  }

  private get isCoAuthorInputVisible() {
    return (
      this.props.showCoAuthoredBy &&
      this.isCoAuthorInputEnabled &&
      this.state.coAuthorAutocompletionProvider !== null
    )
  }

  private onCoAuthorsUpdated = (coAuthors: ReadonlyArray<Author>) => {
    if (!this.isBusy) {
      this.props.onCoAuthorsUpdated(coAuthors)
    }
  }

  private renderCoAuthorInput() {
    if (!this.isCoAuthorInputVisible) {
      return null
    }

    const autocompletionProvider = this.state.coAuthorAutocompletionProvider

    if (!autocompletionProvider) {
      return null
    }

    return (
      <AuthorInput
        authorLookupContext={`${this.props.repository.id}:${
          this.props.repository.gitHubRepository?.endpoint ?? ''
        }`}
        ref={this.coAuthorInputRef}
        onAuthorsUpdated={this.onCoAuthorsUpdated}
        authors={this.props.coAuthors}
        autoCompleteProvider={autocompletionProvider}
        readOnly={this.isBusy}
      />
    )
  }

  private onToggleCoAuthors = () => {
    if (!this.isBusy) {
      this.props.onShowCoAuthoredByChanged(!this.props.showCoAuthoredBy)
    }
  }

  private get toggleCoAuthorsText(): string {
    return getToggleCoAuthorsText(this.props)
  }

  private getAddRemoveCoAuthorsMenuItem(): IMenuItem {
    return {
      label: this.toggleCoAuthorsText,
      action: this.onToggleCoAuthors,
      enabled: this.props.repository.gitHubRepository !== null && !this.isBusy,
    }
  }

  private getGenerateCommitMessageMenuItem(): IMenuItem | null {
    const { accounts, onGenerateCommitMessage, filesSelected, commitToAmend } =
      this.props

    if (
      !accounts.some(enableCommitMessageGeneration) ||
      onGenerateCommitMessage === undefined
    ) {
      return null
    }

    const noFilesSelected = filesSelected.length === 0
    const noChangesAvailable = !commitToAmend && noFilesSelected

    return {
      label: __DARWIN__
        ? 'Generate Commit Message with Copilot'
        : 'Generate commit message with Copilot',
      action: () => {
        if (this.isBusy) {
          return
        }
        const { commitMessage } = this.state
        onGenerateCommitMessage(
          filesSelected,
          !!commitMessage.summary || !!commitMessage.description
        )
      },
      enabled: !this.isBusy && !noChangesAvailable,
    }
  }

  private onContextMenu = (event: React.MouseEvent<HTMLDivElement>) => {
    if (
      event.target instanceof HTMLTextAreaElement ||
      event.target instanceof HTMLInputElement ||
      this.isCopilotCommitMode
    ) {
      return
    }

    const items: IMenuItem[] = [this.getAddRemoveCoAuthorsMenuItem()]

    const generateMenuItem = this.getGenerateCommitMessageMenuItem()
    if (generateMenuItem) {
      items.push(generateMenuItem)
    }

    showContextualMenu(items)
  }

  private onAutocompletingInputContextMenu = () => {
    const items: IMenuItem[] = [this.getAddRemoveCoAuthorsMenuItem()]

    const generateMenuItem = this.getGenerateCommitMessageMenuItem()
    if (generateMenuItem) {
      items.push(generateMenuItem)
    }

    items.push(
      { type: 'separator' },
      { role: 'editMenu' },
      { type: 'separator' }
    )

    items.push(
      this.getCommitSpellcheckEnabilityMenuItem(
        this.props.commitSpellcheckEnabled
      )
    )

    showContextualMenu(items)
  }

  private getCommitSpellcheckEnabilityMenuItem(isEnabled: boolean): IMenuItem {
    const enableLabel = __DARWIN__
      ? 'Enable Commit Spellcheck'
      : 'Enable commit spellcheck'
    const disableLabel = __DARWIN__
      ? 'Disable Commit Spellcheck'
      : 'Disable commit spellcheck'
    return {
      label: isEnabled ? disableLabel : enableLabel,
      action: () => this.props.onCommitSpellcheckEnabledChanged(!isEnabled),
    }
  }

  private onCopilotButtonClick = async (
    e: React.MouseEvent<HTMLButtonElement>
  ) => {
    e.preventDefault()

    if (
      this.props.isCommitting ||
      this.props.isCreatingCopilotAssistedCommits ||
      isCopilotGenerationLocked(this.props)
    ) {
      return
    }

    if (this.props.isGeneratingCommitMessage) {
      if (this.canCancelGenerateCommitMessage) {
        this.props.onCancelGenerateCommitMessage?.()
      }
      return
    }

    const { commitMessage } = this.state

    this.props.onGenerateCommitMessage?.(
      this.props.filesSelected,
      !!commitMessage.summary || !!commitMessage.description
    )
  }

  private onCoAuthorToggleButtonClick = async (
    e: React.MouseEvent<HTMLButtonElement>
  ) => {
    e.preventDefault()

    this.onToggleCoAuthors()
  }

  private renderCopilotButton() {
    return renderCopilotButton(this.props, this.onCopilotButtonClick)
  }

  private renderCommitOptionsButton() {
    const ariaLabel = 'Configure commit options'

    return (
      <>
        {!this.isCopilotCommitMode &&
          (this.isCoAuthorInputEnabled || this.isCopilotButtonEnabled) && (
            <div className="separator" />
          )}
        <Button
          className={classNames('commit-options-button', {
            'default-options':
              !this.props.skipCommitHooks &&
              !this.props.signOffCommits &&
              !this.props.allowEmptyCommit &&
              (!this.isCopilotCommitMode ||
                this.props.pushAfterAssistedCommit !== true),
          })}
          onClick={this.onCommitOptionsButtonClick}
          ariaLabel={ariaLabel}
          ariaHaspopup="menu"
          tooltip={ariaLabel}
          disabled={this.isBusy}
        >
          <Octicon symbol={octicons.gear} />
        </Button>
      </>
    )
  }

  private onCommitOptionsButtonClick = (
    e: React.MouseEvent<HTMLButtonElement>
  ) => {
    e.preventDefault()
    if (this.isBusy) {
      return
    }

    const items: IMenuItem[] = []

    if (this.isCopilotCommitMode) {
      items.push(this.getAddRemoveCoAuthorsMenuItem(), { type: 'separator' })
      if (this.props.onPushAfterAssistedCommitChanged !== undefined) {
        items.push({
          type: 'checkbox',
          checked: this.props.pushAfterAssistedCommit === true,
          enabled: !this.isBusy,
          label: 'Push after committing',
          action: this.onPushAfterAssistedCommitChanged,
        })
      }
    }

    if (enableHooksEnvironment()) {
      items.push({
        type: 'checkbox',
        checked: this.props.skipCommitHooks,
        enabled: !this.isBusy,
        label: __DARWIN__ ? 'Bypass Commit Hooks' : 'Bypass Commit hooks',
        action: () => {
          this.updateCommitOptions({
            skipCommitHooks: !this.props.skipCommitHooks,
          })
        },
      })
    }

    items.push({
      type: 'checkbox',
      checked: this.props.signOffCommits,
      enabled: !this.isBusy,
      label: __DARWIN__
        ? 'Add Signed-off-by Trailer'
        : 'Add Signed-off-by trailer',
      action: () => {
        this.updateCommitOptions({
          signOffCommits: !this.props.signOffCommits,
        })
      },
    })

    if (this.props.showAllowEmptyCommitOption) {
      items.push({
        type: 'checkbox',
        checked: this.props.allowEmptyCommit,
        enabled: !this.isBusy,
        label: __DARWIN__ ? 'Allow Empty Commit' : 'Allow empty commit',
        action: () => {
          this.updateCommitOptions({
            allowEmptyCommit: !this.props.allowEmptyCommit,
          })
        },
      })
    }

    showContextualMenu(items)
  }

  private onPushAfterAssistedCommitChanged = () => {
    if (!this.isBusy) {
      this.props.onPushAfterAssistedCommitChanged?.(
        this.props.pushAfterAssistedCommit !== true
      )
    }
  }

  private updateCommitOptions(options: Partial<CommitOptions>) {
    if (!this.isBusy) {
      this.props.onUpdateCommitOptions(this.props.repository, options)
    }
  }

  private renderCoAuthorToggleButton() {
    if (this.props.repository.gitHubRepository === null) {
      return null
    }

    return (
      <Button
        className="co-authors-toggle"
        onClick={this.onCoAuthorToggleButtonClick}
        ariaLabel={this.toggleCoAuthorsText}
        tooltip={this.toggleCoAuthorsText}
        disabled={this.isBusy}
      >
        <Octicon symbol={addAuthorIcon} />
      </Button>
    )
  }

  private onDescriptionFieldRef = (
    component: AutocompletingTextArea | null
  ) => {
    this.descriptionComponent = component
  }

  private onDescriptionTextAreaScroll = () => {
    this.descriptionTextAreaScrollDebounceId = null

    const elem = this.descriptionTextArea
    const descriptionObscured =
      elem !== null && elem.scrollTop + elem.offsetHeight < elem.scrollHeight

    if (this.state.descriptionObscured !== descriptionObscured) {
      this.setState({ descriptionObscured })
    }
  }

  private checkDescriptionScrollState = () => {
    if (this.descriptionTextAreaScrollDebounceId !== null) {
      cancelAnimationFrame(this.descriptionTextAreaScrollDebounceId)
    }
    this.descriptionTextAreaScrollDebounceId = requestAnimationFrame(
      this.onDescriptionTextAreaScroll
    )
  }

  private onDescriptionTextAreaRef = (elem: HTMLTextAreaElement | null) => {
    this.descriptionTextArea?.removeEventListener(
      'input',
      this.checkDescriptionScrollState
    )
    this.descriptionTextArea?.removeEventListener(
      'scroll',
      this.checkDescriptionScrollState
    )
    if (this.descriptionTextAreaScrollDebounceId !== null) {
      cancelAnimationFrame(this.descriptionTextAreaScrollDebounceId)
      this.descriptionTextAreaScrollDebounceId = null
    }
    elem?.addEventListener('input', this.checkDescriptionScrollState)
    elem?.addEventListener('scroll', this.checkDescriptionScrollState)
    this.descriptionTextArea = elem
  }

  private onSummaryInputRef = (elem: HTMLInputElement | null) => {
    this.summaryTextInput = elem
  }

  private onFocusContainerClick = (event: React.MouseEvent<HTMLDivElement>) => {
    if (event.defaultPrevented) {
      // Our description text area is styled to look like it's a big textarea
      // with buttons towards the bottom but it's not. It's a textarea inside of
      // a focus container (div) which is styled to look like a text area.
      // To maintain that illusion we need to focus the description text area
      // when the user clicks on the focus container but we don't want to
      // do that if the user clicked on one of the buttons in the action bar
      return
    }

    if (this.descriptionComponent) {
      this.descriptionComponent.focus()
    }
  }

  /**
   * Whether the Copilot button should be available
   */
  private get isCopilotButtonEnabled() {
    return isCopilotButtonEnabled(this.props)
  }

  /**
   * Whether an in-flight commit message generation can be cancelled.
   */
  private get canCancelGenerateCommitMessage() {
    return canCancelCommitMessageGeneration(this.props)
  }

  private renderActionBar() {
    const className = classNames('action-bar', {
      disabled: this.isBusy,
    })

    return (
      <div className={className}>
        {this.renderCoAuthorToggleButton()}
        {this.renderCopilotButton()}
        {this.renderCommitOptionsButton()}
      </div>
    )
  }

  private renderBranchProtectionsRepoRulesCommitWarning() {
    return renderBranchProtectionsRepoRulesCommitWarning(
      this.props,
      this.state,
      this.onSwitchBranch
    )
  }

  private renderRuleFailurePopover() {
    const { branch, repository } = this.props

    // the failure status is checked here separately from whether the popover is open. if the
    // user has it open but rules pass as they're typing, then keep the popover logic open
    // but just don't render it. as they keep typing, if the message fails again, then the
    // popover will open back up.
    if (
      !branch ||
      !repository.gitHubRepository ||
      !this.state.repoRulesEnabled ||
      this.state.repoRuleCommitMessageFailures.status === 'pass'
    ) {
      return
    }

    const header = __DARWIN__
      ? 'Commit Message Rule Failures'
      : 'Commit message rule failures'
    return (
      <Popover
        anchor={this.summaryTextInput}
        anchorPosition={PopoverAnchorPosition.Right}
        decoration={PopoverDecoration.Balloon}
        minHeight={200}
        ariaLabelledby="commit-message-rule-failure-popover-header"
        onClickOutside={this.closeRuleFailurePopover}
      >
        <h3 id="commit-message-rule-failure-popover-header">{header}</h3>

        <RepoRulesMetadataFailureList
          repository={repository.gitHubRepository}
          branch={branch}
          failures={this.state.repoRuleCommitMessageFailures}
          leadingText="This commit message"
        />
      </Popover>
    )
  }

  private toggleRuleFailurePopover = () => {
    this.setState({
      isRuleFailurePopoverOpen: !this.state.isRuleFailurePopoverOpen,
    })
  }

  private closeRuleFailurePopover = () => {
    this.setState({ isRuleFailurePopoverOpen: false })
  }

  private onSwitchBranch = () => {
    this.props.onShowFoldout({ type: FoldoutType.Branch })
  }

  private getButtonTooltip(buttonEnabled: boolean) {
    if (buttonEnabled) {
      return getButtonTitle(this.props)
    }

    const isSummaryBlank = isEmptyOrWhitespace(this.summaryOrPlaceholder)
    if (isSummaryBlank) {
      return `A commit summary is required to commit`
    } else if (
      !this.props.anyFilesSelected &&
      this.props.anyFilesAvailable &&
      !this.props.allowEmptyCommit
    ) {
      return `Select one or more files to commit`
    } else if (this.props.isCommitting) {
      return `Committing changes…`
    }

    return undefined
  }

  private renderCopilotCommitButtonContent = () => {
    const isCommitting = this.props.isCreatingCopilotAssistedCommits === true

    return (
      <>
        {isCommitting ? (
          <Loading />
        ) : (
          <Octicon className="copilot-icon" symbol={octicons.copilot} />
        )}
        {getCommittingButtonText(this.props)}
        <span className="sr-only"> with Copilot</span>
      </>
    )
  }

  private renderManualCommitButtonContent = () => {
    const { isCommitting, isGeneratingCommitMessage } = this.props
    const loading =
      isCommitting || isGeneratingCommitMessage ? <Loading /> : undefined

    return (
      <>
        {loading}
        {isGeneratingCommitMessage
          ? 'Generating commit details…'
          : getButtonText(this.props)}
      </>
    )
  }

  private renderCommitModeButton() {
    const { isGeneratingCommitMessage, anyFilesSelected, allowEmptyCommit } =
      this.props
    const isCopilotCommitMode = this.isCopilotCommitMode

    const buttonEnabled = isCopilotCommitMode
      ? this.canCreateCopilotAssistedCommits()
      : this.isManualCommitButtonEnabled()

    const tooltip = isCopilotCommitMode
      ? buttonEnabled
        ? `${getButtonTitle(this.props)} with Copilot`
        : this.hasCommitAuthorRuleFailure
          ? "Your commit author email does not meet this repository's rules."
          : anyFilesSelected || allowEmptyCommit
            ? undefined
            : 'Select one or more files to commit'
      : isGeneratingCommitMessage
        ? 'Generating commit details…'
        : this.getButtonTooltip(buttonEnabled)

    const ariaDescribedBy =
      isCopilotCommitMode && this.hasCommitAuthorRuleFailure
        ? this.props.submitButtonAriaDescribedBy === undefined
          ? this.assistedAuthorWarningID
          : `${this.props.submitButtonAriaDescribedBy} ${this.assistedAuthorWarningID}`
        : this.props.submitButtonAriaDescribedBy

    return (
      <DropdownSelectButton
        ref={this.commitModeButtonRef}
        className="commit-button-dropdown"
        options={commitModeOptions}
        checkedOption={isCopilotCommitMode ? 'copilot' : 'manual'}
        disabled={!buttonEnabled}
        dropdownDisabled={this.isBusy}
        tooltip={tooltip}
        tooltipDismissable={false}
        onlyShowTooltipWhenOverflowed={buttonEnabled}
        ariaDescribedBy={ariaDescribedBy}
        dropdownAriaLabel="Choose how to commit"
        onCheckedOptionChange={this.onCommitModeChanged}
        onSubmit={this.onSubmit}
        renderInvokeButtonContent={
          isCopilotCommitMode
            ? this.renderCopilotCommitButtonContent
            : this.renderManualCommitButtonContent
        }
      />
    )
  }

  private isManualCommitButtonEnabled() {
    const isSummaryBlank = isEmptyOrWhitespace(this.summaryOrPlaceholder)
    return (
      (this.canCommit() || this.canAmend()) &&
      !isSummaryBlank &&
      !this.isBusy &&
      this.props.repositoryMutationBlocked !== true
    )
  }

  private renderSubmitButton() {
    if (this.isCopilotAssistedCommitAvailable || this.isCopilotCommitMode) {
      return this.renderCommitModeButton()
    }

    const { isGeneratingCommitMessage } = this.props
    const buttonEnabled = this.isManualCommitButtonEnabled()
    const tooltip = isGeneratingCommitMessage
      ? 'Generating commit details…'
      : this.getButtonTooltip(buttonEnabled)

    return (
      <Button
        type="submit"
        className="commit-button"
        onClick={this.onSubmit}
        disabled={!buttonEnabled}
        tooltip={tooltip}
        tooltipDismissable={false}
        onlyShowTooltipWhenOverflowed={buttonEnabled}
        ariaDescribedBy={this.props.submitButtonAriaDescribedBy}
      >
        {this.renderManualCommitButtonContent()}
      </Button>
    )
  }

  private renderCopilotCommitPanel(isCopilotCommitMode: boolean) {
    return renderCopilotCommitPanel(
      this.props,
      isCopilotCommitMode,
      this.assistedOptionsRef,
      this.copilotPanelContainerRef,
      this.renderCommitOptionsButton()
    )
  }

  public render() {
    const isCopilotCommitMode = this.isCopilotCommitMode
    const className = classNames('commit-message-component', {
      'with-action-bar': true,
      'with-co-authors': this.isCoAuthorInputVisible,
      'copilot-commit-mode': isCopilotCommitMode,
    })

    const descriptionClassName = classNames('description-field', {
      'with-overflow': this.state.descriptionObscured,
    })

    const showRepoRuleCommitMessageFailureHint =
      this.state.repoRulesEnabled &&
      this.state.repoRuleCommitMessageFailures.status !== 'pass'

    const showSummaryLengthHint =
      this.props.showCommitLengthWarning &&
      !showRepoRuleCommitMessageFailureHint &&
      this.state.commitMessage.summary.length > IdealSummaryLength

    const summaryClassName = classNames('summary', {
      'with-trailing-icon':
        showRepoRuleCommitMessageFailureHint || showSummaryLengthHint,
    })
    const summaryInputClassName = classNames('summary-field', 'nudge-arrow', {
      'nudge-arrow-left': this.props.shouldNudge === true,
    })

    const ariaDescribedBy = showRepoRuleCommitMessageFailureHint
      ? this.COMMIT_MSG_ERROR_BTN_ID
      : undefined

    const { placeholder, commitSpellcheckEnabled } = this.props

    return (
      <div
        role="group"
        aria-label="Create commit"
        className={className}
        onContextMenu={this.onContextMenu}
        ref={this.wrapperRef}
      >
        <div className="commit-mode-stage">
          <div
            className="manual-commit-fields"
            ref={this.manualFieldsRef}
            aria-hidden={isCopilotCommitMode ? true : undefined}
            inert={isCopilotCommitMode || undefined}
          >
            <div className={summaryClassName} ref={this.summaryGroupRef}>
              {this.renderAvatar()}

              <AutocompletingInput
                required={true}
                label={
                  this.props.showInputLabels === true ? 'Summary' : undefined
                }
                screenReaderLabel="Commit summary"
                className={summaryInputClassName}
                placeholder={placeholder}
                value={this.state.commitMessage.summary}
                onValueChanged={this.onSummaryChanged}
                onElementRef={this.onSummaryInputRef}
                autocompletionProviders={
                  this.state.commitMessageAutocompletionProviders
                }
                aria-describedby={ariaDescribedBy}
                onContextMenu={this.onAutocompletingInputContextMenu}
                readOnly={this.isBusy || isCopilotCommitMode}
                spellcheck={commitSpellcheckEnabled}
              />
              {showRepoRuleCommitMessageFailureHint &&
                renderRepoRuleCommitMessageFailureHint(
                  this.state,
                  this.toggleRuleFailurePopover
                )}
              {showSummaryLengthHint && renderSummaryLengthHint()}
            </div>

            {this.state.isRuleFailurePopoverOpen &&
              !isCopilotCommitMode &&
              this.renderRuleFailurePopover()}

            {this.props.showInputLabels === true && (
              <label htmlFor="commit-message-description">Description</label>
            )}
            <FocusContainer
              className="description-focus-container"
              onClick={this.onFocusContainerClick}
            >
              <AutocompletingTextArea
                inputId="commit-message-description"
                className={descriptionClassName}
                screenReaderLabel={
                  this.props.showInputLabels !== true
                    ? 'Commit description'
                    : undefined
                }
                placeholder="Description"
                value={this.state.commitMessage.description || ''}
                onValueChanged={this.onDescriptionChanged}
                autocompletionProviders={
                  this.state.commitMessageAutocompletionProviders
                }
                aria-describedby={ariaDescribedBy}
                ref={this.onDescriptionFieldRef}
                onElementRef={this.onDescriptionTextAreaRef}
                onContextMenu={this.onAutocompletingInputContextMenu}
                readOnly={this.isBusy || isCopilotCommitMode}
                spellcheck={commitSpellcheckEnabled}
              />
              {this.renderActionBar()}
            </FocusContainer>
          </div>
          {this.renderCopilotCommitPanel(isCopilotCommitMode)}
        </div>
        {this.renderCoAuthorInput()}

        {this.renderAssistedAuthorRuleWarning()}
        {renderAmendCommitNotice(this.props)}
        {this.renderBranchProtectionsRepoRulesCommitWarning()}

        {this.renderSubmitButton()}
        {renderCommitProgress(this.props)}
        <span className="sr-only" aria-live="polite" aria-atomic="true">
          {this.isCopilotCommitMode
            ? null
            : this.state.isCommittingStatusMessage}
        </span>
      </div>
    )
  }
}
