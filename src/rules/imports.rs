//! Import rules: umbrella expansion (I001), transitive Hasse reduction
//! (I002), dead tactic imports (F401) and exclusive-cone leaf pruning (F401).
//!
//! Only the transitive reduction is mathematically unconditional. Umbrella
//! expansion and leaf pruning are heuristic, so they carry `Unsafe` fixes and
//! are applied only with `--unsafe-fixes` (ideally `--verify`).

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;

use crate::diagnostics::{Applicability, Diagnostic, Edit, Fix, Severity};
use crate::index::{BitSet, ModuleId, WorkspaceIndex};
use crate::lexer::{ImportStmt, LexedFile};
use crate::text_size::TextRange;

struct TacticRule {
    module: &'static str,
    pattern: Regex,
}

static TACTICS: LazyLock<Vec<TacticRule>> = LazyLock::new(|| {
    [
        ("Mathlib.Tactic.Linarith", r"\b(?:n?linarith!?)\b"),
        ("Mathlib.Tactic.Ring", r"\b(?:ring_nf!?|ring1!?|ring!?)\b"),
        ("Mathlib.Tactic.Positivity", r"\bpositivity!?\b"),
        ("Mathlib.Tactic.NormNum", r"\bnorm_num1?!?\b"),
        ("Mathlib.Tactic.Push", r"\b(?:push_neg|push[ \t]+Not)\b"),
        ("Mathlib.Tactic.Zify", r"\bzify\b"),
        ("Mathlib.Tactic.Qify", r"\bqify\b"),
        ("Mathlib.Tactic.Rify", r"\brify\b"),
        ("Mathlib.Tactic.GCongr", r"\bgcongr\b"),
        ("Mathlib.Tactic.FieldSimp", r"\bfield_simp\b"),
        ("Mathlib.Tactic.WLOG", r"\bwlog\b"),
        ("Mathlib.Tactic.Abel", r"\b(?:abel_nf!?|abel!?)\b"),
        ("Mathlib.Tactic.Polyrith", r"\bpolyrith\b"),
        (
            "Mathlib.Tactic.LinearCombination",
            r"\blinear_combination2?\b",
        ),
        ("Mathlib.Tactic.Contrapose", r"\bcontrapose!?\b"),
        ("Mathlib.Tactic.FinCases", r"\bfin_cases\b"),
        ("Mathlib.Tactic.IntervalCases", r"\binterval_cases\b"),
        ("Mathlib.Tactic.Choose", r"\bchoose!?\b"),
        ("Mathlib.Tactic.Peel", r"\bpeel\b"),
        ("Mathlib.Tactic.Nontriviality", r"\bnontriviality\b"),
        // filter_upwards is a Mathlib syntax, not a Mathlib.Tactic module.
        ("Mathlib.Order.Filter.Defs", r"\bfilter_upwards\b"),
        ("Mathlib.Tactic.Measurability", r"\bmeasurability!?\b"),
        ("Mathlib.Tactic.Continuity", r"\bcontinuity!?\b"),
        ("Mathlib.Tactic.FunProp", r"\bfun_prop\b"),
        // omega, norm_cast, rfl, decide, simp and rw are Lean 4 core or
        // Lean.Meta tactics. There is no Mathlib.Tactic.Omega/NormCast module
        // in Mathlib v4.33.1; adding one would break the file.
    ]
    .into_iter()
    .map(|(module, pattern)| TacticRule {
        module,
        pattern: Regex::new(pattern).expect("valid tactic regex"),
    })
    .collect()
});

pub fn check(lexed: &LexedFile, index: &WorkspaceIndex, diagnostics: &mut Vec<Diagnostic>) {
    if lexed.imports.is_empty() {
        return;
    }

    let misplaced: Vec<&ImportStmt> = lexed
        .imports
        .iter()
        .filter(|import| import.after_declarations)
        .collect();
    if !misplaced.is_empty() {
        check_misplaced_imports(lexed, &misplaced, diagnostics);
        return;
    }

    let old_modules: Vec<String> = lexed
        .imports
        .iter()
        .map(|import| import.module.clone())
        .collect();
    let mut plan = ImportPlan::new(&old_modules);
    let body_idents: HashSet<&str> = lexed
        .idents
        .iter()
        .map(|token| token.text.as_str())
        .collect();

    expand_umbrella(lexed, index, &mut plan, diagnostics);
    remove_unused_tactic_imports(lexed, &mut plan);
    reduce_transitively(index, &mut plan);
    prune_exclusive_leaves(index, &body_idents, &mut plan);

    let mut new_modules = plan.candidates.clone();
    new_modules.sort();
    new_modules.dedup();
    if new_modules == old_modules {
        return;
    }

    let applicability = if plan.unsafe_change {
        Applicability::Unsafe
    } else {
        Applicability::Safe
    };
    let range = lexed
        .header_import_span
        .unwrap_or_else(|| lexed.imports[0].line_range);
    let code = plan.reasons.first().map_or("I002", |(code, _)| *code);
    let summary = if plan.reasons.is_empty() {
        "imports normalized".to_string()
    } else {
        plan.reasons
            .iter()
            .map(|(code, message)| format!("[{code}] {message}"))
            .collect::<Vec<_>>()
            .join(" ; ")
    };
    let message = format!(
        "Imports optimized ({} -> {}): {summary}",
        old_modules.len(),
        new_modules.len()
    );
    let fix = Fix::from_edits(rewrite_edits(lexed, &new_modules), applicability);
    diagnostics.push(Diagnostic::new(code, Severity::Warning, range, message).with_fix(fix));
}

struct ImportPlan {
    candidates: Vec<String>,
    reasons: Vec<(&'static str, String)>,
    unsafe_change: bool,
}

impl ImportPlan {
    fn new(modules: &[String]) -> Self {
        let mut candidates = Vec::new();
        for module in modules {
            if !candidates.contains(module) {
                candidates.push(module.clone());
            }
        }
        Self {
            candidates,
            reasons: Vec::new(),
            unsafe_change: false,
        }
    }

    fn remove(&mut self, module: &str) -> bool {
        let before = self.candidates.len();
        self.candidates.retain(|candidate| candidate != module);
        before != self.candidates.len()
    }

    fn contains(&self, module: &str) -> bool {
        self.candidates.iter().any(|candidate| candidate == module)
    }

    fn add(&mut self, module: &str) {
        if !self.contains(module) {
            self.candidates.push(module.to_string());
        }
    }
}

fn expand_umbrella(
    lexed: &LexedFile,
    index: &WorkspaceIndex,
    plan: &mut ImportPlan,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let had_mathlib = plan.contains("Mathlib");
    let had_tactic = plan.contains("Mathlib.Tactic");
    if !had_mathlib && !had_tactic {
        return;
    }

    let has_mathlib_index = index.module_to_id.contains_key("Mathlib.Tactic")
        || index
            .id_to_module
            .iter()
            .any(|module| module.starts_with("Mathlib."));

    let mut matched = Vec::new();
    let mut unavailable = Vec::new();
    let mut skipped = Vec::new();
    for rule in TACTICS.iter() {
        if !rule.pattern.is_match(&lexed.body) {
            continue;
        }
        match index.module_to_id.get(rule.module) {
            Some(&id)
                if index
                    .module_has_olean
                    .get(id as usize)
                    .copied()
                    .unwrap_or(false) =>
            {
                matched.push(rule.module);
            }
            // A real Mathlib module exists in the index but is not built.
            // Adding it would trade a slow import for a hard Lean error.
            Some(_) => unavailable.push(rule.module),
            // The module is absent from an indexed Mathlib. It is a core
            // tactic (omega, norm_cast, ...) or a stale entry in the map.
            // Skip it without blocking the other modules.
            None if has_mathlib_index => skipped.push(rule.module),
            // No Mathlib index at all: keep the historical unit-test path.
            None => matched.push(rule.module),
        }
    }

    let range = lexed
        .header_import_span
        .unwrap_or_else(|| lexed.imports[0].line_range);
    if !unavailable.is_empty() {
        diagnostics.push(Diagnostic::new(
            "I001",
            Severity::Warning,
            range,
            format!(
                "Umbrella kept: {} exists in the workspace but has no built .olean; run lake build before splitting",
                unavailable.join(", ")
            ),
        ));
        return;
    }
    if matched.is_empty() && !skipped.is_empty() {
        diagnostics.push(Diagnostic::new(
            "I001",
            Severity::Warning,
            range,
            format!(
                "Umbrella kept: no mapped tactic module is available in this Mathlib (skipped: {})",
                skipped.join(", ")
            ),
        ));
        return;
    }

    plan.remove("Mathlib");
    plan.remove("Mathlib.Tactic");

    let mut added_tactics = Vec::new();
    for module in matched {
        if !plan.contains(module) {
            plan.add(module);
            added_tactics.push(module);
        }
    }

    let added_symbols = if had_mathlib {
        expand_mathlib_symbols(lexed, index, plan)
    } else {
        0
    };

    // The umbrella modules also export instances, notations and shared
    // imports that a keyword map cannot see. Keep the fix unsafe.
    plan.unsafe_change = true;
    let umbrella = if had_mathlib {
        "Mathlib"
    } else {
        "Mathlib.Tactic"
    };
    let skipped_note = if skipped.is_empty() {
        String::new()
    } else {
        format!("; skipped absent modules: {}", skipped.join(", "))
    };
    plan.reasons.push((
        "I001",
        format!(
            "umbrella `{umbrella}` replaced by {} tactic module(s) and {added_symbols} symbol provider(s){skipped_note}",
            added_tactics.len()
        ),
    ));
}

fn expand_mathlib_symbols(
    lexed: &LexedFile,
    index: &WorkspaceIndex,
    plan: &mut ImportPlan,
) -> usize {
    if index.id_to_module.is_empty() {
        return 0;
    }
    let mut required: Vec<ModuleId> = Vec::new();
    for token in &lexed.idents {
        if !token.text.contains('.') {
            continue;
        }
        let Some(provider) = index.provider_of(&token.text) else {
            continue;
        };
        if !provider_is_covered(index, &plan.candidates, provider) && !required.contains(&provider)
        {
            required.push(provider);
        }
    }

    let mut added = 0usize;
    while !required.is_empty() {
        let mut counts: HashMap<ModuleId, usize> = HashMap::new();
        for &candidate in &required {
            *counts.entry(candidate).or_insert(0) += 1;
            for &other in &required {
                if other != candidate && index.strict_ancestors[other as usize].contains(candidate)
                {
                    *counts.entry(other).or_insert(0) += 1;
                }
            }
        }
        let best = counts
            .into_iter()
            .max_by(|(left_id, left_count), (right_id, right_count)| {
                left_count.cmp(right_count).then_with(|| {
                    index.module_weight[*right_id as usize]
                        .cmp(&index.module_weight[*left_id as usize])
                })
            })
            .map(|(id, _)| id);
        let Some(best) = best else {
            break;
        };
        let name = index.module_name(best).to_string();
        plan.add(&name);
        added += 1;
        required.retain(|provider| {
            *provider != best && !index.strict_ancestors[best as usize].contains(*provider)
        });
    }
    added
}

fn provider_is_covered(index: &WorkspaceIndex, candidates: &[String], provider: ModuleId) -> bool {
    candidates.iter().any(|candidate| {
        index.module_to_id.get(candidate).is_some_and(|&id| {
            id == provider || index.strict_ancestors[id as usize].contains(provider)
        })
    })
}

fn remove_unused_tactic_imports(lexed: &LexedFile, plan: &mut ImportPlan) {
    for rule in TACTICS.iter() {
        // Only modules under Mathlib.Tactic.* are safe to remove as "unused
        // tactic imports". Mathlib.Order.Filter.Defs also exports lemmas.
        if !rule.module.starts_with("Mathlib.Tactic.") {
            continue;
        }
        if plan.contains(rule.module) && !rule.pattern.is_match(&lexed.body) {
            plan.remove(rule.module);
            plan.reasons.push((
                "F401",
                format!(
                    "tactic module `{}` is imported but its keyword never appears",
                    rule.module
                ),
            ));
        }
    }
}

fn reduce_transitively(index: &WorkspaceIndex, plan: &mut ImportPlan) {
    let snapshot = plan.candidates.clone();
    let mut removed: HashSet<String> = HashSet::new();
    for module in &snapshot {
        let Some(&module_id) = index.module_to_id.get(module) else {
            continue;
        };
        let covering_parent = snapshot.iter().find(|other| {
            *other != module
                && !removed.contains(*other)
                && index.module_to_id.get(*other).is_some_and(|&other_id| {
                    index.strict_ancestors[other_id as usize].contains(module_id)
                })
        });
        if let Some(parent) = covering_parent {
            plan.remove(module);
            removed.insert(module.clone());
            plan.reasons.push((
                "I002",
                format!("`{module}` is already imported transitively by `{parent}`"),
            ));
        }
    }
}

fn prune_exclusive_leaves(
    index: &WorkspaceIndex,
    body_idents: &HashSet<&str>,
    plan: &mut ImportPlan,
) {
    if plan.candidates.is_empty() || index.id_to_module.is_empty() {
        return;
    }
    let irredundant = plan.candidates.clone();
    for module in &irredundant {
        if module == "Mathlib"
            || module == "Mathlib.Tactic"
            || module.starts_with("Mathlib.Tactic.")
        {
            continue;
        }
        let Some(&module_id) = index.module_to_id.get(module) else {
            continue;
        };
        if index
            .module_has_instance
            .get(module_id as usize)
            .copied()
            .unwrap_or(false)
            || index
                .module_has_notation
                .get(module_id as usize)
                .copied()
                .unwrap_or(false)
        {
            continue;
        }

        let mut my_cone = index.strict_ancestors[module_id as usize].clone();
        my_cone.insert(module_id);

        let mut others = BitSet::new(index.id_to_module.len());
        for other in &irredundant {
            if other == module {
                continue;
            }
            if let Some(&other_id) = index.module_to_id.get(other) {
                others.insert(other_id);
                others.or_assign(&index.strict_ancestors[other_id as usize]);
            }
        }
        let exclusive = my_cone.and_not(&others);
        if exclusive.count_ones() == 0 {
            continue;
        }

        let used = exclusive.iter_ones().any(|cone_module| {
            let cone_module = cone_module as usize;
            if index
                .module_has_instance
                .get(cone_module)
                .copied()
                .unwrap_or(false)
                || index
                    .module_has_notation
                    .get(cone_module)
                    .copied()
                    .unwrap_or(false)
            {
                return true;
            }
            index
                .module_symbols
                .get(cone_module)
                .is_some_and(|symbols| {
                    symbols
                        .iter()
                        .any(|symbol| body_idents.contains(symbol.as_str()))
                })
        });

        if !used {
            plan.remove(module);
            plan.unsafe_change = true;
            plan.reasons.push((
                "F401",
                format!("no symbol from the exclusive cone of `{module}` is used in the file"),
            ));
        }
    }
}

fn check_misplaced_imports(
    lexed: &LexedFile,
    misplaced: &[&ImportStmt],
    diagnostics: &mut Vec<Diagnostic>,
) {
    let mut modules: Vec<String> = Vec::new();
    for import in &lexed.imports {
        if !modules.contains(&import.module) {
            modules.push(import.module.clone());
        }
    }
    let range = misplaced[0].line_range;
    let message = format!(
        "`import {}` appears after a declaration; Lean 4 requires every import in the header",
        misplaced[0].module
    );
    diagnostics.push(
        Diagnostic::new("SYN005", Severity::Error, range, message).with_fix(Fix::from_edits(
            rewrite_edits(lexed, &modules),
            Applicability::Safe,
        )),
    );
}

fn rewrite_edits(lexed: &LexedFile, modules: &[String]) -> Vec<Edit> {
    // Header imports are already before the declarations. If every import is
    // misplaced, insert after a leading `prelude`/`module` line, else at 0.
    let insertion = lexed
        .imports
        .iter()
        .filter(|import| !import.after_declarations)
        .map(|import| import.line_range.start.to_usize())
        .min()
        .unwrap_or_else(|| {
            let mut offset = 0usize;
            for line in lexed.masked.split_inclusive('\n') {
                let trimmed = line.trim();
                if trimmed == "prelude" || trimmed == "module" || trimmed.starts_with("module ") {
                    offset += line.len();
                } else if !trimmed.is_empty() {
                    break;
                }
            }
            offset
        });
    let header: String = modules
        .iter()
        .map(|module| format!("import {module}\n"))
        .collect();

    let mut edits = Vec::with_capacity(lexed.imports.len() + 1);
    edits.push(Edit::replacement(
        TextRange::from_usize(insertion, insertion),
        header,
    ));
    for import in &lexed.imports {
        edits.push(Edit::deletion(import.line_range));
    }
    edits
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;
    use crate::rules::check_source;

    fn write(root: &std::path::Path, relative: &str, content: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, content).expect("write");
    }

    fn workspace(files: &[(&str, &str)]) -> TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        for (path, content) in files {
            write(dir.path(), path, content);
        }
        dir
    }

    #[test]
    fn splits_the_tactic_umbrella() {
        let dir = workspace(&[
            (".lake/packages/mathlib/Mathlib/Tactic/Linarith.lean", ""),
            (
                ".lake/packages/mathlib/.lake/build/lib/lean/Mathlib/Tactic/Linarith.olean",
                "",
            ),
        ]);
        let index = WorkspaceIndex::build(dir.path());
        let source = "import Mathlib.Tactic\ntheorem t (a b : ℤ) : a = b := by\n  linarith\n";
        let diagnostics = check_source(source, &index);
        let diagnostic = diagnostics.iter().find(|d| d.code == "I001").unwrap();
        let fix = diagnostic.fix.as_ref().unwrap();
        let header = &fix.edits[0].content;
        assert!(header.contains("import Mathlib.Tactic.Linarith"));
        assert!(!header.contains("import Mathlib.Tactic\n"));
        assert_eq!(fix.applicability, Applicability::Unsafe);
    }

    #[test]
    fn removes_a_transitively_imported_module() {
        let dir = workspace(&[
            ("lean/A.lean", "import B\ntheorem a : True := trivial\n"),
            ("lean/B.lean", "import C\ntheorem b : True := trivial\n"),
            ("lean/C.lean", "theorem c : True := trivial\n"),
        ]);
        let index = WorkspaceIndex::build(dir.path());
        let source = "import A\nimport C\ntheorem t : True := a\n";
        let diagnostics = check_source(source, &index);
        let diagnostic = diagnostics.iter().find(|d| d.code == "I002").unwrap();
        let fix = diagnostic.fix.as_ref().unwrap();
        assert!(fix.edits[0].content.contains("import A"));
        assert!(!fix.edits[0].content.contains("import C"));
        assert_eq!(fix.applicability, Applicability::Safe);
    }

    #[test]
    fn hoists_a_misplaced_import_as_an_error() {
        let dir = workspace(&[]);
        let index = WorkspaceIndex::build(dir.path());
        let source = "def x := 1\nimport Mathlib.Tactic\n";
        let diagnostics = check_source(source, &index);
        let diagnostic = diagnostics.iter().find(|d| d.code == "SYN005").unwrap();
        assert_eq!(diagnostic.severity, Severity::Error);
        assert_eq!(
            diagnostic.fix.as_ref().unwrap().applicability,
            Applicability::Safe
        );
    }

    #[test]
    fn keeps_the_umbrella_when_the_module_is_absent() {
        let dir = workspace(&[(".lake/packages/mathlib/Mathlib/Data/Real/Basic.lean", "")]);
        let index = WorkspaceIndex::build(dir.path());
        let source = "import Mathlib.Tactic\ntheorem t (a b : ℤ) : a = b := by\n  linarith\n";
        let diagnostics = check_source(source, &index);
        assert!(diagnostics
            .iter()
            .any(|d| d.code == "I001" && d.message.contains("Umbrella kept")));
    }

    #[test]
    fn keeps_the_umbrella_when_a_mapped_module_has_no_olean() {
        let dir = workspace(&[
            (".lake/packages/mathlib/Mathlib/Tactic.lean", ""),
            (".lake/packages/mathlib/Mathlib/Tactic/Linarith.lean", ""),
        ]);
        let index = WorkspaceIndex::build(dir.path());
        let source = "import Mathlib.Tactic\ntheorem t (a b : ℤ) : a = b := by\n  linarith\n";
        let diagnostics = check_source(source, &index);
        let kept = diagnostics
            .iter()
            .find(|d| d.code == "I001" && d.message.contains("Umbrella kept"))
            .expect("the umbrella must be kept");
        assert!(kept.fix.is_none());
    }

    #[test]
    fn splits_when_the_mapped_module_has_an_olean() {
        let dir = workspace(&[
            (".lake/packages/mathlib/Mathlib/Tactic.lean", ""),
            (".lake/packages/mathlib/Mathlib/Tactic/Linarith.lean", ""),
            (
                ".lake/packages/mathlib/.lake/build/lib/lean/Mathlib/Tactic/Linarith.olean",
                "",
            ),
        ]);
        let index = WorkspaceIndex::build(dir.path());
        let source = "import Mathlib.Tactic\ntheorem t (a b : ℤ) : a = b := by\n  linarith\n";
        let diagnostics = check_source(source, &index);
        let diagnostic = diagnostics
            .iter()
            .find(|d| d.code == "I001" && d.fix.is_some())
            .expect("the umbrella must be split");
        assert!(diagnostic.fix.as_ref().unwrap().edits[0]
            .content
            .contains("Mathlib.Tactic.Linarith"));
    }

    #[test]
    fn prunes_a_dead_leaf_as_unsafe() {
        let dir = workspace(&[("lean/Dead.lean", "theorem dead_symbol : True := trivial\n")]);
        let index = WorkspaceIndex::build(dir.path());
        let source = "import Dead\ntheorem t : True := trivial\n";
        let diagnostics = check_source(source, &index);
        let diagnostic = diagnostics.iter().find(|d| d.code == "F401").unwrap();
        assert_eq!(
            diagnostic.fix.as_ref().unwrap().applicability,
            Applicability::Unsafe
        );
    }
}
