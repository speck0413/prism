#!/usr/bin/env bash
# Check the actual PE headers on the build host. Usage: test-release.sh <release folder>
set -euo pipefail
dir=${1:?give the folder with the two Windows executables}
subsystem() {
    local actual
    actual=$(objdump -p "$dir/$1" | awk '$1 == "Subsystem" { print $2 }')
    if [[ "$actual" != "$2" ]]; then
        echo "$1 has subsystem $actual, expected $2 ($3)" >&2
        exit 1
    fi
}
subsystem prism.exe 00000003 console
subsystem prism-gui.exe 00000002 GUI
