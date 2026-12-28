#!/bin/bash
# Build GamMa and add it to the app menu.
#
# Usage: scripts/install-desktop.sh [--uninstall]
#
# Writes ~/.local/share/applications/gamma.desktop from data/gamma.desktop.
# The entry runs target/release/gamma from this checkout, so after pulling
# changes `cargo build --release` is enough to update it. Moving the checkout
# means running this again.
#
# The sandbox script (scripts/sandbox-game.sh) needs no install step: GamMa
# embeds it and writes ~/.local/share/gamma/sandbox-game.sh itself.
set -euo pipefail

REPO=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
APPS="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
ENTRY="$APPS/gamma.desktop"

if [ "${1:-}" = --uninstall ]; then
    rm -f "$ENTRY"
    echo "removed $ENTRY"
    exit 0
elif [ $# -gt 0 ]; then
    sed -n '2,/^set/p' "$0" | sed '$d; s/^# \{0,1\}//'
    exit 2
fi

# Exec= and Path= are written unquoted; refuse paths that would need escaping
if [[ ! $REPO =~ ^[A-Za-z0-9/._+-]+$ ]]; then
    echo "error: the checkout path needs quoting in a .desktop file; move it: $REPO" >&2
    exit 1
fi

BIN="$REPO/target/release/gamma"
(cd "$REPO" && cargo build --release)

mkdir -p "$APPS"
sed -e "s|@BIN@|$BIN|" -e "s|@DIR@|$REPO|" "$REPO/data/gamma.desktop" > "$ENTRY.tmp"
mv "$ENTRY.tmp" "$ENTRY"
command -v update-desktop-database >/dev/null && update-desktop-database "$APPS" 2>/dev/null || true
echo "installed $ENTRY -> $BIN"
