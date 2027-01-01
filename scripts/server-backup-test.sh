#!/usr/bin/env bash
# Try deploy/backup on a real Ubuntu machine: save a server, go on writing, destroy it, bring it back, and compare. Runs
# on this Mac and uses the Linux machine `stacship` of Lima, which it starts and stops. Its own Postgres there is
# emptied. Needs scripts/dev-storage.sh start. Takes about 2 minutes, because the log is sent
# once a minute.
set -euo pipefail
cd "$(dirname "$0")/.."
machine=${MACHINE:-stacship}
scripts/dev-storage.sh status >/dev/null || { echo "Run scripts/dev-storage.sh start first." >&2; exit 1; }
eval "$(scripts/dev-storage.sh env)"
was=$(limactl list "$machine" --format '{{.Status}}')
clean_up() { [ "$was" = Running ] || limactl stop "$machine" >/dev/null 2>&1 || true; }
trap clean_up EXIT
[ "$was" = Running ] || limactl start --tty=false "$machine" >/dev/null 2>&1
tar -cf - deploy/backup scripts/server-backup-test-inside.sh | limactl shell --workdir / "$machine" sh -c 'rm -rf /tmp/backup-test && mkdir /tmp/backup-test && tar -xf - -C /tmp/backup-test 2>/dev/null'
port=${AWS_ENDPOINT##*:}
# The keys only work for this Mac's own storage. They go in through the input, so no list of processes shows them.
printf 'STORAGE=http://host.lima.internal:%s\nBUCKET=%s\nKEY=%s\nSECRET=%s\n' "$port" "$AWS_BUCKET" "$AWS_ACCESS_KEY_ID" "$AWS_SECRET_ACCESS_KEY" |
  limactl shell --workdir / "$machine" sudo bash /tmp/backup-test/scripts/server-backup-test-inside.sh
