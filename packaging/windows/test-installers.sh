#!/usr/bin/env bash
# Check both variants against the shared installer contract, then compile them
# when NSIS is available. No installer or uninstaller runs on the build host.
set -euo pipefail
cd "$(dirname "$0")"
require() {
    grep -Fq -- "$1" "${2:-common.nsh}" || {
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
# Both modes must stop before removing the tool that can restore the labels.
require 'MB_RETRYCANCEL|MB_ICONEXCLAMATION'
require '/SD IDCANCEL IDRETRY'
require 'sandbox --undo --all-workspaces'
require 'MB_YESNO|MB_DEFBUTTON2'
require '/SD IDNO IDNO'
require '-Action data -Local "$LOCALAPPDATA" -Roaming "$APPDATA"'
require 'SetErrorLevel'
require 'Abort'
require 'IfErrors failed'
require 'IfErrors install_failed'
require 'StrCmp $0 0 0 install_failed'
require 'ReadRegStr $0 ${UNINST_ROOT} "${UNINST_KEY}" "InstallLocation"'
require 'RequestExecutionLevel user' prism-all.nsi
require 'SetRegView 64' prism-all.nsi
require '-Verb RunAs' manage.ps1
# The Start-menu Uninstall shortcut has an icon, and the elevated uninstaller has a proper name.
require 'Uninstall prism.lnk" "$INSTDIR\uninstall.exe" "" "$INSTDIR\uninstall.exe" 0'
require "'Prism uninstaller.exe'" manage.ps1
require "'prism', 'prism-gui'" manage.ps1
require 'sandbox-labels.json' manage.ps1
require 'ReparsePoint' manage.ps1
if grep -iE 'RMDir[[:space:]]+/r' common.nsh; then
    echo "Never recursively remove an arbitrary install or project folder." >&2
    exit 1
fi
if ! command -v makensis >/dev/null; then
    echo "NSIS not installed. Skipped compilation." >&2
    exit 0
fi
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
cp path.ps1 ../LICENSE "$stage/"
touch "$stage"/prism{,-gui}.exe
mkdir -p "$stage/models/ppocr" "$stage/models/heron" "$stage/models/tableformer/fast"
touch "$stage"/models/ppocr/PP-OCRv6_{det,rec}_small.onnx "$stage/models/heron/model.safetensors" \
    "$stage/models/tableformer/fast/tableformer_fast.safetensors"
for flavour in normal offline; do
  for mode in user all; do
    log="$stage/$mode-$flavour.log"
    define=""; if [ "$flavour" = offline ]; then define=-DOFFLINE; fi
    makensis -V4 $define "-DSTAGE=$stage" "-DOUTFILE=$stage/$mode.exe" "prism-$mode.nsi" >"$log" || { cat "$log"; exit 1; }
    test -s "$stage/$mode.exe"
    # Check what NSIS actually emitted, after expanding macros for this mode.
    awk -v mode="$mode" '
        /^Call "un.RequireClosed"/ { check = NR }
        /ExecToLog .*sandbox --undo --all-workspaces/ { undo = NR }
        /ExecToLog .* -Action elevate-remove/ { elevate = NR }
        /ExecToLog .* -Action profiles/ { profiles = NR }
        /ExecToLog .* -Action remove/ { path = NR }
        /^Delete: .*prism-gui.exe"/ { gui = NR }
        /^Delete: .*prism.exe"/ { cli = NR }
        /^Delete:/ { deletes++ }
        /^IfErrors \?failed:/ { checked++ }
        /^DeleteRegKey:/ { reg = NR }
        /ExecToLog .* -Action data/ { data = NR }
        END {
            if (mode == "all" && !(undo < elevate && elevate < profiles && profiles < path)) exit 1
            if (mode == "user" && (elevate || profiles)) exit 1
            exit !(check && check < undo && undo < path && path < gui && gui < cli &&
                   cli < reg && reg < data && deletes >= 7 && checked > deletes)
        }
    ' "$log" || { echo "Unsafe uninstall sequence in $mode" >&2; exit 1; }
    # Only the offline installers carry the models; both remove them on uninstall.
    carried=$(grep -cE '^File: "(PP-OCRv6_(det|rec)_small\.onnx|model\.safetensors|tableformer_fast\.safetensors)"' "$log" || true)
    want=0; if [ "$flavour" = offline ]; then want=4; fi
    [ "$carried" = "$want" ] || { echo "$mode $flavour installer carries $carried model files, want $want" >&2; exit 1; }
    removed=$(grep -cE '^Delete: .*\\models\\' "$log" || true)
    [ "$removed" = 4 ] || { echo "$mode $flavour uninstaller removes $removed model files, want 4" >&2; exit 1; }
  done
done
