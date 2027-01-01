#!/usr/bin/env bash
# Runs on the server, as root: puts the version in /opt/stacship/releases/<name> in place of the one that runs. ship.sh calls
# it. If anything goes wrong, the old version runs on or comes back, and this fails.
# Usage: release.sh <name>       a new version
#        release.sh --back       the one before
#        release.sh --again      the same one, after a change of the settings
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
. "$here/common.sh"
[ "$(id -u)" = 0 ] || fail "run this as root"
[ -f "$settings" ] || fail "this server isn't prepared yet. Run deploy/setup.sh there first"
exec 9>/run/stacship-release.lock
flock -n 9 || fail "another version is being put in place right now"
started=$(date +%s)
old=$(readlink "$root/current" || true)
as_service() { (cd "$1" && shift && runuser -u $service_user -- "$@"); }
link() { ln -sfn "$1" "$2.new" && mv -T "$2.new" "$2"; }
# Whether a file was touched since then.
is_newer() { [ "$(date -r "$1" +%s 2>/dev/null || echo 0)" -ge "$2" ]; }

start_workers() { # folder of the version
  local tries=300 since name
  link "$1" "$root/current"
  # Files have coarser times than clocks.
  since=$(($(date +%s) - 1))
  # It gives its first sign at the next full minute, which doesn't mean that something is wrong.
  [ -e "$state/server/scheduler" ] || install -o $service_user -g $service_user -m 600 /dev/null "$state/server/scheduler"
  # shellcheck disable=SC2086
  systemctl restart $workers
  until is_newer "$state/server/jobs" $since && is_newer "$state/server/agents" $since && systemctl is-active --quiet stacship-scheduler; do
    tries=$((tries - 1))
    [ $tries -gt 0 ] || return 1
    for name in $workers; do
      [ "$(systemctl show -p NRestarts --value "$name")" -lt 3 ] || return 1
    done
    sleep 0.2
  done
}

is_known=yes
case "${1:-}" in
  --again) new=$old; [ -n "$new" ] || fail "there is no version yet" ;;
  --back) new=$(cat "$root/previous" 2>/dev/null) && [ -n "$new" ] && [ -x "$new/app" ] || fail "there is no version before this one" ;;
  *)
    is_known='' new=$root/releases/${1:?which version?}
    [ -x "$new/app" ] || fail "there is no $new/app"
    chown -R root:root "$new"
    ln -sfn "$settings" "$new/.env"
    ln -sfn "$state/storage" "$new/storage"
    as_service "$new" ./app list >/dev/null || fail "the new version doesn't run on this server at all. Nothing was changed"
    # Tables are only ever added to, so the old version goes on with them, and can come back.
    echo "- Updating the database"
    as_service "$new" ./app migrate --force | tail -1 || fail "the database couldn't be updated. The old version runs on"
    ;;
esac

old_port=$(port)
new_port=$((8000 + 8001 - old_port))
stop_new() { systemctl disable --now --quiet "stacship-web@$new_port" 2>/dev/null || true; }
echo "- Starting it beside the old one"
stop_new
link "$new" "$root/web-$new_port"
systemctl enable --now --quiet "stacship-web@$new_port"
tries=100
until is_well "$new_port"; do
  tries=$((tries - 1))
  if [ $tries = 0 ] || [ "$(systemctl show -p NRestarts --value "stacship-web@$new_port")" -gt 2 ]; then
    journalctl -u "stacship-web@$new_port" --since "@$started" -n 20 --no-pager -o cat >&2 || true
    stop_new
    [ "${1:-}" != --again ] || fail "StacShip doesn't start with these settings, so it runs on with the old ones. The lines above say why"
    fail "the new version doesn't answer. The old one runs on, and no visitor noticed"
  fi
  sleep 0.2
done

if [ -z "$is_known" ]; then
  echo "- Updating the databases of projects"
  as_service "$new" ./app projects:upgrade || echo "Some projects weren't updated and work as before. Try again with: stacship-server projects:upgrade" >&2
fi

# The workers first, because the new web server may give them work that the old ones don't know.
echo "- Switching"
if ! start_workers "$new"; then
  journalctl -u 'stacship-*' --since "@$started" -p warning -n 20 --no-pager -o cat >&2 || true
  stop_new
  if [ -n "$old" ] && [ -x "$old/app" ]; then
    start_workers "$old" || fail "neither the new nor the old version's workers run. Look with: journalctl -u 'stacship-*' -n 100"
    fail "the new version's workers don't run, so the old ones are back, and no visitor noticed"
  fi
  fail "the new version's workers don't run. Look with: journalctl -u 'stacship-*' -n 100"
fi
if [ "$new_port" = 8001 ]; then touch "$second"; else rm -f /etc/caddy/stacship/second; fi
# Requests that were on their way there arrive first.
sleep 1
# It finishes the requests it has. Whoever is watching connects again, to the new one.
systemctl disable --now --quiet "stacship-web@$old_port"
[ -z "$old" ] || [ "$old" = "$new" ] || echo "$old" >"$root/previous"
systemctl start stacship-check.timer
# The last five stay, and always the one that runs and the one before.
for release in $(ls /opt/stacship/releases | sort -r | tail -n +6); do
  case "/opt/stacship/releases/$release" in
    "$new" | "$old") ;;
    /opt/stacship/releases/20*) rm -rf "/opt/stacship/releases/${release:?}" ;;
  esac
done
echo "$(basename "$new") runs since $(date -u +%H:%M:%S) UTC, after $(($(date +%s) - started)) seconds."
