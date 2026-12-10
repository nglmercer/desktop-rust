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
  GPUIJS_REPO=/path/gpuijs  load the public JS runtime exports from a checkout
  GPUIJS_DESKTOP_PORT=9418  use a fixed backend port
  GPUIJS_DATA_DIR=/path     open an alternate or migrated profile
  GPUIJS_REGISTER_OAUTH=0   do not register the OAuth callback forwarder
  GPUIJS_PROFILE_DIR=/tmp/profiles  record diagnostics in a private session subdirectory
  GPUIJS_FRAME_TRACE_MS=10000       duration of opt-in animation-frame sampling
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

port=${GPUIJS_DESKTOP_PORT:-0}
data_dir=${GPUIJS_DATA_DIR:-$HOME/.local/share/gpuijs-desktop}
backend_args=()
serve_args=(--empty --port "$port")
if [[ -d $data_dir/host/credentials ]]; then
  backend_args+=(--config "$data_dir/host/repositories.json")
  serve_args+=(--webview-credentials "$data_dir/host/credentials")
fi

profile_env=()
if [[ -n ${GPUIJS_PROFILE_DIR:-} ]]; then
  mkdir -p -- "$GPUIJS_PROFILE_DIR"
  profile_root=$(CDPATH= cd -- "$GPUIJS_PROFILE_DIR" && pwd)
  profile_session=$(mktemp -d "$profile_root/session.XXXXXXXX")
  bench_socket="$profile_session/bench.sock"
  if (( $(printf '%s' "$bench_socket" | wc -c) >= 108 )); then
    rmdir -- "$profile_session"
    printf '[gpuijs] profile path is too long for a Unix socket; choose a shorter GPUIJS_PROFILE_DIR\n' >&2
    exit 2
  fi
  profile_env+=(
    "GPUIJS_PROFILE_SESSION=$profile_session"
    "GPUIJS_BENCH_SOCKET=$bench_socket"
    "RUST_BACKTRACE=${RUST_BACKTRACE:-1}"
  )
  backend_log="$profile_session/backend.log"
  harness_log="$profile_session/harness.log"
  printf '[gpuijs] profiling session: %s\n' "$profile_session"
else
  backend_log=$(mktemp /tmp/gpuijs-desktop-backend-XXXXXX.log)
  harness_log=$(mktemp /tmp/gpuijs-desktop-harness-XXXXXX.log)
fi
printf '[gpuijs] starting backend\n'
: > "$backend_log"
"$desktop_rs" "${backend_args[@]}" serve "${serve_args[@]}" >>"$backend_log" 2>&1 &
backend_pid=$!
cleanup() {
  kill "$backend_pid" 2>/dev/null || true
}
trap cleanup EXIT INT TERM

token=
endpoint_pattern='^Open http://127\.0\.0\.1:([0-9]+)/#token=([^[:space:]]+)$'
for ((attempt = 0; attempt < 500; attempt++)); do
  while IFS= read -r line; do
    if [[ $line =~ $endpoint_pattern ]]; then
      port=${BASH_REMATCH[1]}
      token=${BASH_REMATCH[2]}
      break 2
    fi
  done < "$backend_log"
  if ! kill -0 "$backend_pid" 2>/dev/null; then
    printf '[gpuijs] backend exited; see %s\n' "$backend_log" >&2
    exit 1
  fi
  sleep 0.02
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
  GPUIJS_DATA_DIR="$data_dir" \
  GPUIJS_DESKTOP_PORT="$port" \
  GPUIJS_DESKTOP_TOKEN="$token" \
  "${vulkan_env[@]}" \
  "${autopilot_env[@]}" \
  "${profile_env[@]}" \
  "$gpuijs_bin" native/gpuijs-linux/harness.ts 2>&1 | tee "$harness_log"
status=${PIPESTATUS[0]}
set -e
exit "$status"
