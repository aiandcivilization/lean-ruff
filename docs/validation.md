# Validation on real Lean proofs

Spot checks on the `erdos-1055-selfridge-limit` and `oeis-a350072` labs,
Lean v4.33.1, with `lake env lean <file>`. Each file was copied to a temporary
name, fixed by `lean-ruff --fix --unsafe-fixes`, then compiled directly. The
copy was removed after the test; the lab sources were not modified.

| File | Imports before | Imports after | Tool time (warm) | Lean result |
|---|---:|---:|---:|---|
| `T132_AffinePortal.lean` | 3 | 2 | 0.23 s | exit 0, 8.4 s |
| `C133_ThreeSmooth.lean` | 3 | 2 + TY001 | 0.19 s | exit 0, 7.9 s |
| `T131_YoungSchurRG.lean` | 8 | 2 | 0.19 s | exit 0, 36 s |
| `oeis-a350072.R2.H1_Core.lean` | 13 | 2 | 0.19 s | exit 0, 65 s |

What changed:

- **T132**: removed `Mathlib.Data.Int.Basic` (already transitively imported) and
  split `Mathlib.Tactic` to `Mathlib.Tactic.NormNum`.
- **C133**: removed `Mathlib.Algebra.BigOperators.Finsupp.Basic` (already
  transitively imported) and rewrote the deprecated
  `Nat.factorization_prod_pow_eq_self` to
  `Nat.prod_factorization_pow_eq_self`; Lean reports no warning.
- **T131**: removed the six redundant Mathlib imports and split
  `Mathlib.Tactic` to `Mathlib.Analysis.SpecialFunctions.Pow.Real` and
  `Mathlib.Tactic.Positivity`.
- **OEIS H1**: removed eleven redundant imports and kept
  `Mathlib.RingTheory.Polynomial.Cyclotomic.Eval` and
  `Mathlib.RingTheory.Polynomial.Cyclotomic.Expand`.

The T131 history is important. The first attempt added
`Mathlib.Tactic.Omega`, which does not exist in Mathlib v4.33.1; Lean failed
with `Omega.olean does not exist`. Version 0.2.2 removes Omega (it is a Lean 4
core tactic), skips modules absent from an indexed Mathlib, and keeps the
umbrella only for a real module that exists but has no built `.olean`. T131 now
splits cleanly to two imports and compiles.

The cache is a 5.2 MB zstd-compressed package index (38 MB logical). Local
`lean/` files are re-scanned and merged on every run; editing a proof no longer
rebuilds the package index. Warm runs take about 0.19-0.25 s, including
decompression, the local merge and the binary-search symbol lookup.

These are four spot checks, not a proof over every file. For a batch, run:

```bash
lean-math-cli lint lean/ --fix --unsafe-fixes --verify
```

`--verify` re-elaborates each changed file and rolls it back to safe-only fixes
or to the original source on failure.

Note: `oeis-a350072/lean/Core/H2_elementary_breakthrough.lean` is currently a
Markdown report with a `.lean` extension, not a compilable Lean file, so it is
not part of this validation.
