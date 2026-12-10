//! Zero-copy-style reader for Lean 4 ".olean" v2 compacted regions.
//!
//! Only the metadata of "ModuleData" is decoded: imports, exported constant
//! names, extra constant names, the alias table and the names of the
//! non-empty environment extensions. The "constants" field (the terms and
//! proofs) is skipped, so indexing a Mathlib module costs a file read
//! instead of a regex scan of its source.
//!
//! The layout below was validated against Mathlib v4.33.1:
//! - header: magic "olean", version byte 2, base address at 80, root at 88;
//! - object header: 8 bytes, tag at +7, field count at +6, fields from +8;
//! - array: tag 246, capacity at +8, size at +16, elements from +24;
//! - string: tag 249, size including the NUL at +8, bytes from +32;
//! - name: tag 1 (str) or tag 2 (num), prefix at +8, payload at +16.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

const HEADER_SIZE: usize = 88;
const BASE_ADDR_OFFSET: usize = 80;
const MAGIC: &[u8] = b"olean";
const VERSION: u8 = 2;
const TAG_ARRAY: u8 = 246;
const TAG_STRING: u8 = 249;
const MAX_ARRAY: usize = 8_000_000;
const MAX_STRING: usize = 1 << 20;
const MAX_NAME_DEPTH: usize = 64;

/// Conservative per-module capabilities derived from the extension table.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleFlags(u16);

impl ModuleFlags {
    pub const HAS_INSTANCE: Self = Self(1 << 0);
    pub const HAS_NOTATION: Self = Self(1 << 1);
    pub const HAS_SIMP: Self = Self(1 << 2);
    pub const HAS_EXT: Self = Self(1 << 3);
    pub const HAS_NORM_CAST: Self = Self(1 << 4);
    pub const HAS_POSITIVITY: Self = Self(1 << 5);
    pub const HAS_GCONGR: Self = Self(1 << 6);

    #[must_use]
    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn insert(&mut self, other: Self) {
        self.0 |= other.0;
    }

    #[must_use]
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    #[must_use]
    pub fn bits(self) -> u16 {
        self.0
    }
}

/// The indexable part of one ".olean" module.
#[derive(Debug, Clone, Default)]
pub struct ModuleSummary {
    pub imports: Vec<String>,
    pub declarations: Vec<String>,
    /// Alias -> target pairs, from the Lean and Batteries alias extensions.
    pub aliases: Vec<(String, String)>,
    pub flags: ModuleFlags,
}

pub fn read_summary(path: &Path) -> Option<ModuleSummary> {
    parse(&fs::read(path).ok()?)
}

pub fn parse(data: &[u8]) -> Option<ModuleSummary> {
    if data.len() < HEADER_SIZE + 8 || !data.starts_with(MAGIC) || data[5] != VERSION {
        return None;
    }
    let base = read_u64(data, BASE_ADDR_OFFSET)?;
    let root_ptr = read_u64(data, HEADER_SIZE)?;
    let region = Region { data, base };
    let root = region.object(root_ptr)?;
    if region.field_count(root)? < 5 {
        return None;
    }

    let mut summary = ModuleSummary::default();

    if let Some(array) = region.field(root, 0).and_then(|ptr| region.object(ptr)) {
        for index in 0..region.array_len(array) {
            let Some(import) = region
                .array_get(array, index)
                .and_then(|p| region.object(p))
            else {
                continue;
            };
            let Some(module_ptr) = region.field(import, 0) else {
                continue;
            };
            let mut module = String::new();
            if region.name(module_ptr, &mut module) && !module.is_empty() {
                summary.imports.push(module);
            }
        }
    }

    for field in [1usize, 3] {
        if let Some(array) = region.field(root, field).and_then(|ptr| region.object(ptr)) {
            for index in 0..region.array_len(array) {
                let Some(ptr) = region.array_get(array, index) else {
                    continue;
                };
                let mut name = String::new();
                if region.name(ptr, &mut name) && is_exported(&name) {
                    summary.declarations.push(name);
                }
            }
        }
    }

    if let Some(array) = region.field(root, 4).and_then(|ptr| region.object(ptr)) {
        for index in 0..region.array_len(array) {
            let Some(entry) = region
                .array_get(array, index)
                .and_then(|p| region.object(p))
            else {
                continue;
            };
            let (Some(name_ptr), Some(values_ptr)) =
                (region.field(entry, 0), region.field(entry, 1))
            else {
                continue;
            };
            let mut extension = String::new();
            if !region.name(name_ptr, &mut extension) {
                continue;
            }
            let Some(values) = region.object(values_ptr) else {
                continue;
            };
            if region.array_len(values) == 0 {
                continue;
            }
            summary.flags.insert(classify_extension(&extension));
            if is_alias_extension(&extension) {
                harvest_aliases(&region, values, &mut summary.aliases);
            }
        }
    }

    if summary.imports.is_empty() && summary.declarations.is_empty() {
        return None;
    }
    summary.imports.sort_unstable();
    summary.imports.dedup();
    summary.declarations.sort_unstable();
    summary.declarations.dedup();
    summary.aliases.sort_unstable();
    summary.aliases.dedup();
    Some(summary)
}

fn is_exported(name: &str) -> bool {
    !name.is_empty() && !name.starts_with("_private.") && !name.contains("._hyg.")
}

fn is_alias_extension(extension: &str) -> bool {
    let last = last_segment(extension);
    last.contains("alias")
}

fn last_segment(name: &str) -> String {
    name.rsplit('.').next().unwrap_or(name).to_ascii_lowercase()
}

fn classify_extension(extension: &str) -> ModuleFlags {
    let last = last_segment(extension);
    let mut flags = ModuleFlags::default();
    if last.contains("instance") {
        flags.insert(ModuleFlags::HAS_INSTANCE);
    }
    if last.contains("notation")
        || last.contains("parserextension")
        || last.contains("macros")
        || last.contains("syntax")
    {
        flags.insert(ModuleFlags::HAS_NOTATION);
    }
    if last.contains("simpextension") || last.contains("simproc") {
        flags.insert(ModuleFlags::HAS_SIMP);
    }
    if last.contains("extextension") || last.contains("extattr") {
        flags.insert(ModuleFlags::HAS_EXT);
    }
    if last.contains("normcast") || last.contains("norm_cast") {
        flags.insert(ModuleFlags::HAS_NORM_CAST);
    }
    if last.contains("positivity") {
        flags.insert(ModuleFlags::HAS_POSITIVITY);
    }
    if last.contains("gcongr") {
        flags.insert(ModuleFlags::HAS_GCONGR);
    }
    flags
}

fn harvest_aliases(region: &Region<'_>, array: usize, out: &mut Vec<(String, String)>) {
    for index in 0..region.array_len(array) {
        let Some(pair) = region
            .array_get(array, index)
            .and_then(|p| region.object(p))
        else {
            continue;
        };
        let (Some(old_ptr), Some(new_ptr)) = (region.field(pair, 0), region.field(pair, 1)) else {
            continue;
        };
        let (mut old, mut new) = (String::new(), String::new());
        if region.name(old_ptr, &mut old) && region.name(new_ptr, &mut new) && old != new {
            out.push((old, new));
        }
    }
}

struct Region<'a> {
    data: &'a [u8],
    base: u64,
}

impl<'a> Region<'a> {
    fn resolve(&self, ptr: u64) -> Option<usize> {
        if ptr == 0 || ptr & 1 == 1 {
            return None;
        }
        let offset = usize::try_from(ptr.checked_sub(self.base)?).ok()?;
        (offset + 8 <= self.data.len()).then_some(offset)
    }

    fn object(&self, ptr: u64) -> Option<usize> {
        self.resolve(ptr)
    }

    fn tag(&self, offset: usize) -> Option<u8> {
        self.data.get(offset + 7).copied()
    }

    fn field_count(&self, offset: usize) -> Option<usize> {
        let tag = self.tag(offset)?;
        (tag <= 243).then(|| self.data[offset + 6] as usize)
    }

    fn field(&self, offset: usize, index: usize) -> Option<u64> {
        if index >= self.field_count(offset)? {
            return None;
        }
        read_u64(self.data, offset + 8 + index * 8)
    }

    /// Capacity at +8 for arrays, used only to bound the size at +16.
    fn array_len(&self, offset: usize) -> usize {
        if self.tag(offset) != Some(TAG_ARRAY) {
            return 0;
        }
        let size = read_u64(self.data, offset + 16).unwrap_or(0);
        let capacity = read_u64(self.data, offset + 8).unwrap_or(0);
        let len = usize::try_from(size.min(capacity)).unwrap_or(0);
        if len > MAX_ARRAY || offset + 24 + len * 8 > self.data.len() {
            return 0;
        }
        len
    }

    fn array_get(&self, offset: usize, index: usize) -> Option<u64> {
        if index >= self.array_len(offset) {
            return None;
        }
        read_u64(self.data, offset + 24 + index * 8)
    }

    fn string(&self, offset: usize) -> Option<&'a str> {
        if self.tag(offset) != Some(TAG_STRING) {
            return None;
        }
        let size = usize::try_from(read_u64(self.data, offset + 8)?).ok()?;
        if size == 0 || size > MAX_STRING {
            return None;
        }
        let start = offset + 32;
        let end = start.checked_add(size - 1)?;
        std::str::from_utf8(self.data.get(start..end)?).ok()
    }

    fn name(&self, mut ptr: u64, out: &mut String) -> bool {
        let mut parts: Vec<Part<'a>> = Vec::with_capacity(6);
        let mut depth = 0;
        while ptr != 1 && ptr != 0 && ptr & 1 == 0 {
            depth += 1;
            if depth > MAX_NAME_DEPTH {
                return false;
            }
            let Some(offset) = self.resolve(ptr) else {
                return false;
            };
            match self.tag(offset) {
                Some(1) => {
                    let (Some(prefix), Some(text)) = (self.field(offset, 0), self.field(offset, 1))
                    else {
                        return false;
                    };
                    let Some(text) = self.object(text).and_then(|o| self.string(o)) else {
                        return false;
                    };
                    parts.push(Part::Text(text));
                    ptr = prefix;
                }
                Some(2) => {
                    let (Some(prefix), Some(number)) =
                        (self.field(offset, 0), self.field(offset, 1))
                    else {
                        return false;
                    };
                    if number & 1 == 0 {
                        return false;
                    }
                    parts.push(Part::Number(number >> 1));
                    ptr = prefix;
                }
                _ => return false,
            }
        }
        if ptr != 1 {
            return false;
        }
        for (index, part) in parts.iter().rev().enumerate() {
            if index > 0 {
                out.push('.');
            }
            match part {
                Part::Text(text) => out.push_str(text),
                Part::Number(number) => {
                    use std::fmt::Write;
                    let _ = write!(out, "{number}");
                }
            }
        }
        true
    }
}

enum Part<'a> {
    Text(&'a str),
    Number(u64),
}

fn read_u64(data: &[u8], offset: usize) -> Option<u64> {
    let end = offset.checked_add(8)?;
    Some(u64::from_le_bytes(data.get(offset..end)?.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_short_and_foreign_input() {
        assert!(parse(b"").is_none());
        assert!(parse(&[0u8; 32]).is_none());
        let mut fake = vec![0u8; 128];
        fake[..5].copy_from_slice(MAGIC);
        assert!(parse(&fake).is_none());
    }

    #[test]
    fn classifies_extensions() {
        assert!(
            classify_extension("Lean.Meta.instanceExtension").contains(ModuleFlags::HAS_INSTANCE)
        );
        assert!(classify_extension("Lean.Meta.simpExtension").contains(ModuleFlags::HAS_SIMP));
        assert!(classify_extension("Lean.Elab.Command.assertExistsExt").is_empty());
        assert!(classify_extension("Lean.Parser.notation").contains(ModuleFlags::HAS_NOTATION));
        assert!(classify_extension("Mathlib.Meta.NormNum.normCastExt")
            .contains(ModuleFlags::HAS_NORM_CAST));
    }

    #[test]
    fn reads_a_real_olean_when_available() {
        let Ok(root) = std::env::var("LEAN_RUFF_OLEAN_TEST") else {
            return;
        };
        let summary = read_summary(Path::new(&root)).expect("parse the test olean");
        assert!(!summary.declarations.is_empty());
    }
}
