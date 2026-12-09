//! Rule engine. Each rule reads the lexed file and pushes diagnostics; the
//! fixer decides which edits to apply.

pub mod imports;
pub mod soundness;
pub mod symbols;
pub mod syntax;

use crate::diagnostics::Diagnostic;
use crate::index::WorkspaceIndex;
use crate::lexer::lex_file;

/// Rule options that are not implied by the source itself.
#[derive(Debug, Clone, Copy, Default)]
pub struct CheckOptions {
    /// Enable the noisy TY001-C unknown-symbol suggestion. It is off by
    /// default because Lean core names are not in the Mathlib source index.
    pub pedantic: bool,
}

/// Run every rule with the default options.
#[must_use]
pub fn check_source(source: &str, index: &WorkspaceIndex) -> Vec<Diagnostic> {
    check_source_with_options(source, index, CheckOptions::default())
}

/// Run every rule on one source string.
#[must_use]
pub fn check_source_with_options(
    source: &str,
    index: &WorkspaceIndex,
    options: CheckOptions,
) -> Vec<Diagnostic> {
    let lexed = lex_file(source);
    let mut diagnostics = Vec::new();
    syntax::check(&lexed, &mut diagnostics);
    imports::check(&lexed, index, &mut diagnostics);
    symbols::check(&lexed, index, &mut diagnostics, options);
    soundness::check(&lexed, &mut diagnostics);
    diagnostics.sort_by(|left, right| {
        left.range
            .start
            .cmp(&right.range.start)
            .then_with(|| left.range.end.cmp(&right.range.end))
            .then_with(|| left.code.cmp(right.code))
    });
    diagnostics
}
