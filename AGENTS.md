# Overview

`relentless` is a Rust library for retrying fallible operations and polling for
conditions.

The spec is in [SPEC.md](/docs/SPEC.md).

For developer workflow and tool setup, follow
[CONTRIBUTING.md](/CONTRIBUTING.md). Treat it as the source of truth for the
pinned shell environment, setup script, Git hooks, and `just`-based CI workflow.

## Version control

Plain Git, trunk-based. Commit directly to `main`; no feature branches.
Conventional-commit messages; the `commit-msg` hook runs `cog verify`. One
logical change per commit. Push only on user confirmation.

## Repository context map

Use this section when you need fast architectural context before reviewing or
changing code.

- Start behavior checks from [docs/SPEC.md](/docs/SPEC.md), then read
  [src/lib.rs](/src/lib.rs) for the public surface, then
  [src/decision/](/src/decision/mod.rs) for the classifier model
  (`Decide`/`Decision`/`Verdict`/`Outcome`) and
  [src/policy/mod.rs](/src/policy/mod.rs) for the reusable `RetryPolicy` config.
  The engine is classifier-driven (ADR-6): each outcome is consumed by value by
  a `Decide` classifier, not tested by a boolean predicate.
- Treat [src/engine/step.rs](/src/engine/step.rs) `step` as the semantic center
  of the crate. It is the shared decision core, a pure function: given the
  policy, the run's progress and a completed attempt's outcome, it classifies
  and returns either `Step::Done` (terminates) or `Step::Continue` (next
  backoff). All classify → stop → wait → exit transitions and stats accounting
  live here once, so this is where correctness changes belong.
- One builder, `Retry<M, …>` in [src/engine/builder.rs](/src/engine/builder.rs),
  holds every setter once for both modes (`M = Blocking | Async`). Two thin
  drivers add the per-mode `.call()` and differ only in how they invoke the
  operation and how they sleep: [src/engine/sync_engine.rs](/src/engine/sync_engine.rs)
  `Retry::run` (blocks on `clock.wait`; entry point `retry`) and
  [src/engine/async_engine.rs](/src/engine/async_engine.rs) `AsyncRun::poll`
  (async `Phase` state machine, polls a `wait_async` future; entry point
  `retry_async`). When you touch driver-only concerns — the sleep, the poll
  machine, when the clock is read — edit both in lockstep; core changes touch
  `step` alone.
- The core and drivers share these building blocks:
  [src/engine/op.rs](/src/engine/op.rs) (`Operation<M>`),
  [src/engine/error.rs](/src/engine/error.rs) (`RetryError`), and
  [src/engine/stats.rs](/src/engine/stats.rs) (`RetryStats`, `StopReason`);
  the outcome-agnostic `Stop`/`Wait`/`Clock`/`RetryState` infrastructure is
  reused unchanged.
- `step` has direct unit tests; behavioral drift between the sync and async
  drivers is caught by the differential suite in
  [tests/parity.rs](/tests/parity.rs) (needs `alloc`, so it runs in any default
  or `alloc`-enabled run, including bare `just test`). When you change
  cancellation, stats, or type-state ergonomics, extend a parity scenario for
  the new behavior and audit the two terminal-method blocks (`call`,
  `call_with_stats`) for docs drift the suite cannot see.
- Verify feature claims explicitly. Prefer the repo's `just` targets over ad hoc
  `cargo` commands. The fastest useful checks are `just test`,
  `just test-no-default`, `just check-no-std`, and `just check-wasm`.

## Iteration workflow

Use this loop for every feature-development iteration.

- Start with the narrowest relevant validation command for the area you are
  changing: `just test`, `just test-no-default`, `just check-no-std`,
  `just check-wasm`, `just doc`, or `just bench-no-run`.
- After each substantive code change, run the smallest `just` command that can
  catch regressions in that area before moving on.
- Before every commit, run `just fmt` then `just pre-commit`. The pre-commit
  hook only checks formatting; `just fmt` fixes it, avoiding a failed-commit
  retry loop.
- Before handing work back for review or declaring the feature complete, run
  `just check` and the broader `just pre-push` gate.
- Run `just ci` before merge or when you need the full pinned-toolchain gate.
- Treat `just ci-stable` as advisory only. It is useful for detecting
  newest-stable drift, but it does not replace `just ci`.

## Project Layout

The repository context map above is the crate map. `just check` runs the
all-features Rust gate, including nextest, doctests, and rustdoc.
`just lint-all` and `just ci` retain the existing text, target, packaging,
and adapter checks. `ci` locks the core Cargo commands. Preserve all
published `#[non_exhaustive]` attributes and the existing no_std/wasm gates.

## Coding Rules

- `src/` docs and comments describe current behavior, self-contained to
  shipped files (`include` in `Cargo.toml`). Cite no SPEC section, ADR,
  `docs/` path, or prior engine/variant name; state the rule itself. SPEC
  traceability belongs in `tests/`. README may link `docs/` by absolute GitHub
  URL only.
- Never use magic numbers whose meaning isn't obvious from context. Extract them
  into named constants. Values that carry domain meaning (thresholds, limits,
  configuration) must always be constants.
- In tests, values that are genuinely arbitrary (any valid value would work)
  should use a small set of shared `ARBITRARY_*` constants to signal intent,
  e.g. `const ARBITRARY_DURATION: Duration = Duration::from_millis(10)`. Do not
  create per-test-site constants for values that have no semantic significance —
  this obscures rather than clarifies. Standard values like `Duration::ZERO`,
  `true`/`false`, and contextually obvious literals (e.g. `Ok(())`,
  `Err("msg")`) may be used inline.

## Execution guardrails

- When other agents are working concurrently, prefer edits in disjoint files or
  code areas. Never revert changes you did not make.
- Before committing, run `git status --short` and include only intended files
  associated with a single logical change.
- Treat [`docs/SPEC.md`](/docs/SPEC.md) as authoritative by default.
- If an implementation improvement conflicts with spec behavior, stop and
  present the exact conflict, implications, and recommendation before changing
  behavior.
- Keep tests deterministic and fast. Randomized/property-style tests must
  support an environment-injected seed and print the seed on failures.
- Avoid timing-flaky tests and non-essential test/example cruft.

## Code review rubric

- Prioritize findings over summaries: list bugs, behavioral regressions,
  security risks, performance issues, and missing tests first.
- Order findings by severity and include precise file/line references.
- Evaluate design quality: complexity, cohesion, modularity, coupling, and
  abstraction boundaries.
- Look for opportunities to simplify code and remove non-value-add
  implementation and test/example cruft.
- Audit public API surface area and flag items that should be private or
  crate-private.
- Confirm tests are deterministic, fast, intent-revealing, and maintainable.
- Identify significant coverage gaps, especially around edge cases and failure
  paths.

## Rust Engineering & Style Standards

### 1. Verification Gate (Mandatory Before Finishing)

Run `just check` from the repository root and fix all diagnostics without
silencing them (if `just` is unavailable in the environment, run every command
inside `justfile`'s `check` recipe directly). Use `just fmt` to apply
formatting, and individual recipes like `just lint` or `just test` during
iteration; both pass extra arguments to cargo (`just test parity`).

Rules for the gate:

- Never put `#![deny(warnings)]` in source files; keep `-D warnings` in
  `justfile` and CI commands.
- When a lint suppression is genuinely justified, use `#[expect(lint_name,
  reason = "...")]` on the narrowest possible item.
- For conditional compilation (`cfg`) targets where a lint only triggers under
  certain features or OSes, use `#[cfg_attr(<cond>, expect(lint_name, reason =
  "..."))]`. Only fall back to `#[allow(lint_name, reason = "...")]` paired with
  `#[expect(clippy::allow_attributes, reason = "...")]` when `cfg_attr` cannot
  express the condition or on a wrapper module around `include!()`-generated
  code.

### 2. Library Scope

- Strict API hygiene, zero hidden I/O (accept
  caller-injected traits or buffers instead), no spawning OS threads, no
  hardcoded async runtime, and no heap allocations on hot paths. Use structured
  error types (manual `Display`/`Error` in zero-dependency crates, or
  `thiserror` if already in the crate's dependencies); never return
  `anyhow`/`eyre` from library APIs.

### 3. Ownership, Memory, and Borrowing

- Default to unique ownership and borrowing. Do not reach for `Rc`, `Arc`,
  `RefCell`, or `.clone()` merely to satisfy the borrow checker; justify shared
  ownership or interior mutability in the design.
- Prefer borrowed views in immutable function parameters (`&str`, `&[T]`, `&T`,
  `Option<&T>`).
- Keep zero-copy and hot-path code free of hidden heap allocations; prefer
  caller-provided slices or preallocated buffers.

### 4. Types, Traits, Macros, and Dependencies

- **Newtypes and structs:** Use newtypes (not `type` aliases) at public API
  boundaries and wherever two primitives of the same type could be accidentally
  swapped (units, IDs, indices, durations) or require construction-time
  validation. Do not wrap internal local variables in throwaway newtypes. Prefer
  named struct fields over tuples except for single-field newtypes and tiny
  local bindings.
- **Traits:** Define traits only for generics, `impl`/`dyn Trait` abstraction
  boundaries, test/platform seams, or `*Ext` extension traits. Never create
  single-implementation internal traits (`FooService` + `FooServiceImpl`) solely
  to organize methods; use inherent `impl` blocks. Prefer static dispatch (`T:
  Trait` / `impl Trait`) over `dyn Trait` in libraries unless runtime
  heterogeneity or binary size requires dynamic dispatch.
- **`#[non_exhaustive]`:** Apply only to externally published, semver-stable
  public APIs. Do not add `#[non_exhaustive]` to workspace-internal enums or
  structs; preserve compiler exhaustiveness checking.
- **Macros:** Preference order is plain Rust, then `macro_rules!`, then
  `proc_macro`. Standard `#[derive(...)]` macros are encouraged; custom macros
  are allowed only when functions, traits, generics, or `const` cannot eliminate
  real boilerplate.
- **Dependencies:** Never add a new crate to `Cargo.toml` without explicit
  approval. When adding multi-feature crates (e.g., async runtimes, HTTP,
  serialization, CLI parsers), set `default-features = false` and enable only
  the required features.

### 5. Errors, Panics, and `unsafe`

- Choose failure modes strictly by contract:
  - `Option<T>`: obvious single-cause absence or failure where the function name
    makes the reason unmistakable (lookup miss, `checked_add`). If the failure
    mode is ambiguous, return `Result<T, E>` with a named error type.
  - `Result<T, E>`: recoverable failures where the caller needs context. Prefer
    `Copy` error types in low-level libraries when errors do not need
    heap-allocated context.
  - `panic!` / `assert!`: violated internal invariants and programmer bugs only,
    never malformed external input.
- Never use bare `.unwrap()` outside tests. Do not check `is_some()`/`is_ok()`
  and then `.expect()`; destructure with `if let`, `let ... else`, or `match`.
  When a real program invariant guarantees success, use `.expect("invariant:
  <why this cannot fail>")` rather than silently swallowing failure.
- Give `assert!` meaningful failure context without restating the boolean
  expression.
- Never use `panic::catch_unwind` for normal control flow (permitted only at
  `extern "C"` FFI boundaries to prevent UB), never recover from a poisoned
  `Mutex`, and never use pre-`main` initialization (`ctor`).
- **`unsafe`:** Add `#![forbid(unsafe_code)]` at the crate root of every crate
  that does not require `unsafe`. Where `unsafe` is strictly necessary (FFI,
  SIMD, hardware/kernel I/O, or a benchmark-proven win), isolate it behind a
  minimal safe abstraction. Every `// SAFETY:` comment must cite the exact
  upstream invariant upheld, and every `unsafe fn` / `unsafe trait` must
  document `# Safety`.

### 6. Code Clarity, Visibility, and Scope Discipline

- **Visibility and deletion:** Default to private or `pub(crate)` visibility.
  Delete unused code, obsolete wrappers, and dead shims rather than retaining
  them or suppressing `dead_code`.
- **Change scope:** Do not refactor, rename, or reformat code outside the scope
  of the requested task.
- **Readability:** Keep `use` imports at module top. Add explicit types on
  ambiguous `.into()`, `.parse()`, or complex iterator pipelines (prefer typed
  `let` bindings over turbofish where readable). Break up multi-stage iterator
  chains into named bindings or `for` loops; prefer `for` loops over
  `.for_each()` unless internal iteration is a measured hot-path win.
- **Documentation:** Never write tautological comments that restate the symbol
  name (e.g., `/// Returns the length.`). Document *why*, invariants, `#
  Errors`, `# Panics`, and `# Safety`.
