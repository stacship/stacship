# StacShip app

The Laravel Rust application: dashboard, API and agent worker in one binary. Start at the [repository's docs](../docs/README.md).

```sh
../scripts/dev-db.sh start          # private Postgres 18 on port 54318
../scripts/build-example-agent.sh   # the agent the tests run
cp .env.example .env
cargo run -- key:generate
cargo run -- migrate
bun install && bun --bun run build
bun --bun run dev                   # http://localhost:8000
```

Tests: `cargo test --workspace`, and `../scripts/crash-test.sh` after `cargo build -p app --example proof_worker`.
