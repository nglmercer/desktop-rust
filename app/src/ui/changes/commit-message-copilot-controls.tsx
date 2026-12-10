import * as React from 'react'
import { CSSTransition } from '../lib/react-transition-group-compat'
import { Button } from '../lib/button'
import { Octicon } from '../octicons'
import * as octicons from '../octicons/octicons.generated'
import { AriaLiveContainer } from '../accessibility/aria-live-container'
import { CopilotCommitPanel } from './copilot-commit-panel'
import { ICommitMessageProps } from './commit-message-types'
import {
  CommitModeTransitionDuration,
  canCancelCommitMessageGeneration,
  isCoAuthorInputEnabled,
  isCopilotButtonEnabled,
  isCopilotGenerationLocked,
} from './commit-message-helpers'

export function renderCopilotButton(
  props: ICommitMessageProps,
  onCopilotButtonClick: (e: React.MouseEvent<HTMLButtonElement>) => void
) {
  if (!isCopilotButtonEnabled(props)) {
    return null
  }

  const {
    filesSelected,
    isCommitting,
    isGeneratingCommitMessage,
    isCreatingCopilotAssistedCommits,
    commitToAmend,
    shouldShowGenerateCommitMessageCallOut,
  } = props

  const noFilesSelected = filesSelected.length === 0
  const noChangesAvailable = !commitToAmend && noFilesSelected

  let ariaLabel = 'Generate commit message with Copilot'
  const canCancelGenerateCommitMessage = canCancelCommitMessageGeneration(props)
  const showCancelGenerateCommitMessage =
    isGeneratingCommitMessage === true && canCancelGenerateCommitMessage

  if (!isGeneratingCommitMessage && noChangesAvailable) {
    ariaLabel += '. Files must be selected to generate a commit message.'
  } else if (showCancelGenerateCommitMessage) {
    ariaLabel = 'Cancel generating commit details'
  } else if (isGeneratingCommitMessage) {
    ariaLabel = 'Generating commit details…'
  }

  return (
    <>
      {isCoAuthorInputEnabled(props) && <div className="separator" />}
      <Button
        className="copilot-button"
        onClick={onCopilotButtonClick}
        ariaLabel={ariaLabel}
        tooltip={ariaLabel}
        disabled={
          isCommitting === true ||
          isCreatingCopilotAssistedCommits === true ||
          isCopilotGenerationLocked(props) ||
          (isGeneratingCommitMessage === true &&
            !canCancelGenerateCommitMessage) ||
          (!isGeneratingCommitMessage && noChangesAvailable)
        }
      >
        <AriaLiveContainer
          message={
            isGeneratingCommitMessage ? 'Generating commit details…' : ''
          }
        />
        <Octicon
          symbol={
            showCancelGenerateCommitMessage
              ? octicons.squareCircle
              : octicons.copilot
          }
        />
        {shouldShowGenerateCommitMessageCallOut && (
          <span className="call-to-action-bubble">New</span>
        )}
      </Button>
    </>
  )
}

export function renderCopilotCommitPanel(
  props: ICommitMessageProps,
  isCopilotCommitMode: boolean,
  assistedOptionsRef: React.RefObject<HTMLDivElement | null>,
  panelContainerRef: React.RefObject<HTMLDivElement | null>,
  commitOptionsButton: React.JSX.Element
) {
  const { filesSelected, isCreatingCopilotAssistedCommits, allowEmptyCommit } =
    props

  return (
    <CSSTransition
      in={isCopilotCommitMode}
      timeout={CommitModeTransitionDuration}
      classNames="copilot-commit-panel-transition"
      mountOnEnter={true}
      unmountOnExit={true}
      nodeRef={panelContainerRef}
    >
      <div
        className="copilot-commit-panel-container"
        ref={panelContainerRef}
        aria-hidden={isCopilotCommitMode ? undefined : true}
        inert={!isCopilotCommitMode || undefined}
      >
        <CopilotCommitPanel
          filesSelectedCount={filesSelected.length}
          isWorking={isCreatingCopilotAssistedCommits === true}
          allowEmptyCommit={allowEmptyCommit}
          runState={props.assistedCommitState}
          onCancel={props.onCancelCopilotAssistedCommits}
          onRetryRecovery={props.onRetryCopilotAssistedCommitRecovery}
          onRetryPush={props.onRetryCopilotAssistedCommitPush}
          onDismissError={props.onDismissCopilotAssistedCommitError}
          onErrorDetails={props.onAssistedCommitErrorDetails}
        >
          <div className="assisted-commit-options" ref={assistedOptionsRef}>
            {commitOptionsButton}
          </div>
        </CopilotCommitPanel>
      </div>
    </CSSTransition>
  )
}
