#!/usr/bin/env bash
# Portable .tar.gz of both binaries (Linux and macOS). The offline flavour also carries the
# default document models (packaging/models.sh); the normal one downloads them when asked.
# usage: packaging/portable.sh VERSION BIN_DIR OUT_FILE [offline]
set -euo pipefail
version=$1; bin=$2; out=$3; flavour=${4:-normal}
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
name=$(basename "$out" .tar.gz)
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/$name"
install -m 0755 "$bin/prism" "$bin/prism-gui" "$tmp/$name/"
if [ -f "$root/LICENSE" ]; then cp "$root/LICENSE" "$tmp/$name/LICENSE"; else cp "$here/LICENSE" "$tmp/$name/LICENSE"; fi
if [ "$flavour" = offline ]; then "$here/models.sh" "$tmp/$name"; fi
# Linux archives carry the per-user installer so the extracted folder can install itself.
if [ -f "$here/linux/install-user.sh" ] && [ "$(uname -s)" = Linux ]; then
  install -m 0755 "$here/linux/install-user.sh" "$tmp/$name/install-user.sh"
fi
mkdir -p "$(dirname "$out")"
tar -C "$tmp" -czf "$out" "$name"
echo "wrote $out"
