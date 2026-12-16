#!/usr/bin/env bash
# scripts/check-wasm.sh — check and lint the library on a wasm target with
# each clock adapter.
# usage: scripts/check-wasm.sh <target> <no-default features>
set -euo pipefail
target=$1
features=$2
cargo check --target "$target" --features gloo-timers-clock
cargo check --target "$target" --no-default-features --features futures-timer-clock
cargo check --target "$target" --no-default-features --features tokio-clock
cargo clippy --lib --target "$target" -- -D warnings
cargo clippy --lib --target "$target" --features gloo-timers-clock,futures-timer-clock,tokio-clock -- -D warnings
cargo clippy --lib --target "$target" --no-default-features --features "$features" -- -D warnings
