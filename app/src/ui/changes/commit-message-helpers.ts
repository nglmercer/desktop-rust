import {
  IAutocompletionProvider,
  CoAuthorAutocompletionProvider,
} from '../autocompletion'
import { CommitMode } from '../../models/commit-mode'
import { isAssistedCommitRepositoryLocked } from '../../models/assisted-commit-run'
import { OcticonSymbolVariant } from '../octicons'
import { Account } from '../../models/account'
import { getStealthEmailForUser, isAttributableEmailFor } from '../../lib/email'
import { isDotCom } from '../../lib/endpoint-capabilities'
import {
  enableCommitMessageGeneration,
  enableCopilotAssistedCommit,
  enableCopilotSdkCommitMessageGeneration,
} from '../../lib/feature-flag'
import { getAccountForCommitMessageGeneration } from '../../lib/get-account-for-repository'
import { IDropdownSelectButtonOption } from '../dropdown-select-button'
import { CommitMessageAvatarWarningType } from './commit-message-avatar'
import {
  ICommitMessageProps,
  ICommitMessageState,
} from './commit-message-types'

/** Duration (in milliseconds) of the transition between commit modes */
export const CommitModeTransitionDuration = 300

export const commitModeOptions: ReadonlyArray<
  IDropdownSelectButtonOption & { readonly id: CommitMode }
> = [
  {
    id: 'manual',
    label: 'Commit',
    description: 'Write the commit summary and description yourself.',
  },
  {
    id: 'copilot',
    label: 'Commit with Copilot',
    description:
      'Copilot splits the selected changes into commits and writes their messages.',
  },
]

export const addAuthorIcon: OcticonSymbolVariant = {
  w: 18,
  h: 13,
  p: [
    'M14 6V4.25a.75.75 0 0 1 1.5 0V6h1.75a.75.75 0 1 1 0 1.5H15.5v1.75a.75.75 0 0 ' +
      '1-1.5 0V7.5h-1.75a.75.75 0 1 1 0-1.5H14zM8.5 4a2.5 2.5 0 1 1-5 0 2.5 2.5 0 0 1 5 ' +
      '0zm.063 3.064a3.995 3.995 0 0 0 1.2-4.429A3.996 3.996 0 0 0 8.298.725a4.01 4.01 0 0 ' +
      '0-6.064 1.91 3.987 3.987 0 0 0 1.2 4.43A5.988 5.988 0 0 0 0 12.2a.748.748 0 0 0 ' +
      '.716.766.751.751 0 0 0 .784-.697 4.49 4.49 0 0 1 1.39-3.04 4.51 4.51 0 0 1 6.218 ' +
      '0 4.49 4.49 0 0 1 1.39 3.04.748.748 0 0 0 .786.73.75.75 0 0 0 .714-.8 5.989 5.989 0 0 0-3.435-5.136z',
  ],
}

export function isCopilotAssistedCommitAvailable(props: ICommitMessageProps) {
  const account = getAccountForCommitMessageGeneration(
    props.accounts,
    props.repository
  )

  return (
    enableCopilotAssistedCommit() &&
    props.onCreateCopilotAssistedCommits !== undefined &&
    props.onCommitModeChanged !== undefined &&
    props.commitMode !== undefined &&
    props.commitToAmend === null &&
    !props.repository.isTutorialRepository &&
    account !== undefined &&
    account.token.length > 0 &&
    enableCopilotSdkCommitMessageGeneration(account)
  )
}

export function findCommitMessageAutoCompleteProvider(
  providers: ReadonlyArray<IAutocompletionProvider<any>>
): ReadonlyArray<IAutocompletionProvider<any>> {
  return providers.filter(
    provider => !(provider instanceof CoAuthorAutocompletionProvider)
  )
}

export function findCoAuthorAutoCompleteProvider(
  providers: ReadonlyArray<IAutocompletionProvider<any>>
): CoAuthorAutocompletionProvider | null {
  for (const provider of providers) {
    if (provider instanceof CoAuthorAutocompletionProvider) {
      return provider
    }
  }

  return null
}

/** Whether Copilot will be creating the commits. */
export function isCopilotCommitMode(props: ICommitMessageProps) {
  const state = props.assistedCommitState
  if (
    state?.kind === 'push-error' ||
    (state?.kind === 'error' && state.pushed === true)
  ) {
    return true
  }
  if (
    props.assistedCommitState !== undefined &&
    isAssistedCommitRepositoryLocked(props.assistedCommitState)
  ) {
    return true
  }
  return (
    (isCopilotAssistedCommitAvailable(props) ||
      (props.assistedCommitState !== undefined &&
        props.assistedCommitState.kind !== 'idle' &&
        props.onCreateCopilotAssistedCommits !== undefined)) &&
    props.commitMode === 'copilot'
  )
}

export function isCommitMessageBusy(props: ICommitMessageProps) {
  return (
    props.isCommitting === true ||
    props.isGeneratingCommitMessage === true ||
    props.isCreatingCopilotAssistedCommits === true ||
    (props.assistedCommitState !== undefined &&
      isAssistedCommitRepositoryLocked(props.assistedCommitState))
  )
}

/** Whether retained assisted-commit ownership blocks starting another Copilot read. */
export function isCopilotGenerationLocked(props: ICommitMessageProps) {
  return (
    props.repositoryMutationBlocked === true ||
    (props.assistedCommitState !== undefined &&
      isAssistedCommitRepositoryLocked(props.assistedCommitState))
  )
}

export function isCoAuthorInputEnabled(props: ICommitMessageProps) {
  return props.repository.gitHubRepository !== null
}

export function getToggleCoAuthorsText(props: ICommitMessageProps): string {
  return props.showCoAuthoredBy
    ? __DARWIN__
      ? 'Remove Co-Authors'
      : 'Remove co-authors'
    : __DARWIN__
      ? 'Add Co-Authors'
      : 'Add co-authors'
}

/**
 * Whether the Copilot button should be available
 */
export function isCopilotButtonEnabled(props: ICommitMessageProps) {
  const { accounts, onGenerateCommitMessage } = props
  return (
    accounts.some(enableCommitMessageGeneration) &&
    onGenerateCommitMessage !== undefined
  )
}

/**
 * Whether an in-flight commit message generation can be cancelled.
 */
export function canCancelCommitMessageGeneration(props: ICommitMessageProps) {
  const account = getAccountForCommitMessageGeneration(
    props.accounts,
    props.repository
  )

  return (
    account !== undefined &&
    enableCopilotSdkCommitMessageGeneration(account) &&
    props.onCancelGenerateCommitMessage !== undefined
  )
}

/**
 * Whether the user will be prevented from pushing this commit due to a repo rule failure.
 */
export function hasRepoRuleFailure(
  props: ICommitMessageProps,
  state: ICommitMessageState,
  checkCommitMessage: boolean = true
): boolean {
  const { aheadBehind, repoRulesInfo } = props

  if (!state.repoRulesEnabled) {
    return false
  }

  return (
    repoRulesInfo.basicCommitWarning === true ||
    repoRulesInfo.signedCommitsRequired === true ||
    repoRulesInfo.pullRequestRequired === true ||
    (checkCommitMessage &&
      state.repoRuleCommitMessageFailures.status === 'fail') ||
    state.repoRuleCommitAuthorFailures.status === 'fail' ||
    (aheadBehind === null &&
      (repoRulesInfo.creationRestricted === true ||
        state.repoRuleBranchNameFailures.status === 'fail'))
  )
}

export function getAvatarAccountEmails(
  repositoryAccount: Account | null
): string[] {
  const accountEmails =
    repositoryAccount?.emails.filter(e => e.verified).map(e => e.email) ?? []

  if (repositoryAccount && isDotCom(repositoryAccount.endpoint)) {
    const { id, login, endpoint } = repositoryAccount
    const stealthEmail = getStealthEmailForUser(id, login, endpoint)

    if (
      !accountEmails
        .map(x => x.toLowerCase())
        .includes(stealthEmail.toLowerCase())
    ) {
      accountEmails.push(stealthEmail)
    }
  }

  return accountEmails
}

export function getAvatarWarningType(
  email: string | undefined,
  repositoryAccount: Account | null,
  state: ICommitMessageState
): CommitMessageAvatarWarningType {
  let warningType: CommitMessageAvatarWarningType = 'none'
  if (email !== undefined) {
    if (
      state.repoRulesEnabled &&
      state.repoRuleCommitAuthorFailures.status !== 'pass'
    ) {
      warningType = 'disallowedEmail'
    } else if (
      repositoryAccount !== null &&
      repositoryAccount !== undefined &&
      isAttributableEmailFor(repositoryAccount, email) === false
    ) {
      warningType = 'misattribution'
    }
  }

  return warningType
}
