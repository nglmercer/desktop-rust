import ReactDOM from 'react-dom'
// Importing the client initializer installs the internal findDOMNode callback
// that React 19 still keeps for its own legacy compatibility layer.
import 'react-dom/client'

/**
 * react-transition-group 4.x still calls ReactDOM.findDOMNode when nodeRef is
 * not provided, even though React 19 no longer exposes that API publicly. The
 * implementation remains available through ReactDOMSharedInternals after the
 * client renderer initializes. Bridge it narrowly so the existing transition
 * behavior is preserved while transition call sites are modernized.
 */
const internals = (
  ReactDOM as unknown as {
    __DOM_INTERNALS_DO_NOT_USE_OR_WARN_USERS_THEY_CANNOT_UPGRADE?: {
      findDOMNode?: unknown
    }
  }
).__DOM_INTERNALS_DO_NOT_USE_OR_WARN_USERS_THEY_CANNOT_UPGRADE

if (
  typeof internals?.findDOMNode === 'function' &&
  (ReactDOM as unknown as { findDOMNode?: unknown }).findDOMNode === undefined
) {
  ;(ReactDOM as unknown as { findDOMNode?: unknown }).findDOMNode =
    internals.findDOMNode
}

export { CSSTransition, TransitionGroup } from 'react-transition-group'
