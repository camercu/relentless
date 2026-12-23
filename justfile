set shell := ["bash", "-euo", "pipefail", "-c"]

# Git exports these to hooks, and no recipe tool should inherit them:
# cargo-deny updates its advisory db with `git -C <db> fetch` and
# `reset --hard FETCH_HEAD`, and -C does not override GIT_DIR. Inside a
# hook (a submodule's pre-push, say) that reset this repo to its origin,
# dropping unpushed commits.
unexport GIT_DIR
unexport GIT_WORK_TREE
unexport GIT_INDEX_FILE

toml_files := "Cargo.toml deny.toml"
no_std_target := "thumbv7m-none-eabi"
wasm_target := "wasm32-unknown-unknown"
wasm_features := "alloc,gloo-timers-clock"
benchmark_target := "retry_hot_paths"
# Adjust for mutually exclusive or OS-specific features.
features := "--all-features"
locked := env("CARGO_LOCKED", "")

warnings := "-D warnings"
stable_toolchain := "+stable"

# cargo driver. Defaults to plain `cargo`; set RTK_CARGO="rtk cargo" (see the
# `ci-rtk` target) to route the compile-heavy recipes through rtk for
# token-compressed output. Only used where rtk compresses the subcommand and the
# output is for reading — recipes whose output is consumed (public-api snapshot,
# tool-version parsing) stay on plain cargo.
cargo := env("RTK_CARGO", "cargo")

# List recipes.
default:
    @just --list

# Format Rust and TOML.
[group('format')]
fmt: fmt-rust fmt-taplo

# Format Rust with rustfmt.
[group('format')]
fmt-rust:
    cargo fmt --all

# Format the TOML files with taplo.
[group('format')]
fmt-taplo:
    taplo fmt {{toml_files}}

# Check Rust and TOML formatting.
[group('format')]
fmt-check: fmt-check-rust fmt-check-taplo

# Check Rust formatting.
[group('format')]
fmt-check-rust:
    cargo fmt --all --check

# Check TOML formatting.
[group('format')]
fmt-check-taplo:
    taplo fmt --check {{toml_files}}

# Run every linter.
[group('lint')]
lint-all: fmt-check lint-clippy lint-typos lint-markdown lint-actions lint-deny

# Run clippy on all targets with warnings denied; extra args go to cargo.
[group('lint')]
lint *args:
    {{cargo}} clippy --workspace --all-targets {{features}} {{locked}} {{args}} -- {{warnings}}

# Run clippy on all targets and features with warnings denied.
[group('lint')]
lint-clippy: lint

# Run clippy on latest stable (advisory).
[group('lint')]
lint-clippy-stable:
    cargo {{stable_toolchain}} clippy --all-targets --all-features

# Check spelling with typos.
[group('lint')]
lint-typos:
    typos

# Config + ignores live in `.markdownlint-cli2.yaml`. Files come from git,
# not markdownlint's own globbing, which ignores .git/info/exclude and so
# linted local working dirs such as .scratch/.
#
# Lint Markdown structure.
[group('lint')]
lint-markdown:
    git ls-files -z --cached --others --exclude-standard -- '*.md' \
        | xargs -0 markdownlint-cli2

# Catches workflow bugs, including shellcheck findings in `run:` blocks,
# that otherwise only surface on a pushed CI run.
#
# Lint GitHub Actions workflows.
[group('lint')]
lint-actions:
    actionlint

# Advisories, licenses and sources cover the whole graph, so a vulnerable or
# unlicensed dev-dependency still fails CI. `bans` (multiple-versions = deny)
# runs `--exclude-dev`: duplicate versions only cost the crates we ship,
# while the dev graph (reqwest) drags in ecosystem transitions this crate
# cannot unify — syn 2 -> 3, windows-sys 0.52 -> 0.61 — which would
# otherwise redden trunk on unrelated PRs.
#
# Run the cargo-deny supply-chain gate.
[group('lint')]
lint-deny:
    cargo deny check advisories licenses sources
    cargo deny check --exclude-dev bans

# Run nextest, then doctests, with all features; extra args go to cargo.
[group('test')]
test *args:
    {{cargo}} nextest run --workspace {{features}} {{locked}} {{args}}
    {{cargo}} test --workspace --doc {{features}} {{locked}} {{args}}

# Run tests on default features.
[group('test')]
test-default:
    {{cargo}} nextest run {{locked}}

# Run tests with all features.
[group('test')]
test-all-features:
    {{cargo}} nextest run --all-features

# Run tests with no default features.
[group('test')]
test-no-default:
    {{cargo}} nextest run --no-default-features

# Run tests with only the `alloc` feature.
[group('test')]
test-alloc:
    {{cargo}} nextest run --no-default-features --features alloc

# Run doc tests with warnings denied.
[group('test')]
test-doc:
    RUSTDOCFLAGS="{{warnings}}" {{cargo}} test --doc

# Run doc tests with no default features.
[group('test')]
test-doc-no-default:
    RUSTDOCFLAGS="{{warnings}}" {{cargo}} test --no-default-features --doc

# Run the README's code examples.
[group('test')]
test-readme:
    {{cargo}} test --features tokio-clock --doc -- readme_doctests

# Run every shipped example with its required features.
[group('test')]
test-examples:
    ./scripts/test-examples.sh

# Run the policy and clock tests with the tokio clock.
[group('test')]
test-tokio-clock:
    {{cargo}} nextest run --test policy --test clock_adapters --features tokio-clock

# Run the policy and clock tests with the futures-timer clock.
[group('test')]
test-futures-timer-clock:
    {{cargo}} nextest run --test policy --test clock_adapters --features futures-timer-clock

# Run the allocation tests on one thread.
[group('test')]
test-allocation:
    {{cargo}} nextest run --test allocation -j 1

# Run tests on latest stable (advisory).
[group('test')]
test-stable:
    cargo {{stable_toolchain}} nextest run

# Build every target.
[group('build')]
build:
    {{cargo}} build --all-targets

# Build every target on latest stable (advisory).
[group('build')]
build-stable:
    cargo {{stable_toolchain}} build --all-targets

# Build for a no_std target with no default features.
[group('build')]
check-no-std:
    {{cargo}} build --target {{no_std_target}} --no-default-features

# Check and lint the library on wasm with each clock adapter.
[group('build')]
check-wasm:
    ./scripts/check-wasm.sh {{wasm_target}} {{wasm_features}}

# Check the embassy clock adapter.
[group('build')]
check-embassy:
    cargo check --features embassy-clock

# Check a default-features consumer locks only crates its build uses.
[group('build')]
check-consumer-lock:
    ./scripts/check-consumer-lock.sh

# Check with only the `alloc` feature.
[group('build')]
check-alloc:
    cargo check --no-default-features --features alloc

# Check the crate on the Cargo.toml `rust-version`.
[group('build')]
check-msrv:
    msrv=$(cargo metadata --format-version 1 --no-deps | python3 -c "import sys,json; print(json.load(sys.stdin)['packages'][0]['rust_version'])"); \
    cargo "+${msrv}" check --quiet

# Runs on the pinned toolchain, not `+stable`. cargo-semver-checks parses
# rustdoc JSON, whose format version tracks the compiler, so a floating
# `stable` pairs an unpinned rustdoc with the `cargo-semver-checks` pinned in
# `.tool-versions` — and any new stable release can then fail the release with
# "unsupported rustdoc format". That is what blocked v0.18.0. Newest-stable
# drift is `ci-stable`'s job, where it is advisory; the release path needs to
# be reproducible.
#
# Fail if the API change since the last release needs a bigger version bump.
[group('api')]
semver-check:
    cargo semver-checks check-release

# Keeps proptest-regressions (committed corpus of past test failures).
#
# Remove build, cargo-mutants, and bacon output.
[group('build')]
clean:
    cargo clean
    rm -rf mutants.out mutants.out.old
    rm -f .bacon-locations

# cargo-public-api builds rustdoc JSON, which is nightly-only, so these
# recipes require a nightly toolchain (rustup installs one on demand).
#
# --simplified omits blanket impl noise, keeping the snapshot readable and
# stable across toolchains. --document-hidden-items keeps `#[doc(hidden)]`
# items such as `Attempt`, `IntoDecision` and `AsyncRun`: they are still
# public API, and without it a change to them never shows in the diff. The
# grep drops the hidden items the compiler adds by itself: derive(Eq)'s
# `assert_fields_are_eq` and core's `TrivialClone` impls.
public_api := 'RUSTDOCFLAGS="-Z unstable-options --document-hidden-items" cargo public-api --all-features --simplified | grep -vE "assert_fields_are_eq|core::clone::TrivialClone"'

# Print the current public API surface.
[group('api')]
public-api:
    {{public_api}}

# Regenerate the committed public API snapshot after an intended change.
[group('api')]
public-api-bless:
    {{public_api}} > public-api.txt

# Fail if the public API has drifted from the committed snapshot.
[group('api')]
public-api-check:
    {{public_api}} | diff -u public-api.txt - \
        || { echo "public API drifted from public-api.txt — review, then run 'just public-api-bless'"; exit 1; }

# Check links with optional items absent, then leave the full API docs on disk.
[group('build')]
doc:
    RUSTDOCFLAGS="{{warnings}}" cargo doc --no-default-features --no-deps {{locked}}
    RUSTDOCFLAGS="{{warnings}}" cargo doc --no-deps {{locked}}
    RUSTDOCFLAGS="{{warnings}}" {{cargo}} test --doc --all-features {{locked}}
    RUSTDOCFLAGS="{{warnings}}" cargo doc --all-features --no-deps {{locked}}

# Run the hot-path benchmarks.
[group('bench')]
bench:
    cargo bench --bench {{benchmark_target}}

# Build the benchmarks without running them.
[group('bench')]
bench-no-run:
    cargo bench --bench {{benchmark_target}} --no-run

# Write an HTML coverage report.
[group('coverage')]
coverage:
    cargo llvm-cov --all-features --html
    @echo "HTML report: target/llvm-cov/html/index.html"

# Print a coverage summary.
[group('coverage')]
coverage-text:
    cargo llvm-cov --all-features

# Write an lcov report to target/llvm-cov/lcov.info.
[group('coverage')]
coverage-lcov:
    cargo llvm-cov --all-features --lcov --output-path target/llvm-cov/lcov.info
    @echo "LCOV report: target/llvm-cov/lcov.info"

# Mutation-test everything (slow).
[group('mutants')]
mutants *args:
    cargo mutants {{args}}

# Mutation-test code changed since `base`, untracked files included.
[group('mutants')]
mutants-diff base="origin/main":
    ./scripts/mutants-diff.sh '{{base}}'

# Compare installed tools to .tool-versions.
[group('setup')]
check-tool-versions:
    ./scripts/check-tool-versions.sh

# Update .tool-versions from the nix shell's tools.
[group('setup')]
tool-versions-update:
    ./scripts/update-tool-versions.sh

# Fail if .tool-versions is out of date with the nix shell.
[group('setup')]
tool-versions-update-check:
    ./scripts/update-tool-versions.sh --check

# Install git hooks and check the dev environment.
[group('setup')]
setup:
    ./scripts/setup-dev.sh

# Run the fast checks the commit hook runs.
[group('hooks')]
pre-commit: check-tool-versions fmt-check lint-typos
    cargo check --all-targets --quiet

# Includes test-no-default: the feature-gated surface is where changes to
# examples and doctests break without any default-feature run noticing, and
# that has reached CI twice.
#
# Run the checks the push hook runs.
[group('hooks')]
pre-push: check-commits
    RUSTFLAGS="{{warnings}}" RUSTDOCFLAGS="{{warnings}}" just _pre-push-rust

[private]
_pre-push-rust: lint-clippy test test-default test-no-default doc test-doc-no-default

# The commit-msg hook misses some: `git revert` and `git cherry-pick`
# skip it.
#
# Check unpushed commits against Conventional Commits.
[group('hooks')]
check-commits:
    EVENT_NAME=push REF=HEAD PR_BASE= PUSH_BEFORE= PUSH_AFTER=HEAD ./scripts/ci-check-commits.sh

# Same pass/fail semantics; prefer it when an agent runs the suite.
#
# Run `just ci` with cargo output compressed by rtk.
[group('ci')]
ci-rtk:
    RTK_CARGO="rtk cargo" just ci

# Recipes `ci` runs with warnings denied. Named on one command line, so none
# may take an argument: just would bind the next name to it.
ci_recipes := "test-default test-all-features test-no-default test-alloc test-doc-no-default check-no-std check-wasm check-embassy check-consumer-lock check-msrv test-readme test-examples test-release test-tokio-clock test-futures-timer-clock test-allocation bench-no-run"

# Run the local Rust gate: format, clippy, tests, doctests, rustdoc.
[group('ci')]
check: fmt-check lint test doc

# Run the full CI gate with a locked dependency graph.
[group('ci')]
ci:
    CARGO_LOCKED=--locked {{just_executable()}} _ci

[private]
_ci:
    {{just_executable()}} check lint-all
    RUSTFLAGS="{{warnings}}" RUSTDOCFLAGS="{{warnings}}" {{just_executable()}} {{ci_recipes}}
    -just coverage-text

# Run build, tests, and clippy on latest stable (advisory).
[group('ci')]
ci-stable: build-stable test-stable lint-clippy-stable

# Bump, commit, and tag a release; pushes nothing.
[group('release')]
release:
    ./scripts/release.sh

# Check `just release` and the publish scripts in a scratch repo.
[group('release')]
test-release:
    ./scripts/test-release.sh

# `just test-release` checks that the bump rewrites exactly that line.
#
# Set the [package] version in Cargo.toml.
[group('release')]
set-version version:
    sed -i.bak -E '/^\[package\]/,/^\[/ s/^version = ".*"/version = "{{version}}"/' Cargo.toml
    rm Cargo.toml.bak
    cargo update --workspace
