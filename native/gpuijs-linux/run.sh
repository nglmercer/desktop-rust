#!/usr/bin/env bash
set -euo pipefail

root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
cd "$root"

usage() {
  cat <<'EOF'
Usage: native/gpuijs-linux/run.sh [repository]

Builds the desktop renderer/backend when needed, installs the pinned gpuijs
host with Cargo on first use, starts the backend, and opens the native window.

Environment:
  GPUIJS_SKIP_BUILD=1       skip pnpm vite:build and cargo build
  GPUIJS_BIN=/path/gpuijs   use an existing gpuijs host instead of Cargo install
  GPUIJS_DESKTOP_PORT=9418  use a fixed backend port
  GPUIJS_REGISTER_OAUTH=0   do not register the OAuth callback forwarder
EOF
}
if [[ ${1:-} == --help || ${1:-} == -h ]]; then
  usage
  exit 0
fi

repository=${1:-}
if [[ -n $repository ]]; then
  repository=$(CDPATH= cd -- "$repository" && pwd)
fi

if [[ ${GPUIJS_SKIP_BUILD:-0} != 1 ]]; then
  printf '[gpuijs] checking renderer build\n'
  pnpm vite:build
  printf '[gpuijs] checking Rust backend build\n'
  cargo build --locked -p desktop-cli
fi

if ! command -v bun >/dev/null 2>&1; then
  printf 'bun is required to run the gpuijs JavaScript harness\n' >&2
  exit 2
fi

if [[ ${GPUIJS_REGISTER_OAUTH:-1} != 0 ]]; then
  if ! native/gpuijs-linux/register-oauth.sh; then
    printf '[gpuijs] warning: OAuth callback registration failed; browser sign-in may not return here\n' >&2
  fi
fi

gpuijs_bin=$(native/gpuijs-linux/ensure-host.sh)
desktop_rs=${DESKTOP_RS:-$root/rust/target/debug/desktop-rs}
[[ -x $desktop_rs ]] || { printf 'missing desktop-rs: %s\n' "$desktop_rs" >&2; exit 2; }
[[ -f out/vite-dist/index.html ]] || { printf 'missing renderer build: out/vite-dist/index.html\n' >&2; exit 2; }

if [[ -n ${GPUIJS_DESKTOP_PORT:-} ]]; then
  port=$GPUIJS_DESKTOP_PORT
else
  port=$(python3 - <<'PY'
import socket
with socket.socket() as sock:
    sock.bind(('127.0.0.1', 0))
    print(sock.getsockname()[1])
PY
)
fi

backend_log=$(mktemp /tmp/gpuijs-desktop-backend-XXXXXX.log)
harness_log=$(mktemp /tmp/gpuijs-desktop-harness-XXXXXX.log)
printf '[gpuijs] starting backend on port %s\n' "$port"
"$desktop_rs" serve --empty --port "$port" >"$backend_log" 2>&1 &
backend_pid=$!
cleanup() {
  kill "$backend_pid" 2>/dev/null || true
}
trap cleanup EXIT INT TERM

token=
for _ in $(seq 1 100); do
  token=$(sed -n 's/.*token=//p' "$backend_log" 2>/dev/null | head -1)
  [[ -n $token ]] && break
  if ! kill -0 "$backend_pid" 2>/dev/null; then
    printf '[gpuijs] backend exited; see %s\n' "$backend_log" >&2
    exit 1
  fi
  sleep 0.1
done
if [[ -z $token ]]; then
  printf '[gpuijs] backend token did not appear; see %s\n' "$backend_log" >&2
  exit 1
fi

vulkan_env=()
if [[ -n ${VK_ICD_FILENAMES:-} ]]; then
  vulkan_env+=("VK_ICD_FILENAMES=$VK_ICD_FILENAMES")
fi
autopilot_env=()
if [[ -n $repository ]]; then
  autopilot_env+=("GPUIJS_AUTOPILOT_REPO=$repository")
  printf '[gpuijs] opening repository %s\n' "$repository"
fi

printf '[gpuijs] opening native window (logs: %s)\n' "$harness_log"
set +e
env \
  DISPLAY="${DISPLAY:-:0}" \
  XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}" \
  GPUIJS_BUN="${GPUIJS_BUN:-$(command -v bun || true)}" \
  GPUIJS_DATA_DIR="${GPUIJS_DATA_DIR:-$HOME/.local/share/gpuijs-desktop}" \
  GPUIJS_DESKTOP_PORT="$port" \
  GPUIJS_DESKTOP_TOKEN="$token" \
  "${vulkan_env[@]}" \
  "${autopilot_env[@]}" \
  "$gpuijs_bin" native/gpuijs-linux/harness.js 2>&1 | tee "$harness_log"
status=${PIPESTATUS[0]}
set -e
exit "$status"
