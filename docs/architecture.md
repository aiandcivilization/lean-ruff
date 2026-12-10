# Architecture

`lean-ruff` has a functional core and an imperative shell. The core turns a
source string plus an immutable workspace index into diagnostics. The shell
discovers files, builds or loads the index, applies fixes, writes files and
runs the optional verifier.

## Module map

| Module | Responsibility |
|---|---|
| `src/main.rs` | CLI parsing, file discovery, repo-root detection, output, writes, `--verify` and rollback |
| `src/lib.rs` | Public crate surface and re-exports |
| `src/text_size.rs` | `TextSize` (UTF-8 byte offset in `u32`), `TextRange` and `LineIndex` |
| `src/diagnostics.rs` | `Severity`, `Applicability`, `Edit`, `Fix` and `Diagnostic` |
| `src/lexer.rs` | One-pass masker and lightweight Lean 4 scanner |
| `src/metadata.rs` | Fast import and declaration scan used only by the index builder |
| `src/index.rs` | Module graph, bitset transitive closure, symbol map and binary cache |
| `src/rules/mod.rs` | Rule dispatch, `CheckOptions`, diagnostic sorting |
| `src/rules/imports.rs` | I001, I002, F401 and SYN005 import logic |
| `src/rules/syntax.rs` | SYN001, SYN002, SYN003, SYN006 and UP001 |
| `src/rules/symbols.rs` | TY001 curated renames, `₀` suffix and Levenshtein suggestions |
| `src/rules/soundness.rs` | SOUND001, PERF002 and PERF003 |
| `src/fixer.rs` | Non-overlapping edit application and the fixpoint loop |

## Data flow

1. **Parse the CLI and validate flags.** `--unsafe-fixes`, `--verify` and
   `--diff` all require `--fix`. `--diff` is rejected with `--format json`.
2. **Find the repository root.** Starting from the first path, walk ancestors
   until a directory contains `lake-manifest.json` or `lean-toolchain`. Fall
   back to the current directory.
3. **Load or build the workspace index.** The index covers the local `lean/`
   tree and every package under `.lake/packages/`. It is cached in
   `.autoresearch/lean_ruff_index.bin`.
4. **Discover files.** Paths may be files or directories. Directories are
   walked with the `ignore` crate, including hidden files, following symlinks,
   and skipping `.git`, `.lake`, `.venv`, `target`, `node_modules`,
   `__pycache__`, `.pytest_cache` and `.ruff_cache`. Only `.lean` files are
   kept, then sorted and deduplicated.
5. **Analyse each file in parallel.** One lexer pass produces a masked source,
   an import-free body, imports, identifiers, namespace/section scopes and
   structural errors. Every rule reads that `LexedFile` and the shared index.
   Diagnostics are sorted by byte range, then code.
6. **Fix if requested.** The fixer applies eligible fixes right to left,
   re-lints, and repeats for at most five passes. Analysis of different files
   is independent, so it runs in parallel with `rayon`.
7. **Write sequentially.** Outcomes are sorted by path first. `--diff` prints a
   unified diff and writes nothing. Otherwise changed files are written one at
   a time.
8. **Verify sequentially if requested.** Each changed file gets one
   `lean-math-cli check` process. See `docs/verification.md`.
9. **Report and exit.** Text or JSON goes to stdout; the summary goes to
   stderr unless `--quiet`. Exit `0` for clean or warning-only runs, `1` when
   an error-severity diagnostic remains or a write fails, `2` for usage errors.

## Lexing and masking

The lexer is deliberately not a parser. It makes one pass over the bytes and
produces:

- `masked`: the source with comments, strings and character literals replaced
  by spaces. Newlines and all byte offsets are preserved. Rules that use regex
  or search for identifiers run on this copy, so commented-out code and string
  contents do not produce diagnostics.
- `body`: `masked` with import lines blanked. Usage checks must not count the
  import statement itself as a use of a symbol.
- `imports`: module name, full line range, and whether the statement appears
  after a declaration. `public`, `meta` and `all` prefixes are accepted.
- `idents`: identifiers including qualified names such as `Nat.succ`.
- `unclosed_block_comment`, `unbalanced_delims`, `scope_mismatches`: inputs
  for SYN006.
- `header_import_span`: the byte range from the first to the last header
  import, used as the diagnostic range for an import rewrite.

Nested block comments are tracked with a depth counter. Strings handle escapes.
Character literals are recognised only when the apostrophe is not part of an
identifier, so `foo'` keeps its apostrophe. Unicode brackets `⟨⟩` and `⦃⦄`
participate in delimiter matching.

The lexer never panics on malformed input. When a structural error prevents a
clean interpretation, rules still run on the masked text.

## Workspace index

### Module graph

`index::collect_modules` walks `lean/` and each directory under
`.lake/packages/`. A file `lean/Foo/Bar.lean` gets the module name `Foo.Bar`.
If two roots define the same module name, the first walk wins. Modules are
sorted by name and assigned a `ModuleId` (`u32`).

Direct import edges are kept only when the imported name exists in the index.
Self-imports are dropped, then edges are sorted and deduplicated. The graph is
a DAG in a valid Lean workspace; a workspace with a cycle still gets an index,
using a reachability fallback described below.

### `.olean` reader

Modules with a built `.olean` are indexed from the compiled artifact, not from
their source. `olean::parse` walks the compacted region and decodes only the
metadata of `ModuleData`:

| Field | Use |
|---|---|
| `imports` | direct import edges |
| `constNames`, `extraConstNames` | exported symbols |
| `entries` | non-empty environment extensions |

`constants` (the terms and proofs) is never read, so parsing a module costs a
file read instead of a regex scan. Extension names give conservative
capabilities per module: instances, notations, `simp`, `ext`, `norm_cast`,
`positivity` and `gcongr`. The Lean and Batteries alias extensions also yield
`alias` renames.

The layout is validated against Mathlib v4.33.1: 88-byte header, base address
at 80, root at 88; object header with the tag at byte 7 and the field count at
byte 6; arrays with the size at +16 and elements at +24; strings with the size
at +8 and bytes at +32. Every read is bounds-checked, and an unknown layout
falls back to `metadata::scan`.

### Bitset closure

`strict_ancestors[u]` is the set of modules reachable from `u` by following
imports, excluding `u` itself. It is stored as a `BitSet`: a `Vec<u64>` with one
bit per module. The operations used by the rules are `insert`, `remove`,
`contains`, `or_assign`, `and_not`, `count_ones` and `iter_ones`.

Construction uses a reverse topological order:

1. Compute the out-degree of every module and queue the modules with no
   outgoing imports.
2. Pop a module, emit it, and decrement the out-degree of every module that
   imports it. A module enters the queue when its out-degree reaches zero.
3. In that order, set each direct import bit, then OR in that import's already
   computed ancestor set.
4. For modules left out because of a cycle, run a DFS from the module and mark
   every reachable module except itself.

`module_weight[u]` is `strict_ancestors[u].count_ones()`. It estimates how much
a module pulls in. The symbol map uses it to prefer the lightest provider.

### Symbol map

For a source-only module, `metadata::scan` records imports, declaration names
(including short names), and conservative `has_instance` / `has_notation`
flags. When a `.olean` exists, the reader supplies the fully qualified
constants instead, so declarations generated by macros (`to_additive`,
`deriving`, `simp` lemmas, structure projections) are visible.

The index then builds:

- `module_symbols[u]`: declarations exported by module `u`.
- `all_known_symbols`: every declaration name, used to decide whether a name
  exists at all.
- `symbol_to_lightest_module`: for each symbol, the module with the smallest
  weight that exports it.
- `ambiguous_symbols`: symbols exported by more than one module.
- `symbols_by_namespace`: full names grouped by their last namespace, used by
  the opt-in Levenshtein rule without scanning every Mathlib name.

`provider_of` refuses to guess when an unqualified short name is ambiguous.
TY001 uses the extracted `@[deprecated]` map first, then the curated rename
table as a fallback when the old name is absent and the replacement is present.

## Cache

The cache is a **zstd-compressed** `bincode` serialization of the package
`WorkspaceIndex` at:

```text
.autoresearch/lean_ruff_index.bin
```

It is a **package-only** index and carries `cache_version` (currently `6`).
The symbol table is compact: one `symbols: Vec<String>`, `SymbolId` (`u32`)
values everywhere, a `Vec<ModuleId>` provider table, a bitset for ambiguous
short names, and a small map for the local symbols appended after the sorted
package prefix. The package prefix is binary-searched; the 200k-entry
`HashMap<String, SymbolId>` is gone. On the reference lab the file is 5.2 MB
compressed (38 MB logical).
A cache is reused only when both of these match:

- the cache version,
- a SHA-256 over `lake-manifest.json`, `lean-toolchain`, `lakefile.toml` and
  `lakefile.lean` (each file is skipped if absent).

The local `lean/` tree is re-scanned and merged into the package index at
runtime. It is never serialized into the cache, so editing or creating a local
proof does not rebuild the package index.

If reading or deserializing fails, or any check differs, the index is rebuilt
and the cache is overwritten. `--no-cache` calls `WorkspaceIndex::build`, which
rebuilds in memory and does not touch the cache file.

Known limit: package sources under `.lake/packages/` are not fingerprinted
directly. A change there is detected only when the Lake manifest, toolchain or
lakefile changes. Delete the cache after editing a package in place;
`--no-cache` bypasses it for one run.

The cache is a local performance artefact. It is ignored by `.gitignore` and
must not be committed.

## Rules and diagnostics

`rules::check_source_with_options` lexes once, then runs:

1. `syntax::check`
2. `imports::check`
3. `symbols::check`
4. `soundness::check`

Each rule pushes `Diagnostic` values with a byte range, a code, a severity and
an optional `Fix`. The list is sorted by `(range.start, range.end, code)`.
Diagnostic line and column are computed only when output is rendered, using
`LineIndex` and `memchr`; columns count UTF-8 bytes, not Unicode scalar values.

`Fix` holds one or more `Edit` values and an `Applicability`:

- `Safe`: semantics-preserving by construction.
- `Unsafe`: heuristic, requires `--unsafe-fixes`.
- `DisplayOnly`: never applied automatically. No current rule uses it.

Import rules cooperate. A file gets at most one import-rewrite diagnostic. Its
code is the first reason recorded, while its message lists every reason, so an
I001 message can also mention F401 and I002 changes. The fix is Unsafe if any
change in the plan is Unsafe.

## Fixer atomicity

`fixer::apply_once` follows these steps:

1. Keep only diagnostics whose fix applicability is at or below the requested
   maximum (`Safe` by default, `Unsafe` with `--unsafe-fixes`).
2. Sort fixes by the minimum start offset of their edits, descending.
3. Reject any fix whose edits are out of bounds or not on UTF-8 boundaries.
4. If any edit overlaps a range already applied, skip the **whole** fix. This
   matters for import rewrites, which combine one insertion with several
   deletions.
5. Apply the accepted fix's edits from right to left, then record all its
   ranges as applied.
6. Re-lint and repeat, up to five passes. Stop early when no fix applies or the
   source no longer changes.

Right-to-left application keeps earlier byte offsets valid. A fix that is
skipped because it collides with another fix can be reconsidered on the next
pass, after the source has changed. `FixResult.applied` counts fixes, not
individual edits.

## Why analysis is parallel and writes are sequential

File analysis is CPU-bound, reads an immutable index, and touches no shared
mutable state. `rayon` runs it across files. The index build itself also scans
metadata in parallel.

Writes are sequential for three reasons: deterministic error reporting, no
interleaved writes to the same tree, and a simple place to run rollback. The
`--verify` step is sequential on purpose. Each Lean worker can allocate several
gigabytes, so running one verifier per file in parallel would exhaust memory on
ordinary machines. Analysis parallelism must not be reused for elaboration.
