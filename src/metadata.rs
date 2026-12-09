//! Fast metadata scan used only while building the workspace index.
//!
//! Indexing 6,000 Mathlib files must not tokenize every proof: this module
//! masks comments and strings, then reads imports and declaration names
//! line by line. The full `lexer` is used for the files being linted.

use std::sync::LazyLock;

use regex::Regex;

#[derive(Debug, Clone, Default)]
pub struct FileMetadata {
    pub imports: Vec<String>,
    /// Fully qualified names, plus their short name when different.
    pub declarations: Vec<String>,
    /// Conservative flags used to avoid pruning modules that only provide
    /// instances or notations.
    pub has_instance: bool,
    pub has_notation: bool,
}

static DECL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?m)^[ \t]*(?:@\[[^\]]*\][ \t]*)*",
        r"(?:(?:private|protected|noncomputable|partial|unsafe|scoped|opaque)[ \t]+)*",
        r"(?:theorem|lemma|def|abbrev|structure|class|inductive)[ \t]+",
        r"([A-Za-z_][A-Za-z0-9_'.]*)",
    ))
    .expect("valid declaration regex")
});

static INSTANCE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?m)^[ \t]*(?:@\[[^\]]*\][ \t]*)*",
        r"(?:(?:private|protected|noncomputable|partial|unsafe|scoped)[ \t]+)*",
        r"instance(?:[ \t]+([A-Za-z_][A-Za-z0-9_'.]*))?",
    ))
    .expect("valid instance regex")
});

static NOTATION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?m)^[ \t]*(?:(?:local|scoped|public)[ \t]+)?",
        r"(?:notation|infixl?|infixr?|prefix|postfix|macro|syntax|elab)\b",
    ))
    .expect("valid notation regex")
});

#[must_use]
pub fn scan(source: &str) -> FileMetadata {
    let masked = mask(source);
    let mut metadata = FileMetadata::default();

    for line in masked.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(module) = parse_import(trimmed) {
            metadata.imports.push(module);
        }
    }

    for capture in DECL_RE.captures_iter(&masked) {
        if let Some(name) = capture.get(1) {
            metadata.declarations.push(name.as_str().to_string());
            if let Some(short) = name.as_str().rsplit('.').next() {
                metadata.declarations.push(short.to_string());
            }
        }
    }
    for capture in INSTANCE_RE.captures_iter(&masked) {
        metadata.has_instance = true;
        if let Some(name) = capture.get(1) {
            metadata.declarations.push(name.as_str().to_string());
        }
    }
    if NOTATION_RE.is_match(&masked) {
        metadata.has_notation = true;
    }

    // Add namespace-qualified names. A namespace frame is one unit
    // ("A.B" pushes one frame, "end A.B" pops one).
    metadata
        .declarations
        .extend(qualified_declarations(&masked));
    metadata.declarations.sort_unstable();
    metadata.declarations.dedup();
    metadata
}

fn qualified_declarations(masked: &str) -> Vec<String> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Kind {
        Namespace,
        Section,
    }
    let mut scopes: Vec<(Kind, String)> = Vec::new();
    let mut names = Vec::new();

    for line in masked.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || parse_import(trimmed).is_some() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("namespace ") {
            let name = rest.trim();
            if !name.is_empty() {
                scopes.push((Kind::Namespace, name.to_string()));
            }
            continue;
        }
        if let Some(name) = parse_section(trimmed) {
            scopes.push((Kind::Section, name));
            continue;
        }
        if trimmed == "end" || trimmed.starts_with("end ") {
            scopes.pop();
            continue;
        }
        if let Some(capture) = DECL_RE.captures(trimmed) {
            if let Some(name) = capture.get(1) {
                let namespace: Vec<&str> = scopes
                    .iter()
                    .filter(|(kind, _)| *kind == Kind::Namespace)
                    .map(|(_, name)| name.as_str())
                    .collect();
                if namespace.is_empty() {
                    names.push(name.as_str().to_string());
                } else {
                    names.push(format!("{}.{}", namespace.join("."), name.as_str()));
                }
            }
        }
    }
    names
}

fn parse_section(trimmed: &str) -> Option<String> {
    let mut rest = trimmed;
    loop {
        if let Some(stripped) = rest.strip_prefix("noncomputable ") {
            rest = stripped.trim_start();
        } else if let Some(stripped) = rest.strip_prefix("public ") {
            rest = stripped.trim_start();
        } else {
            break;
        }
    }
    if rest == "section" {
        return Some(String::new());
    }
    let name = rest.strip_prefix("section ")?.trim();
    Some(name.to_string())
}

fn parse_import(trimmed: &str) -> Option<String> {
    let mut rest = trimmed;
    loop {
        if let Some(stripped) = rest.strip_prefix("public ") {
            rest = stripped.trim_start();
        } else if let Some(stripped) = rest.strip_prefix("meta ") {
            rest = stripped.trim_start();
        } else {
            break;
        }
    }
    let rest = rest.strip_prefix("import")?;
    if !rest.chars().next().is_some_and(char::is_whitespace) {
        return None;
    }
    let rest = rest.trim_start();
    let rest = rest.strip_prefix("all ").unwrap_or(rest);
    let module = rest.split_whitespace().next()?;
    if module
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && module
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
    {
        Some(module.to_string())
    } else {
        None
    }
}

/// Replace comment and string contents with spaces, preserving byte offsets
/// and newlines. This is the hot path of the index build.
#[must_use]
pub fn mask(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut masked = bytes.to_vec();
    let mut index = 0usize;
    let mut depth = 0usize;
    let mut in_string = false;

    while index < bytes.len() {
        if depth > 0 {
            if bytes[index] == b'/' && index + 1 < bytes.len() && bytes[index + 1] == b'-' {
                depth += 1;
                masked[index] = b' ';
                masked[index + 1] = b' ';
                index += 2;
                continue;
            }
            if bytes[index] == b'-' && index + 1 < bytes.len() && bytes[index + 1] == b'/' {
                depth -= 1;
                masked[index] = b' ';
                masked[index + 1] = b' ';
                index += 2;
                continue;
            }
            if bytes[index] != b'\n' {
                masked[index] = b' ';
            }
            index += 1;
            continue;
        }
        if in_string {
            if bytes[index] == b'\\' && index + 1 < bytes.len() {
                masked[index] = b' ';
                if bytes[index + 1] != b'\n' {
                    masked[index + 1] = b' ';
                }
                index += 2;
                continue;
            }
            if bytes[index] == b'"' {
                in_string = false;
                masked[index] = b' ';
                index += 1;
                continue;
            }
            if bytes[index] != b'\n' {
                masked[index] = b' ';
            }
            index += 1;
            continue;
        }
        if bytes[index] == b'/' && index + 1 < bytes.len() && bytes[index + 1] == b'-' {
            depth = 1;
            masked[index] = b' ';
            masked[index + 1] = b' ';
            index += 2;
            continue;
        }
        if bytes[index] == b'-' && index + 1 < bytes.len() && bytes[index + 1] == b'-' {
            while index < bytes.len() && bytes[index] != b'\n' {
                masked[index] = b' ';
                index += 1;
            }
            continue;
        }
        if bytes[index] == b'"' {
            in_string = true;
            masked[index] = b' ';
            index += 1;
            continue;
        }
        index += 1;
    }

    String::from_utf8(masked).unwrap_or_else(|_| source.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_imports_and_declarations_without_proof_body() {
        let source = "import Mathlib.Data.Real.Basic\nnamespace A.B\ntheorem foo : True := by\n  trivial\nend A.B\n";
        let metadata = scan(source);
        assert_eq!(metadata.imports, ["Mathlib.Data.Real.Basic"]);
        assert!(metadata.declarations.contains(&"A.B.foo".to_string()));
    }

    #[test]
    fn keeps_string_and_comment_offsets() {
        let source = "def x := \"-- not a comment\" -- real comment\ndef y := 1\n";
        let masked = mask(source);
        assert_eq!(masked.len(), source.len());
        assert!(masked.contains("def x"));
        assert!(!masked.contains("not a comment"));
        assert!(masked.contains("def y"));
    }
}
