# tokio-postgres 0.7.19, with a limit

This is [tokio-postgres 0.7.19](https://crates.io/crates/tokio-postgres/0.7.19) from crates.io, under its own licences
(MIT or Apache 2.0), without its tests and benchmarks. Laravel Rust uses it for every connection to Postgres.

**What is different:** `src/codec.rs` refuses messages of more than 32 MB, and `Cargo.toml` leaves out what only tests need.

**Why:** the original reads a message only once all of it has arrived, however long it is. SQL that a customer writes can make
Postgres send an error or a notice of up to 1 GB, and one project could so take all memory of StacShip's web server. There is
no setting for it, neither here nor in Postgres. `scripts/attack-test.sh` tries it.

**When Laravel Rust gets a newer version:** copy the new tokio-postgres here, make the same change (look for `StacShip:`), and
run `cargo test -p tokio-postgres --lib`. Remove the copy once the original has such a limit.
