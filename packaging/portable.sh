#!/usr/bin/env bash
# Portable .tar.gz of both binaries and the OCR models (Linux and macOS).
# usage: packaging/portable.sh VERSION BIN_DIR OUT_FILE
set -euo pipefail
version=$1; bin=$2; out=$3
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/.." && pwd)
name=$(basename "$out" .tar.gz)
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/$name"
install -m 0755 "$bin/prism" "$bin/prism-gui" "$tmp/$name/"
if [ -f "$root/LICENSE" ]; then cp "$root/LICENSE" "$tmp/$name/LICENSE"; else cp "$here/LICENSE" "$tmp/$name/LICENSE"; fi
"$here/ocr-models.sh" "$tmp/$name"
# Linux archives carry the per-user installer so the extracted folder can install itself.
if [ -f "$here/linux/install-user.sh" ] && [ "$(uname -s)" = Linux ]; then
  install -m 0755 "$here/linux/install-user.sh" "$tmp/$name/install-user.sh"
fi
mkdir -p "$(dirname "$out")"
tar -C "$tmp" -czf "$out" "$name"
echo "wrote $out"
