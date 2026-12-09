/-!
# lean-ruff demo

Run from the repository root:

    lean-ruff examples/demo.lean
    lean-ruff examples/demo.lean --fix

The file intentionally imports the tactic umbrella and uses `push_neg`.
-/

import Mathlib.Tactic

theorem add_zero_demo (n : Nat) : n + 0 = n := by
  ring

theorem push_neg_demo (p q : Prop) (h : ¬(p ∧ q)) : ¬p ∨ ¬q := by
  push_neg at h
  exact h
