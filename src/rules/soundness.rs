//! Performance and soundness diagnostics.

use std::sync::LazyLock;

use regex::Regex;

use crate::diagnostics::{Diagnostic, Edit, Fix, Severity};
use crate::lexer::LexedFile;
use crate::text_size::TextRange;

static FORBIDDEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(sorry|sorryAx|native_decide|Lean\.ofReduceBool|Lean\.trustCompiler|unsafe)\b")
        .expect("valid forbidden regex")
});

static CLOSED_NORM_NUM_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?m)^[ \t]*(?:theorem|lemma|example)\b[^:\n]*:[ \t]*([0-9()+*/% \t=;.-]+?)[ \t]*:=[ \t]*by[ \t]+(?P<proof>norm_num)\b",
    )
    .expect("valid closed norm_num regex")
});

pub fn check(lexed: &LexedFile, diagnostics: &mut Vec<Diagnostic>) {
    check_forbidden(lexed, diagnostics);
    check_nlinarith(lexed, diagnostics);
    check_closed_norm_num(lexed, diagnostics);
}

fn check_forbidden(lexed: &LexedFile, diagnostics: &mut Vec<Diagnostic>) {
    for matched in FORBIDDEN_RE.find_iter(&lexed.masked) {
        let range = TextRange::from_usize(matched.start(), matched.end());
        diagnostics.push(Diagnostic::new(
            "SOUND001",
            Severity::Error,
            range,
            format!(
                "Forbidden by the proof policy: `{}` (sorry / native_decide / unsafe)",
                matched.as_str()
            ),
        ));
    }
}

fn check_nlinarith(lexed: &LexedFile, diagnostics: &mut Vec<Diagnostic>) {
    for token in &lexed.idents {
        if token.text == "nlinarith" || token.text == "nlinarith!" {
            diagnostics.push(Diagnostic::new(
                "PERF002",
                Severity::Warning,
                token.range,
                "`nlinarith` can explode combinatorially on a quadratic context; prefer explicit bounds + `omega`/`linarith`",
            ));
        }
    }
}

fn check_closed_norm_num(lexed: &LexedFile, diagnostics: &mut Vec<Diagnostic>) {
    for capture in CLOSED_NORM_NUM_RE.captures_iter(&lexed.masked) {
        let Some(expression) = capture.get(1) else {
            continue;
        };
        if expression.as_str().trim().is_empty() {
            continue;
        }
        let Some(proof) = capture.name("proof") else {
            continue;
        };
        let range = TextRange::from_usize(proof.start(), proof.end());
        diagnostics.push(
            Diagnostic::new(
                "PERF003",
                Severity::Warning,
                range,
                "Closed integer equality proved by `norm_num`: `rfl` avoids the elaborator reduction",
            )
            .with_fix(Fix::unsafe_fix(Edit::replacement(range, "rfl"))),
        );
    }
}
