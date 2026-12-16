#!/usr/bin/env bash
# scripts/mutants-diff.sh — mutation-test only code changed since a base.
# usage: scripts/mutants-diff.sh [base]   (default: origin/main)
#
# Covers the diff from the merge base with `base`, uncommitted changes,
# and new untracked files: a fast gate that new or changed code arrives
# with killing tests, without paying for a full sweep. CI runs this on
# each PR.
set -euo pipefail
base=${1:-origin/main}
diff_file=$(mktemp)
trap 'rm -f "$diff_file"' EXIT
git diff "$(git merge-base "$base" HEAD)" > "$diff_file"
# `git diff` leaves out files git does not track yet; add each as new.
git ls-files -z --others --exclude-standard | while IFS= read -r -d '' f; do
    git diff --no-index -- /dev/null "$f" >> "$diff_file" || true
done
cargo mutants --in-diff "$diff_file"
