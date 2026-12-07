import * as React from 'react'
import { classNames } from '../../lib/classnames'

interface ICSSTransitionReplaceProps {
  readonly children?: React.ReactNode
  readonly className?: string
  readonly transitionName: string
  readonly transitionEnter: boolean
  readonly transitionLeave: boolean
  readonly transitionEnterTimeout: number
  readonly transitionLeaveTimeout: number
}

interface ICSSTransitionReplaceState {
  readonly currentKey: string
  readonly currentChild?: React.ReactElement
  readonly prevChildren: Readonly<Record<string, React.ReactElement>>
  readonly height: number | null
}

const absolutePosition: React.CSSProperties = {
  position: 'absolute',
  top: 0,
  left: 0,
  right: 0,
  bottom: 0,
  userSelect: 'none',
}

/**
 * A focused, React 19-compatible replacement for the small subset of
 * react-css-transition-replace used by suggested actions. It cross-fades one
 * keyed child into the next while animating the container height.
 */
export class CSSTransitionReplace extends React.Component<
  ICSSTransitionReplaceProps,
  ICSSTransitionReplaceState
> {
  private childRefs = new Map<string, HTMLSpanElement>()
  private transitionTimeouts = new Map<string, number>()
  private transitioningKeys = new Set<string>()
  private keysToLeave: string[] = []
  private shouldEnterCurrent = false
  private heightTransitionFrame: number | null = null
  private unmounted = false

  public constructor(props: ICSSTransitionReplaceProps) {
    super(props)

    this.state = {
      currentKey: '1',
      currentChild: onlyChild(props.children),
      prevChildren: {},
      height: null,
    }
  }

  public componentDidMount() {
    this.unmounted = false
  }

  public componentDidUpdate(prevProps: ICSSTransitionReplaceProps) {
    if (prevProps.children !== this.props.children) {
      this.synchronizeChildren()
    }

    this.processTransitions()
  }

  public componentWillUnmount() {
    this.unmounted = true

    for (const timeout of this.transitionTimeouts.values()) {
      window.clearTimeout(timeout)
    }
    this.transitionTimeouts.clear()

    if (this.heightTransitionFrame !== null) {
      window.cancelAnimationFrame(this.heightTransitionFrame)
    }
  }

  private synchronizeChildren() {
    const nextChild = onlyChild(this.props.children)
    const { currentChild, currentKey, prevChildren } = this.state

    if (
      currentChild &&
      nextChild &&
      nextChild.key === currentChild.key &&
      !this.transitioningKeys.has(currentKey)
    ) {
      this.setState({ currentChild: nextChild })
      return
    }

    if (currentChild?.key === nextChild?.key) {
      return
    }

    const currentNode = this.childRefs.get(currentKey)
    const nextPrevChildren = { ...prevChildren }

    if (currentChild) {
      nextPrevChildren[currentKey] = currentChild
      if (!this.transitioningKeys.has(currentKey)) {
        this.keysToLeave.push(currentKey)
      }
    }

    if (nextChild) {
      this.shouldEnterCurrent = true
    }

    this.setState({
      currentKey: String(Number(currentKey) + 1),
      currentChild: nextChild,
      prevChildren: nextPrevChildren,
      height: currentNode?.offsetHeight ?? 0,
    })
  }

  private processTransitions() {
    if (this.shouldEnterCurrent) {
      this.shouldEnterCurrent = false
      this.performEnter(this.state.currentKey)
    }

    const keysToLeave = this.keysToLeave
    this.keysToLeave = []
    for (const key of keysToLeave) {
      this.performLeave(key)
    }
  }

  private performEnter(key: string) {
    if (!this.childRefs.has(key)) {
      return
    }

    this.transitioningKeys.add(key)
    this.transitionChild(
      key,
      'enter',
      this.props.transitionEnter,
      this.props.transitionEnterTimeout,
      () => {
        this.transitioningKeys.delete(key)
        if (key === this.state.currentKey) {
          this.setState({ height: null })
        } else {
          this.performLeave(key)
        }
      }
    )
    this.enqueueHeightTransition()
  }

  private performLeave(key: string) {
    if (!this.childRefs.has(key)) {
      this.finishLeaving(key)
      return
    }

    this.transitioningKeys.add(key)
    this.transitionChild(
      key,
      'leave',
      this.props.transitionLeave,
      this.props.transitionLeaveTimeout,
      () => this.finishLeaving(key)
    )

    if (
      !this.state.currentChild ||
      !this.childRefs.has(this.state.currentKey)
    ) {
      this.enqueueHeightTransition()
    }
  }

  private finishLeaving(key: string) {
    this.transitioningKeys.delete(key)
    this.childRefs.delete(key)

    const prevChildren = { ...this.state.prevChildren }
    delete prevChildren[key]

    this.setState({
      prevChildren,
      height:
        !this.state.currentChild || !this.childRefs.has(this.state.currentKey)
          ? null
          : this.state.height,
    })
  }

  private transitionChild(
    key: string,
    type: 'enter' | 'leave',
    enabled: boolean,
    timeout: number,
    done: () => void
  ) {
    const node = this.childRefs.get(key)

    if (!node || !enabled) {
      done()
      return
    }

    const baseClassName = `${this.props.transitionName}-${type}`
    const activeClassName = `${baseClassName}-active`

    node.classList.add(baseClassName)

    requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        if (!this.unmounted && this.childRefs.get(key) === node) {
          // Force a repaint before adding the active class so the transition
          // starts from the base state.
          void node.scrollTop
          node.classList.add(activeClassName)
        }
      })
    })

    const timeoutId = window.setTimeout(() => {
      this.transitionTimeouts.delete(key)
      if (type === 'enter') {
        node.classList.remove(baseClassName)
        node.classList.remove(activeClassName)
      }
      done()
    }, timeout)
    this.transitionTimeouts.set(key, timeoutId)
  }

  private enqueueHeightTransition() {
    if (this.heightTransitionFrame !== null) {
      return
    }

    this.heightTransitionFrame = window.requestAnimationFrame(() => {
      this.heightTransitionFrame = null
      if (this.unmounted) {
        return
      }

      const currentNode = this.childRefs.get(this.state.currentKey)
      this.setState({ height: currentNode?.offsetHeight ?? 0 })
    })
  }

  private setChildRef = (key: string, node: HTMLSpanElement | null) => {
    if (node) {
      this.childRefs.set(key, node)
    } else {
      this.childRefs.delete(key)
    }
  }

  public render() {
    const { currentKey, currentChild, prevChildren, height } = this.state
    const transitioning =
      this.shouldEnterCurrent ||
      this.keysToLeave.length > 0 ||
      this.transitioningKeys.size > 0

    const style: React.CSSProperties = {}
    if (transitioning) {
      style.position = 'relative'
    }
    if (height !== null) {
      style.height = height
    }

    const children: React.ReactNode[] = []

    for (const [key, child] of Object.entries(prevChildren)) {
      children.push(
        <span
          key={key}
          style={absolutePosition}
          ref={node => this.setChildRef(key, node)}
        >
          {child}
        </span>
      )
    }

    if (currentChild) {
      children.push(
        <span
          key={currentKey}
          style={
            this.transitioningKeys.has(currentKey)
              ? absolutePosition
              : transitioning
                ? { position: 'relative' }
                : undefined
          }
          ref={node => this.setChildRef(currentKey, node)}
        >
          {currentChild}
        </span>
      )
    }

    return (
      <div
        className={classNames(
          this.props.className,
          height !== null ? `${this.props.transitionName}-height` : undefined
        )}
        style={style}
      >
        {children}
      </div>
    )
  }
}

function onlyChild(children: React.ReactNode): React.ReactElement | undefined {
  return children
    ? (React.Children.only(children) as React.ReactElement)
    : undefined
}
