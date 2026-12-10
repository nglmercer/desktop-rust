import * as React from 'react'

import { ILineTokens } from '../../lib/highlighter/types'
import { classNames } from '../../lib/classnames'
import { relativeChanges } from './changed-range'
import {
  WorkingDirectoryFileChange,
  CommittedFileChange,
} from '../../models/status'
import { DiffHunk, DiffHunkExpansionType } from '../../models/diff/raw-diff'
import { DiffLineType, ILargeTextDiff, ITextDiff } from '../../models/diff'

/**
 * DiffRowType defines the different types of
 * rows that a diff visualization can have.
 *
 * It contains similar values than DiffLineType
 * with the addition of `Modified`, which
 * corresponds to a line that has both deleted and
 * added content.
 */
export enum DiffRowType {
  Context = 'Context',
  Hunk = 'Hunk',
  Added = 'Added',
  Deleted = 'Deleted',
  Modified = 'Modified',
}

export enum DiffColumn {
  Before = 'before',
  After = 'after',
}

export type SimplifiedDiffRowData = Omit<IDiffRowData, 'isSelected'>

export interface IDiffRowData {
  /**
   * The actual contents of the diff line.
   */
  readonly content: string

  /**
   * The line number on the source file.
   */
  readonly lineNumber: number

  /**
   * The line number on the original diff (without expansion).
   * This is used for discarding lines and for partial committing lines.
   */
  readonly diffLineNumber: number | null

  /**
   * Flag to display that this diff line lacks a new line.
   * This is used to display when a newline is
   * added or removed to the last line of a file.
   */
  readonly noNewLineIndicator: boolean

  /**
   * Whether the diff line has been selected for partial committing.
   */
  readonly isSelected: boolean

  /**
   * Array of tokens to do syntax highlighting on the diff line.
   */
  readonly tokens: ReadonlyArray<ILineTokens>
}

/**
 * IDiffRowAdded represents a row that displays an added line.
 */
interface IDiffRowAdded<T = IDiffRowData> {
  readonly type: DiffRowType.Added

  /**
   * The data object contains information about that added line in the diff.
   */
  readonly data: T

  /**
   * The start line of the hunk where this line belongs in the diff.
   *
   * In this context, a hunk is not exactly equivalent to a diff hunk, but
   * instead marks a group of consecutive added/deleted lines (see hoveredHunk
   * comment in the `<SideBySide />` component).
   */
  readonly hunkStartLine: number
}

/**
 * IDiffRowDeleted represents a row that displays a deleted line.
 */
interface IDiffRowDeleted<T = IDiffRowData> {
  readonly type: DiffRowType.Deleted

  /**
   * The data object contains information about that deleted line in the diff.
   */
  readonly data: T

  /**
   * The start line of the hunk where this line belongs in the diff.
   *
   * In this context, a hunk is not exactly equivalent to a diff hunk, but
   * instead marks a group of consecutive added/deleted lines (see hoveredHunk
   * comment in the `<SideBySide />` component).
   */
  readonly hunkStartLine: number
}

/**
 * IDiffRowModified represents a row that displays both a deleted line inline
 * with an added line.
 */
interface IDiffRowModified<T = IDiffRowData> {
  readonly type: DiffRowType.Modified

  /**
   * The beforeData object contains information about the deleted line in the diff.
   */
  readonly beforeData: T

  /**
   * The beforeData object contains information about the added line in the diff.
   */
  readonly afterData: T

  /**
   * The start line of the hunk where this line belongs in the diff.
   *
   * In this context, a hunk is not exactly equivalent to a diff hunk, but
   * instead marks a group of consecutive added/deleted lines (see hoveredHunk
   * comment in the `<SideBySide />` component).
   */
  readonly hunkStartLine: number
}

/**
 * IDiffRowContext represents a row that contains non-modified
 * contextual lines around additions/deletions in a diff.
 */
interface IDiffRowContext {
  readonly type: DiffRowType.Context

  /**
   * The actual contents of the contextual line.
   */
  readonly content: string

  /**
   * The line number of this row in the previous state source file.
   */
  readonly beforeLineNumber: number

  /**
   * The line number of this row in the next state source file.
   */
  readonly afterLineNumber: number

  /**
   * Tokens to use to syntax highlight the contents of the before version of the line.
   */
  readonly beforeTokens: ReadonlyArray<ILineTokens>

  /**
   * Tokens to use to syntax highlight the contents of the after version of the line.
   */
  readonly afterTokens: ReadonlyArray<ILineTokens>
}

/**
 * IDiffRowContext represents a row that contains the header
 * of a diff hunk.
 */
interface IDiffRowHunk {
  readonly type: DiffRowType.Hunk
  /**
   * The actual contents of the line.
   */
  readonly content: string

  /** How the hunk can be expanded. */
  readonly expansionType: DiffHunkExpansionType

  /** Index of the hunk in the diff. */
  readonly hunkIndex: number
}

export type DiffRow =
  | IDiffRowAdded
  | IDiffRowDeleted
  | IDiffRowModified
  | IDiffRowContext
  | IDiffRowHunk

export type SimplifiedDiffRow =
  | IDiffRowAdded<SimplifiedDiffRowData>
  | IDiffRowDeleted<SimplifiedDiffRowData>
  | IDiffRowModified<SimplifiedDiffRowData>
  | IDiffRowContext
  | IDiffRowHunk

export type ChangedFile = WorkingDirectoryFileChange | CommittedFileChange

/**
 * Whether the row is a type that represent a change (added, deleted, modified)
 * in the diff. This is useful for checking to see if a row type would have
 * something like 'hunkStartLine` on it.
 */
export function isRowChanged(
  row: DiffRow | SimplifiedDiffRow
): row is IDiffRowAdded | IDiffRowDeleted | IDiffRowModified {
  return (
    row.type === DiffRowType.Added ||
    row.type === DiffRowType.Deleted ||
    row.type === DiffRowType.Modified
  )
}

/**
 * Returns an object with two ILineTokens objects that can be used to highlight
 * the added and removed characters between two lines.
 *
 * The `before` object contains the tokens to be used against the `lineBefore` string
 * while the `after` object contains the tokens to use with the `lineAfter` string.
 *
 * This method can be used in conjunction with the `syntaxHighlightLine()` method to
 * get the difference between two lines highlighted:
 *
 * syntaxHighlightLine(
 *   lineBefore,
 *   getDiffTokens(lineBefore, lineAfter).before
 * )
 *
 * @param lineBefore    The first version of the line to compare.
 * @param lineAfter     The second version of the line to compare.
 */
export function getDiffTokens(
  lineBefore: string,
  lineAfter: string
): { before: ILineTokens; after: ILineTokens } {
  const changeRanges = relativeChanges(lineBefore, lineAfter)

  return {
    before: {
      [changeRanges.stringARange.location]: {
        token: 'diff-delete-inner',
        length: changeRanges.stringARange.length,
      },
    },
    after: {
      [changeRanges.stringBRange.location]: {
        token: 'diff-add-inner',
        length: changeRanges.stringBRange.length,
      },
    },
  }
}

/**
 * Returns an JSX element with syntax highlighting of the passed line using both
 * the syntaxTokens and diffTokens.
 *
 * @param line          The line to syntax highlight.
 * @param tokensArray   An array of ILineTokens objects that is used for syntax highlighting.
 */
export function syntaxHighlightLine(
  line: string,
  tokensArray: ReadonlyArray<ILineTokens>
): React.JSX.Element {
  // Token classes can only change at the beginning or end of a token.
  // Walk those offsets instead of rebuilding a map for each UTF-16 unit.
  const starts = new Map<
    number,
    { names: ReadonlyArray<string>; end: number }[]
  >()
  const boundaries = new Set([line.length])
  for (const tokens of tokensArray) {
    for (const [key, token] of Object.entries(tokens)) {
      const start = Number(key)
      if (
        !Number.isInteger(start) ||
        start < 0 ||
        start >= line.length ||
        String(start) !== key ||
        !(token.length > 0)
      ) {
        continue
      }

      const end = Math.min(line.length, Math.ceil(start + token.length))
      const range = { names: token.token.split(' '), end }
      const atStart = starts.get(start)
      if (atStart === undefined) {
        starts.set(start, [range])
      } else {
        atStart.push(range)
      }
      boundaries.add(start)
      boundaries.add(end)
    }
  }
  if (starts.size === 0) {
    return <>{line}</>
  }

  const elements: React.ReactNode[] = []
  const active = new Map<string, number>()
  let runStart = 0
  let runTokens: ReadonlyArray<string> = []
  for (const offset of [...boundaries].sort((a, b) => a - b)) {
    for (const [name, end] of active) {
      if (end <= offset) {
        active.delete(name)
      }
    }
    for (const range of starts.get(offset) ?? []) {
      for (const name of range.names) {
        active.set(name, Math.max(active.get(name) ?? 0, range.end))
      }
    }

    if (
      offset < line.length &&
      runTokens.length === active.size &&
      runTokens.every(name => active.has(name))
    ) {
      runTokens = [...active.keys()]
      continue
    }

    if (offset > runStart) {
      const content = line.slice(runStart, offset)
      elements.push(
        runTokens.length === 0 ? (
          content
        ) : (
          <span
            key={runStart}
            className={classNames(runTokens.map(name => `cm-${name}`))}
          >
            {content}
          </span>
        )
      )
    }
    runStart = offset
    runTokens = [...active.keys()]
  }

  return <>{elements}</>
}

/** Utility function for checking whether a file supports selection */
export function canSelect(
  file: ChangedFile
): file is WorkingDirectoryFileChange {
  return file instanceof WorkingDirectoryFileChange
}

/** Gets the width in pixels of the diff line number gutter based on the number of digits in the number */
export function getLineWidthFromDigitCount(digitAmount: number): number {
  return Math.max(digitAmount, 3) * 10 + 5
}

/** Utility function for getting the digit count of the largest line number in an array of diff hunks */
export function getLargestLineNumber(hunks: DiffHunk[]): number {
  if (hunks.length === 0) {
    return 0
  }

  for (let i = hunks.length - 1; i >= 0; i--) {
    const hunk = hunks[i]

    for (let j = hunk.lines.length - 1; j >= 0; j--) {
      const line = hunk.lines[j]

      if (line.type === DiffLineType.Hunk) {
        continue
      }

      const newLineNumber = line.newLineNumber ?? 0
      const oldLineNumber = line.oldLineNumber ?? 0
      return newLineNumber > oldLineNumber ? newLineNumber : oldLineNumber
    }
  }

  return 0
}

export function getNumberOfDigits(val: number): number {
  return (Math.log(val) * Math.LOG10E + 1) | 0
}

/**
 * The longest line for which we'd try to calculate a line diff, this matches
 * GitHub.com's behavior.
 **/
export const MaxIntraLineDiffStringLength = 1024

/**
 * Used to obtain classes applied to style the row as first or last of a group
 * of added or deleted rows in the side-by-side diff.
 **/
export function getFirstAndLastClassesSideBySide(
  row: SimplifiedDiffRow,
  previousRow: SimplifiedDiffRow | undefined,
  nextRow: SimplifiedDiffRow | undefined,
  addedOrDeleted: DiffRowType.Added | DiffRowType.Deleted
): ReadonlyArray<string> {
  const matches = (type?: DiffRowType) =>
    type === addedOrDeleted || type === DiffRowType.Modified
  if (!matches(row.type)) {
    return unchangedRowClasses
  }
  const first = !matches(previousRow?.type)
  const last = !matches(nextRow?.type)
  if (first) {
    return last ? singleRowClasses : firstRowClasses
  }
  return last ? lastRowClasses : unchangedRowClasses
}

const unchangedRowClasses: ReadonlyArray<string> = []
const firstRowClasses: ReadonlyArray<string> = ['is-first']
const lastRowClasses: ReadonlyArray<string> = ['is-last']
const singleRowClasses: ReadonlyArray<string> = ['is-first', 'is-last']

/**
 * Compares two text diffs for structural equality.
 *
 * Components needing to know whether a re-render is necessary after receiving
 * a diff is the intended use case.
 */
export function textDiffEquals(
  x: ITextDiff | ILargeTextDiff,
  y: ITextDiff | ILargeTextDiff
) {
  if (x === y) {
    return true
  }

  if (
    x.text === y.text &&
    x.kind === y.kind &&
    x.hasHiddenBidiChars === y.hasHiddenBidiChars &&
    x.lineEndingsChange === y.lineEndingsChange &&
    x.hunks.length === y.hunks.length
  ) {
    // This is a performance optimization which lets us avoid iterating over all
    // lines (deep equality on all hunks). We're already comparing the diff text
    // above so the only thing that can change with the diff text staying the
    // same is whether or not the last line is followed by a trailing newline.
    // That information is encodeded in the noTrailingNewLine property which
    // exists on all lines but is only ever set on lines in the last hunk
    return (
      x.hunks.length === 0 ||
      x.hunks[x.hunks.length - 1].equals(y.hunks[y.hunks.length - 1])
    )
  }

  return false
}
