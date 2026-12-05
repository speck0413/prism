#!/usr/bin/env sh
# Per-user install: no root needed.
#   harness and harness-gui go to ~/.local/bin, and a launcher entry is written to
#   ~/.local/share/applications/harness.desktop.
# usage: install-user.sh [--uninstall] [BIN_DIR]
#   BIN_DIR defaults to the folder this script lives in (the extracted portable archive).
# Honours XDG_DATA_HOME. Make sure ~/.local/bin is on your PATH.
set -eu

data=${XDG_DATA_HOME:-$HOME/.local/share}
bindir=$HOME/.local/bin
desktop=$data/applications/harness.desktop

if [ "${1:-}" = "--uninstall" ]; then
  rm -f "$bindir/harness" "$bindir/harness-gui" "$desktop"
  command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$data/applications" || true
  echo "harness removed from $bindir"
  exit 0
fi

src=${1:-$(cd "$(dirname "$0")" && pwd)}
for f in harness harness-gui; do
  [ -f "$src/$f" ] || { echo "error: $src/$f not found (pass the folder holding the binaries)" >&2; exit 1; }
done

mkdir -p "$bindir" "$data/applications"
install -m 0755 "$src/harness" "$bindir/harness"
install -m 0755 "$src/harness-gui" "$bindir/harness-gui"

cat > "$desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Harness
Comment=Plan and run coding work with Claude
Exec=$bindir/harness-gui
Terminal=false
Categories=Development;
DESKTOP
chmod 0644 "$desktop"
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$data/applications" || true

echo "installed to $bindir"
case ":$PATH:" in
  *":$bindir:"*) ;;
  *) echo "note: $bindir is not on your PATH; add it to your shell profile." ;;
esac
