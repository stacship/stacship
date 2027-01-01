#!/bin/sh
# Build the agent that the runtime's tests run.
set -eu
cd "$(dirname "$0")/../examples/proof-agent"
cargo build --quiet --release --target wasm32-unknown-unknown
