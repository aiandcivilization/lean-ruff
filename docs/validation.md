# Validation on real Lean proofs

Spot checks on the `erdos-1055-selfridge-limit` lab, Lean v4.33.1, with
`lake env lean <file>`. Each file was copied to a temporary name, fixed by
`lean-ruff --fix --unsafe-fixes`, then compiled directly. The copy was removed
after the test; the lab sources were not modified.

| File | Imports before | Imports after | Lean result |
|---|---:|---:|---|
| `T132_AffinePortal.lean` | 3 | 2 | exit 0, 21.8 s |
| `C133_ThreeSmooth.lean` | 3 | 2 | exit 0, 7.1 s |
| `T131_YoungSchurRG.lean` | 8 | 1 (umbrella kept) | exit 0, 80.0 s |

What changed:

- **T132**: removed `Mathlib.Data.Int.Basic` (already transitively imported) and
  split `Mathlib.Tactic` to `Mathlib.Tactic.NormNum`.
- **C133**: removed `Mathlib.Algebra.BigOperators.Finsupp.Basic` (already
  transitively imported).
- **T131**: the split was refused because `Mathlib.Tactic.Omega` is absent from
  this Mathlib snapshot. `lean-ruff` kept `Mathlib.Tactic`, removed the other
  seven imports, and Lean still accepted the file.

The T131 case is the reason for the `.olean` gate in 0.2.1: the first version
added `Mathlib.Tactic.Omega` and Lean failed with
`object file ... Omega.olean does not exist`. The gate now keeps the umbrella
instead.

These are three spot checks, not a proof over the whole lab. For a batch, run:

```bash
lean-math-cli lint lean/ --fix --unsafe-fixes --verify
```

`--verify` re-elaborates each changed file and rolls it back to safe-only fixes
or to the original source on failure.
