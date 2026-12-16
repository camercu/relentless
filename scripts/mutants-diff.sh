#!/usr/bin/env bash
# scripts/mutants-diff.sh — mutation-test only code changed since a base.
# usage: scripts/mutants-diff.sh [base]   (default: origin/main)
#
# Covers the diff from the merge base with `base`, including uncommitted
# changes: a fast gate that new or changed code arrives with killing tests,
# without paying for a full sweep. CI runs this on each PR.
set -euo pipefail
base=${1:-origin/main}
diff_file=$(mktemp)
trap 'rm -f "$diff_file"' EXIT
git diff "$(git merge-base "$base" HEAD)" > "$diff_file"
cargo mutants --in-diff "$diff_file"
