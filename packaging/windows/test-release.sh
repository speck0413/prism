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

# objdump prints the numeric resource IDs 3 (RT_ICON) and 14 (RT_GROUP_ICON).
for exe in prism.exe prism-gui.exe; do
    resources=$(objdump -p "$dir/$exe" | sed -n '/The .rsrc Resource Directory section/,$p')
    for id in 000003 00000e; do
        if ! grep -Eq "Entry: ID: 0x0*${id}," <<< "$resources"; then
            echo "$exe is missing icon resource type $id" >&2
            exit 1
        fi
    done
done
