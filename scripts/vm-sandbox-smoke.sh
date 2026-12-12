#!/usr/bin/env bash
# Run the Windows sandbox smoke suite (crates/prism/tests/winsandbox.rs) in the Windows VM
# (~/vm/win11, see its README): copy this checkout's sources in (no git remote, no token), then
# `cargo test -p prism --test winsandbox -- --ignored --test-threads=1`, once from the ssh session
# and, when someone is signed in at the VM's desktop, once more from that desktop session (a
# normal logon, not the elevated ssh one).
# The suite has two Claude cases: the grants (no sign-in needed) and Claude answering inside the
# sandbox, which prints "skipped: Claude not signed in" and passes unless `claude` is installed
# and signed in inside the VM (only its owner can sign in; this script never does).
# Usage: scripts/vm-sandbox-smoke.sh [VM_DIR]   (default ~/vm/win11; the VM must be running)
set -euo pipefail
VM=${1:-$HOME/vm/win11}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
TMP=${TMPDIR:-/tmp}/prism-vm-smoke.$$
mkdir -p "$TMP"
trap 'rm -rf "$TMP"' EXIT
DEST='C:\Users\builder\wsp\harness'
ssh_vm() {
  (cd "$VM" && ./ssh.sh "$1") 2>&1 | awk '!/post-quantum|store now|be upgraded/'
}

# Keep going through the desktop run and registry check even on failure.
failed=0
suite() {
  local log="$TMP/$1.log"
  if ! ssh_vm "$2" | tee "$log" | tidy; then failed=1; fi
  if ! grep -q 'test result: ok\.' "$log" || grep -q 'test result: FAILED' "$log"; then
    failed=1
  fi
}

# With --nocapture a test's own printing lands after "test NAME ... " and its verdict ("ok") comes
# on a later line, so a match on line starts alone prints the raw output where "ok" belongs. The
# remote filters also keep those verdict lines; this puts the name and the verdict together again.
PATTERN='test .* \.\.\. |panicked|test result|skipped:|a file beside| ok$|FAILED$'
tidy() {
  awk '
    { sub(/\r$/, "") }
    /^test .* \.\.\. / {
      name = $2; rest = $0; sub(/^test [^ ]+ \.\.\. /, "", rest)
      if (rest ~ /^(ok|FAILED|ignored)/) { print "test " name " ... " rest; pending = ""; next }
      if (match(rest, /skipped:.*/)) print substr(rest, RSTART)
      pending = name; next
    }
    pending != "" && /(^| )(ok|FAILED)$/ { v = ($0 ~ /FAILED$/) ? "FAILED" : "ok"; print "test " pending " ... " v; pending = ""; next }
    /panicked|test result|skipped:|a file beside/ { print; next }
    /^(desktop run printed|No one is signed)/ { print; next }
    pending == "" && !/ (ok|FAILED)$/ { print }
  '
}

cd "$ROOT"
git ls-files -co --exclude-standard -z | tar czf "$TMP/src.tgz" --null -T -
(cd "$VM" && scp -q -P 2222 -o UserKnownHostsFile=known_hosts "$TMP/src.tgz" builder@127.0.0.1:C:/Users/builder/prism-src.tgz)
ssh_vm "New-Item -ItemType Directory -Force $DEST | Out-Null; cd $DEST; tar xzf C:\\Users\\builder\\prism-src.tgz; icacls C:\\Users\\builder\\wsp /setowner builder /T /C /Q | Out-Null"

# The smoke runs keep their own Prism state folder (prism-smoke\\state); the owner's real list of
# projects (workspaces.json in %LOCALAPPDATA%\\prism) must be the same size after as before.
COUNT="\$f = Join-Path \$env:LOCALAPPDATA prism\\workspaces.json; if (Test-Path \$f) { @(Select-String -Path \$f -Pattern 'last_opened').Count } else { 0 }"
BEFORE=$(ssh_vm "$COUNT" | tr -d '\r' | tail -1)
echo "== real project list before: $BEFORE"

echo "== smoke suite, ssh session (elevated)"
suite elevated "cd $DEST; cargo test -j4 -p prism --test winsandbox -- --ignored --test-threads=1 --nocapture 2>&1 | Select-String -Pattern '$PATTERN'; exit \$LASTEXITCODE"

echo "== smoke suite, desktop session"
cat > "$TMP/desk.ps1" <<EOF
\$log = 'C:\\Users\\builder\\prism-smoke-desktop.log'
Remove-Item \$log -ErrorAction SilentlyContinue
\$a = New-ScheduledTaskAction -Execute 'cmd.exe' -Argument "/c cd /d $DEST && cargo test -j4 -p prism --test winsandbox -- --ignored --test-threads=1 --nocapture > \$log 2>&1 && echo SMOKE-OK >> \$log & echo SMOKE-END >> \$log"
\$p = New-ScheduledTaskPrincipal -UserId builder -LogonType Interactive
Register-ScheduledTask -TaskName PrismSandboxSmoke -Action \$a -Principal \$p -Force | Out-Null
Start-ScheduledTask PrismSandboxSmoke
for (\$i = 0; \$i -lt 1800; \$i++) { Start-Sleep 2; if ((Test-Path \$log) -and (Select-String -Quiet SMOKE-END \$log)) { break } }
Unregister-ScheduledTask PrismSandboxSmoke -Confirm:\$false
\$hits = @(Select-String -Path \$log -Pattern '$PATTERN' | ForEach-Object { \$_.Line })
if (\$hits.Count -gt 0) { \$hits } else { 'desktop run printed no test lines; the end of its log:'; Get-Content \$log -Tail 30 }
if (!(Select-String -Quiet '^SMOKE-END' \$log) -or !(Select-String -Quiet '^SMOKE-OK' \$log)) { exit 1 }
EOF
USERS=$(ssh_vm "query user 2>&1" || true)
if grep -qi "console.*active" <<<"$USERS"; then
  (cd "$VM" && scp -q -P 2222 -o UserKnownHostsFile=known_hosts "$TMP/desk.ps1" builder@127.0.0.1:C:/Users/builder/prism-smoke-desk.ps1)
  suite desktop "powershell -NoProfile -ExecutionPolicy Bypass -File C:\\Users\\builder\\prism-smoke-desk.ps1"
else
  echo "No one is signed in at the VM's desktop: sign in over VNC (127.0.0.1:5911) and run this again for the desktop-session run."
fi

AFTER=$(ssh_vm "$COUNT" | tr -d '\r' | tail -1)
echo "== real project list after: $AFTER"
if [ "$BEFORE" != "$AFTER" ]; then echo "FAILED: the smoke runs added projects to the real list ($BEFORE -> $AFTER)"; exit 1; fi
exit "$failed"
