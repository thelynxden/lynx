//! LSP positions (lines and UTF-16 columns) and `file:` URIs.

use std::path::{Path, PathBuf};

use lsp_types::{Position, Range};

/// The byte offset of an LSP position in `text`, clamped to the end of its line.
pub fn offset(text: &str, position: Position) -> u32 {
    let mut line_start = 0;
    for _ in 0..position.line {
        match text[line_start..].find('\n') {
            Some(end) => line_start += end + 1,
            None => return text.len() as u32,
        }
    }
    let line_end = text[line_start..]
        .find('\n')
        .map_or(text.len(), |end| line_start + end);
    let mut units = 0;
    for (index, c) in text[line_start..line_end].char_indices() {
        if units >= position.character {
            return (line_start + index) as u32;
        }
        units += c.len_utf16() as u32;
    }
    line_end as u32
}

/// The LSP position of a byte offset in `text`.
pub fn position(text: &str, offset: u32) -> Position {
    let offset = (offset as usize).min(text.len());
    let before = &text[..offset];
    let line_start = before.rfind('\n').map_or(0, |at| at + 1);
    Position {
        line: before.matches('\n').count() as u32,
        character: before[line_start..].encode_utf16().count() as u32,
    }
}

pub fn range(text: &str, start: u32, end: u32) -> Range {
    Range {
        start: position(text, start),
        end: position(text, end),
    }
}

/// The path of a `file:` URI.
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    // `file:///C:/x` on Windows, `file:///x` elsewhere; a host (`file://server/x`) is kept.
    let decoded = percent_decode(rest);
    let path = match decoded.strip_prefix('/') {
        Some(after) if after.as_bytes().get(1) == Some(&b':') => after.to_string(),
        Some(_) => decoded,
        None => format!("//{decoded}"),
    };
    Some(PathBuf::from(path))
}

/// The `file:` URI of an absolute path.
pub fn path_to_uri(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let text = text.strip_prefix("//?/").unwrap_or(&text);
    let mut uri = String::from("file://");
    if !text.starts_with('/') {
        uri.push('/');
    }
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                uri.push(byte as char)
            }
            // The drive letter's colon stays readable, as editors write it.
            b':' if uri.len() == "file:///C".len() => uri.push(':'),
            _ => uri.push_str(&format!("%{byte:02X}")),
        }
    }
    uri
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && let Some(value) = text
                .get(index + 1..index + 3)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            out.push(value);
            index += 3;
            continue;
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_count_utf16_units() {
        let text = "ab\nh\u{e9}\u{1F600}x\n";
        let x = text.find('x').unwrap() as u32;
        assert_eq!(position(text, x), Position::new(1, 4));
        assert_eq!(offset(text, Position::new(1, 4)), x);
        assert_eq!(offset(text, Position::new(0, 99)), 2);
        assert_eq!(offset(text, Position::new(9, 0)), text.len() as u32);
    }

    #[test]
    fn uris_round_trip() {
        let windows = "file:///C:/My%20Projects/main.lynx";
        assert_eq!(
            uri_to_path(windows).unwrap(),
            PathBuf::from("C:/My Projects/main.lynx")
        );
        assert_eq!(path_to_uri(Path::new("C:/My Projects/main.lynx")), windows);
        assert_eq!(
            uri_to_path("file:///home/a/main.lynx").unwrap(),
            PathBuf::from("/home/a/main.lynx")
        );
        assert_eq!(
            path_to_uri(Path::new("/home/a/main.lynx")),
            "file:///home/a/main.lynx"
        );
        assert_eq!(uri_to_path("untitled:1"), None);
    }
}
