//! Source files, byte spans, and line/column lookup.

use std::fmt;

/// Identifies a file in a [`SourceMap`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileId(u32);

impl FileId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// A half-open byte range `start..end` in one file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Span {
    pub file: FileId,
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub fn new(file: FileId, start: u32, end: u32) -> Self {
        debug_assert!(start <= end, "span start {start} is after end {end}");
        Span { file, start, end }
    }

    /// The smallest span covering both `self` and `other`, which must be in the same file.
    pub fn to(self, other: Span) -> Span {
        debug_assert_eq!(
            self.file, other.file,
            "cannot join spans from different files"
        );
        Span::new(
            self.file,
            self.start.min(other.start),
            self.end.max(other.end),
        )
    }

    pub fn len(self) -> u32 {
        self.end - self.start
    }

    pub fn is_empty(self) -> bool {
        self.start == self.end
    }
}

/// A 1-based line and column. Columns count Unicode scalar values, not bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LineCol {
    pub line: u32,
    pub column: u32,
}

impl fmt::Display for LineCol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.line, self.column)
    }
}

/// One source file and the byte offset where each of its lines starts.
#[derive(Debug)]
pub struct SourceFile {
    name: String,
    text: String,
    line_starts: Vec<u32>,
}

impl SourceFile {
    fn new(name: String, text: String) -> Self {
        assert!(
            u32::try_from(text.len()).is_ok(),
            "source file `{name}` is larger than 4 GiB"
        );
        let line_starts = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(index, _)| index as u32 + 1))
            .collect();
        SourceFile {
            name,
            text,
            line_starts,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Line and column of a byte offset. Offsets past the end, or inside a
    /// multi-byte character, are moved back to the nearest valid position.
    pub fn line_col(&self, offset: u32) -> LineCol {
        let offset = self.floor_char_boundary(offset);
        let line_index = match self.line_starts.binary_search(&offset) {
            Ok(index) => index,
            Err(index) => index - 1,
        };
        let line_start = self.line_starts[line_index] as usize;
        let column = self.text[line_start..offset as usize].chars().count() + 1;
        LineCol {
            line: line_index as u32 + 1,
            column: column as u32,
        }
    }

    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    /// The text of a span, clamped to the file.
    pub fn slice(&self, span: Span) -> &str {
        &self.text[self.byte_range(span)]
    }

    /// The span as a byte range that is inside the file and on character boundaries.
    /// The start moves back and the end moves forward to the nearest boundary, so the
    /// range still covers every character the span touches.
    pub fn byte_range(&self, span: Span) -> std::ops::Range<usize> {
        let start = self.floor_char_boundary(span.start) as usize;
        let mut end = (span.end as usize).clamp(start, self.text.len());
        while !self.text.is_char_boundary(end) {
            end += 1;
        }
        start..end
    }

    fn floor_char_boundary(&self, offset: u32) -> u32 {
        let mut offset = (offset as usize).min(self.text.len());
        while !self.text.is_char_boundary(offset) {
            offset -= 1;
        }
        offset as u32
    }
}

/// Every source file taking part in one compilation.
#[derive(Debug, Default)]
pub struct SourceMap {
    files: Vec<SourceFile>,
}

impl SourceMap {
    pub fn new() -> Self {
        SourceMap::default()
    }

    /// Adds a file. `name` is how the file is shown in diagnostics, usually its path.
    pub fn add(&mut self, name: impl Into<String>, text: impl Into<String>) -> FileId {
        let id = FileId(u32::try_from(self.files.len()).expect("too many source files"));
        self.files.push(SourceFile::new(name.into(), text.into()));
        id
    }

    pub fn file(&self, id: FileId) -> &SourceFile {
        &self.files[id.index()]
    }

    pub fn files(&self) -> impl Iterator<Item = (FileId, &SourceFile)> {
        self.files
            .iter()
            .enumerate()
            .map(|(index, file)| (FileId(index as u32), file))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(text: &str) -> SourceFile {
        SourceFile::new("test.lynx".to_string(), text.to_string())
    }

    #[test]
    fn first_position_is_line_one_column_one() {
        assert_eq!(file("abc").line_col(0), LineCol { line: 1, column: 1 });
    }

    #[test]
    fn lines_start_after_each_newline() {
        let f = file("ab\ncd\n\nef");
        assert_eq!(f.line_col(3), LineCol { line: 2, column: 1 });
        assert_eq!(f.line_col(4), LineCol { line: 2, column: 2 });
        assert_eq!(f.line_col(6), LineCol { line: 3, column: 1 });
        assert_eq!(f.line_col(7), LineCol { line: 4, column: 1 });
        assert_eq!(f.line_count(), 4);
    }

    #[test]
    fn crlf_line_endings_count_as_one_line_break() {
        let f = file("ab\r\ncd");
        assert_eq!(f.line_col(4), LineCol { line: 2, column: 1 });
        assert_eq!(f.line_col(5), LineCol { line: 2, column: 2 });
    }

    #[test]
    fn columns_count_characters_not_bytes() {
        // 'é' is two bytes, '😀' is four.
        let f = file("é😀x");
        assert_eq!(f.line_col(2), LineCol { line: 1, column: 2 });
        assert_eq!(f.line_col(6), LineCol { line: 1, column: 3 });
    }

    #[test]
    fn offsets_inside_a_character_or_past_the_end_are_clamped() {
        let f = file("é\n");
        assert_eq!(f.line_col(1), LineCol { line: 1, column: 1 });
        assert_eq!(f.line_col(100), LineCol { line: 2, column: 1 });
    }

    #[test]
    fn empty_file_has_one_line() {
        let f = file("");
        assert_eq!(f.line_count(), 1);
        assert_eq!(f.line_col(0), LineCol { line: 1, column: 1 });
    }

    #[test]
    fn slice_returns_span_text() {
        let mut map = SourceMap::new();
        let id = map.add("a.lynx", "integer x = 1;");
        assert_eq!(map.file(id).slice(Span::new(id, 8, 9)), "x");
    }

    #[test]
    fn byte_range_snaps_to_character_boundaries() {
        let mut map = SourceMap::new();
        // '\u{FFFD}' is three bytes (1..4).
        let id = map.add("a.lynx", "a\u{FFFD}b");
        let file = map.file(id);
        assert_eq!(file.byte_range(Span::new(id, 1, 2)), 1..4);
        assert_eq!(file.byte_range(Span::new(id, 2, 2)), 1..4);
        assert_eq!(file.byte_range(Span::new(id, 4, 100)), 4..5);
        assert_eq!(file.byte_range(Span::new(id, 99, 100)), 5..5);
    }

    #[test]
    fn span_to_covers_both_spans() {
        let id = FileId(0);
        assert_eq!(
            Span::new(id, 5, 7).to(Span::new(id, 1, 3)),
            Span::new(id, 1, 7)
        );
    }
}
