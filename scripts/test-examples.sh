#!/usr/bin/env bash
# scripts/test-examples.sh — run every shipped example, with whatever
# features each one declares.
#
# The list is derived from `cargo metadata`, so an example is exercised from
# the moment it exists: adding one to `examples/` is enough, and there is no
# second list to keep in sync. Plain cargo — the JSON is parsed, not read.
set -euo pipefail
cargo metadata --format-version 1 --no-deps \
    | python3 -c 'import json,sys; ts=json.load(sys.stdin)["packages"][0]["targets"]; print("\n".join(t["name"]+"\t"+",".join(t.get("required-features",[])) for t in ts if "example" in t["kind"]))' \
    | while IFS=$'\t' read -r name feats; do
        echo "--- example: ${name}"
        if [ -n "${feats}" ]; then
            cargo run --example "${name}" --features "${feats}"
        else
            cargo run --example "${name}"
        fi
    done
