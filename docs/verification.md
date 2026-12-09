# Verification

`lean-ruff` never invokes Lean during normal linting. It only spawns a verifier
when `--verify` is present. Verification is an optional safety net for fixes
that change imports.

## Preconditions

```bash
lean-ruff lean/ --fix --verify
lean-ruff lean/ --fix --unsafe-fixes --verify
```

- `--verify` requires `--fix`. Without `--fix`, the CLI exits `2`.
- `--verify` with `--diff` writes nothing, so no verification runs.
- Verification applies only to files that changed on disk.
- Each file is verified sequentially, not in parallel.

## What runs

For every changed file, `lean-ruff` runs:

```bash
lean-math-cli check <file> --strict --no-lint
```

from the repository root. The command has a 300 s timeout. `--no-lint` is
essential: it stops `lean-math-cli check` from running its own `lean-ruff`
preflight and recursing.

A file passes only when both conditions hold:

1. the process exits successfully, and
2. its stdout contains `ok: true`.

This is the contract with `lean-math-cli`. If a future wrapper changes the
output text, verification can fail even on a valid file. Keep the wrapper and
`lean-ruff` versions in step.

`--strict` asks `lean-math-cli` for zero `sorry`, zero soundness warnings and
standard axioms on all theorems. It is stricter than elaboration alone.

## Finding the verifier

`lean-ruff` looks for a verifier in this order:

1. `LEAN_MATH_CLI`, if it points to an existing file.
2. `lean-math-cli` in `PATH`.
3. `lean-cli` in `PATH`.
4. The same two names in `~/.elan/bin`.
5. The same two names in `~/.local/bin`.

If no verifier is found, `lean-ruff` prints a warning and keeps the fixes
unverified. It does not fail the run. To require verification in CI, check for
the binary yourself:

```bash
command -v lean-math-cli >/dev/null || {
  echo "lean-math-cli is required for --verify" >&2
  exit 1
}
lean-ruff lean/ --fix --unsafe-fixes --verify
```

## Rollback ladder

`lean-ruff` applies the full fix set first. If verification fails, it tries
progressively more conservative results.

| Step | Action | Result |
|---|---|---|
| 1 | Apply all eligible fixes and write the file | Verify the full fix set |
| 2 | On failure, recompute fixes from the original with Safe applicability only | Write and verify the safe-only source |
| 3 | If safe-only passes | Keep it; report the safe fix count |
| 4 | If safe-only fails, or cannot be written | Restore the original source |
| 5 | If no verifier is available | Keep the full fix set; print a warning |

Details:

- The safe-only pass uses `fix_file_loop` with `Applicability::Safe`. It can
  still apply syntax fixes and I002, but never I001, F401 leaf pruning, TY001-B
  or TY001-C.
- If the safe-only source is identical to the original, or its write fails, the
  original is restored.
- If the safe-only source cannot be verified because the verifier cannot be
  spawned, it is kept with a warning.
- A timeout counts as a verification failure and starts the rollback ladder.
- After a restore, diagnostics are recomputed from the original source and the
  applied-fix count is reset to zero.

The final diagnostics describe the source that the run reports: the file on
disk after a write, or the in-memory result for `--diff`. If the restored
original contains errors, the run exits `1`.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | No error-severity diagnostic remains and no write failed |
| `1` | At least one error-severity diagnostic remains, or a write failed |
| `2` | Usage error, such as `--verify` without `--fix` |

A verification failure does not have its own exit code. It changes the file and
the diagnostics; the normal exit rules then apply. A missing verifier does not
change the exit code either.

`--diff` prints a unified diff and exits according to the diagnostics produced
after in-memory fixes. It does not write and does not verify.

## RAM and parallelism

Verification is sequential on purpose. A single Lean worker can allocate
several gigabytes while elaborating Mathlib imports. Running one worker per
file in parallel can exhaust RAM and trigger the OOM killer.

- Do not run several `lean-ruff --verify` jobs against the same project at once.
- Do not put `--verify` inside a matrix of parallel CI jobs that share a runner.
- The analysis phase is parallel and cheap; the verifier phase is the memory
  bottleneck.
- The 300 s timeout is per file. A cold Mathlib import can exceed it on a slow
  disk; the file is then rolled back.

If verification is too slow, first run `lean-math-cli check` once to warm the
project, or verify a smaller path set.

## Recommended workflow

During editing:

```bash
lean-ruff lean/ --fix
```

Before a commit with import changes:

```bash
lean-ruff lean/ --fix --unsafe-fixes --diff
```

Review the diff, then apply with verification:

```bash
lean-ruff lean/ --fix --unsafe-fixes --verify
```

For a single file:

```bash
lean-ruff lean/Example.lean --fix --unsafe-fixes --verify
```

`--verify` is a rollback mechanism, not a proof of semantic equivalence. It
re-elaborates the file, which catches many broken import edits, but it cannot
prove that a heuristic import is the smallest correct one.
