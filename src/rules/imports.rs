//! Import rules: umbrella expansion (I001), transitive Hasse reduction
//! (I002), dead tactic imports (F401) and exclusive-cone leaf pruning (F401).
//!
//! Only the transitive reduction is mathematically unconditional. Umbrella
//! expansion and leaf pruning are heuristic, so they carry `Unsafe` fixes and
//! are applied only with `--unsafe-fixes` (ideally `--verify`).

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use crate::diagnostics::{Applicability, Diagnostic, Edit, Fix, Severity};
use crate::index::{BitSet, ModuleId, SymbolId, WorkspaceIndex};
use crate::lexer::{ImportStmt, LexedFile};
use crate::text_size::TextRange;

struct TacticRule {
    module: &'static str,
    names: &'static [&'static str],
}

static TACTICS: LazyLock<Vec<TacticRule>> = LazyLock::new(|| {
    [
        ("Mathlib.Tactic.Linarith", &["linarith", "nlinarith"][..]),
        ("Mathlib.Tactic.Ring", &["ring", "ring1", "ring_nf"][..]),
        ("Mathlib.Tactic.Positivity", &["positivity"][..]),
        ("Mathlib.Tactic.NormNum", &["norm_num", "norm_num1"][..]),
        ("Mathlib.Tactic.Push", &["push_neg"][..]),
        ("Mathlib.Tactic.Zify", &["zify"][..]),
        ("Mathlib.Tactic.Qify", &["qify"][..]),
        ("Mathlib.Tactic.Rify", &["rify"][..]),
        ("Mathlib.Tactic.GCongr", &["gcongr"][..]),
        ("Mathlib.Tactic.FieldSimp", &["field_simp"][..]),
        ("Mathlib.Tactic.WLOG", &["wlog"][..]),
        ("Mathlib.Tactic.Abel", &["abel", "abel_nf"][..]),
        ("Mathlib.Tactic.Polyrith", &["polyrith"][..]),
        (
            "Mathlib.Tactic.LinearCombination",
            &["linear_combination", "linear_combination2"][..],
        ),
        ("Mathlib.Tactic.Contrapose", &["contrapose"][..]),
        ("Mathlib.Tactic.FinCases", &["fin_cases"][..]),
        ("Mathlib.Tactic.IntervalCases", &["interval_cases"][..]),
        ("Mathlib.Tactic.Choose", &["choose"][..]),
        ("Mathlib.Tactic.Peel", &["peel"][..]),
        ("Mathlib.Tactic.Nontriviality", &["nontriviality"][..]),
        // filter_upwards is a Mathlib syntax, not a Mathlib.Tactic module.
        ("Mathlib.Order.Filter.Defs", &["filter_upwards"][..]),
        ("Mathlib.Tactic.Measurability", &["measurability"][..]),
        ("Mathlib.Tactic.Continuity", &["continuity"][..]),
        ("Mathlib.Tactic.FunProp", &["fun_prop"][..]),
        // omega, norm_cast, rfl, decide, simp and rw are Lean 4 core or
        // Lean.Meta tactics. There is no Mathlib.Tactic.Omega/NormCast module
        // in Mathlib v4.33.1; adding one would break the file.
    ]
    .into_iter()
    .map(|(module, names)| TacticRule { module, names })
    .collect()
});

/// Tactic modules used by one file, matched on identifier tokens.
///
/// The match is token-based on purpose: Nat.choose is a qualified constant,
/// not the choose tactic, and a regex word boundary made the two
/// indistinguishable. The ! and ? suffixes are separate characters in Lean,
/// so ring_nf! yields the token ring_nf.
fn used_tactics(lexed: &LexedFile) -> HashSet<&'static str> {
    let mut used = HashSet::new();
    for token in &lexed.idents {
        if token.text.contains('.') {
            continue;
        }
        for rule in TACTICS.iter() {
            if rule.names.contains(&token.text.as_str()) {
                used.insert(rule.module);
            }
        }
    }
    used
}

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
    let refs = body_refs(lexed, index);

    expand_umbrella(lexed, index, &mut plan, &refs, diagnostics);
    remove_unused_tactic_imports(lexed, &mut plan);
    reduce_transitively(index, &mut plan);
    prune_exclusive_leaves(index, &refs, &mut plan);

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

/// What one file references, split by how Lean resolves the reference.
struct BodyRefs<'a> {
    exact: HashSet<SymbolId>,
    dot_fields: HashSet<&'a str>,
    unqualified: HashSet<&'a str>,
    opens: Vec<&'a str>,
}

fn body_refs<'a>(lexed: &'a LexedFile, index: &WorkspaceIndex) -> BodyRefs<'a> {
    let mut exact = HashSet::new();
    let mut dot_fields = HashSet::new();
    let mut unqualified = HashSet::new();
    for token in &lexed.idents {
        let text = token.text.as_str();
        if let Some(id) = index.symbol_id(text) {
            exact.insert(id);
        }
        match text.rsplit_once('.') {
            Some((receiver, field)) if !field.is_empty() => {
                // A lowercase receiver is a projection (n.primeFactors); an
                // uppercase one is a qualified constant (Nat.choose), already
                // covered by the exact lookup above.
                if receiver.starts_with(|c: char| c.is_lowercase() || c == '_') {
                    dot_fields.insert(field);
                }
            }
            _ => {
                unqualified.insert(text);
            }
        }
    }
    collect_closer_dot_fields(lexed.body.as_str(), &mut dot_fields);
    let opens = open_namespaces(lexed.body.as_str());
    BodyRefs {
        exact,
        dot_fields,
        unqualified,
        opens,
    }
}

/// Capture the fields of projections whose receiver ends with a closer,
/// such as (p + 1).primeFactors or (xs.map f).length.
fn collect_closer_dot_fields<'a>(body: &'a str, out: &mut HashSet<&'a str>) {
    let bytes = body.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte != b'.' {
            continue;
        }
        let mut back = index;
        while back > 0 && bytes[back - 1] == b' ' {
            back -= 1;
        }
        if back == 0 || !matches!(bytes[back - 1], b')' | b']' | b'}' | b'>') {
            continue;
        }
        let start = index + 1;
        let mut end = start;
        while end < bytes.len() && is_ident_byte(bytes[end]) {
            end += 1;
        }
        if end > start {
            if let Some(field) = body.get(start..end) {
                out.insert(field);
            }
        }
    }
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'\'' || byte >= 0x80
}

/// Namespaces opened by the file, for the open shorthand.
fn open_namespaces(body: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for line in body.lines() {
        let Some(rest) = line.trim().strip_prefix("open ") else {
            continue;
        };
        let rest = rest.strip_prefix("scoped ").unwrap_or(rest);
        for token in rest.split_whitespace() {
            if matches!(token, "in" | "hiding" | "renaming") || token.starts_with('(') {
                break;
            }
            if token.starts_with(|c: char| c.is_alphabetic()) {
                out.push(token);
            }
        }
    }
    out
}

fn symbol_used(index: &WorkspaceIndex, refs: &BodyRefs<'_>, symbol: SymbolId) -> bool {
    if refs.exact.contains(&symbol) {
        return true;
    }
    let name = index.symbol_name(symbol);
    let Some((namespace, last)) = name.rsplit_once('.') else {
        return false;
    };
    if refs.dot_fields.contains(last) {
        return true;
    }
    refs.unqualified.contains(last)
        && refs
            .opens
            .iter()
            .any(|open| namespace == *open || namespace.ends_with(&format!(".{open}")))
}

fn expand_umbrella(
    lexed: &LexedFile,
    index: &WorkspaceIndex,
    plan: &mut ImportPlan,
    refs: &BodyRefs<'_>,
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
    let used = used_tactics(lexed);
    for rule in TACTICS.iter() {
        if !used.contains(rule.module) {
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
    // No mapped tactic is not a reason to keep the umbrella by itself:
    // a file using only core tactics (decide, omega, simp) plus Mathlib
    // lemmas (Nat.choose) still gains from splitting into the providers of
    // the symbols it references. The provider answer is computed below and
    // only then decides, together with the no-provider guard, whether the
    // umbrella may go. The resulting fix stays Unsafe and --verify rolls
    // back when a dropped notation or instance breaks elaboration.

    // The umbrella also carried every symbol of its cone. Re-add the
    // providers of the symbols this file references, including the ones it
    // only reaches through a projection such as (p + 1).primeFactors.
    let removed = if had_mathlib {
        index.module_to_id.get("Mathlib").copied()
    } else {
        index.module_to_id.get("Mathlib.Tactic").copied()
    };
    // Plan the providers against the imports that stay, never against the
    // umbrella that is about to disappear.
    let survivors: Vec<String> = plan
        .candidates
        .iter()
        .filter(|module| module.as_str() != "Mathlib" && module.as_str() != "Mathlib.Tactic")
        .cloned()
        .collect();
    let before_expand = plan.candidates.clone();
    let added_symbols = expand_mathlib_symbols(index, plan, refs, removed, &survivors);

    // A referenced indexed symbol with no covering provider (ambiguous
    // short name, or a provider module without a built .olean) would be
    // lost with the umbrella. Roll the expansion back and keep it; this
    // is the symbol-level analogue of the unavailable-tactic guard.
    let coverage: Vec<String> = plan
        .candidates
        .iter()
        .filter(|module| module.as_str() != "Mathlib" && module.as_str() != "Mathlib.Tactic")
        .cloned()
        .collect();
    if let Some(symbol) = has_uncovered_exact_provider(index, refs, &coverage) {
        plan.candidates = before_expand;
        diagnostics.push(Diagnostic::new(
            "I001",
            Severity::Warning,
            range,
            format!(
                "Umbrella kept: indexed symbol `{symbol}` referenced by this file has no covering provider module (ambiguous name or unbuilt .olean)"
            ),
        ));
        return;
    }

    if matched.is_empty()
        && added_symbols == 0
        && !can_drop_umbrella_without_providers(lexed, index, &survivors)
    {
        // No tactic module and no symbol provider: the umbrella may be
        // carried only for a notation or an instance this index cannot
        // attribute to a provider (for example a big-operator or number
        // notation, or an unqualified Mathlib name). Keep it instead of
        // emitting a fix that would leave the file unelaborable. When no
        // such reference is found the file needs no Mathlib import at all
        // (pure Lean core) and dropping the umbrella is the Unsafe fix.
        diagnostics.push(Diagnostic::new(
            "I001",
            Severity::Warning,
            range,
            "Umbrella kept: no mapped Mathlib tactic and no symbol provider covers this file (notation or instance use suspected)",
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

/// First exactly-referenced indexed symbol with no provider after expansion.
///
/// Returns the symbol name when a non-local symbol has no single provider
/// (`provider_of` refuses ambiguous short names) or its lightest provider
/// module is not covered by the surviving-plus-added imports (for example
/// because that module has no built `.olean`, so `push_required` skipped
/// it). Dropping the umbrella then would lose the identifier, so the
/// caller keeps it.
///
/// Single-character names are ignored: in a proof body they are almost
/// always bound variables (hypotheses `h`, points `x`), not global
/// constants, and indexed short names like `a` exist for unrelated
/// declarations in other namespaces.
fn has_uncovered_exact_provider(
    index: &WorkspaceIndex,
    refs: &BodyRefs<'_>,
    coverage: &[String],
) -> Option<String> {
    for &symbol in &refs.exact {
        let name = index.symbol_name(symbol);
        if name.chars().count() == 1 || index.local_symbol_to_id.contains_key(name) {
            continue;
        }
        match index.provider_of(name) {
            Some(provider) => {
                if !provider_is_covered(index, coverage, provider) {
                    return Some(name.to_string());
                }
            }
            None => return Some(name.to_string()),
        }
    }
    None
}
/// Whether dropping an umbrella that yielded no provider is provably
/// harmless for this file.
///
/// True when the masked body holds no Mathlib-only notation glyph and every
/// indexed identifier either is local to the workspace, is provided by a
/// surviving import, or is not provided by a Mathlib module. An indexed
/// Mathlib name with no covering survivor (including an ambiguous
/// unqualified name, for which provider_of returns None) blocks the drop:
/// the umbrella may be its only route into scope. Core syntax glyphs
/// (forall, exists, arrows, membership) are deliberately absent from the
/// list: they are Lean notation and need no Mathlib import.
fn can_drop_umbrella_without_providers(
    lexed: &LexedFile,
    index: &WorkspaceIndex,
    survivors: &[String],
) -> bool {
    // Big operators, number-type notations and the empty-set notation are
    // defined by Mathlib modules, not by Lean core. A file using one of
    // them without any exact symbol provider still needs its umbrella.
    const MATHLIB_GLYPHS: &[char] = &['∑', '∏', 'ℤ', 'ℚ', 'ℝ', 'ℂ', 'ℍ', 'ℕ', 'ℙ', '∅', 'ⅇ'];
    if lexed.body.chars().any(|c| MATHLIB_GLYPHS.contains(&c)) {
        return false;
    }
    for token in &lexed.idents {
        let text = token.text.as_str();
        if index.local_symbol_to_id.contains_key(text) {
            continue;
        }
        if index.symbol_id(text).is_none() {
            continue;
        }
        match index.provider_of(text) {
            Some(provider) => {
                if index.module_name(provider).starts_with("Mathlib.")
                    && !provider_is_covered(index, survivors, provider)
                {
                    return false;
                }
            }
            // Indexed but without a single provider (ambiguous short name
            // or no lightest module recorded): cannot prove the umbrella
            // is not the route that brings this name into scope.
            None => return false,
        }
    }
    true
}

/// Resolve the providers a file needs after losing its umbrella.
///
/// Exact names are reliable. A projection such as (p + 1).primeFactors only
/// gives a field name, so it is accepted when exactly one provider in the
/// umbrella cone is not already covered by another import; an ambiguous field
/// asks the caller to keep the umbrella instead of guessing.
fn expand_mathlib_symbols(
    index: &WorkspaceIndex,
    plan: &mut ImportPlan,
    refs: &BodyRefs<'_>,
    removed: Option<ModuleId>,
    candidates: &[String],
) -> usize {
    if index.id_to_module.is_empty() {
        return 0;
    }
    let mut required: Vec<ModuleId> = Vec::new();

    for &symbol in &refs.exact {
        let name = index.symbol_name(symbol);
        // Root-level Mathlib lemmas (abs_mul, abs_of_nonneg) have no dot
        // in their name. Skipping them dropped their providers when the
        // umbrella went away (Unknown identifier abs_mul). provider_of
        // already refuses ambiguous short names, so an unqualified
        // reference with exactly one declaring module resolves to that
        // module; workspace-local names are not the umbrella's business
        // (their imports survive in the plan).
        if index.local_symbol_to_id.contains_key(name) {
            continue;
        }
        if let Some(provider) = index.provider_of(name) {
            push_required(index, candidates, &mut required, provider);
        }
    }

    if let Some(umbrella) = removed {
        let mut by_field: HashMap<&str, Vec<ModuleId>> = HashMap::new();
        for field in &refs.dot_fields {
            by_field.insert(field, Vec::new());
        }
        let mut modules: Vec<usize> = index.strict_ancestors[umbrella as usize]
            .iter_ones()
            .map(|module| module as usize)
            .collect();
        modules.push(umbrella as usize);
        for module in modules {
            let Some(symbols) = index.module_symbols.get(module) else {
                continue;
            };
            for &symbol in symbols {
                let name = index.symbol_name(symbol);
                let Some((_, last)) = name.rsplit_once('.') else {
                    continue;
                };
                let Some(list) = by_field.get_mut(last) else {
                    continue;
                };
                if let Some(provider) = index.provider_of(name) {
                    list.push(provider);
                }
            }
        }
        for (_field, mut providers) in by_field {
            providers.retain(|&provider| !provider_is_covered(index, candidates, provider));
            providers.sort_unstable();
            providers.dedup();
            // One provider: the projection almost certainly targets it.
            // More than one: a generic dot-notation name such as .symm, .mp
            // or .le, resolved through the receiver type or through Lean core.
            // It identifies no single module, so it neither adds an import nor
            // blocks the split; --verify is the safety net for those.
            if providers.len() == 1 {
                push_required(index, candidates, &mut required, providers[0]);
            }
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

fn push_required(
    index: &WorkspaceIndex,
    candidates: &[String],
    required: &mut Vec<ModuleId>,
    provider: ModuleId,
) {
    if provider == u32::MAX
        || required.contains(&provider)
        || provider_is_covered(index, candidates, provider)
        || !index
            .module_has_olean
            .get(provider as usize)
            .copied()
            .unwrap_or(false)
    {
        return;
    }
    required.push(provider);
}

fn provider_is_covered(index: &WorkspaceIndex, candidates: &[String], provider: ModuleId) -> bool {
    candidates.iter().any(|candidate| {
        index.module_to_id.get(candidate).is_some_and(|&id| {
            id == provider || index.strict_ancestors[id as usize].contains(provider)
        })
    })
}

fn remove_unused_tactic_imports(lexed: &LexedFile, plan: &mut ImportPlan) {
    let used = used_tactics(lexed);
    for rule in TACTICS.iter() {
        // Only modules under Mathlib.Tactic.* are safe to remove as "unused
        // tactic imports". Mathlib.Order.Filter.Defs also exports lemmas.
        if !rule.module.starts_with("Mathlib.Tactic.") {
            continue;
        }
        if plan.contains(rule.module) && !used.contains(rule.module) {
            plan.remove(rule.module);
            // A tactic module also exports lemmas and instances, so removing
            // it is not a semantics-preserving edit.
            plan.unsafe_change = true;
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

fn prune_exclusive_leaves(index: &WorkspaceIndex, refs: &BodyRefs<'_>, plan: &mut ImportPlan) {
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
                        .any(|&symbol| symbol_used(index, refs, symbol))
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

    #[test]
    fn keeps_a_provider_reached_through_a_projection() {
        let dir = workspace(&[
            (
                "lean/PrimeFin.lean",
                "namespace Nat\ndef primeFactors (n : Nat) : Nat := n\ndef dvd_of_mem_primeFactors : True := True.intro\nend Nat\n",
            ),
            (
                "lean/Factors.lean",
                "namespace Nat\ndef primeFactorsList (n : Nat) : List Nat := []\nend Nat\n",
            ),
        ]);
        let index = WorkspaceIndex::build(dir.path());
        let source =
            "import PrimeFin\nimport Factors\n\ndef use (p : Nat) : Nat := (p + 1).primeFactors\n";
        let diagnostics = check_source(source, &index);
        let fix = diagnostics
            .iter()
            .find(|d| d.code == "F401")
            .and_then(|d| d.fix.as_ref())
            .expect("the dead leaf is pruned");
        let header = &fix.edits[0].content;
        assert!(
            header.contains("import PrimeFin"),
            "the projection provider must stay: {header}"
        );
        assert!(
            !header.contains("import Factors"),
            "the unused leaf must go: {header}"
        );
    }

    #[test]
    fn keeps_a_provider_reached_through_open() {
        let dir = workspace(&[(
            "lean/PrimeFin.lean",
            "namespace Nat\ndef primeFactors (n : Nat) : Nat := n\nend Nat\n",
        )]);
        let index = WorkspaceIndex::build(dir.path());
        let source = "import PrimeFin\nopen Nat\n\ndef use (p : Nat) : Nat := primeFactors p\n";
        let diagnostics = check_source(source, &index);
        assert!(
            !diagnostics.iter().any(|d| d.code == "F401"),
            "open Nat makes primeFactors a real use"
        );
    }

    #[test]
    fn nat_choose_is_a_constant_not_the_choose_tactic() {
        let lexed = crate::lexer::lex_file("example : Nat := Nat.choose 3 1\n");
        assert!(!used_tactics(&lexed).contains("Mathlib.Tactic.Choose"));
        let lexed = crate::lexer::lex_file("example : True := by choose x hx using h\n");
        assert!(used_tactics(&lexed).contains("Mathlib.Tactic.Choose"));
    }

    #[test]
    fn projections_after_a_closer_are_fields() {
        let mut fields = HashSet::new();
        collect_closer_dot_fields("def x := (p + 1).primeFactors\n", &mut fields);
        assert!(fields.contains("primeFactors"));
        assert_eq!(open_namespaces("open Nat Finset\n"), vec!["Nat", "Finset"]);
        assert!(open_namespaces("open scoped BigOperators\n").contains(&"BigOperators"));
    }
}
