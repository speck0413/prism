#!/usr/bin/env bash
# Build a .deb with dpkg-deb (no cargo-deb, Cargo.toml untouched).
# usage: packaging/linux/build-deb.sh VERSION BIN_DIR OUT_DIR [ARCH]   (ARCH defaults to amd64)
set -euo pipefail
version=$1; bin=$2; out=$3; arch=${4:-amd64}
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
# Debian versions: a pre-release "0.1.0-rc.1" must sort before "0.1.0", so use "~".
debver=$(printf '%s' "$version" | sed 's/-/~/')
pkg=$(mktemp -d); trap 'rm -rf "$pkg"' EXIT

install -Dm0755 "$bin/harness" "$pkg/usr/bin/harness"
install -Dm0755 "$bin/harness-gui" "$pkg/usr/bin/harness-gui"
install -d "$pkg/usr/share/doc/harness"
if [ -f "$root/LICENSE" ]; then lic=$root/LICENSE; else lic=$root/packaging/LICENSE; fi
install -Dm0644 "$lic" "$pkg/usr/share/doc/harness/copyright"

install -d "$pkg/usr/share/applications"
cat > "$pkg/usr/share/applications/harness.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Harness
Comment=Plan and run coding work with Claude
Exec=/usr/bin/harness-gui
Terminal=false
Categories=Development;
DESKTOP
chmod 0644 "$pkg/usr/share/applications/harness.desktop"

size=$(du -sk "$pkg/usr" | cut -f1)
install -d "$pkg/DEBIAN"
cat > "$pkg/DEBIAN/control" <<CONTROL
Package: harness
Version: $debver
Section: devel
Priority: optional
Architecture: $arch
Maintainer: speck0413 <70929009+speck0413@users.noreply.github.com>
Installed-Size: $size
Depends: libc6 (>= 2.35), libgcc-s1
Recommends: libgl1, libxkbcommon0, libwayland-client0, libx11-6, tmux
Description: Plan and run coding work with Claude (CLI, TUI and desktop app)
 harness is the command line and terminal UI; harness-gui is the desktop app.
CONTROL

chmod -R u+rwX,go+rX,go-w "$pkg"
mkdir -p "$out"
file="$out/harness_${debver}_${arch}.deb"
dpkg-deb --root-owner-group --build "$pkg" "$file"
echo "wrote $file"
