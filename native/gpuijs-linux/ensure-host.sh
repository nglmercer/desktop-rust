#!/usr/bin/env bash
set -euo pipefail

# Pinned so every machine runs the same known-good Linux gpuijs host.
rev=${GPUIJS_HOST_REV:-34f57bd411c36b8a8baea9c154a3130699769460}
git_url=${GPUIJS_HOST_GIT:-https://github.com/nglmercer/gpuijs.git}
cache_home=${XDG_CACHE_HOME:-$HOME/.cache}
install_root=${GPUIJS_HOST_ROOT:-$cache_home/desktop-rust/gpuijs-host/$rev}
bin=$install_root/bin/gpuijs

if [[ -n ${GPUIJS_BIN:-} ]]; then
  bin=$GPUIJS_BIN
elif [[ ! -x $bin ]]; then
  if ! command -v cargo >/dev/null 2>&1; then
    printf 'cargo is required to install the pinned gpuijs host\n' >&2
    exit 2
  fi
  printf '[gpuijs] installing pinned host %s (first run can take several minutes)\n' "${rev:0:12}" >&2
  cargo install \
    --locked \
    --debug \
    --git "$git_url" \
    --rev "$rev" \
    --root "$install_root" \
    --bin gpuijs \
    gpuijs 1>&2

  # Cargo's debug profile is much faster to build for this large dependency tree; stripping the
  # installed copy removes hundreds of MB of debug symbols without changing the validated runtime.
  if command -v strip >/dev/null 2>&1; then
    strip "$bin" 2>/dev/null || printf '[gpuijs] warning: could not strip %s\n' "$bin" >&2
  fi
fi

if [[ ! -x $bin ]]; then
  printf 'gpuijs host is not executable: %s\n' "$bin" >&2
  exit 2
fi
printf '%s\n' "$bin"
