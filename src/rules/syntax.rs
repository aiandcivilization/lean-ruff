//! Structural and syntax rules.
//!
//! Only malformations that are certainly invalid Lean 4 are errors. Style
//! migrations are warnings with a fix. In particular, `[1, 2,]` is valid
//! Lean 4 (verified on v4.33.1), so no trailing-comma rule is emitted.

use std::sync::LazyLock;

use regex::Regex;

use crate::diagnostics::{Diagnostic, Edit, Fix, Severity};
use crate::lexer::LexedFile;
use crate::text_size::TextRange;

static DUPLICATE_BY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m):=[ \t]*by[ \t]*:=[ \t]*by\b").expect("valid duplicate-by regex")
});

static CORRUPTED_SPLICE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)\b(omega|ring|linarith|nlinarith|decide|rfl|simp)[ \t]*=[ \t]*by\b")
        .expect("valid corrupted-splice regex")
});

static LEAN3_LAMBDA_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?m)(?:λ|fun)[ \t]+([A-Za-z_][A-Za-z0-9_']*(?:[ \t]+[A-Za-z_][A-Za-z0-9_']*)*)[ \t]*,",
    )
    .expect("valid lambda regex")
});

static PUSH_NEG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bpush_neg\b").expect("valid push_neg regex"));

pub fn check(lexed: &LexedFile, diagnostics: &mut Vec<Diagnostic>) {
    check_structure(lexed, diagnostics);
    check_duplicate_by(lexed, diagnostics);
    check_corrupted_splice(lexed, diagnostics);
    check_lean3_lambda(lexed, diagnostics);
    check_push_neg(lexed, diagnostics);
}

fn check_structure(lexed: &LexedFile, diagnostics: &mut Vec<Diagnostic>) {
    if let Some(range) = lexed.unclosed_block_comment {
        diagnostics.push(Diagnostic::new(
            "SYN006",
            Severity::Error,
            range,
            "Block comment `/-` is never closed",
        ));
    }
    for (range, message) in &lexed.unbalanced_delims {
        diagnostics.push(Diagnostic::new(
            "SYN006",
            Severity::Error,
            *range,
            message.clone(),
        ));
    }
    for mismatch in &lexed.scope_mismatches {
        diagnostics.push(Diagnostic::new(
            "SYN006",
            Severity::Error,
            mismatch.range,
            mismatch.message.clone(),
        ));
    }
}

fn check_duplicate_by(lexed: &LexedFile, diagnostics: &mut Vec<Diagnostic>) {
    for matched in DUPLICATE_BY_RE.find_iter(&lexed.masked) {
        let range = TextRange::from_usize(matched.start(), matched.end());
        diagnostics.push(
            Diagnostic::new(
                "SYN001",
                Severity::Error,
                range,
                "Duplicated `:= by := by` (pasted twice)",
            )
            .with_fix(Fix::safe(Edit::replacement(range, ":= by"))),
        );
    }
}

fn check_corrupted_splice(lexed: &LexedFile, diagnostics: &mut Vec<Diagnostic>) {
    for capture in CORRUPTED_SPLICE_RE.captures_iter(&lexed.masked) {
        let Some(matched) = capture.get(0) else {
            continue;
        };
        let tactic = capture.get(1).map_or("", |value| value.as_str());
        let range = TextRange::from_usize(matched.start(), matched.end());
        diagnostics.push(
            Diagnostic::new(
                "SYN002",
                Severity::Error,
                range,
                format!(
                    "Corrupted paste `{}`: expected `{tactic}`",
                    matched.as_str()
                ),
            )
            .with_fix(Fix::unsafe_fix(Edit::replacement(range, tactic))),
        );
    }
}

fn check_lean3_lambda(lexed: &LexedFile, diagnostics: &mut Vec<Diagnostic>) {
    for capture in LEAN3_LAMBDA_RE.captures_iter(&lexed.masked) {
        let Some(matched) = capture.get(0) else {
            continue;
        };
        let args = capture.get(1).map_or("", |value| value.as_str());
        let range = TextRange::from_usize(matched.start(), matched.end());
        diagnostics.push(
            Diagnostic::new(
                "SYN003",
                Severity::Error,
                range,
                "Lean 3 lambda syntax `fun x,` is invalid in Lean 4: use `fun x =>`",
            )
            .with_fix(Fix::safe(Edit::replacement(
                range,
                format!("fun {args} =>"),
            ))),
        );
    }
}

fn check_push_neg(lexed: &LexedFile, diagnostics: &mut Vec<Diagnostic>) {
    for matched in PUSH_NEG_RE.find_iter(&lexed.masked) {
        let range = TextRange::from_usize(matched.start(), matched.end());
        diagnostics.push(
            Diagnostic::new(
                "UP001",
                Severity::Warning,
                range,
                "`push_neg` is deprecated in Mathlib v4.33.1: use `push Not`",
            )
            .with_fix(Fix::safe(Edit::replacement(range, "push Not"))),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::lex_file;

    fn run(source: &str) -> Vec<Diagnostic> {
        let lexed = lex_file(source);
        let mut diagnostics = Vec::new();
        check(&lexed, &mut diagnostics);
        diagnostics
    }

    #[test]
    fn fixes_duplicate_by() {
        let diagnostics = run("theorem t : True := by := by trivial\n");
        assert!(diagnostics.iter().any(|d| d.code == "SYN001"));
    }

    #[test]
    fn fixes_lean3_lambda() {
        let diagnostics = run("def f := fun x, x\n");
        let diagnostic = diagnostics.iter().find(|d| d.code == "SYN003").unwrap();
        assert_eq!(
            diagnostic.fix.as_ref().unwrap().edits[0].content,
            "fun x =>"
        );
    }

    #[test]
    fn accepts_trailing_comma_in_list() {
        let diagnostics = run("example : [1, 2,] = [1, 2] := rfl\n");
        assert!(!diagnostics.iter().any(|d| d.code == "SYN004"));
    }

    #[test]
    fn reports_unbalanced_delimiter_at_its_range() {
        let diagnostics = run("def x := (1]\n");
        let diagnostic = diagnostics.iter().find(|d| d.code == "SYN006").unwrap();
        assert_eq!(diagnostic.severity, Severity::Error);
        assert!(diagnostic.message.contains("closed by"));
        assert_eq!(diagnostic.range.start, crate::text_size::TextSize::new(9));
    }
}
