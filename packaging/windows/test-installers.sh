#!/usr/bin/env bash
# Check both variants against the shared installer contract, then compile them
# when NSIS is available. No installer or uninstaller runs on the build host.
set -euo pipefail
cd "$(dirname "$0")"
require() {
    grep -Fq "$1" "${2:-common.nsh}" || {
        echo "Missing in ${2:-common.nsh}: $1" >&2
        exit 1
    }
}
for mode in user all; do
    require '!include "common.nsh"' "prism-$mode.nsi"
done
require '!define MUI_ICON "prism.ico"'
require '!define MUI_UNICON "prism.ico"'
require 'run_prism: Run Prism' messages.md
require '"run_prism: " MUI_FINISHPAGE_RUN_TEXT'
require '!define MUI_FINISHPAGE_RUN_FUNCTION RunPrism'
require 'CreateShortCut "$SMPROGRAMS\prism\prism.lnk" "$INSTDIR\prism-gui.exe" "" "$INSTDIR\prism-gui.exe" 0'
if ! command -v makensis >/dev/null; then
    echo "NSIS not installed. Skipped compilation." >&2
    exit 0
fi
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
cp path.ps1 ../LICENSE "$stage/"
touch "$stage"/prism{,-gui}.exe
for mode in user all; do
    makensis -V2 "-DSTAGE=$stage" "-DOUTFILE=$stage/$mode.exe" "prism-$mode.nsi"
    test -s "$stage/$mode.exe"
done
