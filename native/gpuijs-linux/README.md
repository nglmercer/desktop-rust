# Experimental gpuijs Linux evaluation

This directory contains a throwaway harness for evaluating whether the existing web renderer can run under [gpuijs](https://github.com/Gpuijs/gpuijs) without a WebView, using the Linux-support fork at [nglmercer/gpuijs](https://github.com/nglmercer/gpuijs). It is not production packaging and does not change the Tao/Wry shell.

## Current result

The experiment now reaches a working Linux-native prototype of the core local repository workflow:

- the compiled production renderer boots under gpuijs without WebView;
- onboarding, controlled text inputs, form submission, repository addition, Changes/History tabs, file lists, commit form, working-tree diffs and commit diffs render;
- typing in the summary and description fields works; native selection, copy/paste, cut and undo/redo shortcuts work in commit inputs;
- virtualized changed-file lists scroll, and a real commit was created successfully in a temporary repository (`commit-success.png`);
- history selection renders the commit file list and diff (`history-commit-diff.png`);
- branch dropdown, focus-trapped dialogs and New Branch flow render; branch creation through Ctrl+Shift+N completes and switches to the new branch, and switching to an existing branch with uncommitted changes opens the stash/keep-changes dialog and completes the checkout (`branch-switch-dialog.png`);
- the loopback application-menu shim renders File/Edit/View/Repository/Branch/Help in-app, menu items execute renderer menu events, and keyboard accelerators including Ctrl+N, Ctrl+2 and Ctrl+Shift+N execute their menu actions;
- Create Repository loads bundled gitignore templates and licenses, accepts native path defaults, opens a real KDialog/Zenity directory picker, and successfully creates and opens a real initialized repository;
- xterm loads, writes and renders readable terminal text with correct Linux monospace measurement; multiline hook output renders in the xterm DOM renderer and the ANSI red failure line is visually red (`hook-output-ansi.png`);
- interactive hook failure recovery works end-to-end: the backend proxies pre-commit/commit-msg decisions, the Hook Failed dialog renders terminal output, Ignore and Continue resumes the hook and creates the commit, while Abort closes the dialog without creating it;
- complex mixed diffs render with syntax highlighting, collapsed hunks and mouse-wheel scrolling (`complex-diff.png`, `complex-diff-scrolled.png`);
- native window state/control integration covers minimize/maximize/restore/close/focus and F11 fullscreen through gpuijs's Electron-like window API;
- backend-polled repository change events reach the renderer and refresh the repository automatically; creating a new file externally updated Changes and the open diff without restarting;
- local remote workflows work end-to-end against a bare file remote: initial branch publication/push, fetch with behind-count UI, pull, and cloning through the Clone Repository URL flow all completed;
- custom external-editor integration works: the Open in External Editor accelerator launched a configured executable with the repository path;
- side-by-side diffs render and line-level inclusion checkboxes toggle correctly in a real complex TypeScript diff;
- benchmark-socket validation with real platform input passed for dialog focus/Escape dismissal, pointer-drag resizing, virtualized complex-diff scrolling and native-input copy/cut/paste;
- the real Rust backend is used through the authenticated `desktop-rs serve` WebSocket;
- IndexedDB is persistent SQLite-backed storage in gpuijs, not an in-memory shim; desktop-rust created its real `Database` and `StatsDatabase` schemas and repository/stat records survived process boundaries in validation.

Evidence:

- `main-changes.png` — repository view, changed-file list and commit form.
- `history-diff.png` — history commit diff on the desktop-rust repository.
- `commit-success.png` — successful native commit in a temporary repository.
- `history-commit-diff.png` — committed file diff in History.
- `virtualized-scrolling.png` — wheel scrolling through a virtualized list of 81 changed files.
- `syntax-highlighting.png` — worker-backed syntax highlighting in a JavaScript diff.
- `complex-diff.png` / `complex-diff-scrolled.png` — a large mixed add/delete/modify TypeScript diff before and after wheel scrolling.
- `repository-refresh-side-by-side.png` — side-by-side diff mode after automatic refresh picked up an externally created file.
- `hook-output-ansi.png` — real hook output in xterm, including a visually red ANSI failure line.
- `branch-switch-dialog.png` — existing-branch checkout prompt for uncommitted changes.
- `fetch-pull-state.png` — fetch result showing one remote commit ready to pull.
- `clone-local-remote.png` — cloned local file remote opened as the current repository.

This demonstrates that Linux-only migration is much further along than a visual shell prototype. It is still not a complete migration.

## gpuijs fixes included in the Linux fork

The [Linux-support fork](https://github.com/nglmercer/gpuijs) contains local upstream-candidate work on gpuijs, including:

- Linux/X11 host support and WGSL/Rust layout fixes;
- Ctrl+A/C/V/X bindings;
- bubbling DOM submit events;
- DOM event-handler properties needed by ReactDOM 16 capability detection;
- separation of the internal element tag (`.tag`) from the DOM control `.type` property, fixing React controlled inputs;
- `select.options`, `DOMRect`, default string `value`, and basic selection properties for form controls;
- document-delegated event wiring so ReactDOM-style document listeners are visible to the host and reach the innermost hit target; this makes wheel scrolling work in virtualized lists;
- local public asset resolution for worker scripts, enabling the diff syntax highlighter;
- runtime-injected `<style>` elements, selection APIs, native checkbox/radio styling and Linux monospace font resolution;
- native input undo/redo stacks with Ctrl+Z, Ctrl+Shift+Z and Ctrl+Y;
- form-control `.form` ownership and React handling for library-synthesized non-bubbling submit events, fixing destructive dialog buttons;
- inherited `accent-color` for checkbox/radio/range/progress controls;
- enough `direction` support for the app's RTL line-number ellipsis pattern: single-line ellipsis truncation can start at the left. Full bidirectional text layout remains outside gpui's current text engine;
- CSS/page `zoom` for absolute lengths and inherited text measurement, plus simple tinted SVG icon masks for the app's `mask-image: url(data:image/svg+xml...)` pattern;
- clean launcher exits when a second instance finishes after forwarding launch URLs to a running instance;
- browser-compatible modal-dialog treatment in the fixed top layer, including viewport centering when app classes such as `tooltip-host` provide their own `position` value;
- benchmark hooks used only by the validation harness: selector queries, platform-level clicks/drag/wheel input, modified key events and scroll/focus/text/checked/disabled reporting.

The gpuijs JavaScript suite passes locally after these changes: 94 passed, 2 skipped, 0 failed. The Rust suite also passes: 159 passed, 0 failed.

## Remaining blockers and risks

- **IndexedDB is implemented through SQLite-backed persistent storage.** The implementation uses fake-indexeddb's specification behavior with committed transactions written through to SQLite. The whole database is hydrated into memory when opened, so very large stores still have startup/memory cost.
- **xterm output rendering is validated in a real hook flow.** A slow failing `pre-commit` hook streams multiline/ANSI output through the native backend and the xterm DOM renderer displays it. Interactive hook decisions are now validated end-to-end, including Ignore and Continue creating the commit. desktop-rust uses xterm here as output display rather than an interactive embedded terminal, and does not enable xterm's WebGL addon, so those browser-addon paths are outside this migration's required scope.
- **Editor validation is sufficient for the app's use.** Native input typing, selection, clipboard and undo/redo are validated in commit fields; complex diff scrolling/rendering, syntax highlighting, side-by-side mode and partial line inclusion toggles are validated. desktop-rust uses CodeMirror only as a worker-side runmode highlighter, not as an embedded editor.
- **Native shell APIs remain incomplete**: window state/control, F11 fullscreen, page zoom, deep-link forwarding and user-local OAuth callback forwarding are wired in the harness; repository changes are detected through backend polling snapshots rather than inotify-level file watching. The updater is intentionally a Linux-evaluation no-op that reports `update-not-available`, not a production installer. Native confirmation/error dialogs remain incomplete. The application menu is an in-app compatibility layer rather than a native menu; file open/save pickers, folder reveal, external URLs and trash use host-native KDialog/Zenity/xdg-open/gio bridges.
- **CSS gaps remain small but real**: accent-color, page zoom, the app's RTL ellipsis pattern and simple tinted SVG icon masks are covered, but `direction` is not full bidirectional layout support and mask support is not general alpha compositing or gradient masking.
- React 16 through real ReactDOM remains an unsupported gpuijs configuration even though it now gets surprisingly far; the stacked React 19 migration removes that peer-version mismatch but still requires the Linux/DOM compatibility changes in the fork.
- Advanced GPUI shader features (multi-stop gradients, group compositing, backdrop blur, filters) are incomplete on Linux.
- The self-contained embedded host keeps the heavyweight `@napi-rs/canvas` native dependency external. Core desktop workflows do not use 2D canvas; use `GPUIJS_BIN` and `GPUIJS_REPO` with a full gpuijs checkout while developing canvas-specific gpuijs support.

## Run it

From the repository root:

```sh
pnpm start:gpui
```

That is the complete normal workflow. The launcher:

1. builds the renderer and Rust backend when needed;
2. installs the pinned Linux gpuijs host on first use using the revision in `ensure-host.sh`;
3. registers a user-local desktop-file handler for the OAuth callback scheme used by the current renderer build;
4. starts the backend on a free local port;
5. opens the native gpuijs window.

No gpuijs clone, patch application, manual token extraction, backend command, or Vulkan variable is required. The pinned host embeds the gpuijs JavaScript runtime, so Cargo is the only host installation step. It uses Cargo's faster debug profile and strips the installed binary, keeping the cached host small without a long release compile. Bun must still be installed because the host runs the TypeScript harness through Bun.

### Open an existing GPUiJS profile

```sh
GPUIJS_DATA_DIR=/path/to/gpuijs-profile pnpm start:gpui
```

Quit any running GPUiJS instance before switching profiles. A second launch
forwards to the running instance. If the profile includes a private copy of
WebView credentials, the backend reads it and uses its normal store for new or
rotated credentials.

To open a repository directly:

```sh
pnpm start:gpui /path/to/repository
```

Useful overrides:

```sh
# Reuse the existing renderer/backend artifacts without rebuilding them.
GPUIJS_SKIP_BUILD=1 pnpm start:gpui

# Use a locally built gpuijs host while developing gpuijs itself.
GPUIJS_BIN=../gpuijs/target/debug/gpuijs \
GPUIJS_REPO=../gpuijs \
  pnpm start:gpui

# Override Vulkan or the backend port only when necessary.
VK_ICD_FILENAMES=/usr/share/vulkan/icd.d/radeon_icd.json \
GPUIJS_DESKTOP_PORT=9418 \
  pnpm start:gpui

# Opt out of user-local OAuth callback handler registration. Browser sign-in
# cannot return to gpuijs unless another handler forwards the callback URL.
GPUIJS_REGISTER_OAUTH=0 pnpm start:gpui
```

For a local checkout, the harness resolves `@gpuijs/core/env` and
`@gpuijs/core` from the checkout's package exports. This supports the modular
TypeScript runtime and checkouts that still export JavaScript. Without
`GPUIJS_REPO`, the launcher uses the embedded runtime supplied by the pinned host
when available. `pnpm check:types` includes the harness.

## Browser sign-in callbacks

GitHub completes OAuth by opening a custom URL such as `x-github-desktop-dev-auth://oauth?...`. The desktop environment, not gpuijs itself, decides which application receives that URL. `pnpm start:gpui` therefore installs/updates `github-desktop-gpuijs.desktop` under the user-local applications directory and makes it the handler for the callback scheme used by the current build.

The handler is only a small forwarder. While gpuijs is running it sends the callback URL to the harness through its user-runtime Unix socket, where the existing `url-action` flow completes sign-in. If gpuijs is not running, the forwarder delegates to the handler that was registered before gpuijs (for example the Tao/Wry shell), so installing the forwarder does not orphan callbacks for the other shell.

This is user-local registration, not system-wide installation. The Tao/Wry shell may reclaim the callback scheme when it starts; starting gpuijs again registers the gpuijs forwarder again. `GPUIJS_REGISTER_OAUTH=0` disables this behavior for constrained environments, but then browser sign-in will not return to gpuijs unless another equivalent forwarder is configured.

The Linux host currently uses X11. On a Wayland session it runs through Xwayland when `DISPLAY` is available, as it is on a normal desktop session.

For lower-level validation, set `GPUIJS_BENCH_SOCKET=/tmp/gpuijs-bench.sock` when starting the harness, then run:

```sh
python3 native/gpuijs-linux/bench-validate.py /tmp/gpuijs-bench.sock
```

The validator expects the repository to contain a large TypeScript working-tree diff. It reports JSON for complex-diff rendering/scrolling, dialog focus/Escape behavior, pointer-drag resizing and native-input copy/cut/paste.

## Capture native performance on a running window

Enable profiling for one launch. Reuse the renderer build when measuring app
startup so Vite and Cargo time stays out of the run.

```sh
GPUIJS_SKIP_BUILD=1 GPUIJS_PROFILE_DIR=/tmp/desktop-gpui \
  GPUIJS_BIN=../gpuijs/target/debug/gpuijs GPUIJS_REPO=../gpuijs \
  pnpm start:gpui
```

The launcher prints a private session directory. In a second terminal, use that
path while the app is still running.

```sh
session=/tmp/desktop-gpui/session.REPLACE_ME
pnpm gpui:diagnostics --session "$session" screenshot
pnpm gpui:diagnostics --session "$session" scroll --samples 30 > "$session/scroll.json"
pnpm gpui:diagnostics --session "$session" screenshot "$session/after.png"
```

Open a large text diff before running the scroll probe. The `query` command
shows the selected surface geometry and scroll offsets. The probe targets the first
virtualized grid inside the diff and scrolls back and forth around its current
position. Use `--selector` and `--index` for a different scroll surface.
`movedSamples` shows how many measured inputs changed the surface's scroll
offset. An interrupted run still prints the collected samples with
`complete: false`.

- `frame.png` captures the native frame on demand through the host's offscreen
  renderer. Its dimensions are in device pixels.
- `scroll.json` measures the time from injecting a native wheel event to
  observing the scroll offset change over the benchmark socket. It includes
  the layout round trip. `--gpu` requests GPU completion timing on hosts
  that implement it. Compare the median and p95 with the same diff, viewport,
  and build across runs.
- Set `GPUIJS_PROFILE=1` for a short run to include the native host's own frame
  build, layout, paint, and present timings in `harness.log`. With a local
  GPUiJS checkout, `GPUIJS_PROFILE_LAYOUT_CALLERS=1` adds caller stacks for slow
  synchronous layout reads. Leave caller stacks off for timing comparisons.
- `frames.jsonl` records startup milestones and summarizes JavaScript
  animation callback spacing once per second. This measures callback cadence.
  The probe requests frames for ten seconds by default. Use
  `GPUIJS_FRAME_TRACE_MS=0` to benchmark without continuous callbacks, or
  increase it up to 120000 for a longer run.
- `harness.log` and `backend.log` preserve the app logs. Profiling also enables
  a Rust backtrace for native panics. The backend log includes the local access
  token, and screenshots can contain repository data. Redact these artifacts
  before sharing them.

The diagnostics command can also connect to an existing native benchmark
socket with `--socket`. A crash closes the socket, so take a screenshot before
the operation that triggers it.

## Guided video validation demo

For a slower, human-visible validation suitable for screen recording, use the guided demo:

```sh
native/gpuijs-linux/run-guided-demo.sh
```

The script creates a disposable repository with a complex TypeScript diff, starts the backend and native harness, announces each step in the terminal, and uses real platform input to validate the core Linux UI workflow: diff rendering/scrolling, History/Changes tabs, centered modal geometry and focus containment for Create Branch, stash/keep-changes and Preferences, branch checkout, panel resizing, typing, selection, copy, cut and paste, automatic refresh after an external file appears, and an end-to-end commit that appears in History and clears the working-tree list. It emits machine-readable JSON and exits nonzero if a check fails, so agents can use the same command without watching the video.

To record the demo automatically while it runs (cropped to the gpuijs window when `xdotool` is available, otherwise the full X11 screen):

```sh
GPUIJS_GUIDED_RECORD=/tmp/gpuijs-guided-demo.mp4 \
  native/gpuijs-linux/run-guided-demo.sh
```

Use `GPUIJS_GUIDED_PACE` to slow down or speed up the visual steps (default `1.0`) and `GPUIJS_GUIDED_HOLD=0` for non-interactive agent runs. The fixture repository and backend/harness logs are printed at the end for inspection.

The harness intentionally keeps running after uncaught renderer exceptions so missing APIs are visible in logs instead of ending the experiment at the first failure.
