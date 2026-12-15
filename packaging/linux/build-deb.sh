#!/usr/bin/env bash
# Build a .deb with dpkg-deb (no cargo-deb, Cargo.toml untouched).
# usage: packaging/linux/build-deb.sh VERSION BIN_DIR OUT_DIR [ARCH] [offline]   (ARCH defaults to amd64)
# The offline flavour also carries the default document models; the normal one downloads them
# when asked. Both are the package "prism"; the file name says which.
set -euo pipefail
version=$1; bin=$2; out=$3; arch=${4:-amd64}; flavour=${5:-normal}
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
# Debian versions: a pre-release "0.1.0-rc.1" must sort before "0.1.0", so use "~".
debver=$(printf '%s' "$version" | sed 's/-/~/')
pkg=$(mktemp -d); trap 'rm -rf "$pkg"' EXIT

install -Dm0755 "$bin/prism" "$pkg/usr/bin/prism"
install -Dm0755 "$bin/prism-gui" "$pkg/usr/bin/prism-gui"
if [ "$flavour" = offline ]; then "$root/packaging/models.sh" "$pkg/usr/share/prism"; fi
install -d "$pkg/usr/share/doc/prism"
if [ -f "$root/LICENSE" ]; then lic=$root/LICENSE; else lic=$root/packaging/LICENSE; fi
install -Dm0644 "$lic" "$pkg/usr/share/doc/prism/copyright"

install -d "$pkg/usr/share/applications"
cat > "$pkg/usr/share/applications/prism.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Prism
Comment=Plan and run coding work with Claude
Exec=/usr/bin/prism-gui
Terminal=false
Categories=Development;
DESKTOP
chmod 0644 "$pkg/usr/share/applications/prism.desktop"

size=$(du -sk "$pkg/usr" | cut -f1)
install -d "$pkg/DEBIAN"
cat > "$pkg/DEBIAN/control" <<CONTROL
Package: prism
Version: $debver
Section: devel
Priority: optional
Architecture: $arch
Maintainer: speck0413 <70929009+speck0413@users.noreply.github.com>
Installed-Size: $size
Depends: libc6 (>= 2.35), libgcc-s1
Recommends: libgl1, libxkbcommon0, libwayland-client0, libx11-6, tmux
Description: Plan and run coding work with Claude (CLI, TUI and desktop app)
 prism is the command line and terminal UI; prism-gui is the desktop app.
CONTROL

chmod -R u+rwX,go+rX,go-w "$pkg"
mkdir -p "$out"
suffix=""; if [ "$flavour" = offline ]; then suffix=-offline; fi
file="$out/prism_${debver}_${arch}${suffix}.deb"
dpkg-deb --root-owner-group --build "$pkg" "$file"
echo "wrote $file"
