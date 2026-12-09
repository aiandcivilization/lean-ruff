//! Non-overlapping edit application and the fixpoint loop.
//!
//! A `Fix` is applied atomically: if one of its edits overlaps an edit that was
//! already applied, the whole fix is skipped. This matters for import rewrites,
//! which combine one insertion with several deletions.

use std::cmp::Reverse;

use crate::diagnostics::{Applicability, Diagnostic, Fix};
use crate::index::WorkspaceIndex;
use crate::rules::{check_source_with_options, CheckOptions};
use crate::text_size::TextRange;

#[derive(Debug)]
pub struct FixResult {
    pub source: String,
    pub diagnostics: Vec<Diagnostic>,
    /// Number of fixes applied, not the number of edits.
    pub applied: usize,
}

/// Apply every eligible fix at most once, right to left.
#[must_use]
pub fn apply_once(
    source: &str,
    diagnostics: &[Diagnostic],
    max_applicability: Applicability,
) -> (String, usize) {
    let mut fixes: Vec<&Fix> = diagnostics
        .iter()
        .filter_map(|diagnostic| diagnostic.fix.as_ref())
        .filter(|fix| fix.applicability <= max_applicability)
        .collect();
    fixes.sort_by_key(|fix| {
        Reverse(
            fix.edits
                .iter()
                .map(|edit| edit.range.start.0)
                .min()
                .unwrap_or(0),
        )
    });

    let mut output = source.to_string();
    let mut applied_ranges: Vec<TextRange> = Vec::new();
    let mut applied = 0usize;

    for fix in fixes {
        if fix.edits.is_empty() {
            continue;
        }
        let valid = fix.edits.iter().all(|edit| {
            let start = edit.range.start.to_usize();
            let end = edit.range.end.to_usize();
            end <= source.len()
                && start <= end
                && source.is_char_boundary(start)
                && source.is_char_boundary(end)
        });
        if !valid {
            continue;
        }
        if fix.edits.iter().any(|edit| {
            applied_ranges
                .iter()
                .any(|done| overlaps(edit.range, *done))
        }) {
            continue;
        }

        let mut edits = fix.edits.clone();
        edits.sort_by_key(|edit| (Reverse(edit.range.start.0), Reverse(edit.range.end.0)));
        let mut candidate = output.clone();
        let mut local_valid = true;
        for edit in &edits {
            let start = edit.range.start.to_usize();
            let end = edit.range.end.to_usize();
            if end > candidate.len()
                || !candidate.is_char_boundary(start)
                || !candidate.is_char_boundary(end)
            {
                local_valid = false;
                break;
            }
            candidate.replace_range(start..end, &edit.content);
        }
        if !local_valid {
            continue;
        }

        output = candidate;
        applied_ranges.extend(fix.edits.iter().map(|edit| edit.range));
        applied += 1;
    }

    (output, applied)
}

fn overlaps(left: TextRange, right: TextRange) -> bool {
    left.start.0 < right.end.0 && right.start.0 < left.end.0
}

/// Re-lint and fix until stable, at most five passes.
#[must_use]
pub fn fix_file_loop(
    initial_source: &str,
    index: &WorkspaceIndex,
    max_applicability: Applicability,
) -> FixResult {
    fix_file_loop_with_options(
        initial_source,
        index,
        max_applicability,
        CheckOptions::default(),
    )
}

/// Re-lint and fix until stable, with explicit rule options.
#[must_use]
pub fn fix_file_loop_with_options(
    initial_source: &str,
    index: &WorkspaceIndex,
    max_applicability: Applicability,
    options: CheckOptions,
) -> FixResult {
    let mut current = initial_source.to_string();
    let mut diagnostics = check_source_with_options(&current, index, options);
    let mut applied = 0usize;

    for iteration in 0..5 {
        if iteration > 0 {
            // Import planning is a whole-header decision. Re-running I001,
            // I002, F401 or SYN005 on later passes can peel a parent after a
            // child was removed. Apply the header rewrite once, then only
            // syntax and symbol fixes.
            for diagnostic in &mut diagnostics {
                if matches!(diagnostic.code, "I001" | "I002" | "F401" | "SYN005") {
                    diagnostic.fix = None;
                }
            }
        }
        let (next, count) = apply_once(&current, &diagnostics, max_applicability);
        if count == 0 || next == current {
            return FixResult {
                source: current,
                diagnostics,
                applied,
            };
        }
        applied += count;
        current = next;
        diagnostics = check_source_with_options(&current, index, options);
    }

    FixResult {
        source: current,
        diagnostics,
        applied,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::{Edit, Fix, Severity};
    use crate::index::WorkspaceIndex;
    use crate::rules::check_source;
    use crate::text_size::TextRange;

    #[test]
    fn applies_only_safe_fixes_by_default() {
        let source = "theorem t : True := by := by trivial\n";
        let index = WorkspaceIndex::empty();
        let diagnostics = check_source(source, &index);
        let (safe_output, applied) = apply_once(source, &diagnostics, Applicability::Safe);
        assert_eq!(applied, 1);
        assert!(safe_output.contains(":= by trivial"));
    }

    #[test]
    fn skips_an_overlapping_fix_atomically() {
        let diagnostics = vec![
            Diagnostic::new("X", Severity::Error, TextRange::from_usize(0, 3), "a").with_fix(
                Fix::safe(Edit::replacement(TextRange::from_usize(0, 3), "AAA")),
            ),
            Diagnostic::new("Y", Severity::Error, TextRange::from_usize(1, 4), "b").with_fix(
                Fix::safe(Edit::replacement(TextRange::from_usize(1, 4), "BBB")),
            ),
        ];
        let (output, applied) = apply_once("abc", &diagnostics, Applicability::Safe);
        assert_eq!(applied, 1);
        assert_eq!(output, "AAA");
    }

    #[test]
    fn hoists_a_misplaced_import_in_one_pass() {
        let source = "def x := 1\nimport Mathlib.Data.Int.Basic\ntheorem t : True := trivial\n";
        let index = WorkspaceIndex::empty();
        let diagnostics = check_source(source, &index);
        let diagnostic = diagnostics.iter().find(|d| d.code == "SYN005").unwrap();
        assert_eq!(
            diagnostic.fix.as_ref().unwrap().applicability,
            Applicability::Safe
        );
        let (fixed, applied) = apply_once(source, &diagnostics, Applicability::Safe);
        assert_eq!(applied, 1);
        assert_eq!(
            fixed,
            "import Mathlib.Data.Int.Basic\ndef x := 1\ntheorem t : True := trivial\n"
        );
    }

    #[test]
    fn fixpoint_loop_is_stable() {
        let source = "theorem t : True := by := by trivial\n";
        let result = fix_file_loop(source, &WorkspaceIndex::empty(), Applicability::Safe);
        assert!(result.applied >= 1);
        assert!(!result.source.contains(":= by :="));
        assert!(result.diagnostics.iter().all(|d| d.code != "SYN001"));
    }
}
