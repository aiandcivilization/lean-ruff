# Changelog

All notable changes to this project are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
This project uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.3.0] - 2026-12-10

### Added

- Read Lean 4 `.olean` v2 modules instead of regex-scanning their sources.
  The reader decodes only `ModuleData.{imports, constNames, extraConstNames,
  entries}` and skips `constants`, so it gets every exported constant that
  Mathlib actually generates (`@[to_additive]`, `deriving`, `simp` lemmas,
  `structure` projections) plus the extension table used for import safety:
  instances, notations, `simp`, `ext`, `norm_cast`, `positivity`, `gcongr`.
  Source scanning stays as the fallback for modules without a built `.olean`.
- Alias pairs are read from the Lean and Batteries alias extensions, so
  `alias` renames feed the deprecation suggestions.
- Per-module capability flags (`ModuleFlags`) stored in the index.

### Changed

- Tactic detection is token-based. A regex word boundary matched `Nat.choose`
  as the `choose` tactic, and missed `ring_nf!`; both are fixed.
- Umbrella splitting re-adds the providers of the symbols the file really
  uses, including projections such as `(p + 1).primeFactors`. A projection
  with one provider adds that module; two or three possible providers keep
  the umbrella; four or more are treated as generic dot notation.
- `remove_unused_tactic_imports` now marks the fix unsafe: a tactic module
  also exports lemmas and instances.
- `check` keeps `Mathlib.Tactic` when no mapped tactic is used instead of
  replacing it with nothing.

### Fixed

- `Backbone.lean` (lab) lost `Nat.primeFactors` and
  `Nat.dvd_of_mem_primeFactors` when the aggressive fix pruned
  `Mathlib.Data.Nat.PrimeFin`: the index blamed `Nat.Prime.Basic`. The
  `.olean` index names the real provider, and the projection matcher sees
  `(p + 1).primeFactors`. The file now compiles after `--fix --unsafe-fixes`.
- Cache format version 7.

## [0.2.3] - 2026-12-09

### Changed

- Compact symbol table: one unique `symbols: Vec<String>`, `SymbolId` (`u32`)
  everywhere, `module_symbols: Vec<Vec<SymbolId>>`, a `Vec<ModuleId>` provider
  table, and a bitset for ambiguous short names.
- Package symbols are sorted and binary-searched; local symbols use a small
  map. The 200k-entry `HashMap<String, SymbolId>` is gone.
- The bincode cache is zstd-compressed (level 10). On the reference lab it
  drops from 74 MB to 5.2 MB (38 MB logical); warm runs drop from 0.6-1.1 s to
  0.19-0.25 s. Cache format version 6.
- Adds the `zstd` dependency.

## [0.2.2] - 2026-12-09

### Fixed

- Remove `Mathlib.Tactic.Omega` and `Mathlib.Tactic.NormCast` from the tactic
  table: `omega` and `norm_cast` are Lean 4 core / `Lean.Meta` tactics and
  those Mathlib modules do not exist in v4.33.1. T131 now splits its 8 imports
  to `Pow.Real` + `Positivity` and compiles.
- Map `filter_upwards` to its real module, `Mathlib.Order.Filter.Defs`.
- I001 skips modules that are absent from an indexed Mathlib instead of keeping
  the umbrella. It keeps the umbrella only for a module that exists but has no
  built `.olean`, or when no mapped module is available.
- The package cache is keyed only on the Lake manifest and toolchain. The local
  `lean/` tree is re-scanned and merged at runtime, so creating or editing a
  local proof no longer rebuilds the 74 MB package cache. Warm runs after a
  local edit take about 0.6-0.9 s instead of 11-13 s.
- Import rewrites (I001, I002, F401, SYN005) run only on the first fix pass,
  preventing later passes from peeling a parent after a child was removed.
- `lean-math-cli check --lint-unsafe` restores the original files when Lean
  fails after an unsafe preflight rewrite.

### Added

- Extract `@[deprecated]` targets and deprecated `alias` declarations from
  Mathlib metadata; TY001 repairs them with a safe fix. C133's
  `Nat.factorization_prod_pow_eq_self` is now rewritten to
  `Nat.prod_factorization_pow_eq_self` with no Lean warning.
- Capture `alias` and `alias ⟨a, b⟩` names in the declaration index.
- Validation on four real proofs: T132 (3 -> 2), C133 (3 -> 2 + deprecated
  rename), T131 (8 -> 2), and OEIS H1 (13 -> 2); all compile with
  `lake env lean` exit 0.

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

