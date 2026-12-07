/**
 * Return the scrollable DOM element owned by a react-virtualized Grid.
 *
 * React 19 removed findDOMNode. Grid does not expose a public DOM ref, but it
 * stores its scrolling container on `_scrollingContainer`; centralize that
 * compatibility access here instead of spreading internal-property casts.
 */
export function getGridElement(grid: unknown): HTMLElement | null {
  const host = grid as
    | { _scrollingContainer?: unknown; Grid?: unknown }
    | null
    | undefined
  const innerGrid = host?.Grid as { _scrollingContainer?: unknown } | undefined
  const element = host?._scrollingContainer ?? innerGrid?._scrollingContainer
  return element instanceof HTMLElement ? element : null
}
