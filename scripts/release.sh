#!/usr/bin/env bash
# scripts/release.sh — bump, commit, and tag a release from the commits
# since the last tag.
#
# Pushes and publishes nothing: .github/workflows/release.yml runs this
# once after a successful CI run on main, then builds the result
# (`semver-check`, `cargo publish --dry-run`) and pushes and publishes it in
# later jobs. cocogitto reads cog.toml and calls `just set-version` before
# its bump commit. When no commit since the last tag needs a release, this
# leaves HEAD alone and exits 0.
#
# Two cases where `cog bump --auto` alone is wrong, both pinned by
# `just test-release`:
# - Before 1.0.0 it bumps a breaking change by the commit's type, so
#   `fix!` gives a patch release and `refactor!` gives none. A breaking
#   change must bump the minor version.
# - With no tag it starts from 0.0.0 and would lower the Cargo.toml
#   version. The last tag must therefore match Cargo.toml before any bump.
set -euo pipefail
cargo_version=$(sed -nE '/^\[package\]/,/^\[/ s/^version = "(.*)"/\1/p' Cargo.toml)
last_tag=$(git describe --tags --abbrev=0 --match 'v[0-9]*' 2>/dev/null || true)
if [ "$last_tag" != "v${cargo_version}" ]; then
    echo "release: last tag '${last_tag:-none}' does not match Cargo.toml version ${cargo_version}" >&2
    echo "  hint: tag the commit that set this version as v${cargo_version}" >&2
    exit 1
fi
# A tag on HEAD itself, such as one set by hand, leaves nothing to
# release. cog would read an empty range as the tagged commit alone.
if [ -z "$(git rev-list "${last_tag}..HEAD")" ]; then
    echo "release: no commits since ${last_tag}"
    exit 0
fi
# Release only when the published crate changed: a range that touches
# no packaged file releases nothing, whatever its commit types. Once a
# packaged file changed, every commit type in the range counts toward
# the bump. Files cargo generates for the package (such as
# Cargo.toml.orig) do not exist here and are skipped. The list goes
# into a variable first, so a failing `cargo package` stops the
# recipe instead of leaving an empty list that matches every file.
list=$(cargo package --list --allow-dirty --quiet)
packaged=()
while IFS= read -r f; do
    if [ -e "$f" ]; then packaged+=("$f"); fi
done <<<"$list"
if git diff --quiet "$last_tag" HEAD -- "${packaged[@]}"; then
    echo "release: no packaged file changed since ${last_tag}"
    exit 0
fi
# Ask cog which commits are breaking, so the bump and the commit check
# share one parser: cog accepts `Fix!:`, which a hand-written pattern
# missed. Its changelog marks each breaking commit, omitted types
# included. Read it into a variable first: `cog changelog | grep -q`
# under pipefail fails when grep exits early and cog dies of SIGPIPE.
notes=$(cog changelog "${last_tag}..HEAD")
if [ "${cargo_version%%.*}" = "0" ] && grep -qF '>BREAKING<' <<<"$notes"; then
    cog bump --minor
else
    cog bump --auto
fi
