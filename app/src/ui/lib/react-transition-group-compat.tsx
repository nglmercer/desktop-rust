import * as React from 'react'
import {
  CSSTransition as ReactTransitionGroupCSSTransition,
  TransitionGroup,
} from 'react-transition-group'

export { TransitionGroup }
export { ReactTransitionGroupCSSTransition as CSSTransition }

type ICSSTransitionProps = Omit<
  React.ComponentProps<typeof ReactTransitionGroupCSSTransition>,
  'children'
> & {
  readonly children?: React.ReactNode
}

/**
 * CSSTransition variant for transitions which target a layout wrapper instead
 * of relying on the removed ReactDOM.findDOMNode API.
 */
export function CSSTransitionWithWrapper({
  children,
  ...props
}: ICSSTransitionProps) {
  const nodeRef = React.useRef<HTMLDivElement>(null)

  const transitionProps = props as React.ComponentProps<
    typeof ReactTransitionGroupCSSTransition
  >

  return (
    <ReactTransitionGroupCSSTransition {...transitionProps} nodeRef={nodeRef}>
      <div ref={nodeRef}>{children}</div>
    </ReactTransitionGroupCSSTransition>
  )
}
