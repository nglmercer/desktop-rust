import * as React from 'react'
import { assertNever } from '../../lib/fatal-error'
import { MultiCommitOperationKind } from '../../models/multi-commit-operation'
import { Squash } from './squash'
import { IMultiCommitOperationProps } from './base-multi-commit-operation'
import { Merge } from './merge'
import { Reorder } from './reorder'
import { CherryPick } from './cherry-pick'
import { Rebase } from './rebase'

// These classes are marked abstract because their shared base declares hooks
// that not every operation implements. At runtime they are still the concrete
// operation components Desktop has always mounted, so preserve that behavior
// while satisfying React 19's stricter JSX constructor typing.
const concreteOperation = (component: unknown) =>
  component as React.ComponentClass<IMultiCommitOperationProps>
const CherryPickOperation = concreteOperation(CherryPick)
const RebaseOperation = concreteOperation(Rebase)
const MergeOperation = concreteOperation(Merge)
const SquashOperation = concreteOperation(Squash)
const ReorderOperation = concreteOperation(Reorder)

/** A component for managing the views of a multi commit operation. */
export class MultiCommitOperation extends React.Component<IMultiCommitOperationProps> {
  public render() {
    const { kind } = this.props.state.operationDetail
    switch (kind) {
      case MultiCommitOperationKind.CherryPick:
        return <CherryPickOperation {...this.props} />
      case MultiCommitOperationKind.Rebase:
        return <RebaseOperation {...this.props} />
      case MultiCommitOperationKind.Merge:
        return (
          <MergeOperation
            repository={this.props.repository}
            dispatcher={this.props.dispatcher}
            state={this.props.state}
            conflictState={this.props.conflictState}
            emoji={this.props.emoji}
            workingDirectory={this.props.workingDirectory}
            askForConfirmationOnForcePush={
              this.props.askForConfirmationOnForcePush
            }
            accounts={this.props.accounts}
            cachedRepoRulesets={this.props.cachedRepoRulesets}
            shouldShowCopilotConflictResolutionCallOut={
              this.props.shouldShowCopilotConflictResolutionCallOut
            }
            copilotConflictResolutionModel={
              this.props.copilotConflictResolutionModel
            }
            openFileInExternalEditor={this.props.openFileInExternalEditor}
            resolvedExternalEditor={this.props.resolvedExternalEditor}
            openRepositoryInShell={this.props.openRepositoryInShell}
          />
        )
      case MultiCommitOperationKind.Squash:
        return (
          <SquashOperation
            repository={this.props.repository}
            dispatcher={this.props.dispatcher}
            state={this.props.state}
            conflictState={this.props.conflictState}
            emoji={this.props.emoji}
            workingDirectory={this.props.workingDirectory}
            askForConfirmationOnForcePush={
              this.props.askForConfirmationOnForcePush
            }
            accounts={this.props.accounts}
            cachedRepoRulesets={this.props.cachedRepoRulesets}
            shouldShowCopilotConflictResolutionCallOut={
              this.props.shouldShowCopilotConflictResolutionCallOut
            }
            copilotConflictResolutionModel={
              this.props.copilotConflictResolutionModel
            }
            openFileInExternalEditor={this.props.openFileInExternalEditor}
            resolvedExternalEditor={this.props.resolvedExternalEditor}
            openRepositoryInShell={this.props.openRepositoryInShell}
          />
        )
      case MultiCommitOperationKind.Reorder:
        return (
          <ReorderOperation
            repository={this.props.repository}
            dispatcher={this.props.dispatcher}
            state={this.props.state}
            conflictState={this.props.conflictState}
            emoji={this.props.emoji}
            workingDirectory={this.props.workingDirectory}
            askForConfirmationOnForcePush={
              this.props.askForConfirmationOnForcePush
            }
            accounts={this.props.accounts}
            cachedRepoRulesets={this.props.cachedRepoRulesets}
            shouldShowCopilotConflictResolutionCallOut={
              this.props.shouldShowCopilotConflictResolutionCallOut
            }
            copilotConflictResolutionModel={
              this.props.copilotConflictResolutionModel
            }
            openFileInExternalEditor={this.props.openFileInExternalEditor}
            resolvedExternalEditor={this.props.resolvedExternalEditor}
            openRepositoryInShell={this.props.openRepositoryInShell}
          />
        )
      default:
        return assertNever(
          kind,
          `Unknown multi commit operation kind of ${kind}.`
        )
    }
  }
}
