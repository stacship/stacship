# Read by setup.sh and release.sh: where everything is.
root=/opt/stacship
settings=/etc/stacship/stacship.env
state=/var/lib/stacship
service_user=stacship
# The web server has two places, and only one is in use. A new version starts in the other one, and then Caddy goes there.
# Caddy looks for each request whether this file exists. So it needs no reload, which would close visitors' connections.
second=/etc/caddy/stacship/second
workers="stacship-jobs stacship-agents stacship-scheduler"

# The place in use.
port() { if [ -e "$second" ]; then echo 8001; else echo 8000; fi; }
fail() { echo "error: $1" >&2; exit 1; }
# One setting, without the quotes around it.
setting() { sed -n "s/^$1=//p" "$settings" | tail -1 | sed 's/^"\(.*\)"$/\1/'; }
# What a visitor of this address gets from a program on this server.
answer() { # port, path
  curl -s -o /dev/null -m 5 -w '%{http_code}' -H "Host: $(setting APP_URL | sed 's|^https*://||')" -H 'X-Forwarded-Proto: https' "http://127.0.0.1:$1$2" || true
}
# The first page needs only the program, and the second one the database and the pages, too.
is_well() { # port
  [ "$(answer "$1" /up)" = 200 ] || return 1
  case "$(answer "$1" /login)" in
    200) ;;
    # Someone closed the dashboard for all, also for this server.
    403) [ "$(setting DASHBOARD_ACCESS)" = off ] ;;
    *) return 1 ;;
  esac
}
