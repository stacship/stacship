#!/bin/sh
# Kill a worker in the middle of its work, start another, and check that the work finishes correctly.
# Usage: scripts/crash-test.sh [agent|project|upgrade|prompt|write|busy|files|agent-files|jobs|schedules|webhooks|changes|live|backups|restores], or several at once.
# All of them without an argument.
# Takes about 90 seconds: a run's lease lasts 60.
#   agent    killed during an agent's second step. The first must not run again.
#   project  killed while a project's database is being created. Then the project is deleted again.
#   upgrade  killed while a project without users gets its tables for users. All of them or none must be there, and the
#            next try must work.
#   prompt   killed while a model answers, after it used three tools. Finished turns and tools must not run again,
#            and someone watching from another process must see it all.
#   write    killed while one agent's row is being saved, and right after another one's was. Each must be there once.
#   files    the server is killed after a file was sent, and again right after it was saved. It must be there once, with
#            its space counted. Needs scripts/dev-storage.sh start.
#   agent-files  a worker is killed right after an agent saved a file. The step runs again, and the file must be there
#            once, with its space counted once. Needs scripts/dev-storage.sh start.
#   jobs     a worker is killed while a server does ten jobs. Each must be done in the end, by two new workers that
#            together keep to the limits. Before that, one key sent 20 times at once must give one job.
#   schedules  1,000 schedules are due at once, five times, and two workers share them. One is killed in the middle, twice.
#            Each time must start exactly one job.
#   webhooks  a service sends 200 events, each ten times and 20 at once. The server is killed twice in between, and the
#            service sends again whatever got no answer. Each event must have exactly one job, and forged ones none.
#   changes  ten writers change rows that start a job each, some of them many at once, and some changes are undone. The
#            server is killed six times and the worker twice. Every change must have exactly one job, and undone ones none.
#   live     eight writers add, change, hide and delete rows while people watch them at two servers. The one that writes
#            is killed five times and the worker twice. In the end everyone must have exactly the rows that they may see,
#            and nobody may ever have heard of a row that was always hidden.
#   backups  a copy of a project's database is killed while it reads, and a restore while it fills the new database.
#            Nothing may happen to the project, and the next try must work. Needs scripts/dev-storage.sh start.
#   restores a restore is killed when the project is stopped, just before the new database takes its place. In the end
#            every row must be the one of the copy, and what was there before must be a copy, too. Then that is undone.
#            Needs scripts/dev-storage.sh start.
#   busy     nothing is killed: one project starts many runs, and another project's run must not wait for them.
set -eu
cd "$(dirname "$0")/.."
if [ $# -eq 0 ]; then
  running= short= failed=0
  for scenario in agent project prompt write busy agent-files jobs; do "$0" $scenario & running="$running $!"; done
  for scenario in upgrade files schedules webhooks backups restores; do "$0" $scenario & short="$short $!"; done
  # The others use so many connections that Postgres has none left with everything at once.
  for process in $short; do wait "$process" || failed=1; done
  for scenario in changes live; do "$0" $scenario & running="$running $!"; done
  for process in $running; do wait "$process" || failed=1; done
  exit $failed
elif [ $# -gt 1 ]; then
  running= failed=0
  for scenario in "$@"; do "$0" "$scenario" & running="$running $!"; done
  for process in $running; do wait "$process" || failed=1; done
  exit $failed
fi

scenario=$1
server=${STACSHIP_DB_SERVER:-postgres://postgres@127.0.0.1:54318}
name="stacship_crash_test_$(echo "$scenario" | tr - _)"
export DATABASE_URL="$server/$name" APP_BASE_PATH="$PWD/app" LOG_LEVEL=warn
# Only for this run's database, which is dropped at the end.
APP_KEY="base64:$(openssl rand -base64 32)"
export APP_KEY
# It breaks the server, and not a plan.
export LIMIT_REQUESTS=1000000 LIMIT_RUNS=5 LIMIT_CONNECTIONS=4 LIMIT_DATABASE_TIME=1000000 LIMIT_WRITTEN_MB=1000000 LIMIT_OUTSIDE_REQUESTS=1000000 PROJECT_LONG_STATEMENTS=1000
export PROOF_AGENT="$PWD/examples/proof-agent/target/wasm32-unknown-unknown/release/proof_agent.wasm"
bin=${PROOF_WORKER:-target/debug/examples/proof_worker}
worker=
server_process=
watcher=
watched=
reference=
called=
second=
say() { echo "[$scenario] $1"; }
query() { psql "$DATABASE_URL" -Atc "$1"; }
clean_up() {
  psql "$server/postgres" -Atqc "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name LIKE '$name-%'" >/dev/null 2>&1 || true
  for process in $worker $second $server_process $watcher $called; do kill "$process" 2>/dev/null || true; done
  [ -z "$watched" ] || rm -f "$watched"
  if [ -n "$reference" ]; then
    psql "$server/postgres" -qc "DROP DATABASE IF EXISTS $reference WITH (FORCE)" -c "DROP DATABASE IF EXISTS ${reference}_new WITH (FORCE)" -c "DROP DATABASE IF EXISTS ${reference}_old WITH (FORCE)" -c "DROP ROLE IF EXISTS ${reference}_login, ${reference}_sql, ${reference}_auth, ${reference}_owner, ${reference}_anon, ${reference}_authenticated, ${reference}_service" 2>/dev/null
  fi
  psql "$server/postgres" -qc "DROP DATABASE IF EXISTS $name WITH (FORCE)" -c "DROP ROLE IF EXISTS ${name}_backup" 2>/dev/null
}
trap clean_up EXIT
fail() { say "FAILED: $1"; [ -z "${GITHUB_ACTIONS:-}" ] || echo "::error::$scenario: $1"; query "SELECT run_id, name, status, tries FROM workflow_steps"; query "SELECT workflow, status, error FROM workflow_runs"; exit 1; }
wait_for() { # seconds, query that returns t
  tries=$(($1 * 5))
  until [ "$(query "$2")" = t ]; do
    tries=$((tries - 1)); [ $tries -gt 0 ] || fail "waited for: $2"
    sleep 0.2
  done
}
# Holds a lock until let_go. A fixed time would be too short on a busy computer.
hold() { # name, address of a database, SQL
  PGAPPNAME="$name-$1" psql "$2" -qAt -c "BEGIN; $3; SELECT pg_sleep(120); ROLLBACK" >/dev/null 2>&1 &
  wait_for 10 "SELECT count(*) = 1 FROM pg_stat_activity WHERE application_name = '$name-$1' AND wait_event = 'PgSleep'"
}
let_go() {
  query "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name = '$name-$1'" >/dev/null
  wait_for 10 "SELECT count(*) = 0 FROM pg_stat_activity WHERE application_name = '$name-$1'"
}
start_worker() { $bin queue:work --queue=default,agents,runs --concurrency="${1:-2}" & worker=$!; }
crash() { kill -9 "$worker"; wait "$worker" 2>/dev/null || true; say "killed the worker $1"; }
recover() { # query that returns t once the run finished
  started=$(date +%s)
  start_worker
  wait_for 150 "$1"
  say "run finished $(($(date +%s) - started)) s after the crash"
}

psql "$server/postgres" -qc "DROP DATABASE IF EXISTS $name WITH (FORCE)" -c "CREATE DATABASE $name"
$bin migrate --force >/dev/null 2>&1 || fail "the migrations"

case "$scenario" in
  agent)
    query "CREATE TABLE effects (id serial, step_key text, name text, moment text, at timestamptz DEFAULT now())" >/dev/null
    run=$($bin proof:start proof '{"mode":"steps"}')
    start_worker
    wait_for 15 "SELECT count(*) = 1 FROM effects WHERE name = 'two' AND moment = 'start'"
    crash "during step two"
    recover "SELECT status = 'completed' FROM workflow_runs WHERE id = '$run'"

    result=$(query "SELECT string_agg(name || starts, ',' ORDER BY name) FROM (SELECT name, count(*) FILTER (WHERE moment = 'start') AS starts FROM effects GROUP BY name) e")
    [ "$result" = "one1,three1,two2" ] || fail "$result"
    say "PASSED: step one ran once, step two was retried, step three ran once"
    ;;
  project)
    # Closing the control database needs the table that is locked below, so do it first.
    query "REVOKE CONNECT ON DATABASE $name FROM PUBLIC" >/dev/null
    reference=$($bin proof:project)
    # Nobody can create a database while this holds, which stops the worker exactly there.
    hold first "$server/postgres" "LOCK TABLE pg_database IN SHARE MODE"
    start_worker
    wait_for 20 "SELECT count(*) = 1 FROM pg_stat_activity WHERE query LIKE 'CREATE DATABASE \"$reference\"%' AND wait_event_type = 'Lock'"
    crash "while it was creating the database"
    let_go first
    recover "SELECT status = 'ready' FROM projects WHERE reference = '$reference'"

    roles=$(query "SELECT tries FROM workflow_steps WHERE name = 'create roles'")
    [ "$roles" = 1 ] || fail "the roles were made $roles times"
    [ "$(query "SELECT count(*) FROM pg_roles WHERE rolname LIKE '${reference}\_%'")" = 7 ] || fail "roles are missing"

    $bin proof:project "$reference"
    wait_for 20 "SELECT count(*) = 0 FROM projects"
    left=$(query "SELECT (SELECT count(*) FROM pg_database WHERE datname = '$reference') + (SELECT count(*) FROM pg_roles WHERE rolname LIKE '${reference}\_%')")
    [ "$left" = 0 ] || fail "deleting the project left $left things behind"
    say "PASSED: the project was set up without repeating finished steps, and deleting it left nothing behind"
    ;;
  upgrade)
    reference=$($bin proof:project)
    start_worker
    wait_for 20 "SELECT status = 'ready' FROM projects WHERE reference = '$reference'"
    kill "$worker"; wait "$worker" 2>/dev/null || true
    # As projects were before they had users.
    inside="$server/$reference"
    psql "$inside" -v ON_ERROR_STOP=1 -qc "SET event_triggers = off" -c "DROP SCHEMA storage CASCADE" \
      -c "DROP TABLE auth.identities, auth.web_sign_ins, auth.codes, auth.sessions, auth.users" \
      -c "DROP FUNCTION auth.uid(), auth.user_role(), auth.session_role(uuid, uuid), auth.delete_user(uuid), auth.outside_role(uuid)" \
      -c "DROP OWNED BY ${reference}_auth" -c "DROP ROLE ${reference}_auth" -c "CREATE TABLE kept AS SELECT 1 AS id" || fail "making it old"
    query "UPDATE projects SET schema_version = 1" >/dev/null
    query "DELETE FROM signing_keys" >/dev/null
    # Another transaction holds the function's name, which stops the upgrade in the middle of its changes.
    hold first "$inside" "CREATE FUNCTION auth.uid() RETURNS uuid LANGUAGE sql AS 'SELECT null::uuid'"
    $bin projects:upgrade >/dev/null 2>&1 & worker=$!
    wait_for 20 "SELECT count(*) = 1 FROM pg_stat_activity WHERE datname = '$reference' AND wait_event_type = 'Lock'"
    crash "while it was changing the database"
    let_go first
    wait_for 5 "SELECT count(*) = 0 FROM pg_stat_activity WHERE datname = '$reference'"
    # Postgres finishes what it was sent, although nobody waits for it. So all of it is there, but StacShip doesn't know.
    [ "$(psql "$inside" -Atc "SELECT num_nulls(to_regclass('auth.users'), to_regclass('auth.sessions'), to_regprocedure('auth.uid()'), to_regprocedure('auth.session_role(uuid, uuid)')) IN (0, 4)")" = t ] || fail "half of the changes stayed"
    [ "$(query "SELECT schema_version = 1 AND NOT EXISTS (SELECT FROM signing_keys) FROM projects")" = t ] || fail "it says that it was upgraded"

    $bin projects:upgrade >/dev/null 2>&1 || fail "the second try"
    [ "$(query "SELECT schema_version > 1 AND (SELECT count(*) = 1 FROM signing_keys) FROM projects")" = t ] || fail "the upgrade isn't recorded"
    [ "$(psql "$inside" -Atc "SELECT to_regclass('auth.sessions') IS NOT NULL AND id = 1 FROM kept")" = t ] || fail "the tables after the upgrade"
    say "PASSED: the interrupted upgrade left nothing half done, and the next one worked"
    ;;
  backups|restores)
    scripts/dev-storage.sh status >/dev/null || fail "run scripts/dev-storage.sh start first"
    storage=$(scripts/dev-storage.sh env)
    export $storage AWS_PREFIX="crash-test-$scenario"
    reference=$($bin proof:project)
    start_worker
    wait_for 20 "SELECT status = 'ready' FROM projects WHERE reference = '$reference'"
    # A constraint that takes some seconds to check gives time to kill the restore while it fills the database.
    inside="$server/$reference"
    psql "$inside" -v ON_ERROR_STOP=1 -qc "SET ROLE ${reference}_owner" -c "CREATE TABLE rows AS SELECT n AS id, md5(n::text) AS body FROM generate_series(1, 50000) n" \
      -c "CREATE FUNCTION is_slow(int) RETURNS boolean LANGUAGE plpgsql AS 'BEGIN PERFORM pg_sleep(0.03); RETURN true; END'" \
      -c "CREATE TABLE slow (id int CHECK (public.is_slow(id)))" -c "INSERT INTO slow SELECT generate_series(1, 100)" || fail "filling the project"
    sums() { psql "$inside" -Atc "SELECT count(*) || ' ' || sum(hashtext(body)) FROM rows" -c "SELECT count(*) FROM slow"; }
    before=$(sums)

    if [ "$scenario" = backups ]; then
      # Another transaction holds the table, so the copy waits exactly there.
      hold first "$inside" "LOCK TABLE rows"
      $bin backups:run >/dev/null 2>&1 & second=$!
      wait_for 20 "SELECT count(*) = 1 FROM pg_stat_activity WHERE datname = '$reference' AND usename LIKE '%\_backup' AND wait_event_type = 'Lock'"
      kill -9 "$second"; wait "$second" 2>/dev/null || true
      say "killed a copy while it was reading"
      [ "$(query "SELECT backup_checked_at IS NULL AND NOT EXISTS (SELECT FROM project_backups) FROM projects")" = t ] || fail "it says that there is a copy"
      let_go first
    fi
    $bin backups:run >/dev/null 2>&1 || fail "the copy"
    [ "$(query "SELECT count(*) FROM project_backups")" = 1 ] || fail "there is no copy"
    psql "$inside" -qc "DELETE FROM rows WHERE id % 2 = 0" -c "INSERT INTO rows VALUES (0, 'later')"
    changed=$(sums)
    $bin proof:restore "$reference" >/dev/null || fail "starting the restore"
    if [ "$scenario" = backups ]; then
      wait_for 20 "SELECT count(*) > 0 FROM pg_stat_activity WHERE datname = '${reference}_new' AND wait_event = 'PgSleep'"
      crash "while it filled the new database"
      [ "$(query "SELECT status = 'ready' FROM projects")" = t ] || fail "the project stopped"
      [ "$(sums)" = "$changed" ] || fail "the project changed"
    else
      # Someone always holds the table, so the copy of what's there now has to wait.
      (while true; do psql "$inside" -qAt -c "BEGIN; LOCK TABLE rows; SELECT pg_sleep(1)" >/dev/null 2>&1 || true; done) & watcher=$!
      wait_for 30 "SELECT status = 'restoring' FROM projects"
      crash "when the project was stopped"
      kill "$watcher" 2>/dev/null || true; wait "$watcher" 2>/dev/null || true; watcher=
    fi
    recover "SELECT status = 'done' FROM project_restores"
    [ "$(sums)" = "$before" ] || fail "the restored rows: $(sums) instead of $before"
    [ "$(query "SELECT status = 'ready' FROM projects")" = t ] || fail "the project doesn't go on"
    [ "$(query "SELECT string_agg(why, ',' ORDER BY id) FROM project_backups")" = daily,before_restore ] || fail "the copies"
    [ "$(query "SELECT count(*) FROM pg_database WHERE starts_with(datname, '$reference')")" = 1 ] || fail "a database was left behind"

    # What was there just before is a copy as well.
    $bin proof:restore "$reference" >/dev/null || fail "starting to undo it"
    wait_for 60 "SELECT count(*) = 2 AND bool_and(status = 'done') FROM project_restores"
    [ "$(sums)" = "$changed" ] || fail "undoing it: $(sums) instead of $changed"
    $bin proof:project "$reference"
    wait_for 20 "SELECT count(*) = 0 FROM projects"
    [ "$(query "SELECT count(*) FROM project_backups")" = 0 ] || fail "deleting the project left its copies"
    say "PASSED: the restore finished after the crash with every row, was undone, and nothing was left behind"
    ;;
  prompt)
    query "CREATE TABLE effects (id serial, step_key text, name text, moment text, at timestamptz DEFAULT now())" >/dev/null
    query "CREATE TABLE model_calls (id serial, turn int8, has_format bool)" >/dev/null
    port=${PORT:-8018}
    export APP_URL="http://127.0.0.1:$port"
    # The model is this script's own server, so the project's key is not a real one.
    export STACSHIP_ANTHROPIC_URL="$APP_URL/api/proof"
    $bin serve --port "$port" >/dev/null 2>&1 & server_process=$!
    tries=50
    until curl -sf -o /dev/null "$APP_URL/up"; do tries=$((tries - 1)); [ $tries -gt 0 ] || fail "the server"; sleep 0.2; done

    run=$($bin proof:start price_finder '{"dishes":["soup","pasta","cake"]}')
    watched=$(mktemp)
    curl -sN "$APP_URL/api/proof/runs/$run/events" >"$watched" & watcher=$!
    start_worker
    wait_for 20 "SELECT count(*) > 0 FROM run_events WHERE kind = 'text'"
    tries=50
    until grep -q '^event: text' "$watched"; do tries=$((tries - 1)); [ $tries -gt 0 ] || fail "the text didn't reach the watcher while the model was answering"; sleep 0.05; done
    crash "while the model was answering"
    recover "SELECT status = 'completed' FROM workflow_runs WHERE id = '$run'"

    calls=$(query "SELECT string_agg(turn || 'x' || times, ',' ORDER BY turn) FROM (SELECT turn, count(*) AS times FROM model_calls GROUP BY turn) c")
    [ "$calls" = "0x1,1x1,2x1,3x2" ] || fail "calls to the model: $calls"
    [ "$(query "SELECT bool_and(has_format) FROM model_calls")" = t ] || fail "the model wasn't told the format"
    effects=$(query "SELECT string_agg(name, ',' ORDER BY id) FROM effects WHERE moment = 'start'")
    [ "$effects" = "soup,pasta,cake" ] || fail "the tools ran: $effects"
    [ "$(query "SELECT output FROM workflow_runs")" = '{"total":24}' ] || fail "the output"
    # Each finished turn has 10 tokens in and 5 out.
    usage=$(query "SELECT model, turns, input_tokens, output_tokens, cost, unpriced_turns FROM usage_days")
    [ "$usage" = "claude-haiku-5-5|4|40|20|14000|0" ] || fail "the usage: $usage"
    wait $watcher || fail "the watcher was cut off"
    watcher=
    grep -q '"try":2' "$watched" || fail "the watcher didn't see the second try"
    grep -q '"status":"completed"' "$watched" || fail "the watcher didn't see the end"
    say "PASSED: only the interrupted turn was asked again, no tool ran twice, each finished turn was counted once, and the watcher saw both tries"
    ;;
  write)
    query "CREATE TABLE effects (id serial, step_key text, name text, moment text, at timestamptz DEFAULT now())" >/dev/null
    reference=$($bin proof:project)
    start_worker
    wait_for 20 "SELECT status = 'ready' FROM projects WHERE reference = '$reference'"
    # One at a time, and the second row takes a while to save.
    psql "$server/$reference" -qc "SET ROLE ${reference}_owner" -c "CREATE TABLE notes (id bigint GENERATED ALWAYS AS IDENTITY, body text)" \
      -c "CREATE FUNCTION slow() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN PERFORM pg_advisory_xact_lock(1); IF (SELECT count(*) FROM notes) = 1 THEN PERFORM pg_sleep(2); END IF; RETURN new; END'" \
      -c "CREATE TRIGGER slow BEFORE INSERT ON notes FOR EACH ROW EXECUTE FUNCTION slow()" || fail "the table"
    # Started together, because on a busy computer the first would otherwise be done before the second begins.
    $bin proof:start proof '{"mode":"write"}' --times 2 >/dev/null
    wait_for 15 "SELECT count(*) = 1 FROM effects WHERE moment = 'start'"
    wait_for 5 "SELECT count(*) = 1 FROM pg_stat_activity WHERE datname = '$reference' AND wait_event = 'PgSleep'"
    crash "while one row was being saved, and after another one was"
    recover "SELECT count(*) = 2 FROM workflow_runs WHERE workflow = 'agents.run' AND status = 'completed'"

    starts=$(query "SELECT string_agg(n::text, ',') FROM (SELECT count(*) AS n FROM run_events WHERE kind = 'step_started' GROUP BY run_id) s")
    [ "$starts" = "2,2" ] || fail "the steps started $starts times, not twice each"
    rows=$(psql "$server/$reference" -Atc "SELECT count(*) FROM notes")
    [ "$rows" = 2 ] || fail "there are $rows rows, not 2"
    say "PASSED: both steps ran again, and each row was saved once"
    ;;
  busy)
    query "CREATE TABLE effects (id serial, step_key text, name text, moment text, at timestamptz DEFAULT now())" >/dev/null
    $bin proof:start proof '{"mode":"steps"}' --project 1 --times 20 >/dev/null
    quiet=$($bin proof:start proof '{"mode":"steps"}' --project 2)
    start_worker 12
    wait_for 60 "SELECT count(*) = 21 FROM workflow_runs WHERE status = 'completed'"

    # Step two takes 4 seconds. At each start, count how many of the busy project's are running.
    most=$(query "WITH two AS (SELECT e.step_key, min(at) FILTER (WHERE moment = 'start') AS start, max(at) FILTER (WHERE moment = 'end') AS stop FROM effects e WHERE name = 'two' AND step_key NOT LIKE '$quiet%' GROUP BY 1) SELECT max((SELECT count(*) FROM two b WHERE b.start <= a.start AND b.stop > a.start)) FROM two a")
    [ "$most" = 5 ] || fail "the busy project had $most active runs, not 5"
    took=$(query "SELECT round(extract(epoch FROM max(at) - (SELECT min(at) FROM effects))::numeric, 1) FROM effects WHERE step_key LIKE '$quiet%'")
    # In the order they were started, all 20 would be done before it. Seconds say little on a busy computer.
    before=$(query "SELECT count(*) FROM (SELECT max(at) AS done FROM effects WHERE name = 'three' AND moment = 'end' AND step_key NOT LIKE '$quiet%' GROUP BY step_key) r WHERE done < (SELECT max(at) FROM effects WHERE step_key LIKE '$quiet%')")
    [ "$before" -le 10 ] || fail "$before runs of the busy project were done before the other project's, after $took s"
    say "PASSED: the busy project never had more than 5 active runs, and the other project's run was done after $took s, as number $((before + 1)) of 21"
    ;;
  files)
    scripts/dev-storage.sh status >/dev/null || fail "run scripts/dev-storage.sh start first"
    storage=$(scripts/dev-storage.sh env)
    export $storage AWS_PREFIX=crash-test
    port=${FILES_PORT:-8019}
    export APP_URL="http://127.0.0.1:$port"
    serve() {
      $bin serve --port "$port" >/dev/null 2>&1 & server_process=$!
      tries=50
      until curl -sf -o /dev/null "$APP_URL/up"; do tries=$((tries - 1)); [ $tries -gt 0 ] || fail "the server"; sleep 0.2; done
    }
    crash_server() { kill -9 "$server_process"; wait "$server_process" 2>/dev/null || true; server_process=; say "killed the server $1"; }
    out=$(mktemp); watched=$out
    api() { # expected status, method, path, body
      status=$(curl -s -o "$out" -w '%{http_code}' -X "$2" "$APP_URL/api/v1$3" -H "apikey: $key" -H 'Content-Type: application/json' -d "$4")
      [ "$status" = "$1" ] || { cat "$out"; fail "$2 $3 got $status instead of $1"; }
    }
    field() { python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))[sys.argv[2]])' "$out" "$1"; }
    start_upload() { # path
      api 201 POST /storage/photos '{"path":"'$1'","size":5,"type":"image/png"}'
      upload=$(field id)
      curl -sf -X PUT -H 'Content-Type: image/png' -d "$1" "$(field url)" || fail "sending the file"
    }

    reference=$($bin proof:project)
    start_worker
    wait_for 20 "SELECT status = 'ready' FROM projects WHERE reference = '$reference'"
    # A key only for this run's database.
    key="stacship_secret_$(openssl rand -hex 24)"
    query "UPDATE projects SET buckets = '{\"photos\": {}}'" >/dev/null
    query "INSERT INTO api_keys (project_id, name, kind, hash, ending, scopes, created_at) SELECT id, 'Test', 'secret', '$(printf %s "$key" | openssl dgst -sha256 -r | cut -d' ' -f1)', 'test', '[\"storage:read\", \"storage:write\"]', now() FROM projects" >/dev/null

    serve
    start_upload a.png
    crash_server "after the file was sent, before that was reported"
    serve
    api 404 GET /storage/photos/a.png ''
    api 200 POST "/uploads/$upload" ''
    api 200 GET /storage/photos/a.png ''

    # First the file can't be saved, and then our own database can't be told. That stops the server between the two.
    start_upload b.png
    inside="$server/$reference"
    hold first "$inside" "LOCK TABLE storage.files IN SHARE MODE"
    curl -s -o /dev/null -X POST "$APP_URL/api/v1/uploads/$upload" -H "apikey: $key" & report=$!
    wait_for 20 "SELECT count(*) = 1 FROM pg_stat_activity WHERE datname = '$reference' AND wait_event_type = 'Lock'"
    hold second "$DATABASE_URL" "SELECT id FROM stored_files WHERE id = '$upload' FOR UPDATE"
    let_go first
    wait_for 20 "SELECT count(*) = 1 FROM pg_stat_activity WHERE datname = '$name' AND wait_event_type = 'Lock'"
    [ "$(psql "$inside" -Atc "SELECT count(*) FROM storage.files")" = 2 ] || fail "the file wasn't saved before the crash"
    crash_server "after the file was saved, before our own database knew"
    wait $report || true
    let_go second
    [ "$(query "SELECT check_after IS NOT NULL FROM stored_files WHERE id = '$upload'")" = t ] || fail "our own database knew already"
    serve
    api 200 GET /storage/photos/b.png ''
    # Nobody reports this one again, and it's not mistaken for an upload that was given up. The third one is.
    start_upload c.png
    query "UPDATE stored_files SET check_after = now() - interval '1 day' WHERE check_after IS NOT NULL" >/dev/null
    $bin storage:clean >/dev/null 2>&1 || fail "the clean-up"
    api 200 GET /storage/photos/b.png ''
    [ "$(curl -s "$(field url)")" = b.png ] || fail "the file has another content"
    api 404 POST "/uploads/$upload" ''
    left=$(query "SELECT (SELECT bytes FROM storage_totals) || ' ' || count(*) || ' ' || count(check_after) FROM stored_files")
    [ "$left" = "10 2 0" ] || fail "it counts: $left"
    $bin proof:project "$reference"
    wait_for 20 "SELECT count(*) = 0 FROM projects"
    [ "$(query "SELECT count(*) FROM stored_files")" = 0 ] || fail "files stayed after the project was deleted"
    say "PASSED: both files are there once after the crashes, and the upload that nobody finished is gone"
    ;;
  agent-files)
    scripts/dev-storage.sh status >/dev/null || fail "run scripts/dev-storage.sh start first"
    storage=$(scripts/dev-storage.sh env)
    export $storage AWS_PREFIX=crash-test-agent
    query "CREATE TABLE effects (id serial, step_key text, name text, moment text, at timestamptz DEFAULT now())" >/dev/null
    reference=$($bin proof:project)
    start_worker
    wait_for 20 "SELECT status = 'ready' FROM projects WHERE reference = '$reference'"
    query "UPDATE projects SET buckets = '{\"notes\": {}}'" >/dev/null
    run=$($bin proof:start librarian '{"task":"slow_write","path":"a.txt","text":"once"}')
    # The step goes on for a while after the file was saved.
    wait_for 15 "SELECT count(*) = 1 FROM effects WHERE moment = 'start'"
    before=$(psql "$server/$reference" -Atc "SELECT version, updated_at FROM storage.files")
    [ -n "$before" ] || fail "the file wasn't saved before the crash"
    crash "after an agent saved a file, before its step was done"
    recover "SELECT status = 'completed' FROM workflow_runs WHERE id = '$run'"

    [ "$(query "SELECT count(*) FROM run_events WHERE kind = 'step_started' AND run_id = '$run'")" = 2 ] || fail "the step didn't run twice"
    [ "$(psql "$server/$reference" -Atc "SELECT version, updated_at FROM storage.files")" = "$before" ] || fail "the file was saved again"
    left=$(query "SELECT (SELECT bytes FROM storage_totals) || ' ' || count(*) || ' ' || count(check_after) FROM stored_files")
    [ "$left" = "4 1 0" ] || fail "it counts: $left"
    $bin proof:project "$reference"
    wait_for 20 "SELECT count(*) = 0 FROM projects"
    say "PASSED: the step ran again, and the file was saved and counted once"
    ;;
  jobs)
    port=${JOBS_PORT:-8022} call_port=${CALL_PORT:-8023}
    export APP_URL="http://127.0.0.1:$port" STACSHIP_LOCAL_JOB_URLS=true
    # The customer's server. It says what it was asked, and how much at once.
    python3 -c '
import json, os, signal, sys, threading, time
from collections import Counter
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
lock, calls, now, most = threading.Lock(), Counter(), Counter(), Counter()
class Server(BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200); self.end_headers()
        self.wfile.write(" ".join(str(n) for n in (len(calls), sum(calls.values()), most["few"], most["all"])).encode())
    def do_POST(self):
        job = json.loads(self.rfile.read(int(self.headers["content-length"])))
        with lock:
            calls[job["id"]] += 1
            for kind in (job["name"], "all"):
                now[kind] += 1; most[kind] = max(most[kind], now[kind])
        time.sleep(job["input"])
        with lock:
            for kind in (job["name"], "all"): now[kind] -= 1
        try: self.send_response(204); self.end_headers()
        except OSError: pass
    def log_message(self, *_): pass
signal.signal(signal.SIGTERM, lambda *_: os._exit(0))
# Otherwise it sometimes turns one of 20 connections away, and that job starts again 10 seconds later.
ThreadingHTTPServer.request_queue_size = 128
ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), Server).serve_forever()
' "$call_port" 2>/dev/null & called=$!
    $bin serve --port "$port" >/dev/null 2>&1 & server_process=$!
    tries=50
    until curl -sf -o /dev/null "$APP_URL/up"; do tries=$((tries - 1)); [ $tries -gt 0 ] || fail "the server"; sleep 0.2; done
    reference=$($bin proof:project)
    start_worker
    wait_for 20 "SELECT status = 'ready' FROM projects WHERE reference = '$reference'"
    kill "$worker"; wait "$worker" 2>/dev/null || true
    # A key only for this run's database.
    key="stacship_secret_$(openssl rand -hex 24)"
    call="http://127.0.0.1:$call_port"
    query "UPDATE projects SET job_settings = '{\"slow\": {\"url\": \"$call\", \"timeout\": \"3s\"}, \"few\": {\"url\": \"$call\", \"at_once\": 3}, \"quick\": {\"url\": \"$call\"}}'" >/dev/null
    query "INSERT INTO api_keys (project_id, name, kind, hash, ending, scopes, created_at) SELECT id, 'Test', 'secret', '$(printf %s "$key" | openssl dgst -sha256 -r | cut -d' ' -f1)', 'test', '[\"jobs:write\"]', now() FROM projects" >/dev/null

    requests=
    for _ in $(seq 20); do
      curl -s -o /dev/null "$APP_URL/api/v1/jobs" -H "apikey: $key" -H 'Idempotency-Key: same' -H 'Content-Type: application/json' -d '{"name":"slow","input":2}' & requests="$requests $!"
    done
    for request in $requests; do wait "$request"; done
    [ "$(query "SELECT count(*) FROM project_jobs")" = 1 ] || fail "one key gave $(query "SELECT count(*) FROM project_jobs") jobs"
    more() { # name, seconds that each takes, how many
      query "INSERT INTO project_jobs (id, project_id, name, input, caller, source, source_name, status, priority, due, run_at, created_at) SELECT gen_random_uuid(), project_id, '$1', '$2', caller, source, source_name, 'queued', 0, true, run_at, created_at FROM (SELECT * FROM project_jobs LIMIT 1) j, generate_series(1, $3)" >/dev/null
    }
    more slow 2 19
    start_worker
    wait_for 5 "SELECT count(*) = 10 FROM project_jobs WHERE status = 'running'"
    sleep 0.5
    crash "while a server was doing 10 jobs"
    # Usually all 10 are interrupted after they reached the server. But some can be on their way, or done in just that moment.
    sleep 0.3
    cut=$(query "SELECT count(*) FROM project_jobs WHERE status = 'running'")
    twice=$(curl -s "$call" | cut -d' ' -f2)
    twice=$((twice - $(query "SELECT count(*) FROM project_jobs WHERE status = 'succeeded'")))
    [ "$cut" -gt 0 ] || fail "no job was interrupted"
    more few 0.2 20
    $bin queue:work --queue=default & second=$!
    recover "SELECT bool_and(status = 'succeeded') FROM project_jobs"

    # Each job was done, and only those that nobody could report were done again.
    # A busy computer doesn't always get to the 3 that are allowed.
    case "$(curl -s "$call")" in "40 $((40 + twice)) "[23]" 10") ;; *) fail "jobs, calls, most at once of 'few' and of all: $(curl -s "$call")" ;; esac
    outcomes=$(query "SELECT string_agg(outcome || n, ',' ORDER BY outcome) FROM (SELECT outcome, count(*) AS n FROM job_attempts GROUP BY 1) a")
    [ "$outcomes" = "lease_expired$cut,succeeded40" ] || fail "$outcomes"
    more quick 0 1000
    wait_for 30 "SELECT count(*) = 0 FROM project_jobs WHERE status <> 'succeeded'"
    took=$(query "SELECT round(extract(epoch FROM max(a.finished_at) - min(started_at))::numeric, 1) FROM job_attempts a JOIN project_jobs j ON j.id = job_id WHERE name = 'quick'")
    case "$(curl -s "$call")" in "1040 $((1040 + twice)) "[23]" 10") ;; *) fail "after the short jobs: $(curl -s "$call")" ;; esac
    say "PASSED: 40 jobs were done, $cut of them were interrupted and $twice asked for twice, never more than 10 at once. 1,000 short jobs took $took s"
    ;;
  schedules)
    reference=$($bin proof:project)
    start_worker
    wait_for 20 "SELECT status = 'ready' FROM projects WHERE reference = '$reference'"
    # Nobody does these jobs, so they can be counted. The next real time is months away.
    query "UPDATE projects SET job_settings = '{\"count\": {}}'" >/dev/null
    query "INSERT INTO project_schedules (project_id, name, cron, timezone, starts, input) SELECT id, 's' || n, '0 0 1 6 *', 'Europe/Berlin', 'count', '{}' FROM projects, generate_series(1, 1000) n" >/dev/null
    $bin queue:work --queue=default & second=$!
    sleep 1
    for round in 1 2 3 4 5; do
      query "UPDATE project_schedules SET next_at = timestamp '2026-01-01' + interval '1 day' * $round, last_job_id = NULL" >/dev/null
      began=$(perl -MTime::HiRes=time -e 'print time')
      case $round in
        2|4)
          tries=200
          until [ "$(query "SELECT count(*) FILTER (WHERE last_job_id IS NOT NULL) BETWEEN 50 AND 900 FROM project_schedules")" = t ]; do tries=$((tries - 1)); [ $tries -gt 0 ] || fail "no moment to kill it in"; done
          crash "with $(query "SELECT count(last_job_id) FROM project_schedules") of 1000 started"
          start_worker ;;
      esac
      tries=600
      until [ "$(query "SELECT count(last_job_id) = 1000 FROM project_schedules")" = t ]; do tries=$((tries - 1)); [ $tries -gt 0 ] || fail "round $round"; sleep 0.05; done
      say "round $round took $(perl -MTime::HiRes=time -e 'printf "%.1f", time - $ARGV[0]' "$began") s"
    done
    [ "$(query "SELECT count(*) || ' ' || count(DISTINCT (source_name, input)) FROM project_jobs WHERE status = 'queued'")" = "5000 5000" ] || fail "$(query "SELECT count(*) || ' jobs, ' || count(DISTINCT (source_name, input)) || ' times' FROM project_jobs")"
    [ "$(query "SELECT count(*) FROM project_schedules WHERE next_at < now() OR last_error IS NOT NULL")" = 0 ] || fail "a schedule has no next time"
    say "PASSED: 1,000 schedules were due five times, and each time started exactly one job"
    ;;
  webhooks)
    port=${WEBHOOKS_PORT:-8024}
    export APP_URL="http://127.0.0.1:$port"
    serve() {
      $bin serve --port "$port" >/dev/null 2>&1 & server_process=$!
      tries=50
      until curl -sf -o /dev/null "$APP_URL/up"; do tries=$((tries - 1)); [ $tries -gt 0 ] || fail "the server"; sleep 0.2; done
    }
    reference=$($bin proof:project)
    start_worker
    wait_for 20 "SELECT status = 'ready' FROM projects WHERE reference = '$reference'"
    # Only for this run's database. Nobody does these jobs, so they can be counted.
    signs="whsec_$(openssl rand -hex 24)"
    $bin proof:webhook-secret "$reference" "$signs"
    query "UPDATE projects SET job_settings = '{\"count\": {}}'" >/dev/null
    query "INSERT INTO project_webhooks (project_id, name, settings) SELECT id, 'stripe', '{\"verify\": \"stripe\", \"secret\": \"WEBHOOK\", \"starts\": \"count\"}' FROM projects" >/dev/null
    serve
    out=$(mktemp); watched=$out
    python3 -c '
import collections, concurrent.futures, hashlib, hmac, http.client, json, random, sys, time
port, reference, secret = int(sys.argv[1]), sys.argv[2], sys.argv[3].encode()
times, silent, answers = [], collections.Counter(), collections.defaultdict(set)
def once(event, key):
    body = json.dumps({"id": event, "type": "invoice.paid", "text": "x" * 3000})
    at = str(int(time.time()))
    signature = hmac.new(key, f"{at}.{body}".encode(), hashlib.sha256).hexdigest()
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=20)
    began = time.time()
    connection.request("POST", f"/hooks/{reference}/stripe", body, {"Stripe-Signature": f"t={at},v1={signature}", "Content-Type": "application/json"})
    answer = connection.getresponse()
    text = answer.read()
    connection.close()
    return answer.status, text, time.time() - began
def send(event):
    for _ in range(200):
        try:
            status, text, took = once(event, secret)
        except (OSError, http.client.HTTPException):
            silent[event] += 1
            time.sleep(0.1)
            continue
        assert status == 200, (status, text)
        times.append(took)
        answers[event].add(json.loads(text)["job"])
        return
    raise SystemExit("no answer")
events = [f"evt_{n}" for n in range(200)]
all = [event for start in range(0, 200, 20) for event in random.sample(events[start:start + 20] * 10, 200)]
with concurrent.futures.ThreadPoolExecutor(20) as pool:
    list(pool.map(send, all))
assert all and len(answers) == 200 and {len(jobs) for jobs in answers.values()} == {1}, "an event has several jobs"
assert {once(f"forged_{n}", b"another secret")[0] for n in range(20)} == {401}
times.sort()
print(f"{sum(silent.values())} requests got no answer. Of the others, 95% took under {times[int(len(times) * .95)] * 1000:.0f} ms with 20 at once")
' "$port" "$reference" "$signs" >"$out" & called=$!
    for round in 1 2; do
      wait_for 20 "SELECT count(*) >= $round * 60 FROM project_jobs"
      kill -9 "$server_process"; wait "$server_process" 2>/dev/null || true; server_process=
      say "killed the server with $(query "SELECT count(*) FROM project_jobs") of 200 events saved"
      serve
    done
    wait "$called" || { cat "$out"; fail "the service"; }
    called=
    found=$(query "SELECT count(*) || ' ' || count(DISTINCT input::json ->> 'id') || ' ' || count(*) FILTER (WHERE input LIKE '%forged%') FROM project_jobs")
    [ "$found" = "200 200 0" ] || fail "jobs, events and forged ones: $found"
    say "$(cat "$out")"
    [ "$(query "SELECT count(*) FROM pg_stat_activity WHERE datname = '$reference'")" = 0 ] || fail "the project's database was opened"
    say "PASSED: 200 events came ten times each, and each has exactly one job"
    ;;
  changes)
    port=${CHANGES_PORT:-8025}
    export APP_URL="http://127.0.0.1:$port"
    serve() {
      $bin serve --port "$port" >/dev/null 2>&1 & server_process=$!
      tries=50
      until curl -sf -o /dev/null "$APP_URL/up"; do tries=$((tries - 1)); [ $tries -gt 0 ] || fail "the server"; sleep 0.2; done
    }
    reference=$($bin proof:project)
    start_worker
    wait_for 20 "SELECT status = 'ready' FROM projects WHERE reference = '$reference'"
    inside() { psql "$server/$reference" -v ON_ERROR_STOP=1 -Atqc "$1"; }
    # As a deploy makes it. Nobody does these jobs, so they can be counted.
    inside "SET ROLE ${reference}_owner; CREATE TABLE notes (id uuid PRIMARY KEY, body text);
      CREATE TRIGGER stacship_count AFTER INSERT ON notes FOR EACH ROW EXECUTE FUNCTION stacship_work.record('count', 'count', 'id');
      CREATE FUNCTION undo() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN RAISE EXCEPTION ''undone''; END';
      CREATE CONSTRAINT TRIGGER z_undo AFTER INSERT ON notes DEFERRABLE INITIALLY DEFERRED FOR EACH ROW
        WHEN (NEW.body = 'undone') EXECUTE FUNCTION undo();"
    query "UPDATE projects SET job_settings = '{\"count\": {}}', change_settings = '{\"count\": {\"table\": \"notes\", \"on\": [\"insert\"], \"starts\": \"count\"}}'" >/dev/null
    STACSHIP_KEY=$($bin proof:key "$reference")
    export STACSHIP_KEY
    serve
    out=$(mktemp); watched=$out
    python3 -c '
import collections, concurrent.futures, http.client, json, os, random, sys, time, uuid
port, key, until = int(sys.argv[1]), os.environ["STACSHIP_KEY"], time.time() + 14
def write(writer):
    seen, connection = collections.Counter(), None
    while time.time() < until:
        many = 130 if random.random() < 0.01 else 1
        body = "undone" if random.random() < 0.1 else "saved"
        rows = [{"id": str(uuid.uuid4()), "body": body} for _ in range(many)]
        try:
            connection = connection or http.client.HTTPConnection("127.0.0.1", port, timeout=20)
            connection.request("POST", "/api/v1/data/notes", json.dumps(rows), {"apikey": key, "Content-Type": "application/json"})
            answer = connection.getresponse()
            text = answer.read()
        except (OSError, http.client.HTTPException):
            seen["silent"] += 1
            connection = None
            time.sleep(0.05)
            continue
        assert (answer.status == 201) == (body == "saved"), (answer.status, text)
        seen["saved" if body == "saved" else "undone"] += many
        # Nobody does the jobs. With 10,000 waiting, the next ones would have to wait, too. This makes about 6,000.
        time.sleep(0.05)
    return seen
with concurrent.futures.ThreadPoolExecutor(10) as pool:
    seen = sum(pool.map(write, range(10)), collections.Counter())
assert seen["undone"] and seen["silent"], seen
print(seen["silent"], "requests got no answer,", seen["undone"], "rows were undone")
' "$port" >"$out" & called=$!
    most=0
    for round in 1 2 3 4 5 6; do
      sleep "$(awk "BEGIN { srand($$ + $round); print 0.6 + rand() }")"
      kill -9 "$server_process"; wait "$server_process" 2>/dev/null || true; server_process=
      left=$(query "SELECT count(*) FROM change_notes")
      [ "$left" -le "$most" ] || most=$left
      # What was left becomes due now, so that the next worker is killed in the middle of it.
      case $round in 3 | 5) query "UPDATE change_notes SET check_at = '2020-01-01'" >/dev/null; crash "and the server"; start_worker ;; esac
      serve
    done
    wait "$called" || { cat "$out"; fail "the writers"; }
    called=
    wait_for 90 "SELECT count(*) = 0 FROM change_notes"
    rows=$(inside "SELECT count(*) || ' ' || md5(string_agg(id::text, ',' ORDER BY id::text COLLATE \"C\")) FROM notes")
    jobs=$(query "SELECT count(*) || ' ' || md5(string_agg(id, ',' ORDER BY id COLLATE \"C\")) FROM (SELECT input::json -> 'key' ->> 'id' AS id FROM project_jobs) j")
    [ "$rows" = "$jobs" ] || fail "rows: $rows, jobs: $jobs"
    [ "$(inside "SELECT count(*) FROM stacship_work.outbox")" = 0 ] || fail "lines are left"
    say "$(cat "$out"), and at most $most notes were left at once"
    say "PASSED: each of ${rows%% *} new rows has exactly one job"
    ;;
  live)
    port=${LIVE_PORT:-8026} quiet_port=${QUIET_PORT:-8027}
    serve() { # port; sets $served
      APP_URL="http://127.0.0.1:$1" $bin serve --port "$1" >/dev/null 2>&1 & served=$!
      tries=50
      until curl -sf -o /dev/null "http://127.0.0.1:$1/up"; do tries=$((tries - 1)); [ $tries -gt 0 ] || fail "the server"; sleep 0.2; done
    }
    reference=$($bin proof:project)
    start_worker
    wait_for 20 "SELECT status = 'ready' FROM projects WHERE reference = '$reference'"
    inside() { psql "$server/$reference" -v ON_ERROR_STOP=1 -Atqc "$1"; }
    # As a deploy makes it.
    inside "SET ROLE ${reference}_owner; CREATE TABLE notes (id text PRIMARY KEY, version int NOT NULL, hidden boolean NOT NULL);
      CREATE POLICY shown ON notes FOR SELECT USING (NOT hidden);
      CREATE TRIGGER stacship_live_insert AFTER INSERT ON notes REFERENCING NEW TABLE AS new_rows FOR EACH STATEMENT EXECUTE FUNCTION stacship_work.record_live('id');
      CREATE TRIGGER stacship_live_update AFTER UPDATE ON notes REFERENCING OLD TABLE AS old_rows NEW TABLE AS new_rows FOR EACH STATEMENT EXECUTE FUNCTION stacship_work.record_live('id');
      CREATE TRIGGER stacship_live_delete AFTER DELETE ON notes REFERENCING OLD TABLE AS old_rows FOR EACH STATEMENT EXECUTE FUNCTION stacship_work.record_live('id');"
    query "UPDATE projects SET live_settings = '{\"tables\": [\"notes\"]}'" >/dev/null
    STACSHIP_KEY=$($bin proof:key "$reference")
    PUBLIC_KEY=$($bin proof:key "$reference" --public)
    export STACSHIP_KEY PUBLIC_KEY
    serve "$quiet_port"; second=$served
    serve "$port"; server_process=$served
    out=$(mktemp); watched=$out
    python3 -c '
import collections, concurrent.futures, http.client, json, os, random, subprocess, sys, threading, time
port, quiet, database = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3]
secret, public = os.environ["STACSHIP_KEY"], os.environ["PUBLIC_KEY"]
until, count, is_over = time.time() + 13, collections.Counter(), False
def write(writer):
    mine, connection, number = [], None, 0
    while time.time() < until:
        kind = random.random()
        if (kind < 0.5 or not mine) and len(mine) < 60:
            number += 1
            # Some stay hidden forever, and their names say so...
            word = "secret" if random.random() < 0.2 else "note"
            many = 1200 if word == "secret" and random.random() < 0.03 else 1
            rows = [{"id": f"{word}-{writer}-{number}-{n}", "version": 0, "hidden": word == "secret"} for n in range(many)]
            method, path, body = "POST", "/data/notes", rows
            if word == "note": mine.append(rows[0]["id"])
        else:
            note = random.choice(mine)
            method, path = "PATCH", f"/data/notes?id=eq.{note}"
            body = {"version": random.randrange(1, 10**6), "hidden": random.random() < 0.3}
            if kind > 0.8: method, body = "DELETE", None; mine.remove(note)
        try:
            connection = connection or http.client.HTTPConnection("127.0.0.1", port, timeout=20)
            connection.request(method, "/api/v1" + path, body and json.dumps(body), {"apikey": secret, "Content-Type": "application/json"})
            answer = connection.getresponse(); text = answer.read()
        except (OSError, http.client.HTTPException):
            count["silent"] += 1; connection = None; time.sleep(0.05); continue
        assert answer.status in (200, 201), (answer.status, text)
        count["writes"] += 1
        time.sleep(0.02)
class Watcher(threading.Thread):
    def __init__(self, port, key, query):
        super().__init__(daemon=True)
        self.port, self.key, self.query, self.rows, self.heard, self.joins = port, key, query, {}, "", 0
    def run(self):
        while not is_over:
            try:
                connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=30)
                connection.request("POST", "/api/v1/live", json.dumps({"rows": {"all": self.query}}), {"apikey": self.key, "Content-Type": "application/json"})
                answer = connection.getresponse()
                assert answer.status == 200, answer.read()
                self.joins += 1; name = None
                for line in answer:
                    line = line.decode().rstrip("\n")
                    if line.startswith("event: "): name = line[7:]
                    if not line.startswith("data: "): continue
                    if "secret-" in line: self.heard = line
                    data = json.loads(line[6:])
                    if name == "rows":
                        assert not data["has_more"]
                        self.rows = {row["id"]: row["version"] for row in data["rows"]}
                    elif name == "row": self.rows[data["row"]["id"]] = data["row"]["version"]
                    elif name == "gone": self.rows.pop(data["key"]["id"], None)
            except (OSError, http.client.HTTPException): pass
            time.sleep(0.1)
shown = ("notes?limit=1000", "notes?select=id,version&limit=1000&hidden=is.false")
watchers = [Watcher(at, key, query) for at in (port, quiet) for key, query in ((public, shown[0]), (public, shown[0]), (secret, shown[1]))]
for watcher in watchers: watcher.start()
with concurrent.futures.ThreadPoolExecutor(8) as pool: list(pool.map(write, range(8)))
def sql(at, text): return subprocess.run(["psql", at, "-v", "ON_ERROR_STOP=1", "-Atqc", text], capture_output=True, text=True, check=True).stdout.strip()
# Whatever the killed ones left becomes due now, which the worker does.
control = os.environ["DATABASE_URL"]
sql(control, "UPDATE change_notes SET check_at = $$2020-01-01$$")
for _ in range(300):
    if sql(control, "SELECT count(*) FROM change_notes") == "0": break
    time.sleep(0.2)
else: raise SystemExit("notes are left")
time.sleep(2)
truth = json.loads(sql(database, "SELECT coalesce(json_object_agg(id, version), $${}$$) FROM notes WHERE NOT hidden"))
for watcher in watchers:
    wrong = {id for id in truth.keys() | watcher.rows.keys() if truth.get(id) != watcher.rows.get(id)}
    assert not wrong, f"at {watcher.port} {len(wrong)} of {len(truth)} rows are wrong, such as {sorted(wrong)[:3]}"
    assert not watcher.heard, watcher.heard[:300]
    assert watcher.is_alive() and (watcher.joins == 1) == (watcher.port == quiet), (watcher.port, watcher.joins)
assert count["silent"] and len(truth) > 50, (count, len(truth))
hidden = sql(database, "SELECT count(*) FROM notes WHERE hidden")
print(count["writes"], "writes were answered and", count["silent"], "were not.", len(truth), "rows are shown and", hidden, "hidden")
' "$port" "$quiet_port" "$server/$reference" >"$out" & called=$!
    for round in 1 2 3 4 5; do
      sleep "$(awk "BEGIN { srand($$ + $round); print 1.2 + rand() }")"
      kill -9 "$server_process"; wait "$server_process" 2>/dev/null || true; server_process=
      case $round in 2 | 4) query "UPDATE change_notes SET check_at = '2020-01-01'" >/dev/null; crash "and the server"; start_worker ;; esac
      serve "$port"; server_process=$served
    done
    wait "$called" || { cat "$out"; fail "the watchers"; }
    called=
    say "$(cat "$out")"
    say "PASSED: everyone who watched has exactly the rows they may see, and never heard of a hidden one"
    ;;
  *) echo "usage: $0 [agent|project|upgrade|prompt|write|busy|files|agent-files|jobs|schedules|webhooks|changes|live]" >&2; exit 2 ;;
esac
