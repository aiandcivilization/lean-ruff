//! `lean-ruff` — a Ruff/ty-inspired linter for Lean 4.
//!
//! The crate is split into a functional core (pure analysis over a source
//! string plus a workspace index) and an imperative shell (file discovery,
//! cache, CLI, writes). See `docs/architecture.md` for the data flow.

pub mod diagnostics;
pub mod fixer;
pub mod index;
pub mod lexer;
pub mod metadata;
pub mod olean;
pub mod rules;
pub mod text_size;

pub use diagnostics::{Applicability, Diagnostic, Edit, Fix, Severity};
pub use index::WorkspaceIndex;
pub use rules::{check_source, check_source_with_options, CheckOptions};
