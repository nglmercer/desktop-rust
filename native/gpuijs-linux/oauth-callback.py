#!/usr/bin/env python3
"""Forward a gpuijs OAuth callback URL to the running harness.

The desktop file registered for the custom OAuth scheme executes this helper. When
no gpuijs harness is listening, it delegates to the handler that was registered
before gpuijs took over, so the Tao/Wry shell can still receive its callbacks.
"""

import json
import os
from pathlib import Path
import socket
import subprocess
import sys

GPUIJS_DESKTOP_ID = "github-desktop-gpuijs.desktop"


def socket_candidates() -> list[Path]:
    uid = os.getuid()
    name = f"gpuijs-desktop-{uid}.sock"
    runtime = os.environ.get("XDG_RUNTIME_DIR") or f"/run/user/{uid}"
    return [Path(runtime) / name, Path("/tmp") / name]


def forward_to_gpuijs(url: str) -> bool:
    payload = json.dumps([url], separators=(",", ":")).encode()
    for candidate in socket_candidates():
        if not candidate.exists():
            continue
        try:
            with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as client:
                client.settimeout(1.5)
                client.connect(str(candidate))
                client.sendall(payload)
                client.shutdown(socket.SHUT_WR)
                client.recv(64)
                return True
        except OSError:
            continue
    return False


def config_file(scheme: str) -> Path:
    config_home = Path(os.environ.get("XDG_CONFIG_HOME", Path.home() / ".config"))
    return config_home / "gpuijs-desktop" / f"{scheme}.fallback"


def desktop_file_for(desktop_id: str) -> Path | None:
    data_home = Path(os.environ.get("XDG_DATA_HOME", Path.home() / ".local/share"))
    data_dirs = os.environ.get("XDG_DATA_DIRS", "/usr/local/share:/usr/share").split(":")
    for base in [data_home, *(Path(item) for item in data_dirs if item)]:
        candidate = base / "applications" / desktop_id
        if candidate.is_file():
            return candidate
    return None


def fallback(url: str) -> bool:
    scheme = url.split(":", 1)[0]
    try:
        desktop_id = config_file(scheme).read_text().strip()
    except OSError:
        return False
    if not desktop_id or desktop_id == GPUIJS_DESKTOP_ID:
        return False
    desktop_file = desktop_file_for(desktop_id)
    if desktop_file is None:
        return False
    try:
        return subprocess.run(
            ["gio", "launch", str(desktop_file), url],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=10,
            check=False,
        ).returncode == 0
    except (OSError, subprocess.TimeoutExpired):
        return False


def main() -> int:
    if len(sys.argv) < 2:
        print("usage: oauth-callback.py URL", file=sys.stderr)
        return 2
    url = sys.argv[1]
    if forward_to_gpuijs(url):
        return 0
    if fallback(url):
        return 0
    print(f"no gpuijs harness or fallback handler accepted {url!r}", file=sys.stderr)
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
