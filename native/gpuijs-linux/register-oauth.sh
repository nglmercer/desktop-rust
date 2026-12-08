#!/usr/bin/env bash
set -euo pipefail

root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
scheme=$(cat "$root/out/vite-dist/desktop-auth-scheme" 2>/dev/null || printf 'x-github-desktop-dev-auth')
case $scheme in
  x-github-desktop-dev-auth|x-github-desktop-auth) ;;
  *)
    printf 'unsupported OAuth callback scheme in desktop-auth-scheme: %s\n' "$scheme" >&2
    exit 2
    ;;
esac

if ! command -v xdg-mime >/dev/null 2>&1; then
  printf 'xdg-mime is required to register the gpuijs OAuth callback\n' >&2
  exit 2
fi

desktop_id=github-desktop-gpuijs.desktop
data_home=${XDG_DATA_HOME:-$HOME/.local/share}
config_home=${XDG_CONFIG_HOME:-$HOME/.config}
app_dir=$data_home/applications
state_dir=$config_home/gpuijs-desktop
desktop_file=$app_dir/$desktop_id
fallback_file=$state_dir/$scheme.fallback
mkdir -p "$app_dir" "$state_dir"

current=$(xdg-mime query default "x-scheme-handler/$scheme" 2>/dev/null || true)
changed=0
if [[ $current != "$desktop_id" ]]; then
  printf '%s\n' "$current" >"$fallback_file"
  changed=1
elif [[ ! -f $fallback_file ]]; then
  : >"$fallback_file"
fi

cat >"$desktop_file" <<EOF
[Desktop Entry]
Type=Application
Name=GitHub Desktop (gpuijs callback)
Comment=Forwards GitHub sign-in callbacks to the running gpuijs harness
Exec="$root/native/gpuijs-linux/oauth-callback.py" %u
Terminal=false
NoDisplay=true
MimeType=x-scheme-handler/x-github-desktop-dev-auth;x-scheme-handler/x-github-desktop-auth;
X-GPUIJS-Managed=true
EOF

if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$app_dir" >/dev/null 2>&1 || true
fi
if xdg_error=$(xdg-mime default "$desktop_id" "x-scheme-handler/$scheme" 2>&1); then
  if [[ $changed == 1 ]]; then
    printf '[gpuijs] registered %s OAuth callbacks (fallback: %s)\n' "$scheme" "${current:-none}"
  else
    printf '[gpuijs] OAuth callback handler already registered\n'
  fi
else
  printf 'could not register the gpuijs OAuth callback handler: %s\n' "$xdg_error" >&2
  exit 1
fi
