//! Symbol-level diagnostics: curated Mathlib renames and hallucinated names.
//!
//! These rules never guess silently. A rename is emitted only when the old
//! name is absent from the index and the replacement is present. The `₀`
//! suffix and Levenshtein suggestions are marked `Unsafe`, so they require
//! `--unsafe-fixes` and can be checked with `--verify`.

use std::collections::HashSet;

use crate::diagnostics::{Diagnostic, Edit, Fix, Severity};
use crate::index::WorkspaceIndex;
use crate::lexer::LexedFile;

use super::CheckOptions;

/// Renames that are safe once the old name is confirmed absent from Mathlib.
const KNOWN_RENAMES: &[(&str, &str)] = &[
    (
        "Nat.squarefree_iff_prime_square_dvd",
        "Nat.squarefree_iff_prime_squarefree",
    ),
    (
        "ZMod.natCast_zmod_eq_zero_iff_dvd",
        "ZMod.natCast_eq_zero_iff",
    ),
    ("Nat.mul_lt_mul'", "Nat.mul_lt_mul_of_pos_left"),
    (
        "Nat.factorization_prod_pow_eq_self",
        "Nat.prod_factorization_pow_eq_self",
    ),
];

/// Lemmas that moved to a `₀` (group-with-zero) variant in Mathlib 4.
const NEEDS_ZERO_SUFFIX: &[&str] = &[
    "le_div_iff",
    "div_le_iff",
    "lt_div_iff",
    "div_lt_iff",
    "one_lt_inv",
    "inv_lt_one",
    "pow_le_pow_right",
    "mul_left_cancel",
    "mul_right_cancel",
];

const QUALIFIED_NAMESPACES: &[&str] = &[
    "Nat",
    "Int",
    "ZMod",
    "Finset",
    "Real",
    "Polynomial",
    "List",
    "Multiset",
    "Set",
    "Function",
    "Filter",
    "MeasureTheory",
    "ENNReal",
    "NNReal",
];

pub fn check(
    lexed: &LexedFile,
    index: &WorkspaceIndex,
    diagnostics: &mut Vec<Diagnostic>,
    options: CheckOptions,
) {
    if index.all_known_symbols.is_empty() {
        return;
    }
    let mut seen_ranges = HashSet::new();

    for token in &lexed.idents {
        if !seen_ranges.insert(token.range.start.0) {
            continue;
        }

        if let Some(replacement) = index.deprecated_renames.get(token.text.as_str()) {
            if replacement != &token.text && index.all_known_symbols.contains(replacement) {
                diagnostics.push(
                    Diagnostic::new(
                        "TY001",
                        Severity::Warning,
                        token.range,
                        format!(
                            "`{}` is marked `@[deprecated]` in Mathlib: use `{replacement}`",
                            token.text
                        ),
                    )
                    .with_fix(Fix::safe(Edit::replacement(
                        token.range,
                        replacement.clone(),
                    ))),
                );
                continue;
            }
        }

        if let Some((_, replacement)) = KNOWN_RENAMES.iter().find(|(old, _)| *old == token.text) {
            if !index.all_known_symbols.contains(&token.text)
                && index.all_known_symbols.contains(*replacement)
            {
                diagnostics.push(
                    Diagnostic::new(
                        "TY001",
                        Severity::Error,
                        token.range,
                        format!(
                            "`{}` was renamed in Mathlib v4.33.1: use `{replacement}`",
                            token.text
                        ),
                    )
                    .with_fix(Fix::safe(Edit::replacement(token.range, *replacement))),
                );
            }
            continue;
        }

        if NEEDS_ZERO_SUFFIX.contains(&token.text.as_str()) {
            let with_zero = format!("{}₀", token.text);
            if !index.all_known_symbols.contains(&token.text)
                && index.all_known_symbols.contains(&with_zero)
            {
                diagnostics.push(
                    Diagnostic::new(
                        "TY001",
                        Severity::Error,
                        token.range,
                        format!(
                            "`{}` does not exist without the `₀` suffix: use `{with_zero}`",
                            token.text
                        ),
                    )
                    .with_fix(Fix::unsafe_fix(Edit::replacement(token.range, with_zero))),
                );
            }
            continue;
        }

        // A hallucinated qualified lemma: only when the name is long enough to
        // be a lemma (not `Nat.succ`), and the edit distance is at most 2.
        if !options.pedantic {
            continue;
        }
        let Some((namespace, short)) = token.text.split_once('.') else {
            continue;
        };
        if !QUALIFIED_NAMESPACES.contains(&namespace)
            || short.len() < 8
            || token.text.matches('.').count() != 1
            || index.all_known_symbols.contains(&token.text)
        {
            continue;
        }
        if let Some(suggestion) = index.closest_qualified_symbol(&token.text) {
            diagnostics.push(
                Diagnostic::new(
                    "TY001",
                    Severity::Warning,
                    token.range,
                    format!(
                        "`{}` is not in the Mathlib index; closest known name is `{suggestion}`",
                        token.text
                    ),
                )
                .with_fix(Fix::unsafe_fix(Edit::replacement(token.range, suggestion))),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::lex_file;

    fn index_with(symbols: &[&str]) -> WorkspaceIndex {
        let mut index = WorkspaceIndex::empty();
        index.all_known_symbols = symbols.iter().map(|value| (*value).to_string()).collect();
        for (position, symbol) in symbols.iter().enumerate() {
            index
                .symbol_to_lightest_module
                .insert((*symbol).to_string(), position as u32);
        }
        index
    }

    fn run(source: &str, index: &WorkspaceIndex) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();
        check(
            &lex_file(source),
            index,
            &mut diagnostics,
            CheckOptions::default(),
        );
        diagnostics
    }

    fn run_pedantic(source: &str, index: &WorkspaceIndex) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();
        check(
            &lex_file(source),
            index,
            &mut diagnostics,
            CheckOptions { pedantic: true },
        );
        diagnostics
    }

    #[test]
    fn rewrites_a_confirmed_rename() {
        let index = index_with(&["Nat.squarefree_iff_prime_squarefree"]);
        let diagnostics = run("#check Nat.squarefree_iff_prime_square_dvd\n", &index);
        let diagnostic = diagnostics.iter().find(|d| d.code == "TY001").unwrap();
        assert_eq!(
            diagnostic.fix.as_ref().unwrap().edits[0].content,
            "Nat.squarefree_iff_prime_squarefree"
        );
    }

    #[test]
    fn appends_zero_suffix_only_when_base_is_absent() {
        let index = index_with(&["le_div_iff₀"]);
        let diagnostics = run("#check le_div_iff\n", &index);
        assert!(diagnostics.iter().any(|d| d.code == "TY001"));
    }

    #[test]
    fn does_not_flag_core_short_names() {
        let index = index_with(&["Nat.squarefree_iff_prime_squarefree"]);
        let diagnostics = run("#check Nat.succ\n", &index);
        assert!(!diagnostics.iter().any(|d| d.code == "TY001"));
    }

    #[test]
    fn rewrites_a_deprecated_alias() {
        let mut index = index_with(&["Nat.prod_factorization_pow_eq_self"]);
        index.deprecated_renames.insert(
            "Nat.factorization_prod_pow_eq_self".to_string(),
            "Nat.prod_factorization_pow_eq_self".to_string(),
        );
        let diagnostics = run("#check Nat.factorization_prod_pow_eq_self\n", &index);
        let diagnostic = diagnostics.iter().find(|d| d.code == "TY001").unwrap();
        assert_eq!(
            diagnostic.fix.as_ref().unwrap().edits[0].content,
            "Nat.prod_factorization_pow_eq_self"
        );
    }

    #[test]
    fn suggests_a_near_lemma() {
        let index = index_with(&["Nat.foo_bar_baz"]);
        let diagnostics = run_pedantic("#check Nat.foo_bar_bax\n", &index);
        assert!(diagnostics.iter().any(|d| d.code == "TY001"));
    }
}
