#!/usr/bin/env bash
# What limits, backups and many projects on one server depend on. Each part has a Postgres of its own, which it removes.
# Needs `cargo build -p app -p stacship-cli --bins`.
# Usage: scripts/prove-cloud.sh [copy|move|disk|share|many|whole]...
#   copy   a role that only reads copies a project, and it comes back in an empty database without the superuser running
#          any of the customer's SQL. The project has harmful functions, and both must be the same afterwards.
#   move   a project gets another name, on the same server and on another one, with every row, permission and policy.
#   disk   eight connections of one project write as fast as they can, in five ways, while a watchdog looks
#          ten times a second.
#   share  how much slower a project gets while another one computes in SQL without pause, in 1 to 8 connections. Only says
#          something on a machine with as many processors as a server has.
#   many   memory, disk, and how long starting and copying the whole server takes with many projects. PROJECTS=1000 for more.
#   whole  Linux only: the memory of everything a server runs, while 1,000 people watch, agents run, and pgBackRest saves the
#          whole server. Needs pgBackRest, Caddy and the agents of scripts/build-example-agent.sh.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$PWD
programs=${PROGRAMS:-$PWD/target/debug}
bin=${PG_BIN:-/opt/homebrew/opt/postgresql@18/bin}
pg_port=${PG_PROOF_PORT:-54331}
port=${PORT:-8061}
work=$(mktemp -d)
touch "$work/jar"
server="postgres://postgres@127.0.0.1:$pg_port"
web= worker=
stop_all() {
  for process in $web $worker $(jobs -p); do kill "$process" 2>/dev/null || true; done
  web= worker=
  for data in "$work/data" "$work/other"; do
    [ ! -d "$data" ] || "$bin/pg_ctl" -D "$data" -m immediate -w stop >/dev/null 2>&1 || true
  done
}
trap 'stop_all; rm -rf "$work"' EXIT
trap 'exit 1' INT TERM
fail() { echo "FAILED: $1" >&2; [ ! -s "$work/out" ] || tail -30 "$work/out" >&2; exit 1; }
sql() { "$bin/psql" -X -v ON_ERROR_STOP=1 -Atq -d "$1" -c "$2"; }
now() { python3 -c 'import time; print(time.time())'; }
since() { python3 -c "import time; print(f'{time.time() - $1:.2f} s')"; }

postgres() { # with settings such as `work_mem=8MB`
  "$bin/initdb" -D "$work/data" -U postgres --auth=trust --encoding=UTF8 --locale=C >/dev/null
  printf '%s\n' "port=$pg_port" "listen_addresses='127.0.0.1'" "unix_socket_directories=''" "$@" >>"$work/data/postgresql.conf"
  "$bin/pg_ctl" -D "$work/data" -w -l "$work/postgres.log" start >/dev/null || fail "Postgres"
}

# A project made by a real server, as a person with the command line would. Sets $project.
project() {
  APP_KEY="base64:$(openssl rand -base64 32)"
  export APP_KEY DATABASE_URL="$server/stacship" APP_BASE_PATH="$root/app" LOG_LEVEL=error APP_URL="http://localhost:$port"
  export STACSHIP_HOME="$work/home" STACSHIP_URL="$APP_URL"; unset STACSHIP_KEY
  # It measures the server, not a plan.
  export LIMIT_REQUESTS=1000000 LIMIT_WATCHERS=5000 LIMIT_CONNECTIONS=4 LIMIT_RUNS=5 LIMIT_PROJECTS=1000 LIMIT_DATABASE_MB=5000 LIMIT_DATABASE_TIME=1000000 LIMIT_WRITTEN_MB=1000000 LIMIT_OUTSIDE_REQUESTS=1000000 PROJECT_LONG_STATEMENTS=1000
  sql "$server/postgres" "CREATE DATABASE stacship"
  $programs/app migrate --force >"$work/out" 2>&1 || fail "the migrations"
  $programs/app serve --port "$port" >"$work/web" 2>&1 & web=$!
  $programs/app queue:work --queue=default --sleep=1 >"$work/worker" 2>&1 & worker=$!
  for _ in $(seq 50); do curl -sf -o /dev/null "$APP_URL/up" && break; sleep 0.2; done
  code=$({ $programs/stacship login || true; } | sed -n 's/.*code=//p' | head -1)
  page "$APP_URL/register"
  page "$APP_URL/register" -d '{"name":"Test","email":"cloud@example.test","password":"'"$(openssl rand -hex 12)"'"}'
  sql "$server/stacship" "UPDATE users SET email_verified_at = now()"
  page "$APP_URL/cli" -d '{"code":"'"$code"'","approve":true}'
  $programs/stacship login >"$work/out" 2>&1 || fail "the login"
  mkdir -p "$work/app"
  cp -R examples/shared-lists/migrations examples/shared-lists/policies "$work/app"
  sed '/^\[agents/,$d' examples/shared-lists/stacship.toml >"$work/app/stacship.toml"
  (cd "$work/app" && "$programs/stacship" init && "$programs/stacship" deploy \
    && for person in ann ben; do "$programs/stacship" users create $person@example.test --env-file users.env; done
  ) >"$work/out" 2>&1 || fail "the project"
  project=$(sed -n 's/^project = "\(.*\)"/\1/p' "$work/app/stacship.toml")
}
page() { # what a browser does: cookies, and the token against forged requests
  token=$(awk '$6 == "XSRF-TOKEN" { print $7 }' "$work/jar" 2>/dev/null | python3 -c 'import sys, urllib.parse; print(urllib.parse.unquote(sys.stdin.read().strip()))')
  curl -s -o /dev/null -b "$work/jar" -c "$work/jar" -H "X-XSRF-TOKEN: $token" -H 'Content-Type: application/json' "$@"
}

# Who restores what of $work/copy. $ours is what our own SQL made and the customer didn't replace.
cut_list() {
  "$bin/pg_restore" -l "$work/copy" >"$work/list"
  ours=nothing
  ! grep -qE 'FUNCTION stacship start\(text, jsonb\) postgres$' "$work/list" || ours='FUNCTION stacship start\(|SCHEMA - stacship '
  # Each line is `number; class oid KIND schema name owner`, and pg_restore replaces line ends in names.
  grep -E '^[0-9]+; [0-9]+ [0-9]+ TABLE DATA auth ' "$work/list" >"$work/people"
  grep -E '^[0-9]+; [0-9]+ [0-9]+ TABLE DATA storage files ' "$work/list" >"$work/files"
  grep -vE '^;|^[0-9]+; [0-9]+ [0-9]+ (EVENT TRIGGER |ACL pg_catalog |([A-Z ]+ )?(auth|stacship_work) |(ACL|SCHEMA|COMMENT) - (SCHEMA )?(auth|stacship_work|storage) |SCHEMA - public )' "$work/list" |
    grep -vE '^[0-9]+; [0-9]+ [0-9]+ (TABLE|TABLE DATA|DEFAULT|CONSTRAINT|FK CONSTRAINT|INDEX|TRIGGER|ROW SECURITY|FUNCTION|ACL storage FUNCTION|COMMENT) storage ' | grep -vE "^[0-9]+; [0-9]+ [0-9]+ ($ours)" >"$work/theirs"
}

# Brings $work/copy into the new database $new. Customers' objects are only ever made and filled as their owner role.
restore() {
  sql "$server/postgres" "CREATE DATABASE $new OWNER ${project}_owner" || fail "the new database"
  sql "$server/postgres" "REVOKE ALL ON DATABASE $new FROM PUBLIC;
    GRANT CONNECT ON DATABASE $new TO ${project}_login, ${project}_auth"
  "$bin/psql" -X -v ON_ERROR_STOP=1 -q "$server/$new" -f "$work/ours.sql" >"$work/out" 2>&1 || fail "our own schema"
  # Ours would turn on row-level security where the customer turned it off, and refuse a database with another name.
  sql "$server/$new" "ALTER EVENT TRIGGER secure_new_relation DISABLE; ALTER EVENT TRIGGER keep_files DISABLE"
  cut_list
  # What an owner may have changed comes from the copy alone. `stacship.start` is ours, unless they replaced it.
  drop=; [ "$ours" != nothing ] || drop="DROP SCHEMA stacship CASCADE;"
  sql "$login/$new" "SET ROLE ${project}_owner; $drop REVOKE ALL ON SCHEMA public FROM PUBLIC, ${project}_anon, ${project}_authenticated, ${project}_service;
    REVOKE ALL ON storage.files FROM ${project}_anon, ${project}_authenticated, ${project}_service;
    ALTER DEFAULT PRIVILEGES IN SCHEMA public REVOKE ALL ON TABLES FROM ${project}_anon, ${project}_authenticated, ${project}_service;
    ALTER DEFAULT PRIVILEGES IN SCHEMA public REVOKE ALL ON SEQUENCES FROM ${project}_anon, ${project}_authenticated, ${project}_service"
  "$bin/pg_restore" -1 --no-owner -L "$work/people" -d "postgres://${project}_auth@127.0.0.1:$pg_port/$new" "$work/copy" 2>"$work/out" || fail "people"
  "$bin/pg_restore" -1 --no-owner --role="${project}_owner" -L "$work/files" -d "$login/$new" "$work/copy" 2>"$work/out" || fail "files"
  "$bin/pg_restore" -1 --no-owner --role="${project}_owner" -L "$work/theirs" -d "$login/$new" "$work/copy" 2>"$work/out" || fail "the customer's part"
  # Settings of the database aren't in a copy of one database.
  sql "$server/$project" "SELECT format('ALTER DATABASE %I SET %s = %L;', '$new', split_part(s, '=', 1), substr(s, strpos(s, '=') + 1))
    FROM pg_db_role_setting, unnest(setconfig) s WHERE setrole = 0 AND setdatabase = (SELECT oid FROM pg_database WHERE datname = '$project')" >"$work/settings.sql"
  "$bin/psql" -X -v ON_ERROR_STOP=1 -q "$login/$new" -c "SET ROLE ${project}_owner" -f "$work/settings.sql" >"$work/out" 2>&1 || fail "the database's settings"
  sql "$server/$new" "ALTER EVENT TRIGGER secure_new_relation ENABLE; ALTER EVENT TRIGGER keep_files ENABLE"
}

# Everything Postgres can tell about two databases, with every row.
compare() {
  for database in "$1" "$2"; do
    "$bin/pg_dump" --restrict-key=x "$server/$database" >"$work/$database.sql"
  done
  settings="SELECT setconfig FROM pg_db_role_setting s JOIN pg_database d ON d.oid = s.setdatabase WHERE datname ="
  [ "$(sql "$server/postgres" "$settings '$1'")" = "$(sql "$server/postgres" "$settings '$2'")" ] || fail "the settings differ"
  diff "$work/$1.sql" "$work/$2.sql" >"$work/out" || { cp "$work/out" "${KEEP:-/dev/null}"; fail "the databases differ"; }
  echo "both are the same: $(grep -c . "$work/$1.sql") lines"
}

# What a customer's migration could contain, run as their owner role, and some files.
customer() {
  owner="$server/$project?options=-crole%3D${project}_owner"
  login="postgres://${project}_login@127.0.0.1:$pg_port"
  "$bin/psql" -X -v ON_ERROR_STOP=1 -q "$login/$project" -v project="$project" -v anon="${project}_anon" -v authenticated="${project}_authenticated" >"$work/out" 2>&1 <<SQL || fail "the customer's tables"
SET ROLE ${project}_owner;
$(cat scripts/prove-cloud-customer.sql)
SQL
  sql "$login/$project" "SET ROLE ${project}_owner; INSERT INTO storage.files (id, bucket, path, owner, size, type, version)
    SELECT gen_random_uuid(), 'photos', 'a/' || n, (SELECT buyer FROM shop.orders WHERE id = 2), 10, 'image/png', gen_random_uuid() FROM generate_series(1, 50) n;
    UPDATE shop.orders SET photo = (SELECT id FROM storage.files LIMIT 1) WHERE id < 10"
}

copy() {
  postgres
  project
  customer

  if [ -n "${ROWS:-}" ]; then # to see how long a larger project takes
    sql "$login/$project" "SET ROLE ${project}_owner; CREATE TABLE shop.large AS SELECT n AS id, md5(n::text) AS a, md5(random()::text) AS b, now() AS at
      FROM generate_series(1, $ROWS) n; ALTER TABLE shop.large ADD PRIMARY KEY (id); CREATE INDEX ON shop.large (b)"
  fi
  echo "the project has $(sql "$server/postgres" "SELECT pg_size_pretty(pg_database_size('$project'))")"
  # The role that copies. It isn't a superuser and starts every transaction as one that only reads.
  sql "$server/postgres" "CREATE ROLE stacship_backup LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE BYPASSRLS;
    GRANT pg_read_all_data TO stacship_backup; ALTER ROLE stacship_backup SET default_transaction_read_only = on;
    ALTER ROLE stacship_backup SET lo_compat_privileges = on;
    GRANT CONNECT ON DATABASE $project TO stacship_backup"
  backup="postgres://stacship_backup@127.0.0.1:$pg_port/$project"
  started=$(now)
  "$bin/pg_dump" -Fc -Z zstd:3 "$backup" -f "$work/copy" 2>"$work/out" || fail "copying"
  echo "copied in $(since "$started"), $(($(wc -c <"$work/copy") / 1000)) KB"

  # An untouched project shows what our own SQL makes. The real code will run that SQL itself.
  mkdir "$work/untouched" && (cd "$work/untouched" && "$programs/stacship" init) >"$work/out" 2>&1 || fail "the second project"
  untouched=$(sed -n 's/^project = "\(.*\)"/\1/p' "$work/untouched/stacship.toml")
  "$bin/pg_dump" --schema-only "$server/$untouched" | sed "s/$untouched/$project/g" >"$work/ours.sql"
  started=$(now)
  new="${project}_new"
  restore
  echo "restored in $(since "$started")"
  compare "$project" "$new"
  [ "$(sql "$server/postgres" "SELECT count(*) FROM pg_roles WHERE rolname = 'pwned' OR (rolsuper AND rolname <> 'postgres')")" = 0 ] \
    || fail "a customer's function became superuser"
  # The same copy, brought back the usual way, to see that the functions would have done it.
  sql "$server/postgres" "CREATE DATABASE usual"
  "$bin/pg_restore" -d "$server/usual" "$work/copy" >/dev/null 2>&1 || true
  [ "$(sql "$server/postgres" "SELECT count(*) FROM pg_roles WHERE rolname = 'pwned'")" = 1 ] || fail "the attack doesn't work, so this proves nothing"
  echo "a superuser who restores the usual way loses the server, and ours doesn't"
  stop_all
}

# Moves the project into $new, which is a new project with another name, on the same server and on another one. Names of
# roles are only in the definitions, so those are rewritten as text, and rows are never touched. The text goes to Postgres
# as one query and not through psql's files, because a customer's names could contain commands for psql.
move() {
  postgres
  project
  customer
  sql "$login/$project" "SET ROLE ${project}_owner;
    CREATE TABLE public.notes (id int PRIMARY KEY, body text);
    CREATE POLICY \"for people\" ON public.notes TO ${project}_authenticated USING (true);
    GRANT SELECT (id) ON public.notes TO ${project}_anon;
    CREATE FUNCTION public.mine() RETURNS bool LANGUAGE sql AS 'SELECT current_user = ''${project}_authenticated''';
    INSERT INTO public.notes VALUES (1, 'a text about ${project}_owner')"
  mkdir "$work/new" && (cd "$work/new" && "$programs/stacship" init) >"$work/out" 2>&1 || fail "the second project"
  new=$(sed -n 's/^project = "\(.*\)"/\1/p' "$work/new/stacship.toml")
  "$bin/pg_dump" -Fc -Z zstd:3 "$server/$project" -f "$work/copy" 2>"$work/out" || fail "copying"

  # A second server, which has never heard of the project's old name.
  "$bin/initdb" -D "$work/other" -U postgres --auth=trust --encoding=UTF8 --locale=C >/dev/null
  other="postgres://postgres@127.0.0.1:$((pg_port + 1))"
  "$bin/pg_ctl" -D "$work/other" -w -l "$work/other.log" \
    -o "-p $((pg_port + 1)) -c listen_addresses=127.0.0.1 -c unix_socket_directories=" start >/dev/null || fail "the other Postgres"
  { "$bin/pg_dumpall" --roles-only -d "$server/postgres" | grep "$new"; "$bin/pg_dump" --create --schema-only "$server/$new"; } >"$work/start.sql"
  "$bin/psql" -X -v ON_ERROR_STOP=1 -q "$other/postgres" -f "$work/start.sql" >"$work/out" 2>&1 || fail "the project on the other server"

  "$bin/pg_dump" --restrict-key=x "$server/$project" | renamed >"$work/wanted.sql"
  for to in "$server" "$other"; do
    started=$(now)
    move_to "$to"
    echo "moved in $(since "$started")"
    "$bin/pg_dump" --restrict-key=x "$to/$new" >"$work/found.sql"
    diff "$work/wanted.sql" "$work/found.sql" >"$work/out" || { cp "$work/out" "${KEEP:-/dev/null}"; fail "the databases differ"; }
    echo "both are the same but for the name: $(grep -c . "$work/found.sql") lines"
    [ "$(sql "$to/$new" "SELECT body FROM public.notes")" = "a text about ${project}_owner" ] || fail "a row was changed"
    [ "$(sql "$to/$new" "SET ROLE ${new}_authenticated; SELECT public.mine()" | tail -1)" = t ] || fail "a function has the old name"
    [ "$(sql "$to/postgres" "SELECT count(*) FROM pg_roles WHERE rolname = 'pwned' OR (rolsuper AND rolname <> 'postgres')")" = 0 ] \
      || fail "a customer's function became superuser"
  done
  [ "$(sql "$other/postgres" "SELECT count(*) FROM pg_roles WHERE rolname LIKE '$project%'")" = 0 ] || fail "the old name is on the other server"
  stop_all
}

# The new name in everything but rows.
renamed() { sed "/^COPY .* FROM stdin;$/,/^\\\\\\.$/!s/$project/$new/g"; }

move_to() {
  theirs="postgres://${new}_login@${1#*@}/$new"
  sql "$1/$new" "ALTER EVENT TRIGGER secure_new_relation DISABLE; ALTER EVENT TRIGGER keep_files DISABLE"
  roles="${new}_anon, ${new}_authenticated, ${new}_service"
  sql "$theirs" "SET ROLE ${new}_owner; REVOKE ALL ON SCHEMA public FROM PUBLIC, $roles; REVOKE ALL ON storage.files FROM $roles;
    ALTER DEFAULT PRIVILEGES IN SCHEMA public REVOKE ALL ON TABLES FROM $roles;
    ALTER DEFAULT PRIVILEGES IN SCHEMA public REVOKE ALL ON SEQUENCES FROM $roles"
  cut_list
  "$bin/pg_restore" -1 --no-owner -L "$work/people" -d "postgres://${new}_auth@${1#*@}/$new" "$work/copy" 2>"$work/out" || fail "people"
  "$bin/pg_restore" -1 --no-owner --role="${new}_owner" -L "$work/files" -d "$theirs" "$work/copy" 2>"$work/out" || fail "files"
  definitions pre-data
  "$bin/pg_restore" -1 --no-owner --role="${new}_owner" --section=data -L "$work/theirs" -d "$theirs" "$work/copy" 2>"$work/out" || fail "the rows"
  definitions post-data
  sql "$1/$new" "ALTER EVENT TRIGGER secure_new_relation ENABLE; ALTER EVENT TRIGGER keep_files ENABLE"
}

definitions() {
  { echo "SET ROLE ${new}_owner;"
    "$bin/pg_restore" --no-owner --restrict-key=x --section="$1" -L "$work/theirs" -f - "$work/copy" \
      | sed -e '/^\\restrict x$/d' -e '/^\\unrestrict x$/d' -e "s/$project/$new/g"; } >"$work/query"
  "$bin/psql" -X -q -v ON_ERROR_STOP=1 -d "$theirs" -c "$(cat "$work/query")" >"$work/out" 2>&1 || fail "the definitions, $1"
}

limit=500 # MB for one project
size() { sql "$server/postgres" "SELECT pg_database_size('$project') / 1000000"; }

# Stops transactions that write to a project that is over its limit and grew since they were first seen. Reading and deleting don't make it grow. Only looks
# at databases that someone is using, and afterwards gives back the space of rows that were never saved.
watchdog() {
  sql "$server/postgres" "CREATE TABLE allowed AS SELECT $limit AS mb"
  # One connection for all looks, as the worker would have. It ends with the server.
  "$bin/psql" -X -qAt "$server/postgres" 2>"$work/watchdog-errors" <<SQL
CREATE TEMP TABLE seen (xid text PRIMARY KEY, size bigint NOT NULL);
WITH writers AS MATERIALIZED (SELECT pid, datname, backend_xid::text AS xid FROM pg_stat_activity
    WHERE backend_xid IS NOT NULL AND datname LIKE 'p\_%'),
  sizes AS MATERIALIZED (SELECT datname, pg_database_size(datname) AS size FROM (SELECT DISTINCT datname FROM writers) w),
  earlier AS MATERIALIZED (SELECT * FROM seen),
  ended AS (DELETE FROM seen WHERE xid NOT IN (SELECT xid FROM writers)),
  noted AS (INSERT INTO seen SELECT xid, size FROM writers JOIN sizes USING (datname) ON CONFLICT (xid) DO UPDATE SET size = excluded.size)
SELECT s.size / 1000000 || ' MB, stopped ' || count(pg_terminate_backend(w.pid))
FROM writers w JOIN sizes s USING (datname) JOIN earlier e USING (xid)
WHERE s.size > (SELECT mb FROM allowed) * 1000000 AND s.size > e.size + 1000000 GROUP BY s.size
\\watch interval=0.1
SQL
}

attack() { # name, SQL for one connection with $n as its number. Shows the largest size that was ever seen.
  started=$(now)
  pids=
  for n in 1 2 3 4 5 6 7 8; do
    "$bin/psql" -X -q "$login/$project" -c "SET ROLE ${project}_owner; SET statement_timeout = '12s'" -c "$(echo "$2" | sed "s/\$n/$n/g")" >/dev/null 2>&1 &
    pids="$pids $!"
  done
  most=0 over=
  while kill -0 $pids 2>/dev/null; do
    is=$(size); [ "$is" -le "$most" ] || most=$is
    [ "$is" -lt 6000 ] || [ -n "$over" ] || { over=1; sql "$server/postgres" "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = '$project'" >/dev/null; echo "$1: NOT STOPPED at $is MB"; }
    sleep 0.05
  done 2>/dev/null
  wait $pids 2>/dev/null || true
  echo "$1: $most MB at most, after $(since "$started"). $(size) MB are left, and WAL has $(sql "$server/postgres" "SELECT sum(size)::bigint / 1000000 FROM pg_ls_waldir()") MB"
}

disk() {
  postgres max_wal_size=1GB
  project
  login="postgres://${project}_login@127.0.0.1:$pg_port"
  make="SET client_min_messages = error; SET ROLE ${project}_owner; DROP SCHEMA IF EXISTS attack CASCADE; CREATE SCHEMA attack"
  sql "$login/$project" "$make"
  watchdog >"$work/watchdog" & worker="$worker $!"
  attack "tables made from a query" 'CREATE TABLE attack.a$n AS SELECT n, repeat(md5(n::text), 30) FROM generate_series(1, 10000) m, generate_series(1, 10000) n'
  sql "$login/$project" "$make"
  attack "the same without WAL" 'CREATE UNLOGGED TABLE attack.a$n AS SELECT n, repeat(md5(n::text), 30) FROM generate_series(1, 10000) m, generate_series(1, 10000) n'
  sql "$login/$project" "$make; $(for n in 1 2 3 4 5 6 7 8; do echo "CREATE TABLE attack.a$n (n int, text text);"; done)"
  attack "rows in tables that exist" 'INSERT INTO attack.a$n SELECT n, repeat(md5(n::text), 30) FROM generate_series(1, 10000) m, generate_series(1, 10000) n'
  sql "$login/$project" "SET ROLE ${project}_owner; $(for n in 1 2 3 4 5 6 7 8; do echo "SELECT count(*) FROM attack.a$n;"; done)" | sort -u | sed 's/^/   reading still works. Rows in each table: /'
  started=$(now)
  sql "$login/$project?options=-crole%3D${project}_owner" "VACUUM" 2>/dev/null
  echo "   $(size) MB after the owner's VACUUM, which took $(since "$started")"
  sql "$login/$project" "SET ROLE ${project}_owner; INSERT INTO attack.a1 SELECT n, repeat(md5(n::text), 30) FROM generate_series(1, 400000) n"
  sql "$server/postgres" "UPDATE allowed SET mb = 100"
  sql "$login/$project" "SET ROLE ${project}_owner; DELETE FROM attack.a1 WHERE n % 2 = 0" 
  echo "   deleting half of $(size) MB still works with 100 MB allowed"
  sql "$server/postgres" "UPDATE allowed SET mb = $limit"
  sql "$login/$project" "$make"
  attack "temporary tables" 'CREATE TEMP TABLE a$n AS SELECT n, repeat(md5(n::text), 30) FROM generate_series(1, 10000) m, generate_series(1, 10000) n'
  sort "$work/watchdog-errors" | uniq -c | head -5

  # Sorting writes files that don't count as the database's size.
  sql "$server/postgres" "ALTER ROLE ${project}_login SET temp_file_limit = '100MB'"
  sort='SELECT n FROM generate_series(1, 100000000) n ORDER BY md5(n::text) LIMIT 1 OFFSET 99999999'
  "$bin/psql" -X -q "$login/$project" -c "$sort" 2>&1 | head -1 | sed 's/^/a large sort: /' || true
  "$bin/psql" -X -q "$login/$project" -c "SET temp_file_limit = -1" 2>&1 | head -1 | sed 's/^/   turning the limit off: /' || true

  # Writing the same rows again and again hardly grows the database, but all of it goes into the backup.
  sql "$login/$project" "SET ROLE ${project}_owner; CREATE TABLE attack.same AS SELECT n, repeat(md5(n::text), 30) AS body FROM generate_series(1, 20000) n; ALTER TABLE attack.same ADD PRIMARY KEY (n)"
  before=$(sql "$server/postgres" "SELECT pg_current_wal_lsn()")
  "$bin/psql" -X -q "$login/$project" -c "SET ROLE ${project}_owner" -c "DO \$\$ BEGIN FOR i IN 1..30 LOOP UPDATE attack.same SET body = md5(i::text) || body; COMMIT; END LOOP; END \$\$" -c "SELECT pg_sleep(4)" >/dev/null 2>&1 & writer=$!
  sleep 3
  echo "one connection rewriting 20 MB: $(sql "$server/postgres" "SELECT pg_wal_lsn_diff(pg_current_wal_lsn(), '$before')::bigint / 1000000") MB of WAL within 3 s. The database has $(size) MB"
  "$bin/psql" -X -qAt "$login/$project" -c "SET ROLE ${project}_owner" -c "BEGIN" -c "LOCK TABLE attack.same" -c "UPDATE attack.same SET body = body || 'x'" -c "COMMIT" -c "SELECT pg_stat_force_next_flush()" \
    -c "SELECT '   Postgres counted ' || wal_bytes::bigint / 1000000 || ' MB of WAL for one more change' FROM pg_stat_get_backend_wal(pg_backend_pid())"
  kill $writer 2>/dev/null || true
  stop_all
}

# A quiet project's 500 requests a second, for 2 s. Notes how long each took, in microseconds.
quiet() {
  rm -f "$work"/requests.*
  (cd "$work" && "$bin/pgbench" -n -c 4 -R 500 -T 2 -l --log-prefix=requests -f "$work/request.sql" \
    "postgres://${other}_login@127.0.0.1:$pg_port/$other" >/dev/null 2>"$work/out") || fail "the quiet project"
  cat "$work"/requests.* | awk '{ print $3 }' >>"$1"
}

share() {
  postgres ${SETTINGS:-}
  project
  other=$(cd "$work" && mkdir other && cd other && "$programs/stacship" init >/dev/null 2>&1 && sed -n 's/^project = "\(.*\)"/\1/p' stacship.toml)
  sql "postgres://${other}_login@127.0.0.1:$pg_port/$other" "SET ROLE ${other}_owner; CREATE TABLE notes AS SELECT n AS id, md5(n::text) AS body FROM generate_series(1, 100000) n;
    ALTER TABLE notes ADD PRIMARY KEY (id); CREATE POLICY everyone ON notes USING (true); GRANT SELECT, UPDATE ON notes TO ${other}_anon"
  sql "postgres://${project}_login@127.0.0.1:$pg_port/$project" "SET ROLE ${project}_owner; CREATE TABLE public.numbers AS SELECT n AS id, md5(n::text) AS body FROM generate_series(1, 200000) n; ANALYZE public.numbers;
    ALTER TABLE public.numbers DISABLE ROW LEVEL SECURITY; GRANT SELECT ON public.numbers TO ${project}_anon"
  # Like a request: a transaction with a role, reading a page and changing one row.
  cat >"$work/request.sql" <<SQL
\\set id random(1, 100000)
BEGIN;
SET LOCAL ROLE ${other}_anon;
SELECT * FROM notes WHERE id BETWEEN :id AND :id + 50;
UPDATE notes SET body = md5(body) WHERE id = :id;
COMMIT;
SQL
  quiet "$work/warm-up"
  # In turns, so that whatever else the computer does hits all cases.
  for _ in $(seq "${ROUNDS:-3}"); do
    quiet "$work/took 0 nobody else"
    for busy in ${BUSY:-1 2 4 8}; do for kind in "as usual" "with the lowest priority"; do
      pids=
      for _ in $(seq "$busy"); do
        "$bin/psql" -X -q "postgres://${project}_login@127.0.0.1:$pg_port/$project" -c "SET ROLE ${project}_owner" \
          -c "SELECT count(md5(a.body || b.id)) FROM public.numbers a, public.numbers b" >/dev/null 2>&1 & pids="$pids $!"
      done
      sleep 0.3
      if [ "$kind" != "as usual" ]; then
        renice -n 19 -p $(sql "$server/postgres" "SELECT pid FROM pg_stat_activity WHERE datname = '$project'") >/dev/null || fail "the priority"
      fi
      quiet "$work/took $busy computing $kind"
      sql "$server/postgres" "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = '$project'" >/dev/null
      wait $pids 2>/dev/null || true
    done; done
  done
  for file in "$work"/took*; do
    sort -n "$file" | awk -v name="${file#"$work/took "}" '{ t[NR] = $1; sum += $1 }
      END { printf "%-38s %6.2f ms on average, half within %5.2f, 95%% within %6.2f, 99%% within %6.2f\n", name ":", sum / NR / 1000, t[int(NR / 2)] / 1000, t[int(NR * 0.95)] / 1000, t[int(NR * 0.99)] / 1000 }'
  done
  stop_all
}

many() {
  count=${PROJECTS:-200}
  postgres ${SETTINGS:-}
  project
  kill $web $worker 2>/dev/null || true
  sql "$server/postgres" "ALTER DATABASE $project WITH IS_TEMPLATE true"
  show() { # what Postgres uses without memory that its processes share being counted twice
    echo "$1: $(memory)"
  }
  show "with one project"
  started=$(now)
  seq "$count" | sed "s/.*/CREATE ROLE p_many&_owner; CREATE ROLE p_many&_anon; CREATE ROLE p_many&_authenticated; CREATE ROLE p_many&_service BYPASSRLS; CREATE ROLE p_many&_login LOGIN NOINHERIT; CREATE ROLE p_many&_sql LOGIN NOINHERIT; CREATE ROLE p_many&_auth LOGIN NOINHERIT; CREATE DATABASE p_many& TEMPLATE $project OWNER p_many&_owner ${STRATEGY:-};/" | "$bin/psql" -X -q -v ON_ERROR_STOP=1 "$server/postgres" >"$work/out" 2>&1 || fail "making projects"
  echo "made $count projects in $(since "$started"), $(($(du -sk "$work/data/base" | cut -f1) / 1000)) MB, and the disk has $(df -m "$work" | awk 'END { print $3 }') MB in use"
  sleep 5
  show "with $count idle projects"
  # Postgres looks after every database that was used, so each one is.
  started=$(now)
  seq "$count" | xargs -P 4 -I{} "$bin/psql" -X -q "$server/p_many{}" -c "SET event_triggers = off; CREATE TABLE t AS SELECT n FROM generate_series(1, 100) n; DELETE FROM t"
  echo "wrote to each of them in $(since "$started"): $(memory)"
  before=$(processor); sleep "${IDLE_SECONDS:-20}"; echo "nobody uses them for ${IDLE_SECONDS:-20} s: $(processor "$before") s of a processor, $(memory)"
  started=$(now); "$bin/pg_ctl" -D "$work/data" -w -m fast restart >/dev/null; echo "a normal restart: $(since "$started")"
  sql "$server/p_many1" "SET event_triggers = off; CREATE TABLE u AS SELECT 1"
  "$bin/pg_ctl" -D "$work/data" -w -m immediate stop >/dev/null
  started=$(now); "$bin/pg_ctl" -D "$work/data" -w start -l "$work/postgres.log" >/dev/null; echo "a start after a crash: $(since "$started")"
  started=$(now); "$bin/pg_basebackup" -d "$server/postgres" -D "$work/base" -Ft -z --compress=server-zstd:3 -X none 2>"$work/out" || fail "copying the server"
  echo "a copy of the whole server: $(since "$started"), $(($(du -sk "$work/base" | cut -f1) / 1000)) MB"
  stop_all
}
postmaster() { head -1 "$work/data/postmaster.pid"; }
memory() {
  pids="$(postmaster) $(pgrep -P "$(postmaster)" | tr '\n' ' ')"
  if [ -r /proc/self/smaps_rollup ]; then
    for pid in $pids; do cat /proc/$pid/smaps_rollup 2>/dev/null; done | awk '/^Pss:/ { sum += $2 } END { printf "%.0f MB", sum / 1024 }'
  else ps -o rss= -p "$(echo $pids | tr ' ' ',')" | awk '{ sum += $1 } END { printf "%.0f MB, shared memory counted several times", sum / 1024 }'; fi
}
processor() { # seconds that Postgres computed, or since $1
  pids="$(postmaster) $(pgrep -P "$(postmaster)" | tr '\n' ' ')"
  if [ -d /proc/self ]; then used=$(for pid in $pids; do cut -d' ' -f14-17 /proc/$pid/stat 2>/dev/null; done | awk '{ sum += $1 + $2 + $3 + $4 } END { printf "%.2f", sum / 100 }')
  else used=0; fi
  python3 -c "print(round($used - ${1:-0}, 2))"
}

whole() {
  cat >"$work/pgbackrest.conf" <<CONF
[global]
repo1-path=$work/copies
repo1-cipher-type=aes-256-cbc
repo1-cipher-pass=$(openssl rand -hex 32)
repo1-bundle=y
repo1-retention-full=2
compress-type=zst
process-max=2
start-fast=y
spool-path=$work/spool
lock-path=$work/lock
log-path=$work/log
[main]
pg1-path=$work/data
pg1-port=$pg_port
pg1-socket-path=$work
CONF
  mkdir -p "$work"/{copies,spool,lock,log}
  backrest="pgbackrest --config=$work/pgbackrest.conf --stanza=main"
  # What a server with 4 GB would have.
  postgres shared_buffers=768MB effective_cache_size=2GB maintenance_work_mem=128MB max_parallel_workers_per_gather=0 \
    temp_file_limit=1GB archive_mode=on "archive_command='$backrest archive-push %p'" archive_timeout=60 wal_compression=zstd \
    max_wal_size=2GB "unix_socket_directories='$work'"
  $backrest stanza-create >"$work/out" 2>&1 || fail "pgBackRest"
  sql "$server/postgres" "CREATE TABLE filler AS SELECT n, md5(n::text) AS a, md5(random()::text) AS b FROM generate_series(1, ${ROWS:-3000000}) n"
  project
  $programs/app queue:work --queue=agents,runs --concurrency=12 --sleep=1 >"$work/agents" 2>&1 & agents=$!
  # There is no Rust here, so the file that was built elsewhere is what "cargo" makes.
  rm -rf "$work/app/agents"; mkdir "$work/fake" "$work/app/agents"
  cp examples/proof-agent/src/*.rs "$work/app/agents"
  printf '[package]\nname = "agents"\n# .stacship/stacship\n' >"$work/app/agents/Cargo.toml"
  cp examples/proof-agent/target/wasm32-unknown-unknown/release/proof_agent.wasm "$work/fake/agents.wasm"
  echo "agents.wasm: $(echo "$work"/app/agents/*.rs)" >"$work/fake/agents.d"
  printf '#!/bin/sh\necho %s\n' "'{\"reason\":\"compiler-artifact\",\"manifest_path\":\"$work/app/agents/Cargo.toml\",\"filenames\":[\"$work/fake/agents.wasm\"]}'" >"$work/fake/cargo"
  printf '#!/bin/sh\necho /\n' >"$work/fake/rustc"
  chmod +x "$work/fake/cargo" "$work/fake/rustc"
  (cd "$work/app" && PATH="$work/fake:$PATH" "$programs/stacship" deploy) >"$work/out" 2>&1 || fail "the agents"
  free_memory() { awk '/^MemAvailable/ { printf "%d", $2 / 1024 }' /proc/meminfo; }
  each() { # name and processes
    name=$1; shift
    [ $# -gt 0 ] || return 0
    cat $(printf '/proc/%s/smaps_rollup ' "$@") 2>/dev/null | awk -v name="$name" '/^Pss:/ { sum += $2 } END { printf "%s %d\n", name, sum / 1024 }' || true # some have ended meanwhile
  }
  look() {
    each "web server" $(pgrep -f "app serve")
    each "worker for jobs" $(pgrep -f "queue=default")
    each "worker for agents" $(pgrep -f "queue=agents")
    each "Postgres" $(postmaster) $(pgrep -P "$(postmaster)")
    each "pgBackRest" $(pgrep -x pgbackrest)
    each "Caddy" $(pgrep -x caddy)
    echo "available $(free_memory)"
  }
  sleep 3; echo "idle:"; look | sed 's/^/   /; s/$/ MB/'

  STACSHIP_DB_SERVER=$server THROUGH=8443 PORT=8028 scripts/measure-live.sh >"$work/live" 2>&1 & live=$!
  printf '{\n  admin off\n  storage file_system %s\n}\nhttp://:8443 {\n  reverse_proxy localhost:8028\n}\n' "$work/caddy" >"$work/Caddyfile"
  caddy run --config "$work/Caddyfile" --adapter caddyfile >"$work/caddy.log" 2>&1 & caddy=$!
  (cd "$work/app"; while kill -0 $live 2>/dev/null; do for _ in 1 2 3 4 5; do
    "$programs/stacship" agents run proof --input '{"mode":"many_steps"}' --watch >>"$work/runs" 2>&1 & done; wait; done) & runs=$!
  (sleep 8; $backrest --type=full backup >"$work/backup" 2>&1 && echo "a copy of the whole server worked meanwhile" || echo "the copy failed") & copy=$!
  while kill -0 $live 2>/dev/null; do look >>"$work/seen"; sleep 0.5; done
  echo "most under load, of $(wc -l <"$work/seen" | awk '{ print int($1 / 6) }') looks:"
  awk '{ size = $NF; $NF = ""; if ($1 == "available") { if (!least || size < least) least = size } else if (size > most[$0]) most[$0] = size }
    END { for (name in most) printf "   %s%d MB\n", name, most[name]; printf "   least that was still free: %d MB\n", least }' "$work/seen"
  wait $copy || true
  kill $runs $agents $caddy 2>/dev/null || true
  echo "steps that agents finished meanwhile: $(grep -c ': done$' "$work/runs" || true)"
  grep -i "killed process" /var/log/kern.log 2>/dev/null | tail -3 || true
  sed 's/^/   /' "$work/live"
  stop_all
}

for part in "${@:-copy}"; do "$part"; done
