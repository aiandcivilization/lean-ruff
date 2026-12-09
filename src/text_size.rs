//! Byte offsets, ranges and line/column resolution.
//!
//! Every offset in the crate is a byte offset into the UTF-8 source, stored in
//! a `u32`. Line/column conversion happens only when a diagnostic is printed.

use memchr::memchr_iter;
use serde::{Deserialize, Serialize};

/// A byte offset into a UTF-8 source, stored as a `u32`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
pub struct TextSize(pub u32);

impl TextSize {
    #[inline]
    #[must_use]
    pub const fn new(value: u32) -> Self {
        Self(value)
    }

    #[inline]
    #[must_use]
    pub const fn to_usize(self) -> usize {
        self.0 as usize
    }
}

/// A half-open byte range `[start, end)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct TextRange {
    pub start: TextSize,
    pub end: TextSize,
}

impl TextRange {
    #[inline]
    #[must_use]
    pub const fn new(start: TextSize, end: TextSize) -> Self {
        Self { start, end }
    }

    #[inline]
    #[must_use]
    pub const fn from_usize(start: usize, end: usize) -> Self {
        Self {
            start: TextSize(start as u32),
            end: TextSize(end as u32),
        }
    }

    #[inline]
    #[must_use]
    pub const fn len(self) -> usize {
        (self.end.0.saturating_sub(self.start.0)) as usize
    }

    #[inline]
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.start.0 == self.end.0
    }

    #[inline]
    #[must_use]
    pub const fn contains(self, offset: TextSize) -> bool {
        self.start.0 <= offset.0 && offset.0 < self.end.0
    }
}

/// Line starts built with SIMD `memchr`; `line_col` is `O(log L)`.
#[derive(Debug, Clone)]
pub struct LineIndex {
    line_starts: Vec<u32>,
}

impl LineIndex {
    #[must_use]
    pub fn from_source(source: &str) -> Self {
        let mut line_starts = Vec::with_capacity(source.len() / 40 + 2);
        line_starts.push(0);
        for index in memchr_iter(b'\n', source.as_bytes()) {
            line_starts.push((index + 1) as u32);
        }
        Self { line_starts }
    }

    /// Return a 1-indexed `(line, column)`. Columns count UTF-8 bytes.
    #[must_use]
    pub fn line_col(&self, offset: TextSize) -> (usize, usize) {
        let offset = offset.0.min(self.line_starts.last().copied().unwrap_or(0));
        match self.line_starts.binary_search(&offset) {
            Ok(line_index) => (line_index + 1, 1),
            Err(next_index) => {
                let line_index = next_index.saturating_sub(1);
                let line_start = self.line_starts[line_index];
                (line_index + 1, (offset - line_start) as usize + 1)
            }
        }
    }

    #[must_use]
    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_first_line_and_next_line() {
        let index = LineIndex::from_source("abc\ndef\n");
        assert_eq!(index.line_col(TextSize::new(0)), (1, 1));
        assert_eq!(index.line_col(TextSize::new(2)), (1, 3));
        assert_eq!(index.line_col(TextSize::new(4)), (2, 1));
        assert_eq!(index.line_col(TextSize::new(8)), (3, 1));
    }

    #[test]
    fn range_helpers() {
        let range = TextRange::from_usize(3, 7);
        assert_eq!(range.len(), 4);
        assert!(range.contains(TextSize::new(3)));
        assert!(!range.contains(TextSize::new(7)));
    }
}
