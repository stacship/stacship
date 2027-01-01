# What the test scripts need to know about this project. StacShip's own cloud has another version of this file.

# What `stacship usage` begins with.
usage_begins="database"

# Give a team room for what a test does. Here nothing is full.
make_room() { # team, words that run a command on that server...
  local team=$1; shift
  "$@" stacship-server list
}

# Let someone sign up on a server that is closed. The words before the SQL run it in StacShip's own database.
let_in() { # email, words...
  echo "Open this server for the test: SIGN_UPS_A_DAY=5 in its settings, then stacship-server restart" >&2
}
