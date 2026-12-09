//! Single-pass, allocation-light Lean 4 lexer.
//!
//! It does not build an AST. It produces exactly what the rules need:
//! a comment/string-masked copy of the source (same byte offsets), the import
//! header, every identifier with its range, and structural errors.

use crate::text_size::{TextRange, TextSize};

#[derive(Debug, Clone)]
pub struct ImportStmt {
    pub module: String,
    pub line_range: TextRange,
    /// True when the import appears after a declaration, namespace or section.
    pub after_declarations: bool,
}

#[derive(Debug, Clone)]
pub struct IdentToken {
    pub text: String,
    pub range: TextRange,
}

#[derive(Debug, Clone)]
pub struct ScopeMismatch {
    pub range: TextRange,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct LexedFile {
    /// Source with comments and string/char contents replaced by spaces.
    /// Newlines are preserved, so every byte offset still matches the source.
    pub masked: String,
    /// `masked` with every import line blanked; use this for usage checks.
    pub body: String,
    pub imports: Vec<ImportStmt>,
    pub idents: Vec<IdentToken>,
    /// Byte range covering the first to the last header import line.
    pub header_import_span: Option<TextRange>,
    pub unclosed_block_comment: Option<TextRange>,
    pub unbalanced_delims: Vec<(TextRange, String)>,
    pub scope_mismatches: Vec<ScopeMismatch>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScopeKind {
    Namespace,
    Section,
}

#[derive(Debug, Clone)]
struct ScopeFrame {
    kind: ScopeKind,
    name: String,
    range: TextRange,
}

/// Lex a Lean 4 source string. Never panics on malformed input.
#[must_use]
pub fn lex_file(source: &str) -> LexedFile {
    let bytes = source.as_bytes();
    let mut masked = bytes.to_vec();
    let mut delimiters: Vec<(u8, usize, &'static str)> = Vec::new();
    let mut unbalanced_delims = Vec::new();
    let mut unclosed_block_comment = None;

    let mut i = 0usize;
    let mut comment_depth = 0usize;
    let mut comment_start = 0usize;
    let mut in_string = false;

    while i < bytes.len() {
        if comment_depth > 0 {
            if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
                comment_depth += 1;
                masked[i] = b' ';
                masked[i + 1] = b' ';
                i += 2;
                continue;
            }
            if bytes[i] == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                comment_depth -= 1;
                masked[i] = b' ';
                masked[i + 1] = b' ';
                i += 2;
                continue;
            }
            if bytes[i] != b'\n' {
                masked[i] = b' ';
            }
            i += 1;
            continue;
        }

        if in_string {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                if bytes[i + 1] != b'\n' {
                    masked[i] = b' ';
                }
                if bytes[i + 1] != b'\n' {
                    masked[i + 1] = b' ';
                }
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                in_string = false;
                masked[i] = b' ';
                i += 1;
                continue;
            }
            if bytes[i] != b'\n' {
                masked[i] = b' ';
            }
            i += 1;
            continue;
        }

        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            comment_start = i;
            comment_depth = 1;
            masked[i] = b' ';
            masked[i + 1] = b' ';
            i += 2;
            continue;
        }

        if bytes[i] == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            while i < bytes.len() && bytes[i] != b'\n' {
                masked[i] = b' ';
                i += 1;
            }
            continue;
        }

        if bytes[i] == b'"' {
            in_string = true;
            masked[i] = b' ';
            i += 1;
            continue;
        }

        if bytes[i] == b'\'' && is_char_literal_start(bytes, i) {
            if let Some(end) = char_literal_end(bytes, i) {
                for byte in &mut masked[i..end] {
                    if *byte != b'\n' {
                        *byte = b' ';
                    }
                }
                i = end;
                continue;
            }
        }

        if let Some((open_code, open_name)) = ascii_open_delim(bytes[i]) {
            delimiters.push((open_code, i, open_name));
            i += 1;
            continue;
        }
        if let Some((close_code, close_name)) = ascii_close_delim(bytes[i]) {
            close_delimiter(
                &mut delimiters,
                &mut unbalanced_delims,
                close_code,
                close_name,
                i,
            );
            i += 1;
            continue;
        }
        if let Some((open_code, open_name, len)) = unicode_open_delim(bytes, i) {
            delimiters.push((open_code, i, open_name));
            i += len;
            continue;
        }
        if let Some((close_code, close_name, len)) = unicode_close_delim(bytes, i) {
            close_delimiter(
                &mut delimiters,
                &mut unbalanced_delims,
                close_code,
                close_name,
                i,
            );
            i += len;
            continue;
        }

        i += 1;
    }

    if comment_depth > 0 {
        unclosed_block_comment = Some(TextRange::from_usize(comment_start, comment_start + 2));
    }
    for (_, position, name) in delimiters {
        unbalanced_delims.push((
            TextRange::from_usize(position, position + 1),
            format!("Delimiter `{name}` is never closed"),
        ));
    }
    unbalanced_delims.sort_by_key(|(range, _)| range.start);

    let masked = String::from_utf8(masked).unwrap_or_else(|_| source.to_string());
    let (imports, scope_mismatches, header_start, header_end) = parse_lines(&masked);
    let body = blank_import_lines(&masked, &imports);
    let idents = extract_idents(&body);

    LexedFile {
        body,
        masked,
        imports,
        idents,
        unclosed_block_comment,
        unbalanced_delims,
        scope_mismatches,
        header_import_span: header_start.map(|start| TextRange::from_usize(start, header_end)),
    }
}

fn close_delimiter(
    delimiters: &mut Vec<(u8, usize, &'static str)>,
    unbalanced: &mut Vec<(TextRange, String)>,
    close_code: u8,
    close_name: &'static str,
    position: usize,
) {
    match delimiters.pop() {
        Some((open_code, _, _)) if open_code == close_code => {}
        Some((_, open_position, open_name)) => {
            unbalanced.push((
                TextRange::from_usize(open_position, position + 1),
                format!("Delimiter `{open_name}` is closed by `{close_name}`"),
            ));
        }
        None => {
            unbalanced.push((
                TextRange::from_usize(position, position + 1),
                format!("Closing delimiter `{close_name}` has no opener"),
            ));
        }
    }
}

fn ascii_open_delim(byte: u8) -> Option<(u8, &'static str)> {
    match byte {
        b'(' => Some((b'(', "(")),
        b'[' => Some((b'[', "[")),
        b'{' => Some((b'{', "{")),
        _ => None,
    }
}

fn ascii_close_delim(byte: u8) -> Option<(u8, &'static str)> {
    match byte {
        b')' => Some((b'(', ")")),
        b']' => Some((b'[', "]")),
        b'}' => Some((b'{', "}")),
        _ => None,
    }
}

fn unicode_open_delim(bytes: &[u8], index: usize) -> Option<(u8, &'static str, usize)> {
    if bytes.get(index..index + 3) == Some([0xE2, 0x9F, 0xA8].as_slice()) {
        return Some((b'<', "\u{27e8}", 3));
    }
    if bytes.get(index..index + 3) == Some([0xE2, 0xA6, 0x83].as_slice()) {
        return Some((b'~', "\u{2983}", 3));
    }
    None
}

fn unicode_close_delim(bytes: &[u8], index: usize) -> Option<(u8, &'static str, usize)> {
    if bytes.get(index..index + 3) == Some([0xE2, 0x9F, 0xA9].as_slice()) {
        return Some((b'<', "\u{27e9}", 3));
    }
    if bytes.get(index..index + 3) == Some([0xE2, 0xA6, 0x84].as_slice()) {
        return Some((b'~', "\u{2984}", 3));
    }
    None
}

fn is_char_literal_start(bytes: &[u8], index: usize) -> bool {
    if index > 0 {
        let previous = bytes[index - 1];
        if previous.is_ascii_alphanumeric() || previous == b'_' || previous == b'\'' {
            return false;
        }
    }
    char_literal_end(bytes, index).is_some()
}

fn char_literal_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut index = start + 1;
    if index >= bytes.len() {
        return None;
    }
    if bytes[index] == b'\\' {
        index += 1;
        if index >= bytes.len() {
            return None;
        }
        if bytes[index] == b'u' && bytes.get(index + 1) == Some(&b'{') {
            index += 2;
            while index < bytes.len() && bytes[index] != b'}' {
                index += 1;
            }
            index += 1;
        } else {
            index += 1;
        }
    } else {
        index += utf8_char_len(bytes[index]);
    }
    if bytes.get(index) == Some(&b'\'') {
        Some(index + 1)
    } else {
        None
    }
}

fn utf8_char_len(first: u8) -> usize {
    match first {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        _ => 4,
    }
}

fn parse_lines(masked: &str) -> (Vec<ImportStmt>, Vec<ScopeMismatch>, Option<usize>, usize) {
    let mut imports = Vec::new();
    let mut scopes: Vec<ScopeFrame> = Vec::new();
    let mut mismatches = Vec::new();
    let mut seen_non_import = false;
    let mut first_header_start = None;
    let mut last_header_end = 0usize;
    let mut offset = 0usize;

    for line in masked.split_inclusive('\n') {
        let line_end = offset + line.len();
        let trimmed = line.trim();
        if trimmed.is_empty() {
            offset = line_end;
            continue;
        }

        if let Some(module) = parse_import(trimmed) {
            let after_declarations = seen_non_import;
            if !after_declarations {
                if first_header_start.is_none() {
                    first_header_start = Some(offset);
                }
                last_header_end = line_end;
            }
            imports.push(ImportStmt {
                module,
                line_range: TextRange::from_usize(offset, line_end),
                after_declarations,
            });
            offset = line_end;
            continue;
        }

        if trimmed == "prelude" || trimmed == "module" || trimmed.starts_with("module ") {
            offset = line_end;
            continue;
        }

        seen_non_import = true;
        let range = TextRange::from_usize(offset, line_end);
        if let Some(name) = trimmed.strip_prefix("namespace ") {
            let name = name.trim().to_string();
            if !name.is_empty() {
                scopes.push(ScopeFrame {
                    kind: ScopeKind::Namespace,
                    name,
                    range,
                });
            }
        } else if let Some(name) = parse_section(trimmed) {
            scopes.push(ScopeFrame {
                kind: ScopeKind::Section,
                name,
                range,
            });
        } else if trimmed == "end" || trimmed.starts_with("end ") {
            let end_name = trimmed.strip_prefix("end").unwrap_or("").trim();
            match scopes.pop() {
                None => mismatches.push(ScopeMismatch {
                    range,
                    message: if end_name.is_empty() {
                        "`end` has no open namespace or section".to_string()
                    } else {
                        format!("`end {end_name}` has no open namespace or section")
                    },
                }),
                Some(frame) => {
                    if !end_name.is_empty() && !frame.name.is_empty() && end_name != frame.name {
                        let kind = match frame.kind {
                            ScopeKind::Namespace => "namespace",
                            ScopeKind::Section => "section",
                        };
                        mismatches.push(ScopeMismatch {
                            range,
                            message: format!(
                                "`end {end_name}` closes `{kind} {}` (names differ)",
                                frame.name
                            ),
                        });
                    }
                }
            }
        }

        offset = line_end;
    }

    for frame in scopes {
        let kind = match frame.kind {
            ScopeKind::Namespace => "namespace",
            ScopeKind::Section => "section",
        };
        mismatches.push(ScopeMismatch {
            range: frame.range,
            message: format!("`{kind} {}` is never closed by `end`", frame.name),
        });
    }

    (imports, mismatches, first_header_start, last_header_end)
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
    if is_module_name(module) {
        Some(module.to_string())
    } else {
        None
    }
}

fn is_module_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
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
    if name.is_empty() {
        Some(String::new())
    } else {
        Some(name.to_string())
    }
}

fn blank_import_lines(masked: &str, imports: &[ImportStmt]) -> String {
    let mut body = masked.as_bytes().to_vec();
    for import in imports {
        let start = import.line_range.start.to_usize();
        let end = import.line_range.end.to_usize().min(body.len());
        for byte in &mut body[start..end] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
    String::from_utf8(body).unwrap_or_else(|_| masked.to_string())
}

fn extract_idents(body: &str) -> Vec<IdentToken> {
    let bytes = body.as_bytes();
    let mut idents = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        if !is_ident_start(bytes[index]) {
            index += 1;
            continue;
        }
        let start = index;
        index += 1;
        while index < bytes.len() {
            let continues = is_ident_continue(bytes[index])
                || (bytes[index] == b'.'
                    && index + 1 < bytes.len()
                    && is_ident_start(bytes[index + 1]));
            if !continues {
                break;
            }
            index += 1;
        }
        let text = body[start..index].to_string();
        if !text.is_empty() {
            idents.push(IdentToken {
                text,
                range: TextRange::new(TextSize(start as u32), TextSize(index as u32)),
            });
        }
    }
    idents
}

#[inline]
fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

#[inline]
fn is_ident_continue(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'\''
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_comments_and_strings_without_moving_offsets() {
        let source = "import A -- import B\n-- import C\ndef x := \"import D\"\n/- nested /- import E -/ -/\ndef y := 1\n";
        let lexed = lex_file(source);
        assert_eq!(source.len(), lexed.masked.len());
        assert_eq!(lexed.imports.len(), 1);
        assert_eq!(lexed.imports[0].module, "A");
        assert!(!lexed.body.contains("import B"));
        assert!(!lexed.masked.contains("nested"));
        assert!(lexed.masked.contains("def y"));
    }

    #[test]
    fn parses_public_and_meta_imports() {
        let lexed = lex_file("public import Mathlib.Data.Real.Basic\nmeta import Mathlib.Tactic\nimport all Mathlib\n");
        let modules: Vec<_> = lexed.imports.iter().map(|i| i.module.as_str()).collect();
        assert_eq!(
            modules,
            ["Mathlib.Data.Real.Basic", "Mathlib.Tactic", "Mathlib"]
        );
    }

    #[test]
    fn detects_misplaced_imports() {
        let lexed = lex_file("def x := 1\nimport Mathlib.Tactic\n");
        assert_eq!(lexed.imports.len(), 1);
        assert!(lexed.imports[0].after_declarations);
    }

    #[test]
    fn scope_stack_closes_namespace_as_one_unit() {
        let lexed = lex_file("namespace A.B\nsection S\nend S\nend A.B\n");
        assert!(
            lexed.scope_mismatches.is_empty(),
            "{:?}",
            lexed.scope_mismatches
        );
    }

    #[test]
    fn reports_section_that_closes_namespace() {
        let lexed = lex_file("namespace A\nsection S\nend A\n");
        assert_eq!(lexed.scope_mismatches.len(), 2);
        assert!(lexed.scope_mismatches[0].message.contains("names differ"));
        assert!(lexed.scope_mismatches[1].message.contains("never closed"));
    }

    #[test]
    fn reports_unbalanced_delimiters() {
        let lexed = lex_file("def x := (1]\n");
        assert_eq!(lexed.unbalanced_delims.len(), 1);
        assert!(lexed.unbalanced_delims[0].1.contains("closed by"));
    }

    #[test]
    fn extracts_qualified_identifiers() {
        let lexed = lex_file("import A\ndef x := Nat.succ 1\n");
        let names: Vec<_> = lexed.idents.iter().map(|t| t.text.as_str()).collect();
        assert!(names.contains(&"Nat.succ"));
        assert!(!names.contains(&"A"));
    }

    #[test]
    fn apostrophe_in_identifier_is_not_a_char_literal() {
        let lexed = lex_file("def foo' := 1\n");
        assert!(lexed.masked.contains("foo'"));
    }
}
