#!/usr/bin/env bash
# Exercise both verdicts without a VM or network connection.
set -euo pipefail
vm=$(mktemp -d)
trap 'rm -rf "$vm"' EXIT
export PATH="$vm:$PATH"
printf '#!/bin/sh\nexit 0\n' > "$vm/scp"
printf '#!/bin/sh\nprintf "Cargo.toml\\000"\n' > "$vm/git"
cat > "$vm/ssh.sh" <<'FAKE'
#!/bin/sh
case "$1" in
  *workspaces.json*) echo 3; exit ;;
  *"query user"*) echo "console Active"; exit ;;
  *"cargo test"*) result=$ELEVATED ;;
  *prism-smoke-desk.ps1*) result=$DESKTOP ;;
  *) exit 0 ;;
esac
case "$result" in
  missing) exit 0 ;;
  error) exit 1 ;;
  failed) echo 'test result: FAILED. 0 passed; 1 failed' ;;
  passed) echo 'test result: ok. 1 passed; 0 failed' ;;
esac
FAKE
chmod +x "$vm"/{git,scp,ssh.sh}
run() {
  local status=0
  ELEVATED=$1 DESKTOP=$2 bash scripts/vm-sandbox-smoke.sh "$vm" > "$vm/log" || status=$?
  grep -q 'real project list after: 3' "$vm/log"
  if [[ $status != "$3" ]]; then
    echo "unexpected status $status for $1 / $2"
    exit 1
  fi
}
run passed passed 0
run failed passed 1
run passed failed 1
run missing passed 1
run passed error 1
