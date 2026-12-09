# Changelog

All notable changes to this project are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
This project uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.1] - 2026-12-09

### Fixed

- I001 no longer splits `Mathlib` or `Mathlib.Tactic` into a module that is
  absent from the workspace or has no built `.olean`. It keeps the umbrella
  and emits a warning naming the missing modules. Found by recompiling T131,
  where `Mathlib.Tactic.Omega` does not exist in the v4.33.1 snapshot.
- Import planning skips `Mathlib` and `Mathlib.Tactic` in exclusive-cone leaf
  pruning, so F401 cannot remove an umbrella that I001 deliberately kept.

### Added

- Unit and CLI tests for the `.olean` availability gate.
- `docs/validation.md` with real `lake env lean` results for T132, C133 and
  T131.

## [0.2.0] - 2026-12-09

Initial public release.

### Added

- `lean-ruff` CLI for Lean 4 and Mathlib source trees.
- Parallel file analysis with text, JSON and unified-diff output.
- Safe fix mode and opt-in `--unsafe-fixes`.
- `--verify` re-elaboration through `lean-math-cli check --strict --no-lint`,
  with rollback to safe-only fixes and then to the original source.
- Workspace index over `lean/` and `.lake/packages/*`, stored as a bincode
  cache in `.autoresearch/lean_ruff_index.bin`.
- Bitset transitive closure of the module import graph.
- Five-pass fixpoint with atomic, non-overlapping, right-to-left edits.
- Import minimizer with umbrella splitting, transitive reduction and
  exclusive-cone leaf pruning.
- `--format json` report with schema version `1`.
- `--no-cache`, `--quiet` and `--pedantic` flags.

### Rules

- I001: split `Mathlib` and `Mathlib.Tactic` umbrellas (unsafe fix).
- I002: remove transitively redundant imports (safe fix).
- F401: remove unused tactic imports (safe) and prune exclusive-cone leaves
  (unsafe).
- UP001: rewrite `push_neg` to `push Not` (safe fix).
- TY001: curated Mathlib renames (safe), missing `₀` suffix (unsafe), and
  opt-in Levenshtein suggestions (unsafe, `--pedantic`).
- SYN001: collapse duplicated `:= by := by` (safe fix).
- SYN002: repair corrupted tactic splices such as `omega = by` (unsafe fix).
- SYN003: convert Lean 3 `fun x,` to `fun x =>` (safe fix).
- SYN005: hoist imports that appear after a declaration (error, safe fix).
- SYN006: report unclosed comments, unbalanced delimiters and bad `end`
  (error, no fix).
- PERF002: warn on `nlinarith`.
- PERF003: rewrite closed `norm_num` proofs to `rfl` (unsafe fix).
- SOUND001: block `sorry`, `native_decide`, `unsafe` and related escapes.

### Integration

- `lean-math-cli lint <paths>` wrapper with `--fix`, `--unsafe-fixes`,
  `--verify` and `--pedantic`.
- `lean-math-cli check` runs a `lean-ruff --fix` preflight before elaboration.
- Blocking on remaining error-severity diagnostics.
- `--no-lint` and `--lint-unsafe` controls.
- `LEAN_RUFF_BIN` and `LEAN_RUFF_REQUIRED` environment variables.

### Performance

- Measured on a 67-file Lean lab with Mathlib v4.33.1: first index build about
  24 s on a cold disk, cached full run 0.5 to 0.9 s, cache about 73 MB.

### Notes

- There is no SYN004. A trailing comma in a list such as `[1, 2,]` is valid
  Lean 4 v4.33.1 and must not be flagged.
- The crate forbids `unsafe` Rust and builds with `unsafe_code = "forbid"`.

