#!/usr/bin/env bash
# scripts/test-release.sh — check the release recipe and publish scripts.
#
# Builds a scratch repository from this working tree (tracked and
# untracked files, minus ignored ones), seeds a tag, adds empty commits,
# runs `just release`, and checks the tag it cuts, the bump commit, and
# the refusals, from a 0.x and a 1.x version. Then runs the CI bump
# script, the publish scripts against stub `gh` and `cargo`, and the CI
# commit check against each kind of push. Uncommitted changes are what
# the test exercises, and a repository with no commits yet works.
set -euo pipefail

for tool in just cog; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "test-release: $tool is not on PATH; run inside nix-shell" >&2
        exit 1
    fi
done

repo=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

mkdir "$work/clone"
# A file deleted in the working tree but still in the index has nothing
# to copy.
git -C "$repo" ls-files -z --cached --others --exclude-standard \
    | while IFS= read -r -d '' f; do
        if [ -e "$repo/$f" ]; then printf '%s\0' "$f"; fi
    done \
    | (cd "$repo" && tar --null -T - -cf -) \
    | tar -xf - -C "$work/clone"
cd "$work/clone"
git init -q -b main
git config user.name "test-release"
git config user.email "test-release@example.invalid"
git config commit.gpgsign false
git config tag.gpgsign false
git add -A
git commit -q -m "chore: working tree under test"
tree=$(git rev-parse HEAD)
# A release needs a change to a packaged file, so the cases commit one.
# `unpackaged` is a tracked file the package leaves out, if there is one.
packaged_file=src/lib.rs
package_list=$(cargo package --list --allow-dirty --quiet)
unpackaged=$(git ls-files | grep -vxF -f <(printf '%s\n' "$package_list") | head -n 1 || true)

failures=0

# use_version <x.y.z>
# Commits the crate at that version, which later cases start from, and
# sets seed and the next patch, minor and major tags.
use_version() {
    git reset -q --hard "$tree"
    git tag -l | xargs -r git tag -d >/dev/null
    just set-version "$1" >"$work/out.log" 2>&1
    git commit -q -am "chore: crate at $1"
    base=$(git rev-parse HEAD)
    seed="v$1"
    IFS=. read -r major minor patch <<<"$1"
    next_patch="v${major}.${minor}.$((patch + 1))"
    next_minor="v${major}.$((minor + 1)).0"
    next_major="v$((major + 1)).0.0"
}

pass() { echo "ok   [$1]${2:+ -> $2}"; }

# fail <label> <reason> [file to show]
fail() {
    echo "FAIL [$1]: $2"
    if [ -n "${3:-}" ] && [ -e "$3" ]; then sed 's/^/    /' "$3"; fi
    failures=$((failures + 1))
}

# The event SHA predates the release commit. Pinning the publishing jobs to
# the event would rewind origin/main and reject the tag we just pushed.
for job in crates-io github-release; do
    if awk -v job="$job:" '
        /^  [a-zA-Z0-9_-]+:/ { active = ($1 == job); checkout = 0 }
        /^      - / { checkout = active && $2 == "uses:" && $3 ~ /^actions\/checkout@/ }
        checkout && $1 == "ref:" && $2 == "refs/heads/main" { main = 1 }
        checkout && $1 == "fetch-depth:" && $2 == "0" { full = 1 }
        END { exit !(main && full) }
    ' "$repo/.github/workflows/release.yml"; then
        pass "$job checks out current main with tags"
    else
        fail "$job checkout" "expected refs/heads/main with full history"
    fi
done

reset() {
    git reset -q --hard "$base"
    git tag -l | xargs -r git tag -d >/dev/null
}

newest_tag() {
    git describe --tags --abbrev=0 --match 'v[0-9]*' 2>/dev/null || echo none
}

# expect_tag <want> [commit message]...
# Seeds the tag, adds one commit per message that changes a packaged
# file, releases, compares.
# With want equal to the seed, HEAD must not move either. Sets `released`
# to 1 on success, so a later check that builds on the release can tell.
expect_tag() {
    local want="$1" label got msg before
    shift
    released=0
    label="${*:-no commits}"
    label="${label:0:60}"
    reset
    git tag "$seed"
    for msg in "$@"; do
        echo "// ${#msg}" >>"$packaged_file"
        git commit -q -a -F - <<<"$msg"
    done
    before=$(git rev-parse HEAD)
    if ! just release >"$work/out.log" 2>&1; then
        fail "$label" "just release exited non-zero" "$work/out.log"
        return
    fi
    got=$(newest_tag)
    if [ "$got" != "$want" ]; then
        fail "$label" "want ${want}, got ${got}"
        return
    fi
    if [ "$want" = "$seed" ] && [ "$(git rev-parse HEAD)" != "$before" ]; then
        fail "$label" "no release was due, but HEAD moved"
        return
    fi
    released=1
    pass "$label" "$got"
}

# expect_refusal <label> [tag to seed]
# `just release` must exit non-zero and leave HEAD where it was.
expect_refusal() {
    local label="$1" head
    reset
    if [ -n "${2:-}" ]; then git tag "$2"; fi
    git commit -q --allow-empty -m "fix: bug"
    head=$(git rev-parse HEAD)
    if just release >"$work/out.log" 2>&1; then
        fail "$label" "just release succeeded"
    elif [ "$(git rev-parse HEAD)" != "$head" ]; then
        fail "$label" "HEAD moved"
    else
        pass "$label" refused
    fi
}

use_version 0.4.2
expect_tag "$next_patch" "fix: bug"
expect_tag "$next_patch" "perf: faster"
expect_tag "$next_patch" "revert: undo thing"
expect_tag "$next_minor" "feat: thing"
expect_tag "$next_minor" "fix: bug" "feat: thing"
expect_tag "$seed" "docs: words" "ci: fix the gate" "chore(deps): bump"
expect_tag "$seed"
# Breaking changes before 1.0.0 bump the minor version, whatever the type.
expect_tag "$next_minor" "feat!: thing"
expect_tag "$next_minor" "fix!: bug"
expect_tag "$next_minor" "refactor!: shape"
expect_tag "$next_minor" "fix(core)!: bug"
expect_tag "$next_minor" "Fix!: bug"
expect_tag "$next_minor" "docs: words

BREAKING CHANGE: the output differs"
expect_tag "$next_minor" "fix: bug

BREAKING CHANGE: the output differs"
expect_tag "$next_minor" "fix: bug

BREAKING-CHANGE: the output differs"
# A changelog larger than a pipe buffer is what makes a piped `grep -q`
# miss a breaking commit: grep exits on the match and the writer dies of
# SIGPIPE. The breaking commit comes last, so it is listed first.
huge=$(head -c 2000000 /dev/zero | tr '\0' x)
expect_tag "$next_minor" "fix: ${huge}" "fix!: bug"

# A releasing commit that leaves the package alone releases nothing.
label="fix outside the package"
if [ -z "$unpackaged" ]; then
    fail "$label" "every tracked file is packaged; add an include list to Cargo.toml"
else
    reset
    git tag "$seed"
    echo "# change" >>"$unpackaged"
    git commit -q -a -m "fix: tooling"
    git commit -q --allow-empty -m "feat!: nothing packaged"
    head=$(git rev-parse HEAD)
    if ! just release >"$work/out.log" 2>&1; then
        fail "$label" "just release exited non-zero" "$work/out.log"
    elif [ "$(newest_tag)" != "$seed" ] || [ "$(git rev-parse HEAD)" != "$head" ]; then
        fail "$label" "released $(newest_tag)"
    else
        pass "$label" "$seed"
    fi
fi

# A failing `cargo package --list` must stop the release, not read as an
# empty list that every file matches.
label="cargo package fails"
mkdir -p "$work/failpkg"
real_cargo=$(command -v cargo)
cat >"$work/failpkg/cargo" <<CARGO
#!/usr/bin/env bash
if [ "\$1" = package ]; then echo "stub: package failed" >&2; exit 101; fi
exec "$real_cargo" "\$@"
CARGO
chmod +x "$work/failpkg/cargo"
reset
git tag "$seed"
echo "// change" >>"$packaged_file"
git commit -q -a -m "fix: bug"
head=$(git rev-parse HEAD)
if PATH="$work/failpkg:$PATH" just release >"$work/out.log" 2>&1; then
    fail "$label" "just release succeeded" "$work/out.log"
elif [ "$(newest_tag)" != "$seed" ] || [ "$(git rev-parse HEAD)" != "$head" ]; then
    fail "$label" "released $(newest_tag)"
elif ! grep -qF "stub: package failed" "$work/out.log"; then
    fail "$label" "refused for another reason" "$work/out.log"
else
    pass "$label" refused
fi

# A tag set by hand on a releasing commit, with nothing after it, cuts
# nothing: cog reads that empty range as the tagged commit.
label="tag on a feat commit at HEAD"
reset
git commit -q --allow-empty -m "feat: tagged by hand"
git tag "$seed"
head=$(git rev-parse HEAD)
if ! just release >"$work/out.log" 2>&1; then
    fail "$label" "just release exited non-zero" "$work/out.log"
elif [ "$(newest_tag)" != "$seed" ] || [ "$(git rev-parse HEAD)" != "$head" ]; then
    fail "$label" "released $(newest_tag)"
else
    pass "$label" "$seed"
fi

# A stale or missing tag must not lower the crate version.
expect_refusal "no tag"
expect_refusal "tag behind Cargo.toml" v0.0.1

# From 1.0.0 on, a breaking change bumps the major version.
use_version 1.4.2
expect_tag "$next_patch" "fix: bug"
expect_tag "$next_minor" "feat: thing"
expect_tag "$next_major" "fix!: bug"
expect_tag "$next_major" "refactor!: shape"
expect_tag "$seed" "docs: words"
use_version 0.4.2

# The bump commit carries the version files and the changelog, is the
# tagged commit, sets the package version and nothing else in Cargo.toml,
# and keeps the older changelog entries below the new one.
label="bump commit"
expect_tag "$next_minor" "feat: thing"
if [ "$released" = 1 ]; then
    files=$(git show --name-only --format= HEAD | sort | paste -sd' ' -)
    manifest_diff=$(git diff --unified=0 HEAD~1 HEAD -- Cargo.toml | grep -E '^[-+][^-+]' || true)
    want_diff=$(printf -- '-version = "%s"\n+version = "%s"' "${seed#v}" "${next_minor#v}")
    if [ "$files" != "CHANGELOG.md Cargo.lock Cargo.toml" ]; then
        fail "$label" "files were '${files}'"
    elif [ "$(git describe --tags --exact-match HEAD 2>/dev/null)" != "$next_minor" ]; then
        fail "$label" "HEAD is not tagged ${next_minor}"
    elif [ "$manifest_diff" != "$want_diff" ]; then
        printf '%s\n' "$manifest_diff" >"$work/diff.txt"
        fail "$label" "Cargo.toml change was:" "$work/diff.txt"
    elif ! grep -qF "version = \"${next_minor#v}\"" Cargo.lock; then
        fail "$label" "Cargo.lock does not hold ${next_minor#v}"
    elif git cat-file -e HEAD~1:CHANGELOG.md 2>/dev/null \
        && old=$(git show HEAD~1:CHANGELOG.md | sed '1,/^- - -$/d') \
        && [ "$(tail -n "$(wc -l <<<"$old")" CHANGELOG.md)" != "$old" ]; then
        fail "$label" "older changelog entries changed"
    else
        pass "$label"
    fi
fi

# The release workflow bumps once, in a job that builds nothing, and hands
# the bump on as a bundle. ci-bump.sh records the tag, the commit and the
# tag ref; ci-unbundle.sh checks a later job's bundle against them, since
# a job that builds code can rewrite the bundle.
bundle="$work/bump.bundle"
bump_out="$work/bump-output"
label="ci-bump"
reset
git tag "$seed"
echo "// change" >>"$packaged_file"
git commit -q -a -m "fix: bug"
head=$(git rev-parse HEAD)
: >"$bump_out"
rm -f "$bundle"
if ! GITHUB_OUTPUT="$bump_out" "$repo/scripts/ci-bump.sh" "$bundle" >"$work/out.log" 2>&1; then
    fail "$label" "exited non-zero" "$work/out.log"
elif [ "$(cat "$bump_out")" != "$(printf 'tag=%s\ncommit=%s\ntag_id=%s' \
    "$next_patch" "$(git rev-parse HEAD)" "$(git rev-parse "refs/tags/$next_patch")")" ]; then
    fail "$label" "output does not name ${next_patch}, its commit and its tag ref" "$bump_out"
elif [ ! -s "$bundle" ]; then
    fail "$label" "wrote no bundle"
else
    pass "$label" "$next_patch"
    want_commit=$(git rev-parse HEAD)
    want_tag_id=$(git rev-parse "refs/tags/$next_patch")

    # unbundle_case <label> <want exit> <commit to expect> <tag ref to expect>
    # Runs ci-unbundle.sh from the pre-bump state.
    unbundle_case() {
        local got=0
        git checkout -q --detach "$head"
        git tag -d "$next_patch" >/dev/null 2>&1 || true
        WANT_TAG="$next_patch" WANT_COMMIT="$3" WANT_TAG_ID="$4" \
            "$repo/scripts/ci-unbundle.sh" "$bundle" >"$work/out.log" 2>&1 || got=$?
        if [ "$got" != "$2" ]; then
            fail "$1" "want exit $2, got $got" "$work/out.log"
        elif [ "$2" = 0 ] && [ "$(git rev-parse HEAD)" != "$want_commit" ]; then
            fail "$1" "HEAD is not the bump commit"
        elif [ "$2" = 0 ] && [ "$(git symbolic-ref -q --short HEAD)" != main ]; then
            fail "$1" "HEAD is not on main"
        elif [ "$2" != 0 ] && [ "$(git rev-parse HEAD)" != "$head" ]; then
            fail "$1" "HEAD moved"
        else
            pass "$1" "exit $got"
        fi
    }
    unbundle_case "ci-unbundle" 0 "$want_commit" "$want_tag_id"
    unbundle_case "ci-unbundle, commit not the one bumped" 1 "$head" "$want_tag_id"
    # An annotated tag swapped in for the bumped one names the same
    # commit; only the tag ref check catches it.
    unbundle_case "ci-unbundle, tag ref not the one bumped" 1 "$want_commit" "$head"
    git checkout -q main
fi

label="ci-bump, no release due"
reset
git tag "$seed"
head=$(git rev-parse HEAD)
: >"$bump_out"
rm -f "$bundle"
if ! GITHUB_OUTPUT="$bump_out" "$repo/scripts/ci-bump.sh" "$bundle" >"$work/out.log" 2>&1; then
    fail "$label" "exited non-zero" "$work/out.log"
elif [ -s "$bump_out" ] || [ -e "$bundle" ] || [ "$(git rev-parse HEAD)" != "$head" ]; then
    fail "$label" "cut a release" "$bump_out"
else
    pass "$label"
fi

# The release workflow runs the publish scripts by path, so they must be
# executable. Stubs on PATH record what the scripts call.
mkdir "$work/bin"
stub() { cat >"$work/bin/$1"; chmod +x "$work/bin/$1"; }
stubbed() { PATH="$work/bin:$PATH" STUB_LOG="$work/stub.log" "$@" >"$work/out.log" 2>&1; }

label="publish-release"
expect_tag "$next_minor" "feat!: thing"
if [ "$released" = 1 ]; then
    stub gh <<'GH'
#!/usr/bin/env bash
# No release exists yet.
if [ "$1 $2" = "release view" ]; then exit 1; fi
printf '%s\n' "$*" >"$STUB_LOG"
while [ "$#" -gt 0 ]; do
    if [ "$1" = "--notes-file" ]; then cat "$2" >>"$STUB_LOG"; fi
    shift
done
GH
    rm -f "$work/stub.log"
    if ! stubbed "$repo/scripts/publish-release.sh" "$next_minor"; then
        fail "$label" "exited non-zero" "$work/out.log"
    elif [ "$(head -1 "$work/stub.log" | cut -d' ' -f1-6)" \
        != "release create ${next_minor} --verify-tag --title ${next_minor}" ]; then
        fail "$label" "unexpected gh call: $(head -1 "$work/stub.log")"
    elif ! grep -qF -- "$next_minor" "$work/stub.log" \
        || ! grep -qF -- '**BREAKING** thing' "$work/stub.log" \
        || grep -qF '<span' "$work/stub.log"; then
        fail "$label" "notes are not the ${next_minor} entry with a plain breaking marker" "$work/stub.log"
    else
        pass "$label"
    fi

    # A retry must not create a second release for the same tag.
    stub gh <<'GH'
#!/usr/bin/env bash
# The release already exists.
if [ "$1 $2" = "release view" ]; then exit 0; fi
printf '%s\n' "$*" >"$STUB_LOG"
GH
    rm -f "$work/stub.log"
    if ! stubbed "$repo/scripts/publish-release.sh" "$next_minor"; then
        fail "$label retry" "exited non-zero" "$work/out.log"
    elif [ -e "$work/stub.log" ]; then
        fail "$label retry" "called gh $(head -1 "$work/stub.log")"
    elif ! grep -qF "already has a GitHub Release" "$work/out.log"; then
        fail "$label retry" "did not report the skip" "$work/out.log"
    else
        pass "$label retry"
    fi

    if stubbed "$repo/scripts/publish-release.sh" v9.9.9; then
        fail "$label unknown tag" "succeeded"
    else
        pass "$label unknown tag" refused
    fi
fi

# publish-crate.sh against a stub cargo. STUB_PUBLISHED=1 makes
# `cargo info` find the version on crates.io.
stub cargo <<'CARGO'
#!/usr/bin/env bash
printf 'cargo %s\n' "$*" >>"$STUB_LOG"
if [ "$1" = info ]; then [ "${STUB_PUBLISHED:-0}" = 1 ]; fi
CARGO

# crate_case <label> <manifest version> <tag> <published 0|1>
# Runs publish-crate.sh in a directory holding only a Cargo.toml.
crate_case() {
    local dir="$work/crate-$1"
    mkdir -p "$dir"
    printf '[package]\nname = "demo-crate"\nversion = "%s"\n' "$2" >"$dir/Cargo.toml"
    rm -f "$work/stub.log"
    (cd "$dir" && STUB_PUBLISHED="$4" stubbed "$repo/scripts/publish-crate.sh" "$3")
}

if crate_case skip 0.2.0 v0.2.0 1 \
    && grep -qx 'cargo info --registry crates-io demo-crate@0.2.0' "$work/stub.log" \
    && ! grep -q '^cargo publish' "$work/stub.log" \
    && grep -qF "already on crates.io" "$work/out.log"; then
    pass "publish-crate already published"
else
    fail "publish-crate already published" "did not ask crates.io and skip" "$work/stub.log"
fi
# The upload builds nothing: the crates.io token is in its environment.
if crate_case new 0.3.0 v0.3.0 0 \
    && grep -qx 'cargo publish --locked --no-verify' "$work/stub.log"; then
    pass "publish-crate new version"
else
    fail "publish-crate new version" "did not run cargo publish --locked --no-verify" "$work/stub.log"
fi
if crate_case mismatch 0.2.0 v0.3.0 0; then
    fail "publish-crate version mismatch" "succeeded"
elif grep -q '^cargo' "$work/stub.log" 2>/dev/null; then
    fail "publish-crate version mismatch" "ran cargo" "$work/stub.log"
else
    pass "publish-crate version mismatch" refused
fi

# ci-check-commits.sh picks the commit range for each kind of push. The
# history holds an old non-conventional commit, as relentless does, so a
# whole-history check where a range was due fails.
mkdir "$work/ci"
(
    cd "$work/ci"
    git init -q -b main
    git config user.name t
    git config user.email t@example.invalid
    git config commit.gpgsign false
    git commit -q --allow-empty -m "chore: root"
    git commit -q --allow-empty -m "legacy subject"
    git commit -q --allow-empty -m "fix: a"
    git update-ref refs/remotes/origin/main HEAD
)
zero=0000000000000000000000000000000000000000

# ci_case <label> <want exit> <ref> <before> <after> [event]
ci_case() {
    local got=0
    (cd "$work/ci" && EVENT_NAME="${6:-push}" REF="$3" PR_BASE=origin/main \
        PUSH_BEFORE="$4" PUSH_AFTER="$5" "$repo/scripts/ci-check-commits.sh") \
        >"$work/out.log" 2>&1 || got=$?
    if [ "$got" = "$2" ]; then
        pass "ci-check-commits $1" "exit $got"
    else
        fail "ci-check-commits $1" "want exit $2, got $got" "$work/out.log"
    fi
}
ci_rev() { git -C "$work/ci" rev-parse "$1"; }

tip=$(ci_rev HEAD)
ci_case "push to main" 0 refs/heads/main "$(ci_rev HEAD~1)" "$tip"
ci_case "tag at main tip" 0 refs/tags/v1.0.0 "$zero" "$tip"
# An annotated tag on the old non-conventional commit: the push names the
# tag object, which the empty-range check must peel to its commit.
git -C "$work/ci" tag -a v0.0.1 -m "old tag" "$(ci_rev HEAD~1)"
ci_case "annotated tag on a main commit" 0 refs/tags/v0.0.1 "$zero" "$(ci_rev v0.0.1)"
if ! grep -qF "adds no commits to main" "$work/out.log"; then
    fail "ci-check-commits annotated tag on a main commit" "did not see the tag as adding nothing" "$work/out.log"
fi
ci_case "new branch at a main commit" 0 refs/heads/topic "$zero" "$(ci_rev HEAD~1)"
ci_case "first push of a repository" 1 refs/heads/main "$zero" "$tip"
git -C "$work/ci" commit -q --allow-empty -m "feat: b"
ci_case "new branch, good commit" 0 refs/heads/topic "$zero" "$(ci_rev HEAD)"
ci_case "pull request, good commit" 0 refs/pull/1/merge "$zero" "$(ci_rev HEAD)" pull_request
# Local commit checks also run in checkouts using relative worktree paths.
# Keep origin/main behind the local main, as it is before a push.
if git -C "$work/ci" worktree add -h 2>&1 | grep -q relative-paths; then
    git -C "$work/ci" config core.repositoryformatversion 1
    git -C "$work/ci" config extensions.relativeworktrees true
    GIT_DIR="$work/ci/.git" GIT_WORK_TREE="$work/ci" \
        ci_case "relative worktrees, good commit" 0 HEAD "$zero" HEAD
    git -C "$work/ci" commit -q --allow-empty -m "bad subject"
    ci_case "relative worktrees, bad commit" 1 HEAD "$zero" HEAD
    git -C "$work/ci" config --unset extensions.relativeworktrees
else
    git -C "$work/ci" commit -q --allow-empty -m "bad subject"
fi
ci_case "new branch, bad commit" 1 refs/heads/topic "$zero" "$(ci_rev HEAD)"
ci_case "push to main, bad commit" 1 refs/heads/main "$tip" "$(ci_rev HEAD)"
ci_case "pull request, bad commit" 1 refs/pull/1/merge "$zero" "$(ci_rev HEAD)" pull_request

if [ "$failures" -ne 0 ]; then
    echo "test-release: ${failures} failure(s)"
    exit 1
fi
echo "test-release: all cases pass"
