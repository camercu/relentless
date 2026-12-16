#!/usr/bin/env bash
# scripts/check-tool-versions.sh — compare installed tools to .tool-versions.
#
# Each `.tool-versions` line names a tool and its pinned version. A tool
# without a case below is skipped.
set -euo pipefail
drift=0
while read -r name version; do
    case "$name" in
        rust)       actual=$(rustc --version | awk '{print $2}') ;;
        just)       actual=$(just --version | awk '{print $2}') ;;
        cargo-deny) actual=$(cargo-deny --version | awk '{print $2}') ;;
        typos-cli)  actual=$(typos --version | awk '{print $2}') ;;
        taplo-cli)  actual=$(taplo --version | awk '{print $2}') ;;
        cargo-nextest) actual=$(cargo nextest --version | head -1 | awk '{print $2}') ;;
        cargo-semver-checks) actual=$(cargo semver-checks --version | awk '{print $2}') ;;
        cargo-mutants) actual=$(cargo mutants --version | awk '{print $2}') ;;
        cargo-llvm-cov) actual=$(cargo llvm-cov --version | awk '{print $2}') ;;
        cargo-public-api) actual=$(cargo public-api --version | awk '{print $2}') ;;
        markdownlint-cli2) actual=$(markdownlint-cli2 --version 2>&1 | grep -oE 'v[0-9]+\.[0-9]+\.[0-9]+' | head -1 | sed 's/^v//') ;;
        actionlint) actual=$(actionlint --version | head -1) ;;
        nodejs)     actual=$(node --version | sed 's/^v//') ;;
        cocogitto)  actual=$(cog --version | awk '{print $2}') ;;
        *)          continue ;;
    esac
    if [ "$actual" != "$version" ]; then
        printf '  %-12s pinned=%s  actual=%s\n' "$name" "$version" "$actual"
        drift=1
    fi
done < <(grep -v '^#' .tool-versions | grep -v '^$')
if [ "$drift" -eq 1 ]; then
    echo "tool versions have drifted from .tool-versions"
    exit 1
else
    echo "all tool versions match .tool-versions"
fi
