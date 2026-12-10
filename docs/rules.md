# Rules

Every diagnostic carries a code, a severity, a byte range and an optional fix.

- **Severity** is `error` or `warning`. Only error-severity diagnostics make a
  lint run fail; a write failure also exits `1`.
- **Fix applicability** is `safe` or `unsafe`. Safe fixes run with `--fix`.
  Unsafe fixes also need `--unsafe-fixes`. A fix marked `none` is diagnostic
  only.
- Line and column in output are 1-based. Columns count UTF-8 bytes.

The default policy is conservative: a fix that can change name resolution,
instances or notations is Unsafe even when it usually works.

## Import fix policy

Import rules build one rewrite plan per file. The file receives one import
diagnostic. Its code is the first reason recorded, and its message lists every
reason, so an I001 diagnostic can also describe an F401 or I002 change. If any
part of the plan is heuristic, the whole rewrite is Unsafe.

I001 and F401 leaf pruning are Unsafe because they infer usage from identifiers
and a tactic keyword table, not from elaboration. Instances, notations, macros
and re-exported modules can be invisible to that analysis. Run
`lean-ruff --fix --unsafe-fixes --verify` when you enable them.

## I001 - umbrella import split

**Severity:** warning. **Fix:** unsafe.

An import of `Mathlib` or `Mathlib.Tactic` is removed and replaced by tactic
modules selected from a fixed table (`linarith`, `ring`, `omega`, `norm_num`,
`positivity`, `push_neg`, `gcongr`, `field_simp`, and others). Tactics are
matched on identifier tokens, so `Nat.choose` is a constant, not the `choose`
tactic, and `ring_nf!` is detected.

The umbrella also carried every symbol of its cone, so the rule re-adds the
provider of each symbol the file references. Qualified names are exact;
projections such as `(p + 1).primeFactors` are resolved when exactly one
module in the cone provides that field name. A field with several providers
(`.symm`, `.mp`, `.le`) is generic dot notation and neither adds an import nor
blocks the split; run `--verify` when the file relies on one of them.

The umbrella is kept when no mapped tactic is used, when a mapped module is
not built, or when the Mathlib index is incomplete. Explicit imports that
already exist are preserved unless another import rule removes them.

Before adding a module, the rule checks the workspace index. A module that
exists but has no built `.olean` keeps the umbrella and produces a warning. A
module absent from an indexed Mathlib (`omega`, `norm_cast`) is skipped as a
core tactic; it is not added and does not block the other modules. If no mapped
module is available at all, the umbrella is kept.

Known limits:

- Instances, notations and side-effect imports that the keyword table cannot
  see may be lost.
- If no recognised tactic keyword appears, an umbrella can be replaced by zero
  imports. That is valid only if the file truly needs nothing from Mathlib.
- A selected tactic module that exists in the index but has no built `.olean`
  keeps the umbrella. A module absent from an indexed Mathlib is skipped.
- Import qualifiers (`public`, `meta`, `all`) are not preserved by the rewrite.
- If any import appears after a declaration, SYN005 takes precedence and import
  optimisation is skipped for that file.

## I002 - transitive import reduction

**Severity:** warning. **Fix:** safe.

If the file imports both `A` and `C`, and `A` imports `C` transitively, the
direct `C` import is redundant and is removed. Lean imports are transitive, so
this does not change what is in scope.

Example: `A.lean` imports `C.lean`; a file importing both `A` and `C` keeps only
`A`.

Known limits:

- Only modules present in the index can be compared. Unknown modules are left
  alone.
- Conditional imports and Lake configuration are not modelled.
- A cycle in a broken workspace falls back to reachability; the result is still
  a safe over-approximation.
- The rewrite emits plain `import` lines and drops qualifiers.

## F401 - unused tactic import and exclusive-cone leaf

**Severity:** warning. **Fix:** unsafe for both tactic removal and leaf
pruning.

F401 has two modes.

**Unused tactic module.** A module in the built-in tactic table is imported but
none of its tactic names appears in the file body. The module is removed. This
is marked Unsafe: a tactic module also exports lemmas, instances and `simp`
sets.

**Exclusive-cone leaf.** For a non-tactic module, the rule computes the set of
modules reachable only through that import (its exclusive cone). It keeps the
import when any module in that cone:

- exports a symbol used in the file,
- declares an instance, or
- declares a notation.

Otherwise the import is removed. This is marked Unsafe.

Known limits:

- Tactic detection is lexical. A tactic invoked through an alias, macro or
  generated name can be missed.
- Comments and strings are masked, so a tactic name that appears only in a
  comment does not count as a use.
- The instance and notation flags are conservative. They prevent many false
  removals but cannot prove that an import is unused.
- Leaf pruning does not run for `Mathlib.Tactic.*` modules.
- The import rewrite drops `public`, `meta` and `all` qualifiers.

## UP001 - deprecated push_neg

**Severity:** warning. **Fix:** safe.

`push_neg` is replaced by `push Not`, the Mathlib v4.33.1 spelling. The edit
changes only the tactic token.

Known limits:

- The rule is lexical. `push_neg` inside a syntax quotation is rewritten too.
- `push Not` itself is not diagnosed.

## TY001 - symbol renames and suggestions

**Severity:** error for confirmed renames and the `₀` suffix; warning for
Levenshtein suggestions. **Fix:** safe for curated renames; unsafe for the
`₀` suffix and suggestions.

All three subcases emit code `TY001`. The A/B/C labels below are documentation
shorthand, not separate diagnostic codes.

### TY001-A - curated rename

The scanner extracts `@[deprecated target]` attributes and deprecated
`alias old := new` declarations from Mathlib. TY001 reads that map first: when
a token is a deprecated old name, it rewrites it to the target even if the old
name still exists in the source. This is how
`Nat.factorization_prod_pow_eq_self` becomes
`Nat.prod_factorization_pow_eq_self` on C133.

The curated fallback table is:

| Old name | Replacement |
|---|---|
| `Nat.squarefree_iff_prime_square_dvd` | `Nat.squarefree_iff_prime_squarefree` |
| `ZMod.natCast_zmod_eq_zero_iff_dvd` | `ZMod.natCast_eq_zero_iff` |
| `Nat.mul_lt_mul'` | `Nat.mul_lt_mul_of_pos_left` |
| `Nat.factorization_prod_pow_eq_self` | `Nat.prod_factorization_pow_eq_self` |

The fallback fires only when the old name is absent from the index and the
replacement is present. Severity is error; the fix is Safe.

### TY001-B - missing zero suffix

The rule knows these names that moved to a `₀` variant:

`le_div_iff`, `div_le_iff`, `lt_div_iff`, `div_lt_iff`, `one_lt_inv`,
`inv_lt_one`, `pow_le_pow_right`, `mul_left_cancel`, `mul_right_cancel`.

It fires only when the base name is absent and the `₀` name is present. The
suggestion is an error because the base name does not exist. The fix is Unsafe.

### TY001-C - Levenshtein suggestion

This subcase is disabled by default. It runs only with `--pedantic`.

For a qualified name `Namespace.short`, it fires when:

- the namespace is in a fixed whitelist (`Nat`, `Int`, `ZMod`, `Finset`,
  `Real`, `Polynomial`, `List`, `Multiset`, `Set`, `Function`, `Filter`,
  `MeasureTheory`, `ENNReal`, `NNReal`),
- the name contains exactly one dot,
- the short part is at least 8 bytes long,
- the full name is absent from the index,
- the closest known name in the same namespace has Levenshtein distance at most
  2 and a length difference at most 3.

Severity is warning. The fix is Unsafe. Treat it as a hint, not a proof.

Known limits:

- All subcases need a non-empty symbol index. Without Mathlib sources under
  `.lake/packages`, the index only knows local declarations, so most Mathlib
  renames and suggestions cannot fire.
- A local declaration with the old name suppresses the rename, even if the
  local name shadows a missing Mathlib name.
- The lists are pinned to the names checked against Mathlib v4.33.1. They are
  not a general rename database.
- `--pedantic` is noisy on Lean core names because core declarations are not in
  the Mathlib source index. That is why it is opt-in.

## SYN001 - duplicated by

**Severity:** error. **Fix:** safe.

A literal `:= by := by` pasted twice is replaced by `:= by`. The match allows
spaces or tabs around the tokens, but not newlines.

Known limits:

- Only the exact duplicate on one line is matched.
- A duplicated `by` split across lines needs manual repair.

## SYN002 - corrupted tactic splice

**Severity:** error. **Fix:** unsafe.

A paste corruption of the form `tactic = by` is rewritten to `tactic`. The
recognised tactics are `omega`, `ring`, `linarith`, `nlinarith`, `decide`,
`rfl` and `simp`.

Known limits:

- Other tactics and other corruption shapes are not repaired.
- The rule is lexical; the replacement is marked Unsafe because it discards the
  `= by` text without parsing the surrounding term.
- Verify before keeping the fix in CI.

## SYN003 - Lean 3 lambda

**Severity:** error. **Fix:** safe.

Lean 3 accepted `fun x, body`. Lean 4 uses `fun x => body`. The rule accepts
both `fun` and `λ` on the left, rewrites the binder and comma to `fun ... =>`,
and keeps one or more simple ASCII identifiers, including apostrophes.

Known limits:

- Only simple binders are matched. Typed binders such as `fun (x : Nat),` and
  pattern-matching lambdas are left alone.
- `λ` is normalised to `fun`.
- Comments and strings are masked before the rule runs.

## SYN005 - misplaced import

**Severity:** error. **Fix:** safe.

Lean 4 requires every import in the file header. If an import appears after any
non-import command (a declaration, namespace, section, `open`, and so on), the
rule reports an error and offers to hoist all imports to the first import
position. Duplicate module names are removed.

Known limits:

- One diagnostic is emitted per file, at the first misplaced import.
- The hoist rewrites imports as plain `import Module` lines. `public`, `meta`
  and `all` qualifiers are lost. Review files that use them.
- When this rule fires, normal import optimisation is skipped for the file.
- If a file has no imports, the rule does not fire.

## SYN006 - structural malformation

**Severity:** error. **Fix:** none.

The rule reports:

- a block comment `/-` that is never closed,
- an unbalanced ASCII delimiter `()`, `[]` or `{}`,
- an unbalanced Unicode delimiter `⟨⟩` or `⦃⦄`,
- a closing delimiter with no opener or the wrong opener,
- `end` with no open namespace or section,
- `end Name` that closes a differently named namespace or section,
- a namespace or section that is never closed.

Known limits:

- Checks are lexical and line-based, not a full Lean parse. Exotic custom syntax
  with deliberately unbalanced delimiters can be flagged.
- Scope tracking reads `namespace`, `section` and `end` at line starts. A
  `section` line may carry a `public` or `noncomputable` prefix.
- No fix is offered because structural repair is ambiguous.

## PERF002 - nlinarith warning

**Severity:** warning. **Fix:** none.

The identifier `nlinarith` or `nlinarith!` triggers a warning. Nonlinear
arithmetic can explode combinatorially on a quadratic context. Prefer explicit
bounds with `omega` or `linarith` when possible.

Known limits:

- This is a heuristic. It does not measure the goal or the run time.
- It also fires inside syntax quotations and tactic scripts.

## PERF003 - closed norm_num to rfl

**Severity:** warning. **Fix:** unsafe.

For a `theorem`, `lemma` or `example` whose type is a closed numeric equality
and whose proof is exactly `by norm_num`, the `norm_num` tactic is replaced by
`rfl` (the `by` stays). Closed integer equalities reduce definitionally, so
`rfl` avoids the `norm_num` elaborator path.

Known limits:

- The type must contain only digits and the characters `()+*/% =;.-` plus
  whitespace. Identifiers, powers and exponents are not matched.
- Declarations with a binder annotation before the result type are not matched,
  because the pattern stops at the first colon.
- The proof must be exactly `norm_num`, with no arguments or extra tactics.
- The match is regex-based and marked Unsafe. Verify the replacement.
- It is a performance hint, not a correctness rule.

## SOUND001 - forbidden proof escape

**Severity:** error. **Fix:** none.

The rule reports these tokens in code:

- `sorry` and `sorryAx`
- `native_decide`
- `Lean.ofReduceBool`
- `Lean.trustCompiler`
- `unsafe`

They are forbidden by the proof policy because they hide unfinished proofs or
trust the compiler.

Known limits:

- The check is lexical. It does not run `#print axioms` and does not replace
  `lean-math-cli verify`.
- `axiom` declarations are not matched by this rule.
- Comments and strings are masked, so a `sorry` in a comment is not reported.
- `unsafe` is reported even when it is a legitimate low-level declaration. The
  policy is intentionally strict.

## SYN004 is intentionally absent

There is no SYN004 and no trailing-comma rule. In Lean 4 v4.33.1, a trailing
comma in a list is valid:

```lean
example : [1, 2,] = [1, 2] := rfl
```

This was verified with the real Lean binary for v4.33.1. A rule that flagged
`[1, 2,]` would be a false positive. The unit test
`accepts_trailing_comma_in_list` in `src/rules/syntax.rs` asserts that no SYN004
diagnostic is produced. Do not add a trailing-comma lint without rechecking a
future Lean version against the real parser.

## Severity and fix summary

| Code | Severity | Fix |
|---|---|---|
| I001 | warning | unsafe |
| I002 | warning | safe |
| F401 | warning | safe (tactic), unsafe (leaf) |
| UP001 | warning | safe |
| TY001 (rename) | error | safe |
| TY001 (zero suffix) | error | unsafe |
| TY001 (suggestion) | warning | unsafe, `--pedantic` only |
| SYN001 | error | safe |
| SYN002 | error | unsafe |
| SYN003 | error | safe |
| SYN005 | error | safe |
| SYN006 | error | none |
| PERF002 | warning | none |
| PERF003 | warning | unsafe |
| SOUND001 | error | none |
