# Contributing

Contributions are welcome. Keep changes small, tested and consistent with the
existing rule engine.

## Prerequisites

- Rust 1.82 or newer. The repository pins `stable` in `rust-toolchain.toml`.
- `rustfmt` and `clippy` components.
- No Lean or Mathlib installation is needed for the unit tests.

## Build and test

```bash
cargo build
cargo test
```

Release build:

```bash
cargo build --release
```

Run one test by name:

```bash
cargo test fixes_duplicate_by
```

Most tests create temporary workspaces with `tempfile` and call
`WorkspaceIndex::build`. They do not invoke Lean.

## Format and lint

```bash
cargo fmt --all
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
```

CI runs the same commands. A warning is a failure.

## Adding a rule

1. Choose a new code. Codes are stable API: do not reuse or renumber one.
   There is intentionally no SYN004; see `docs/rules.md`.
2. Put the check in the matching module under `src/rules/`. Use the existing
   `LexedFile`; do not add a second lexer pass.
3. Emit a `Diagnostic` with a precise byte range, a clear message and the
   correct `Severity`.
4. Add a `Fix` only when the edit is mechanical. Mark it `Safe` only when it
   preserves semantics by construction. Everything heuristic is `Unsafe`.
5. Add tests for:
   - a positive match,
   - a negative case that must stay quiet,
   - the exact fixed output when a fix exists,
   - a false-positive guard if the rule is regex-based.
6. Update `docs/rules.md` and the rules table in `README.md`.
7. Add an entry under `Unreleased` in `CHANGELOG.md` if the change is
   user-visible.
8. Run `cargo fmt --check`, clippy and `cargo test`.

Rules must not panic on malformed input. Keep byte offsets valid UTF-8
boundaries. Comments and strings are already masked; do not re-implement that
logic inside a rule.

If you change the `WorkspaceIndex` layout or its serialized fields, bump
`CACHE_VERSION` in `src/index.rs`. Otherwise old caches will deserialize into
the wrong shape.

## Commit style

Use Conventional Commits in the imperative mood:

```text
feat: add a duplicate-section rule
fix: keep public qualifier when hoisting imports
docs: document the verification rollback ladder
test: cover trailing comma in lists
refactor: split import planning from rewriting
perf: avoid cloning ancestor bitsets
chore: bump bincode
```

Keep the subject under 72 characters. One logical change per commit. Explain
the why in the body when the change is not obvious.

## Pull requests

- Describe the rule or bug, the expected behaviour and the tests you ran.
- Include a before/after example for a new diagnostic or fix.
- Call out any change to fix applicability or cache format.
- Do not commit `.autoresearch/`, `target/`, editor settings or generated
  binaries.

## License

By contributing, you agree that your contribution is licensed under the MIT
License in `LICENSE`.
