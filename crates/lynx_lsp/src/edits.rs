//! Text edits: applying the client's changes, and saying how two versions differ.

use lsp_types::{Range, TextDocumentContentChangeEvent, TextEdit};

use crate::position;

/// Applies the changes of one `didChange`, in order.
pub fn apply(text: &mut String, changes: Vec<TextDocumentContentChangeEvent>) {
    for change in changes {
        match change.range {
            None => *text = change.text,
            Some(range) => {
                let start = position::offset(text, range.start) as usize;
                let end = (position::offset(text, range.end) as usize).max(start);
                text.replace_range(start..end, &change.text);
            }
        }
    }
}

/// The edits that turn `old` into `new`, one for each group of changed lines, so that the
/// cursor and folded code stay where they are.
pub fn line_edits(old: &str, new: &str) -> Vec<TextEdit> {
    let a: Vec<&str> = old.split_inclusive('\n').collect();
    let b: Vec<&str> = new.split_inclusive('\n').collect();
    let start = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let end = a[start..]
        .iter()
        .rev()
        .zip(b[start..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (a_mid, b_mid) = (&a[start..a.len() - end], &b[start..b.len() - end]);
    let line_offset = |line: usize| a[..line].iter().map(|l| l.len()).sum::<usize>() as u32;
    let edit = |from: usize, to: usize, lines: &[&str]| TextEdit {
        range: position::range(old, line_offset(from), line_offset(to)),
        new_text: lines.concat(),
    };
    if a_mid.is_empty() && b_mid.is_empty() {
        return Vec::new();
    }
    // The longest common subsequence takes a table; past this size, one edit is fine.
    if a_mid.len() * b_mid.len() > 4_000_000 {
        return vec![edit(start, a.len() - end, b_mid)];
    }
    let width = b_mid.len() + 1;
    let mut common = vec![0u32; (a_mid.len() + 1) * width];
    for i in (0..a_mid.len()).rev() {
        for j in (0..b_mid.len()).rev() {
            common[i * width + j] = if a_mid[i] == b_mid[j] {
                common[(i + 1) * width + j + 1] + 1
            } else {
                common[(i + 1) * width + j].max(common[i * width + j + 1])
            };
        }
    }
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < a_mid.len() || j < b_mid.len() {
        if i < a_mid.len() && j < b_mid.len() && a_mid[i] == b_mid[j] {
            i += 1;
            j += 1;
            continue;
        }
        let (from_a, from_b) = (i, j);
        while (i < a_mid.len() || j < b_mid.len())
            && !(i < a_mid.len() && j < b_mid.len() && a_mid[i] == b_mid[j])
        {
            let down = if i < a_mid.len() {
                common[(i + 1) * width + j]
            } else {
                0
            };
            let right = if j < b_mid.len() {
                common[i * width + j + 1]
            } else {
                0
            };
            if j == b_mid.len() || (i < a_mid.len() && down >= right) {
                i += 1;
            } else {
                j += 1;
            }
        }
        out.push(edit(start + from_a, start + i, &b_mid[from_b..j]));
    }
    out
}

/// The edits that touch the lines of `range`.
pub fn within(edits: Vec<TextEdit>, range: Range) -> Vec<TextEdit> {
    edits
        .into_iter()
        .filter(|e| e.range.start.line <= range.end.line && e.range.end.line >= range.start.line)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(old: &str, new: &str, count: usize) {
        let edits = line_edits(old, new);
        assert_eq!(edits.len(), count, "{edits:?}");
        let mut text = old.to_string();
        // From the last one, so that earlier positions stay right.
        for edit in edits.into_iter().rev() {
            apply(
                &mut text,
                vec![TextDocumentContentChangeEvent {
                    range: Some(edit.range),
                    range_length: None,
                    text: edit.new_text,
                }],
            );
        }
        assert_eq!(text, new);
    }

    #[test]
    fn line_edits_are_small_and_right() {
        check("a\nb\nc\n", "a\nb\nc\n", 0);
        check("a\nb\nc\n", "a\nx\nc\n", 1);
        check("a\nb\nc\nd\ne\n", "a\nx\nc\nd\ny\n", 2);
        check("", "a\n", 1);
        check("a", "a\n", 1);
        check("a\nb\n", "", 1);
        check("é\n𝄞b\n", "é\n𝄞c\nd\n", 1);
        check("a\nb\na\nb\n", "b\na\nb\na\n", 2);
    }

    #[test]
    fn changes_apply_in_order_with_utf16_columns() {
        let mut text = "a𝄞b\nc".to_string();
        let change =
            |from: (u32, u32), to: (u32, u32), text: &str| TextDocumentContentChangeEvent {
                range: Some(Range::new(
                    lsp_types::Position::new(from.0, from.1),
                    lsp_types::Position::new(to.0, to.1),
                )),
                range_length: None,
                text: text.to_string(),
            };
        apply(
            &mut text,
            vec![change((0, 3), (0, 4), "X"), change((1, 0), (1, 1), "")],
        );
        assert_eq!(text, "a𝄞X\n");
    }
}
