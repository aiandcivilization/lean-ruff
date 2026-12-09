# Integration with lean-math-cli

`lean-math-cli` drives `lean-ruff` as an external binary. It runs the linter
before elaboration and blocks compilation when error-severity diagnostics
remain.

The integration locates the binary in this order:

1. `LEAN_RUFF_BIN`, if set.
2. `lean-ruff` in `PATH`.
3. `~/.cargo/bin/lean-ruff`.
4. `~/.local/bin/lean-ruff`.
5. `~/autoresearch_labs/lean-ruff/target/release/lean-ruff`.

## `lean-math-cli lint`

```bash
lean-math-cli lint <paths> [--fix] [--unsafe-fixes] [--verify] [--pedantic]
```

This is a thin wrapper around:

```bash
lean-ruff <paths> --format json --quiet \
  [--fix] [--unsafe-fixes] [--verify] [--pedantic]
```

Behaviour:

- It runs `lean-ruff` once for all paths, with a 600 s timeout.
- It accepts `lean-ruff` exit codes `0` and `1`; anything else is a wrapper
  error.
- It parses the JSON report and prints a tabular report with `ok`, `count`,
  `errors`, `warnings`, `fixed`, `binary` and one row per diagnostic.
- `ok` is false when at least one diagnostic has severity `error`. In that case
  the wrapper exits `1`.
- `--unsafe-fixes` and `--verify` require `--fix`; the wrapper exits `2`
  otherwise.
- A missing `lean-ruff` binary exits `2`.
- `--format`, `--diff`, `--no-cache` and `--quiet` are not exposed by the
  wrapper. JSON is always used internally; the text output is the wrapper's
  table.
- The 600 s timeout covers the whole invocation. With `--verify`, files are
  checked sequentially, so a large run can hit the limit.

Typical use:

```bash
lean-math-cli lint lean/ --fix
lean-math-cli lint lean/ --fix --unsafe-fixes --verify
```

## `lean-math-cli check`

```bash
lean-math-cli check <files> --strict [--no-lint] [--lint-unsafe]
```

By default, `check` runs a `lean-ruff` preflight before elaboration:

```bash
lean-ruff <files> --format json --quiet --fix
```

With `--lint-unsafe`, the preflight becomes:

```bash
lean-ruff <files> --format json --quiet --fix --unsafe-fixes
```

The preflight never passes `--verify` and never enables `--pedantic`.

Then:

1. If at least one diagnostic has severity `error`, `check` prints the blocking
   rows (at most 20, then a count) and exits `1` before elaboration.
2. Otherwise it runs the normal Lean check, with `--strict` passed through.
3. `--no-lint` skips the preflight completely, including the blocking check.

The preflight error message looks like this:

```text
error: [lint] 1 blocking malformation(s); compilation aborted
  lean/Foo.lean:3:10: SYN006 Delimiter `(` is closed by `]`
next: run 'lean-math-cli lint <file> --fix' or fix the reported syntax
```

Only error diagnostics block. Warnings such as I001, I002, F401, UP001,
PERF002 and PERF003 do not stop elaboration.

With `--lint-unsafe`, `check` snapshots the files before the preflight. If Lean
still fails after an unsafe rewrite, it restores the original bytes and prints
a warning before exiting 1. Safe-only preflights are not rolled back.

### Why `--no-lint` matters for `--verify`

`lean-ruff --verify` calls:

```bash
lean-math-cli check <file> --strict --no-lint
```

Without `--no-lint`, `check` would run its own `lean-ruff --fix` preflight,
which could invoke `lean-math-cli` again. `--no-lint` breaks that recursion and
keeps verification to one elaboration per file.

## Environment variables

| Variable | Effect |
|---|---|
| `LEAN_RUFF_BIN` | Explicit path to the `lean-ruff` binary. Checked first. |
| `LEAN_RUFF_REQUIRED=1` | In `check`, any preflight failure is fatal instead of a warning: missing binary, crash, timeout or invalid JSON. |

Without `LEAN_RUFF_REQUIRED`, a missing binary or an execution failure prints a
warning and lets `check` continue. Use `LEAN_RUFF_REQUIRED=1` in CI, or a direct
`lean-math-cli lint` call when lint failures must be fatal.

## JSON contract

`lean-ruff --format json` prints a pretty-printed object:

```json
{
  "version": 1,
  "files": 67,
  "fixed": 4,
  "errors": 0,
  "warnings": 2,
  "diagnostics": [
    {
      "file": "lean/Example.lean",
      "line": 12,
      "column": 3,
      "code": "UP001",
      "severity": "warning",
      "message": "`push_neg` is deprecated in Mathlib v4.33.1: use `push Not`",
      "fixable": true,
      "applicability": "safe"
    }
  ]
}
```

| Field | Meaning |
|---|---|
| `version` | Report schema version. Currently `1`, not the package version. |
| `files` | Number of `.lean` files analysed. |
| `fixed` | Number of fixes applied, not files changed or edits made. |
| `errors` | Remaining diagnostics with severity `error`. |
| `warnings` | Remaining diagnostics with severity `warning`. |
| `diagnostics` | One row per remaining diagnostic. |

Diagnostic row fields:

| Field | Meaning |
|---|---|
| `file` | Path as passed to the walker. |
| `line`, `column` | 1-based position of the diagnostic range start. |
| `code` | Rule code, for example `I001`. |
| `severity` | `error` or `warning`. |
| `message` | Human-readable text. |
| `fixable` | True when a fix exists, whether Safe or Unsafe. |
| `applicability` | `safe`, `unsafe`, or `null` when no fix exists. |

With `--fix`, diagnostics describe the final source after fixes. The process
still exits `1` when error-severity diagnostics remain.

## Copy-paste CI

This job lints a repository with `lean-ruff` alone. It does not install Lean or
Mathlib.

```yaml
name: lean-ruff

on:
  push:
  pull_request:

permissions:
  contents: read

jobs:
  lint:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4

      - uses: dtolnay/rust-toolchain@stable

      - name: Cache cargo and target
        uses: actions/cache@v4
        with:
          path: |
            ~/.cargo/bin
            ~/.cargo/registry
            ~/.cargo/git
            target
          key: ${{ runner.os }}-cargo-${{ hashFiles('**/Cargo.lock') }}
          restore-keys: |
            ${{ runner.os }}-cargo-

      - name: Install lean-ruff
        run: cargo install --git https://github.com/aiandcivilization/lean-ruff --locked

      - name: Lint
        run: lean-ruff lean/ --format text
```

If the CI image already provides `lean-math-cli` and the Lean toolchain, replace
the last step with:

```yaml
      - name: Lint and check
        run: |
          lean-math-cli lint lean/ --fix
          lean-math-cli check lean/Main.lean --strict
```

The standalone job has no Mathlib checkout, so the import graph only contains
local `lean/` modules. Import rules still run, but full I001 symbol expansion
and I002 across Mathlib need `.lake/packages/` to be present. Cache or restore
`.lake/packages/` before linting if you need the full graph.
