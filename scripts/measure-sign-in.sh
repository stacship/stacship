#!/usr/bin/env bash
# Measures the memory of a release server: idle, after using file storage, and while 50 people sign in at once.
# Takes about ten seconds. Needs `scripts/dev-storage.sh start` and
# `cargo build --release -p app --example sign_in_proof`.
set -euo pipefail
cd "$(dirname "$0")/.."
export APP_BASE_PATH="$PWD/app" LOG_LEVEL=warn
port=${PORT:-8018}
export APP_URL="http://localhost:$port"
set -a; eval "$(scripts/dev-storage.sh env)"; set +a
server=
trap '[ -z "$server" ] || kill "$server" 2>/dev/null || true' EXIT

# What the process holds, and in brackets how much of it the system can't take back.
memory() {
  printf '%.0f MB (%s)' "$(ps -o rss= -p "$server" | awk '{ print $1 / 1024 }')" \
    "$(footprint -p "$server" | awk '/phys_footprint:/ { print $2, $3; exit }')"
}
sign_in() {
  curl -s -o /dev/null -w '%{http_code} %{time_total}\n' -H 'Content-Type: application/json' -H 'Accept: application/json' \
    -d '{"password":"the right password"}' "$APP_URL/api/proof/sign-in"
}

for at_once in ${@:-1 2}; do
  echo "== $at_once password hashes at once"
  HASHES_AT_ONCE=$at_once target/release/examples/sign_in_proof serve --port "$port" >/dev/null 2>&1 & server=$!
  tries=50
  until curl -sf -o /dev/null "$APP_URL/up"; do tries=$((tries - 1)); [ $tries -gt 0 ] || { echo "the server didn't start" >&2; exit 1; }; sleep 0.2; done
  echo "idle: $(memory)"
  echo "storage answers: $(curl -s -H 'Accept: application/json' "$APP_URL/api/proof/upload"), then $(memory)"
  sign_in >/dev/null
  echo "one at a time: $(for _ in $(seq 10); do sign_in; done | awk '{ s += $2 } END { printf "%.0f ms", s / NR * 1000 }')"

  # Watches while three rounds of 50 sign in...
  most=0
  answers=$(mktemp)
  for _ in 1 2 3; do
    clients=()
    for _ in $(seq 50); do sign_in >>"$answers" & clients+=($!); done
    while kill -0 "${clients[@]}" 2>/dev/null; do
      now=$(ps -o rss= -p "$server"); [ "$now" -gt "$most" ] && most=$now
      sleep 0.02
    done
    wait "${clients[@]}"
  done
  awk -v most="$most" '$1 != 200 { bad++ } $2 > slow { slow = $2 }
    END { printf "150 sign-ins, 50 at once: %d failed, slowest %.2f s, at most %.0f MB\n", bad, slow, most / 1024 }' "$answers"
  rm -f "$answers"
  sleep 3
  echo "3 seconds later: $(memory)"
  kill "$server"; wait "$server" 2>/dev/null || true
  server=
done
