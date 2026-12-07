# React 19 migration

## Current implementation status

This branch implements the direct migration to React 19: dependencies and types are upgraded, startup uses `createRoot`, the nested Octicon root and application `findDOMNode` uses are removed, transition compatibility uses supported refs, and the concurrent-rendering regressions found by the suite are fixed in clone initialization, dialog submission, copy announcements, worktree creation and tests.

All legacy `componentWillMount`, `componentWillReceiveProps` and `componentWillUpdate` implementations have been migrated to constructors, `componentDidMount`, `componentDidUpdate` or `getSnapshotBeforeUpdate` as appropriate. `<StrictMode>` is enabled in development; transition compatibility, render-time updates, constructor-time side effects and asynchronous mount/unmount races exposed by that validation have been fixed. The latter included terminal initialization and side-by-side syntax highlighting, both now validated end-to-end in gpuijs.

The final Linux gpuijs validation used real platform-level input through the gpuijs benchmark socket: a complex virtualized TypeScript diff rendered with syntax tokens and scrolled by wheel input, the Create Branch dialog opened with focus inside it and closed with Escape, the first resizable panel changed width under pointer drag, and a native commit input passed type/select-all/copy/cut/paste. Page zoom, simple SVG masks and forwarded deep links were validated in the same React 19 production-renderer harness.

## Original proposal

## Why now

The renderer currently uses React 16.8.4. gpuijs officially targets React 19, so migrating desktop-rust removes the largest unsupported-configuration risk in the Linux-native evaluation. React 19 also provides the current event, ref, type, hydration and concurrent-rendering baseline used by maintained libraries.

This is not a rewrite of the UI. The migration should keep the existing class-component architecture at first: the repository has about 327 class components, and React 19 still supports ordinary class components. The work is dependency/API modernization, not conversion of every component to hooks.

## Measured compatibility inventory

Current direct React usage in `app/src`:

| Area | Count / usage | React 19 impact |
|---|---:|---|
| Legacy mount API | 2 `ReactDOM.render` call sites | Removed; use `createRoot` once at startup and eliminate the nested Octicon render |
| `findDOMNode` | 10 direct uses | Removed; replace with explicit refs |
| Legacy lifecycles | 0 `componentWillMount`, 0 `componentWillReceiveProps`, 0 `componentWillUpdate` | Lifecycle modernization and initial StrictMode validation are complete |
| Portals | 1 `createPortal` use | Still supported |
| Legacy context/string refs | none found | No migration needed |
| Class components | about 327 | Can remain initially |
| `react-virtualized` imports | 8 source files | Package declares React 19 peer support; virtualized rendering, real pointer selection and wheel scrolling were runtime-tested in gpuijs |
| `react-transition-group` | 7 source files | v4.4.5 remains in use with explicit `nodeRef` ownership; the React internals bridge was removed |
| `react-css-transition-replace` | removed | Replaced by a small local StrictMode-safe implementation for the one suggested-action use |
| `@testing-library/react` | 16.x with `@testing-library/dom` | Upgraded for React 19 |

## Recommended migration sequence

### Phase 1 — React 19 compatibility branch without behavior redesign

1. Upgrade:
   - `react` and `react-dom` to React 19.x
   - `@types/react` and `@types/react-dom` to 19.x
   - `@testing-library/react` to 16.x and add the required `@testing-library/dom`
2. Replace startup mounting:
   - use `createRoot(container).render(...)` in `app/src/ui/index.tsx`
   - keep one root instance; do not call `createRoot` repeatedly
3. Remove the nested `ReactDOM.render` in `Octicon` by rendering SVG content through normal React ownership instead of a second root.
4. Replace the 10 `findDOMNode` uses with explicit refs. The diff/list cases may need small wrapper refs because `react-virtualized` exposes component instances rather than DOM nodes.
5. Run typecheck and fix React 19 type fallout before changing behavior.

Exit criteria: renderer boots, typecheck passes, focused UI tests run, and the app renders without using removed React APIs.

### Phase 2 — Dependency compatibility

1. Keep `react-virtualized` initially, but test these critical paths specifically:
   - Changes file list
   - History commit list
   - Branch list
   - side-by-side diff virtual rows
   - scroll restoration and row measurement
2. If runtime failures appear, create a thin compatibility wrapper first rather than rewriting all lists at once. If that fails, migrate the internal list abstraction to `react-window` or `@tanstack/react-virtual`; `@tanstack/react-virtual` is hook-first, so it probably requires wrapper components inside the existing class-based list API.
3. `react-css-transition-replace` has been replaced by a small local implementation because it was explicitly outside React 19's peer range and used `UNSAFE_componentWillReceiveProps`.
4. Keep `react-transition-group` 4.4.5 unless runtime issues prove otherwise.

Exit criteria: virtualized scrolling, selection, diff rendering and transition animations pass manual and automated checks.

### Phase 3 — Lifecycle modernization

Migrate the 39 legacy lifecycle methods in small grouped PRs:

1. `componentWillMount` initialization should move to constructors, `componentDidMount`, or lazy state initialization depending on whether it is synchronous state or a side effect.
2. `componentWillReceiveProps` should usually become `componentDidUpdate` with explicit previous/next comparisons. Avoid `getDerivedStateFromProps` unless the state truly derives from props.
3. `componentWillUpdate` should become `componentDidUpdate` or `getSnapshotBeforeUpdate` when measurements must happen before DOM mutation.
4. Focus/scroll restoration in dialogs, lists, commit message and history needs manual validation because these are the highest-risk behavior changes.

Do not convert classes to hooks in this phase. That is a separate optional modernization and would obscure regressions.

### Phase 4 — Concurrent-mode correctness

After the app works on React 19, enable strict/concurrent validation:

1. React `<StrictMode>` is enabled in development after legacy lifecycles were removed.
2. Audit synchronous measurement/update chains. Where code renders then immediately measures/scrolls, use explicit refs and, only where necessary, `flushSync` at event boundaries.
3. Update tests for automatic batching: wrap event-producing interactions in `act` and avoid assertions that depend on intermediate unbatched renders.
4. Validate keyboard handling, dialogs, focus traps, virtual lists, diff scrolling, xterm output and CodeMirror.

Exit criteria: full test suite plus manual smoke matrix passes on WebView and gpuijs.

## Suggested PR breakdown

1. **PR 1:** dependency/type upgrade, `createRoot`, remove nested Octicon root.
2. **PR 2:** replace application-owned `findDOMNode` uses.
3. **PR 3:** replace/compat-patch transition dependencies.
4. **PRs 4-7:** lifecycle migrations grouped by UI area (dialogs/forms, lists, history/diff, preferences/welcome).
5. **PR 8:** testing-library and test batching fixes.
6. **PR 9:** StrictMode/concurrent validation fixes (implemented on the migration branch).
7. **Final validation PR:** Linux/Windows/macOS WebView plus gpuijs harness evidence.

## Risk assessment

| Risk | Severity | Mitigation |
|---|---|---|
| Virtualized list regressions | Medium/low | full tests plus gpuijs real-pointer selection and wheel-scroll smoke passed |
| Focus/scroll timing changes under createRoot | Medium/low | Linux dialog/focus, virtual-list, wheel-scroll and resize input validated in gpuijs; cross-platform WebView validation remains separate |
| Legacy lifecycle semantic changes | Medium/high | grouped migration with focused tests |
| React type migration creates broad compile noise | Medium | fix types before behavior work |
| xterm/CodeMirror DOM assumptions | Low/medium | xterm hook output and CodeMirror syntax highlighting validated in gpuijs; interactive terminal input remains outside the React migration scope |
| gpuijs compatibility | Positive | React 19 is gpuijs's supported peer version |

## Estimate

A careful direct migration is medium-sized, not a UI rewrite: roughly 1-2 Devin sessions for a compiling experimental branch, then several validation/fix iterations. The uncertain part is virtualized-list behavior, not the number of class components.

## Decision

Proceed directly to React 19 rather than stopping at React 18. The implementation confirms this is viable: typecheck, production build, the full unit suite and the gpuijs Linux StrictMode smoke all run on React 19 without transition/lifecycle warnings in the smoke log. React 18 can still be used as a diagnostic rollback point, but the end state should be React 19 because gpuijs officially targets it and maintaining a React 16/18 compatibility layer has no long-term value for this fork.
