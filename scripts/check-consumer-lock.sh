#!/usr/bin/env bash
# scripts/check-consumer-lock.sh — check a consumer on default features
# locks only crates its build uses.
#
# Cargo locks the optional dependency behind a weak feature (`dep?/feat`)
# whether or not the dependency is on, so one in `std` would put crates that
# never build into every consumer's Cargo.lock. Resolving the probe needs the
# crates.io index, so the check needs network or a warm cargo cache.
set -euo pipefail
probe=$(mktemp -d)
trap 'rm -rf "$probe"' EXIT
mkdir "$probe/src"
: > "$probe/src/lib.rs"
# A TOML literal string keeps a `"` or `\` in the path verbatim.
cat > "$probe/Cargo.toml" <<TOML
[package]
name = "probe"
version = "0.0.0"
edition = "2021"

[dependencies]
relentless = { path = '$PWD' }
TOML
cargo generate-lockfile --quiet --manifest-path "$probe/Cargo.toml"
# Compare `name version` pairs: a weak feature can also lock a second
# version of a crate the build already uses.
locked=$(awk -F'"' '/^name = "/{n=$2} /^version = "/{print n, $2}' "$probe/Cargo.lock" | sort -u)
built=$(cargo tree --quiet --manifest-path "$probe/Cargo.toml" --target all --edges normal,build --prefix none --format '{p}' | awk '{sub(/^v/, "", $2); print $1, $2}' | sort -u)
if [ "$locked" != "$built" ]; then
    echo "check-consumer-lock: the consumer's lockfile and build differ" >&2
    echo "locked, never built:" >&2
    comm -23 <(echo "$locked") <(echo "$built") >&2
    echo "built, not locked:" >&2
    comm -13 <(echo "$locked") <(echo "$built") >&2
    exit 1
fi
