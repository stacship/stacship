#!/usr/bin/env bash
# What jobs, changes and live updates depend on. Takes about 70 seconds for everything.
# Needs scripts/dev-db.sh start and `cargo build --release -p app --example change_proof`.
# Usage: scripts/prove-changes.sh [crash|cost|live|streams|jobs]...
#   crash    writers are killed at each point between a change and its job, and at random. Every change must have exactly
#            one job afterwards, and an undone one none.
#   cost     how much longer a write takes that starts a job or is watched, and one that doesn't.
#   live     200 people watch one table while others change it.
#   streams  the server's memory with 1,000 open streams.
#   jobs     jobs a second, and a quiet project next to one with 100,000 waiting jobs.
set -euo pipefail
cd "$(dirname "$0")/.."
bin=${PROOF:-target/release/examples/change_proof}
server=${STACSHIP_DB_SERVER:-postgres://postgres@127.0.0.1:54318}
port=${PORT:-8018}
name="stacship_prove_changes_$$"
export DATABASE_URL="$server/$name" APP_BASE_PATH="$PWD/app" LOG_LEVEL=error APP_URL="http://127.0.0.1:$port"
APP_KEY="base64:$(openssl rand -base64 32)"
export APP_KEY
ulimit -n 8192
reference= web= other=
clean_up() {
  for process in $web $other; do kill "$process" 2>/dev/null || true; done
  [ -z "$reference" ] || $bin proof:remove >/dev/null 2>&1 || echo "couldn't remove $reference" >&2
  psql "$server/postgres" -qc "DROP DATABASE IF EXISTS $name WITH (FORCE)" 2>/dev/null
}
trap clean_up EXIT
fail() { echo "FAILED: $1" >&2; exit 1; }
query() { psql "$DATABASE_URL" -Atqc "$1"; }
inside() { psql "$server/$reference" -Atqc "$1"; }
serve() {
  $bin serve --port "$port" >/dev/null 2>&1 & web=$!
  for _ in $(seq 50); do curl -sf -o /dev/null "$APP_URL/up" && return; sleep 0.1; done
  fail "the server didn't start"
}
stop() { kill "$web"; wait "$web" 2>/dev/null || true; web=; }
memory() { ps -o rss= -p "$web" | awk '{ printf "%.0f MB", $1 / 1024 }'; }

psql "$server/postgres" -qc "CREATE DATABASE $name"
$bin migrate --force >/dev/null 2>&1 || fail "the migrations"
reference=$($bin proof:setup)

# After a crash and what the timer does then.
check() {
  notes=$($bin proof:recover)
  changes=$(inside "SELECT count(*) FROM photos")
  jobs=$(query "SELECT count(*) FROM proof_jobs")
  # The same rows, and not only as many. A doubled one would differ, too...
  [ "$(inside "SELECT md5(coalesce(string_agg(id::text, ',' ORDER BY id), '')) FROM photos")" = \
    "$(query "SELECT md5(coalesce(string_agg(input::jsonb ->> 'id', ',' ORDER BY (input::jsonb ->> 'id')::uuid), '')) FROM proof_jobs")" ] \
    || fail "$1: $changes changes, but $jobs jobs"
  [ "$(inside "SELECT count(*) FROM photos WHERE body = 'undone'")" = 0 ] || fail "$1: an undone change is there"
  [ "$(inside "SELECT count(*) FROM proof_work.outbox")" = 0 ] || fail "$1: lines are left in the outbox"
  [ "$(query "SELECT count(*) FROM proof_notes")" = 0 ] || fail "$1: notes are left"
  echo "killed $1: $changes changes, $jobs jobs, $notes notes were left behind"
}

crash() {
  for place in change note commit jobs lines; do
    if (CRASH_AT=$place $bin proof:write --writers 10 --count 50) >/dev/null 2>&1; then fail "it didn't crash at $place"; fi
    check "at $place"
  done
  # Nothing is killed, but a timer looks at every note while its change is still being made...
  $bin proof:write --writers 10 --count 500 --timer || fail "writing next to the timer"
  check "never, next to a fast timer"
  ONLY_TIMER=1 $bin proof:write --writers 10 --count 500 --timer || fail "writing with the timer alone"
  check "never, with the timer alone"
  most=0
  for _ in $(seq 15); do
    $bin proof:write --writers 10 --count 100000 --timer >/dev/null 2>&1 & writer=$!
    sleep "0.$((RANDOM % 5 + 3))$((RANDOM % 10))"
    kill -9 "$writer"; wait "$writer" 2>/dev/null || true
    line=$(check "at random"); left=$(echo "$line" | sed 's/.*jobs, \([0-9]*\) notes.*/\1/')
    if [ "$left" -gt "$most" ]; then most=$left; fi
  done
  echo "15 times $line, at most $most in one"
}

cost() { $bin proof:cost; }

live() {
  serve; echo "server: $(memory)"
  $bin proof:watch "$APP_URL" --people 200 --messages 60
  echo "server after that: $(memory)"
  stop
}

streams() {
  serve; echo "server: $(memory)"
  $bin proof:watch "$APP_URL" --people 1000 --messages 60 & other=$!
  most=0
  while kill -0 "$other" 2>/dev/null; do
    now=$(ps -o rss= -p "$web"); if [ "$now" -gt "$most" ]; then most=$now; fi
    sleep 0.1
  done
  wait "$other" || fail "watching"; other=
  echo "server at most: $((most / 1024)) MB"; stop
}

jobs() {
  serve
  query "TRUNCATE proof_jobs, proof_attempts"
  query "INSERT INTO proof_jobs (project_id, name) SELECT 1 + n % 3, 'short' FROM generate_series(1, 20000) n"
  # Two workers, which must never take the same job...
  $bin proof:deliver "$APP_URL" --seconds 30 & other=$!
  $bin proof:deliver "$APP_URL" --seconds 30
  wait "$other"; other=
  [ "$(query "SELECT count(*) FROM proof_jobs j JOIN proof_attempts a ON a.job_id = j.id WHERE status = 'succeeded' AND attempts = 1")" = 20000 ] || fail "not every job was done once"
  # Project 1 has far more jobs than it can do, and five more wait for slow servers: more than there are slots. Project 3
  # has as many jobs for later as it may, all more urgent.
  query "TRUNCATE proof_jobs, proof_attempts"
  query "INSERT INTO proof_jobs (project_id, name, input) SELECT 1, 'busy', '50' FROM generate_series(1, 100000)"
  query "INSERT INTO proof_jobs (project_id, name, input) SELECT 4 + n % 5, 'slow', '3000' FROM generate_series(1, 1000) n"
  query "INSERT INTO proof_jobs (project_id, name, run_at, priority)
    SELECT 3, 'later', now() + interval '1 day', 9 FROM generate_series(1, 10000); ANALYZE proof_jobs"
  $bin proof:deliver "$APP_URL" --seconds 14 & other=$!
  sleep 2
  for _ in $(seq 40); do query "INSERT INTO proof_jobs (project_id, name) VALUES (2, 'quiet')"; sleep 0.25; done
  wait "$other"; other=
  query "SELECT 'a quiet project next to them: ' || count(started_at) || ' of ' || count(*) || ' jobs started, after ' || round(percentile_cont(0.5) WITHIN GROUP (ORDER BY wait)) || ' ms, at most ' || round(max(wait)) || ' ms'
    FROM (SELECT started_at, extract(epoch FROM started_at - created_at) * 1000 AS wait FROM proof_jobs WHERE project_id = 2) w"
  query "SELECT 'started of each project: ' || string_agg(project_id || ': ' || started, ', ' ORDER BY project_id) FROM (SELECT project_id, count(started_at) AS started FROM proof_jobs GROUP BY project_id) p"
  [ "$(query "SELECT count(*) FROM proof_jobs WHERE attempts > 1")" = 0 ] || fail "a job was delivered twice"
  stop
}

[ $# -gt 0 ] || set -- crash cost live streams jobs
for part in "$@"; do echo "== $part"; $part; done
