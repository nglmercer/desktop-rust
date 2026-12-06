# Experimental Basalt Linux shell

`native/basalt-linux` is an experimental native Linux prototype. It uses
React Native through Basalt's GTK4 host, so its widgets are native rather than
a WebView. The production Tao/Wry WebView shell remains the supported desktop
application; Basalt is not yet a replacement.

## Why it is separate

The production renderer is a React 16 DOM/CSS application. Basalt requires
React Native 0.86-0.88 and React 19. The prototype is therefore an isolated
pnpm workspace package with its own React version. Shared application logic
must be introduced deliberately rather than by importing the DOM renderer.

## Linux prerequisites

```sh
sudo apt install build-essential clang cmake ninja-build pkg-config \
  libgtk-4-dev libpango1.0-dev libglib2.0-dev \
  libgoogle-glog-dev libboost-dev libboost-regex-dev libfmt-dev \
  libdouble-conversion-dev libgflags-dev libssl-dev libcurl4-openssl-dev
```

Check the environment with:

```sh
pnpm native:linux:doctor
```

Basalt currently needs GTK APIs newer than Ubuntu 22.04 provides; use a Linux
environment with GTK 4.14 or newer. `script/basalt-linux-docker.sh` builds an
Ubuntu 24.04 container image when needed and compiles the prototype there while
reusing the checkout and pnpm store through a bind mount. The script uses host
networking and IPC so the prototype can reach a local `desktop-rs serve`
backend and render through the host X server.

The first build compiles Hermes and React Native C++ code and can take tens of
minutes. Build artifacts stay under `native/basalt-linux/.basalt` and are not
committed. Those artifacts are ABI-specific; delete that directory before
rebuilding when switching between the host toolchain and the Ubuntu 24.04
container.

## Build and run

On a host with GTK 4.14 or newer, install dependencies and use Basalt's
build-and-run command:

```sh
pnpm install --ignore-scripts
pnpm native:linux:build
```

`react-native run-linux --build` compiles the host and then starts the
prototype in development mode. After that first build, `pnpm native:linux`
starts the existing host without compiling it again.

On hosts with an older GTK such as Ubuntu 22.04, use the Ubuntu 24.04
container instead:

```sh
pnpm native:linux:docker-build
```

Despite the script name, this command also starts the prototype inside the
container after compiling it. Do not start the resulting container-built
`basalt_gtk` binary directly on an Ubuntu 22.04 host: it is linked against the
newer Ubuntu 24.04 GTK libraries. Start Metro separately when iterating with
`pnpm native:linux:metro`.

## Backend smoke test

In another terminal, start the existing Rust bridge:

```sh
pnpm vite:build
cargo build -p desktop-cli --features embedded-ui --locked
./rust/target/debug/desktop-rs serve --empty
```

Paste the authenticated URL printed by `desktop-rs` into the prototype and
choose **Test backend connection**. A successful smoke displays the global Git
configuration path returned through the bridge's typed WebSocket protocol. The
bridge requires the session token and accepts native clients without a
WebSocket `Origin` header; incorrect browser origins remain forbidden.


## Migration feasibility evaluation

The evaluation prototype was expanded beyond the original connectivity smoke.
It uses a persistent multiplexed bridge client and currently exercises:

- authenticated bridge startup and secure entry of the session URL;
- `list_repositories` and `open_repository` management operations;
- concurrent repository-scoped reads for `snapshot`, `branch_list`, `history`
  and `diff`;
- repository selection state, changed-file rows, 151 real branches, recent
  commits and working-tree diff output;
- `ScrollView`, secure single-line `TextInput`, pressable rows and release
  Metro bundles in the GTK host.

The important result is that the Rust backend and typed WebSocket protocol are
not the blocking layer. They already expose enough repository data for a
native Linux shell, and the prototype can render real repository data without
a browser engine.

The blocking layer is the UI migration. The production renderer has roughly
522 UI TypeScript/TSX files and 104,000 lines, plus 185 SCSS files and 16,000
lines of styling. It depends on DOM and browser behavior throughout core
flows: direct `window`/`document` use, storage, clipboard, popovers, focus
management, context menus, virtualization, CodeMirror-based diff/editing and
xterm. Basalt intentionally has no DOM or CSS. Those flows must be redesigned
with React Native primitives rather than mechanically converted.

Two concrete prototype issues illustrate that risk:

- A large multiline `Text` node containing a diff rendered only a clipped
  fragment in the GTK smoke. Splitting the diff into one `Text` node per line
  rendered correctly, but production diff rendering needs a real text/layout
  design rather than that workaround.
- Manual mouse clicks on a `Pressable` repository row did not activate the row
  in the GTK smoke. This is not yet root-caused; it may be host input/focus
  integration rather than a protocol problem, but it is blocking because
  buttons and selectable rows are fundamental UI behavior.

React compatibility is another boundary: the production renderer is React 16
DOM code, while Basalt currently requires React Native 0.86-0.88 and React 19.
Shared components are therefore limited to logic that is already independent
of the DOM. Production stores and backend client logic are candidates for
reuse only after their browser dependencies are isolated.

Conclusion: a useful Linux-native shell is technically possible, and a small
read-only repository browser is feasible. A full migration of the existing
GitHub Desktop UI is not possible today as an easy conversion. It would be a
substantial React Native rewrite, with diff/editor, terminal, menus/dialogs,
focus, input methods, accessibility, drag-and-drop, window lifecycle and
packaging requiring dedicated validation. The next sensible evaluation step
is one vertical slice — repository list, changed files and diff — after
root-causing GTK pointer activation and multiline text measurement.

## Current limits

- Linux only; macOS and Windows remain on the Tao/Wry shell.
- The screen is a backend connectivity smoke, not a production GitHub Desktop
  UI.
- DOM, CSS/SCSS, xterm, browser APIs, and React 16 components cannot be reused
  directly.
- Basalt is `0.2.x`; APIs and platform coverage can change between releases.
- Fast Refresh, accessibility, text input, keyboard shortcuts, packaging,
  window lifecycle, and long-running bridge reconnection require further
  validation before expanding the prototype.
