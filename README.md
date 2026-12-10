<h1 align="center">lean-ruff</h1>

<p align="center">
  A Ruff/ty-inspired linter, import minimizer and syntax auto-fixer for Lean 4 and Mathlib.<br/>
  It analyses source text and the local import graph. It does not run Lean unless you pass <code>--verify</code>.
</p>

<p align="center">
  <a href="docs/hero-16x9.md">
    <img src="docs/hero-16x9.png" width="100%" alt="lean-ruff — a steampunk magnifying apparatus analyzing a Babylonian obsidian stele">
  </a>
</p>

- Safe by default: only semantics-preserving fixes run without a flag.
- Import-aware: builds a bitset DAG of `lean/` and `.lake/packages/*`.
- Fast after the first run: the index is cached and reused.
- Machine-readable: text, unified diff, or a stable JSON report.

## Quickstart

```bash
cargo install --git https://github.com/aiandcivilization/lean-ruff --locked
cd /path/to/lean-project
lean-ruff lean/
```

With no paths, `lean-ruff` scans `lean/` when that directory exists. The first
run builds the workspace index. Later runs use the cache and finish in under
a second on the reference lab.

Apply safe fixes:

```bash
lean-ruff lean/ --fix
```

Apply heuristic fixes and re-elaborate every changed file:

```bash
lean-ruff lean/ --fix --unsafe-fixes --verify
```

`--verify` rolls a file back to safe-only fixes, then to its original source,
if elaboration fails.

## Example

From an empty directory:

```bash
mkdir -p lean
cat > lean/Demo.lean <<'EOF'
def twice (x : Nat) := fun x, x + x
EOF
lean-ruff lean/Demo.lean
```

Output:

```text
lean/Demo.lean:1:24: SYN003 [*] Lean 3 lambda syntax `fun x,` is invalid in Lean 4: use `fun x =>`
lean-ruff: 1 file(s) in 12.24 ms, 0 fix(es) applied, 1 error(s), 0 warning(s)
```

`[*]` marks a safe fix; `[~]` marks an unsafe one. Apply the safe fix:

```bash
lean-ruff lean/Demo.lean --fix
cat lean/Demo.lean
# def twice (x : Nat) := fun x => x + x
```

## Architecture

```mermaid
flowchart LR
    CLI["lean-ruff CLI<br/>paths and flags"] --> FILES["File discovery<br/>ignore walker"]
    FILES --> LEX["Lexer<br/>mask comments and strings"]
    INDEX["Workspace index<br/>.lake/packages + lean/"] --> RULES
    CACHE[("zstd bincode cache<br/>.autoresearch/")] <--> INDEX
    LEX --> RULES["Rules<br/>syntax, imports, symbols, soundness"]
    RULES --> FIX["Fixer<br/>safe/unsafe, 5 passes"]
    FIX --> OUT["Output<br/>text, JSON, diff"]
    FIX -. "--verify" .-> VERIFY["lean-math-cli check<br/>one file at a time"]
```

Source files are masked once, then checked by all rules. File analysis runs in
parallel. Writes and `--verify` run sequentially. See
[`docs/architecture.md`](docs/architecture.md) for the data flow and cache rules.

## Install

Requires Rust 1.82 or newer. From GitHub:

```bash
cargo install --git https://github.com/aiandcivilization/lean-ruff --locked
```

From a checkout, use `cargo install --path .`. The binary is installed as
`lean-ruff`, usually in `~/.cargo/bin`.

Linting does not require a Lean toolchain. For import analysis, keep the
project's `lean/` and `.lake/packages/` trees in place. `--verify` needs
`lean-math-cli` (or `lean-cli`) on `PATH`, or its path in `LEAN_MATH_CLI`.

## Commands

| Command or flag | Behaviour |
|---|---|
| `lean-ruff [paths]` | Lint files or directories. Default: `lean/`. |
| `--fix` | Apply safe fixes and write changed files. |
| `--unsafe-fixes` | Also apply heuristic fixes. Requires `--fix`. |
| `--verify` | Re-elaborate each changed file, then roll back on failure. Requires `--fix`. |
| `--diff` | Print a unified diff instead of writing. Requires `--fix`. |
| `--format text\|json` | Output format. Default: `text`. |
| `--no-cache` | Rebuild the index in memory, ignoring the cache. |
| `--quiet` | Suppress the summary line on stderr. |
| `--pedantic` | Enable noisy TY001-C unknown-symbol suggestions. |

`--diff` cannot be combined with `--format json`. Exit codes: `0` no errors,
`1` error diagnostics remain (or a write failed), `2` usage error.

The JSON report is documented in [`docs/integration.md`](docs/integration.md#json-contract).

## Rules

| Code | Severity | Fix | Checks |
|---|---|---|---|
| I001 | Warning | Unsafe | Split `Mathlib` / `Mathlib.Tactic` umbrellas into used modules |
| I002 | Warning | Safe | Remove imports already reachable transitively |
| F401 | Warning | Safe / Unsafe | Unused tactic imports (Safe); exclusive-cone leaf pruning (Unsafe) |
| UP001 | Warning | Safe | `push_neg` to `push Not` |
| TY001 | Error / Warning | Safe / Unsafe | Curated renames, missing `₀`, and pedantic suggestions |
| SYN001 | Error | Safe | Duplicated `:= by := by` |
| SYN002 | Error | Unsafe | Corrupted paste such as `omega = by` |
| SYN003 | Error | Safe | Lean 3 lambda syntax `fun x,` |
| SYN005 | Error | Safe | Import after a declaration; hoist it to the header |
| SYN006 | Error | None | Unclosed comment, unbalanced delimiter, bad `end` |
| PERF002 | Warning | None | `nlinarith` can explode on a quadratic context |
| PERF003 | Warning | Unsafe | Replace closed `norm_num` with `rfl` |
| SOUND001 | Error | None | `sorry`, `native_decide`, `unsafe`, and related escapes |

There is intentionally no SYN004: `[1, 2,]` is valid Lean 4 v4.33.1. See
[`docs/rules.md`](docs/rules.md) for triggers, fix applicability and false
positives.

## Performance

Measured on a real 67-file Lean lab with Mathlib v4.33.1:

| Measurement | Result |
|---|---|
| First index build, cold disk | about 15-24 s |
| Full run with a cached index | 0.2 to 0.4 s |
| Index cache on disk | about 5 MB (zstd; 38 MB logical) |

Numbers depend on CPU, disk, Mathlib version and file count. Method and caveats:
[`docs/benchmark.md`](docs/benchmark.md).

## Limitations

- Analysis is lexical and graph-based, not type-aware. It does not elaborate.
- Import suggestions need Mathlib sources in `.lake/packages`; Lean core names
  are mostly absent from the index.
- I001 and F401 leaf pruning are heuristic and marked Unsafe. Run `--verify`
  before trusting them in CI.
- I001 keeps the umbrella when a selected module exists but has no built
  `.olean`, or when no mapped module is available. Modules absent from an
  indexed Mathlib (`omega`, `norm_cast`) are skipped as core tactics.
- `--verify` is only as strict as `lean-math-cli check --strict`. It does not
  prove semantic equivalence.
- Import rewrites emit plain `import` lines. `public`, `meta` and `all`
  qualifiers are not preserved.
- The verifier is sequential by design. Each Lean worker can use several GB
  of RAM.
- This is a linter and fixer, not a formatter or a proof checker.

## Repository map

| Path | Contents |
|---|---|
| `src/main.rs` | CLI, file discovery, output, writes, verification and rollback |
| `src/lib.rs` | Public crate surface |
| `src/text_size.rs` | Byte offsets, ranges and line/column lookup |
| `src/diagnostics.rs` | Diagnostics, edits, fixes, severity and applicability |
| `src/lexer.rs` | Masking, imports, identifiers and structural checks |
| `src/metadata.rs` | Fast import and declaration scan for index building |
| `src/index.rs` | Module DAG, bitset closure, symbol-ID table and zstd cache |
| `src/rules/` | Syntax, imports, symbols, performance and soundness rules |
| `src/fixer.rs` | Atomic edit application and the five-pass fixpoint |
| `docs/` | Architecture, rules, verification, integration and benchmark notes |
| `.github/workflows/` | Format, clippy, test and release-build CI |
| `tests/cli.rs` | Seven end-to-end CLI tests on a temporary Lake workspace |

## Documentation

| Document | Purpose |
|---|---|
| [`docs/architecture.md`](docs/architecture.md) | Modules, data flow, bitset DAG, cache and fixer |
| [`docs/rules.md`](docs/rules.md) | Every rule, severity, fix safety and known limits |
| [`docs/verification.md`](docs/verification.md) | `--verify`, rollback, RAM and exit codes |
| [`docs/integration.md`](docs/integration.md) | `lean-math-cli lint` and `check` integration |
| [`docs/benchmark.md`](docs/benchmark.md) | Measured performance and method |
| [`docs/validation.md`](docs/validation.md) | Real `lake env lean` compiles after import rewrites |
| [`CONTRIBUTING.md`](CONTRIBUTING.md) | Build, test, lint and rule checklist |
| [`CHANGELOG.md`](CHANGELOG.md) | Release history |
| [`SECURITY.md`](SECURITY.md) | Supported versions and reporting |

## License

MIT. See [`LICENSE`](LICENSE).
