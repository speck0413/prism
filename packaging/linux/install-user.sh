#!/usr/bin/env sh
# Per-user install: no root needed.
#   prism and prism-gui go to ~/.local/bin, the document models (offline archive) to
#   ~/.local/share/prism/models, and a launcher entry is written to
#   ~/.local/share/applications/prism.desktop.
# usage: install-user.sh [--uninstall] [BIN_DIR]
#   BIN_DIR defaults to the folder this script lives in (the extracted portable archive).
# Honours XDG_DATA_HOME. Make sure ~/.local/bin is on your PATH.
set -eu

data=${XDG_DATA_HOME:-$HOME/.local/share}
bindir=$HOME/.local/bin
desktop=$data/applications/prism.desktop

if [ "${1:-}" = "--uninstall" ]; then
  rm -f "$bindir/prism" "$bindir/prism-gui" "$desktop"
  rm -rf "$data/prism/models" "$data/prism/ppocr"
  command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database "$data/applications" || true
  echo "prism removed from $bindir"
  exit 0
fi

src=${1:-$(cd "$(dirname "$0")" && pwd)}
for f in prism prism-gui; do
  [ -f "$src/$f" ] || { echo "error: $src/$f not found (pass the folder holding the binaries)" >&2; exit 1; }
done

mkdir -p "$bindir" "$data/applications"
install -m 0755 "$src/prism" "$bindir/prism"
install -m 0755 "$src/prism-gui" "$bindir/prism-gui"
# prism looks for the models next to itself or in ../share/prism (relative to ~/.local/bin).
if [ -d "$src/models" ]; then
  mkdir -p "$data/prism"
  cp -R "$src/models" "$data/prism/"
fi

cat > "$desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Prism
Comment=Plan and run coding work with Claude
Exec=$bindir/prism-gui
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
