#!/usr/bin/env bash
# Installs a packaged MegaRiver into a temporary home, starts it on a virtual display and
# checks that it keeps running and that a second start hands over to the first.
# Usage: start-linux.sh <unpacked folder>
set -euo pipefail

package="$(readlink -f "$1")"
HOME="$(mktemp -d)"
export HOME XDG_RUNTIME_DIR="$HOME/run" LIBGL_ALWAYS_SOFTWARE=1
unset XDG_CONFIG_HOME XDG_DATA_HOME WAYLAND_DISPLAY
mkdir -m 700 "$XDG_RUNTIME_DIR"

"$package/install.sh"
program="$HOME/.local/bin/megariver"
test -f "$HOME/.local/share/applications/megariver.desktop"

if [[ -z "${DISPLAY:-}" ]]; then
    echo "Run this with xvfb-run" >&2
    exit 1
fi
"$program" &
app=$!
trap 'kill "$app" 2>/dev/null || true' EXIT
sleep 12
kill -0 "$app"
test -f "$HOME/.config/megariver/vault.key"
timeout 15 "$program" | tee "$HOME/second.txt"
grep -q "already running" "$HOME/second.txt"
kill -0 "$app"
echo "MegaRiver started and stayed open."
