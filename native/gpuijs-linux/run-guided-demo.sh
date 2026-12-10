#!/usr/bin/env bash
set -euo pipefail

root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
cd "$root"

desktop_rs=${DESKTOP_RS:-$root/rust/target/debug/desktop-rs}
port=${GPUIJS_DESKTOP_PORT:-9427}
bench_sock=${GPUIJS_BENCH_SOCKET:-/tmp/gpuijs-guided-bench-$(id -u).sock}
record=${GPUIJS_GUIDED_RECORD:-}
pace=${GPUIJS_GUIDED_PACE:-1.0}

usage() {
  cat <<'EOF'
Usage: native/gpuijs-linux/run-guided-demo.sh

Runs a narrated, real-input Linux UI validation demo in a visible gpuijs window.
The script creates a disposable repository with a complex TypeScript diff,
starts the Rust backend and native harness, then validates tabs, branch
creation, preferences, resizing, scrolling and clipboard editing.

Environment:
  GPUIJS_GUIDED_RECORD=/tmp/demo.mp4  record the X11 screen with ffmpeg
  GPUIJS_GUIDED_PACE=1.5              slow down or speed up visual steps
  GPUIJS_GUIDED_HOLD=0                exit immediately after validation
  GPUIJS_BIN=/path/to/gpuijs          use a non-default gpuijs binary
  DESKTOP_RS=/path/to/desktop-rs      use a non-default backend binary
EOF
}
if [[ ${1:-} == --help || ${1:-} == -h ]]; then
  usage
  exit 0
fi

missing=()
[[ -x $desktop_rs ]] || missing+=("desktop-rs binary: $desktop_rs")
[[ -f out/vite-dist/index.html ]] || missing+=("renderer build: out/vite-dist/index.html")
if ((${#missing[@]})); then
  printf 'Missing required build artifact:\n' >&2
  printf '  %s\n' "${missing[@]}" >&2
  printf '\nBuild desktop-rust first; the gpuijs host is installed automatically afterward.\n' >&2
  exit 2
fi

gpuijs_bin=$(native/gpuijs-linux/ensure-host.sh)
if [[ ! -x $gpuijs_bin ]]; then
  printf 'gpuijs host is not executable: %s\n' "$gpuijs_bin" >&2
  exit 2
fi

stale=()
if find rust/crates/core/src rust/crates/bridge/src rust/crates/cli/src -type f -newer "$desktop_rs" -print -quit 2>/dev/null | grep -q .; then
  stale+=("desktop-rs is older than Rust sources; run: cargo build --locked -p desktop-cli")
fi
if find app/src app/styles -type f -newer out/vite-dist/index.html -print -quit 2>/dev/null | grep -q .; then
  stale+=("renderer bundle is older than app sources; run: pnpm vite:build")
fi
if ((${#stale[@]})); then
  printf '[guided-demo] warning: possibly stale build artifact:\n' >&2
  printf '[guided-demo]   %s\n' "${stale[@]}" >&2
fi

repo=$(mktemp -d /tmp/gpuijs-guided-demo-XXXXXX)
data_dir=$(mktemp -d /tmp/gpuijs-guided-data-XXXXXX)
python3 - "$repo" <<'PY'
import pathlib
import subprocess
import sys

repo = pathlib.Path(sys.argv[1])
source = repo / 'complex.ts'

def line(index):
    return (
        f"export function alphaOriginal{index}(value: number): number {{\n"
        f"  const scale = {index} + value\n"
        f"  return scale * 2\n"
        f"}}\n"
    )

base = ['interface ValidationShape {\n', '  value: number\n', '  label: string\n', '}\n\n']
base.extend(line(index) for index in range(150))
base.append('export const validationBase: ValidationShape = { value: 1, label: "base" }\n')
source.write_text(''.join(base))
subprocess.run(['git', 'init', '-b', 'main'], cwd=repo, check=True, stdout=subprocess.DEVNULL)
subprocess.run(['git', 'config', 'user.name', 'gpuijs Demo'], cwd=repo, check=True)
subprocess.run(['git', 'config', 'user.email', 'gpuijs@example.invalid'], cwd=repo, check=True)
subprocess.run(['git', 'add', 'complex.ts'], cwd=repo, check=True)
subprocess.run(['git', 'commit', '-m', 'Base complex TypeScript fixture'], cwd=repo, check=True, stdout=subprocess.DEVNULL)

changed = ['// Guided demo change: added validation helpers before the original implementation\n']
for index in range(130):
    changed.append(
        f"export function alphaAddedValidation{index}(shape: ValidationShape): ValidationShape {{\n"
        f"  return {{ value: shape.value + {index}, label: `${{shape.label}}-added-{index}` }}\n"
        f"}}\n"
    )
changed.extend(base)
changed.append('export const validationTail = alphaOriginal42(7)\n')
source.write_text(''.join(changed))
(repo / 'zzzz-guided-notes.md').write_text('# gpuijs guided demo fixture\n\nThis untracked file is intentionally present in Changes.\n')
PY

if [[ -n ${GPUIJS_GUIDED_BACKEND_LOG:-} ]]; then
  backend_log=$GPUIJS_GUIDED_BACKEND_LOG
  rm -f -- "$backend_log"
  (umask 077; : >"$backend_log")
else
  backend_log=$(mktemp /tmp/gpuijs-guided-backend-XXXXXX.log)
fi
if [[ -n ${GPUIJS_GUIDED_HARNESS_LOG:-} ]]; then
  harness_log=$GPUIJS_GUIDED_HARNESS_LOG
  rm -f -- "$harness_log"
  (umask 077; : >"$harness_log")
else
  harness_log=$(mktemp /tmp/gpuijs-guided-harness-XXXXXX.log)
fi
rm -f "$bench_sock"

backend_pid=
harness_pid=
record_pid=
cleanup() {
  if [[ -n $record_pid ]]; then
    kill -INT "$record_pid" 2>/dev/null || true
    wait "$record_pid" 2>/dev/null || true
  fi
  if [[ -n $harness_pid ]]; then kill "$harness_pid" 2>/dev/null || true; fi
  if [[ -n $backend_pid ]]; then kill "$backend_pid" 2>/dev/null || true; fi
}
trap cleanup EXIT INT TERM

printf '[guided-demo] repository fixture: %s\n' "$repo"
printf '[guided-demo] starting Rust backend on port %s\n' "$port"
"$desktop_rs" serve --empty --port "$port" >"$backend_log" 2>&1 &
backend_pid=$!
token=
for _ in $(seq 1 80); do
  token=$(sed -n 's/.*token=//p' "$backend_log" 2>/dev/null | head -1)
  [[ -n $token ]] && break
  sleep 0.1
done
if [[ -z $token ]]; then
  printf '[guided-demo] backend token did not appear; see %s\n' "$backend_log" >&2
  exit 1
fi

printf '[guided-demo] starting native gpuijs window\n'
vulkan_env=()
if [[ -n ${VK_ICD_FILENAMES:-} ]]; then
  vulkan_env+=("VK_ICD_FILENAMES=$VK_ICD_FILENAMES")
fi
gpuijs_repo_env=()
if [[ -n ${GPUIJS_REPO:-} ]]; then
  gpuijs_repo_env+=("GPUIJS_REPO=$GPUIJS_REPO")
fi
env \
  DISPLAY="${DISPLAY:-:0}" \
  XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/tmp/xdg-runtime}" \
  GPUIJS_BUN="${GPUIJS_BUN:-$(command -v bun || true)}" \
  "${vulkan_env[@]}" \
  "${gpuijs_repo_env[@]}" \
  GPUIJS_AUTOPILOT_REPO="$repo" \
  GPUIJS_DATA_DIR="${GPUIJS_DATA_DIR:-$data_dir}" \
  GPUIJS_DESKTOP_PORT="$port" \
  GPUIJS_DESKTOP_TOKEN="$token" \
  GPUIJS_BENCH_SOCKET="$bench_sock" \
  "$gpuijs_bin" native/gpuijs-linux/harness.ts >"$harness_log" 2>&1 &
harness_pid=$!

for _ in $(seq 1 160); do
  [[ -S $bench_sock ]] && break
  if ! kill -0 "$harness_pid" 2>/dev/null; then
    printf '[guided-demo] harness exited early; see %s\n' "$harness_log" >&2
    exit 1
  fi
  sleep 0.1
done
[[ -S $bench_sock ]] || { printf '[guided-demo] benchmark socket did not appear; see %s\n' "$harness_log" >&2; exit 1; }

if [[ -n $record ]]; then
  if ! command -v ffmpeg >/dev/null 2>&1; then
    printf '[guided-demo] ffmpeg is required for GPUIJS_GUIDED_RECORD\n' >&2
    exit 2
  fi
  dimensions=$(xdpyinfo 2>/dev/null | awk '!found && /dimensions/ { value = $2; found = 1 } END { print value }')
  dimensions=${dimensions:-1280x800}
  input="${DISPLAY:-:0}"
  window_id=
  if command -v xdotool >/dev/null 2>&1; then
    for _ in $(seq 1 30); do
      window_id=$(xdotool search --pid "$harness_pid" 2>/dev/null | awk 'NR == 1 { print }' || true)
      if [[ -z $window_id ]]; then
        window_id=$(xdotool search --name 'GitHub Desktop (gpuijs native)' 2>/dev/null | awk 'NR == 1 { print }' || true)
      fi
      [[ -n $window_id ]] && break
      sleep 0.1
    done
  fi
  if [[ -n $window_id ]]; then
    X=0; Y=0; WIDTH=1180; HEIGHT=760
    eval "$(xdotool getwindowgeometry --shell "$window_id" 2>/dev/null)"
    dimensions="${WIDTH}x${HEIGHT}"
    input="${DISPLAY:-:0}+${X},${Y}"
    printf '[guided-demo] recording gpuijs window (%sx%s at %s,%s) to %s\n' "$WIDTH" "$HEIGHT" "$X" "$Y" "$record"
  else
    printf '[guided-demo] recording full X11 screen to %s\n' "$record"
  fi
  ffmpeg -hide_banner -loglevel error -y \
    -f x11grab -video_size "$dimensions" -i "$input" \
    -codec:v libx264 -preset veryfast -pix_fmt yuv420p "$record" \
    >/tmp/gpuijs-guided-ffmpeg.log 2>&1 &
  record_pid=$!
  sleep 1
fi

printf '[guided-demo] watch the native window; each step is announced here\n'
GPUIJS_GUIDED_PACE="$pace" GPUIJS_GUIDED_REPO="$repo" \
  python3 native/gpuijs-linux/guided-demo.py "$bench_sock" "$repo"
status=$?

if [[ -n $record ]]; then
  sleep 1
  kill -INT "$record_pid" 2>/dev/null || true
  wait "$record_pid" 2>/dev/null || true
  record_pid=
  printf '[guided-demo] video written to %s\n' "$record"
fi

printf '[guided-demo] validation passed. Logs: %s and %s\n' "$backend_log" "$harness_log"
printf '[guided-demo] fixture retained at %s\n' "$repo"
if [[ ${GPUIJS_GUIDED_HOLD:-1} != 0 && -t 0 ]]; then
  read -r -p '[guided-demo] press Enter to close the demo window...' _
fi
exit "$status"
