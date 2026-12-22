//! LynxDoc: the `/** ... */` comments before declarations (Specification §3.2).
//!
//! A comment is a description in Markdown, whose first sentence is its summary, then block
//! tags, each at the start of a line: `@param name text`, `@param <T> text`, `@return text`,
//! `@throws Type text`, `@see reference`, `@since version`, `@deprecated text`, and
//! `@example` followed by code. In text, `{@link Name}` links to a declaration and
//! `{@code text}` is code. A leading `*` on each line is not part of the text.

use lynx_diagnostics::Span;

/// The block tags LynxDoc knows.
pub const TAGS: [&str; 7] = [
    "param",
    "return",
    "throws",
    "see",
    "since",
    "deprecated",
    "example",
];

/// A parsed documentation comment. Spans point into the source file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Doc {
    /// Markdown, with `{@link}` and `{@code}` still in it.
    pub description: String,
    pub params: Vec<Param>,
    pub returns: Option<Tagged>,
    /// Exception types and when they are thrown.
    pub throws: Vec<(String, Tagged)>,
    pub see: Vec<Tagged>,
    pub since: Option<Tagged>,
    pub deprecated: Option<Tagged>,
    /// Code, as written (without the leading `*`s).
    pub examples: Vec<Tagged>,
    /// Tags it does not know, and tags without what they need: the problem, and where.
    pub problems: Vec<(Span, String)>,
}

/// A `@param`: `name` is a parameter, or `<T>` a type parameter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Param {
    pub name: String,
    pub is_type: bool,
    pub text: String,
    /// The tag, from `@` to the end of the name.
    pub span: Span,
}

/// A tag's text, and where the tag is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tagged {
    pub text: String,
    pub span: Span,
}

impl Doc {
    /// The first sentence of the description: up to the first `.` followed by a space or
    /// the end, or the first paragraph.
    pub fn summary(&self) -> String {
        let paragraph = self
            .description
            .split("\n\n")
            .next()
            .unwrap_or("")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        match paragraph.find(". ") {
            Some(end) => paragraph[..=end].to_string(),
            None => paragraph,
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Doc::default()
    }

    /// The comment as Markdown, for editors: description, then the tags as short lists.
    pub fn to_markdown(&self) -> String {
        let mut out = plain_inline(&self.description);
        let mut section = |title: &str, items: Vec<String>| {
            if items.is_empty() {
                return;
            }
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            out.push_str(&format!("**{title}**"));
            for item in items {
                out.push_str(&format!("\n- {item}"));
            }
        };
        if let Some(deprecated) = &self.deprecated {
            section("Deprecated", vec![plain_inline(&deprecated.text)]);
        }
        section(
            "Parameters",
            self.params
                .iter()
                .map(|p| {
                    let name = if p.is_type {
                        format!("<{}>", p.name)
                    } else {
                        p.name.clone()
                    };
                    format!("`{name}`: {}", plain_inline(&p.text))
                })
                .collect(),
        );
        section(
            "Returns",
            self.returns.iter().map(|r| plain_inline(&r.text)).collect(),
        );
        section(
            "Throws",
            self.throws
                .iter()
                .map(|(ty, t)| format!("`{ty}`: {}", plain_inline(&t.text)))
                .collect(),
        );
        section("Since", self.since.iter().map(|s| s.text.clone()).collect());
        section(
            "See",
            self.see.iter().map(|s| plain_inline(&s.text)).collect(),
        );
        for example in &self.examples {
            out.push_str(&format!("\n\n```lynx\n{}\n```", example.text));
        }
        out
    }
}

/// `{@link Name}` and `{@code text}` as Markdown code spans.
pub fn plain_inline(text: &str) -> String {
    let mut out = String::new();
    for piece in inline(text) {
        match piece {
            Inline::Text(t) => out.push_str(t),
            Inline::Link(name) | Inline::Code(name) => out.push_str(&format!("`{name}`")),
        }
    }
    out
}

/// A piece of text: plain Markdown, `{@link target}`, or `{@code text}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Inline<'a> {
    Text(&'a str),
    Link(&'a str),
    Code(&'a str),
}

/// Splits text at its `{@link ...}` and `{@code ...}` tags.
pub fn inline(text: &str) -> Vec<Inline<'_>> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("{@") {
        let (kind, after) = if let Some(after) = rest[start..].strip_prefix("{@link ") {
            (0, after)
        } else if let Some(after) = rest[start..].strip_prefix("{@code ") {
            (1, after)
        } else {
            out.push(Inline::Text(&rest[..start + 2]));
            rest = &rest[start + 2..];
            continue;
        };
        let Some(end) = after.find('}') else {
            break;
        };
        if start > 0 {
            out.push(Inline::Text(&rest[..start]));
        }
        let inner = after[..end].trim();
        out.push(if kind == 0 {
            Inline::Link(inner)
        } else {
            Inline::Code(inner)
        });
        rest = &after[end + 1..];
    }
    if !rest.is_empty() {
        out.push(Inline::Text(rest));
    }
    out
}

/// One line of the comment's text: where it starts in the file, and its text without the
/// comment's markers.
struct Line<'a> {
    start: u32,
    text: &'a str,
}

/// Parses the documentation comment at `span` in `source` (the whole file's text).
pub fn parse(source: &str, span: Span) -> Doc {
    let raw = &source[span.start as usize..span.end as usize];
    let inner_start = span.start + 3;
    let inner = raw
        .strip_prefix("/**")
        .and_then(|r| r.strip_suffix("*/"))
        .unwrap_or("");
    // Lines without the comment's ` * ` margins.
    let mut lines = Vec::new();
    let mut offset = inner_start;
    for piece in inner.split('\n') {
        let mut text = piece.trim_end_matches('\r');
        let mut start = offset;
        let trimmed = text.trim_start();
        start += (text.len() - trimmed.len()) as u32;
        text = trimmed;
        if let Some(after) = text.strip_prefix('*') {
            start += 1;
            text = after;
            if let Some(after) = text.strip_prefix(' ') {
                start += 1;
                text = after;
            }
        }
        lines.push(Line { start, text });
        offset += piece.len() as u32 + 1;
    }
    // A one-line comment, `/** Text. */`, keeps no trailing space.
    if let Some(last) = lines.last_mut() {
        last.text = last.text.trim_end();
    }

    let mut doc = Doc::default();
    let mut description = Vec::new();
    let mut current: Option<(&str, u32, Vec<&str>)> = None;
    let mut in_fence = false;
    let file = span.file;
    let finish = |doc: &mut Doc, tag: &str, at: u32, body: Vec<&str>| {
        let tag_span = Span::new(file, at, at + 1 + tag.len() as u32);
        let text = if tag == "example" {
            trim_block(&body)
        } else {
            body.join("\n").trim().to_string()
        };
        // A parameter's name and an exception's type are on the tag's own line.
        let (first_word, after_word) = {
            let first = body.first().copied().unwrap_or("");
            let (word, rest) = split_word(first);
            let more = body[1.min(body.len())..].join("\n");
            (word, format!("{rest}\n{more}").trim().to_string())
        };
        match tag {
            "param" => {
                let (name, text) = (first_word, after_word.as_str());
                if name.is_empty() {
                    doc.problems
                        .push((tag_span, "`@param` needs the parameter's name".to_string()));
                    return;
                }
                let is_type = name.starts_with('<') && name.ends_with('>');
                let bare = name.trim_start_matches('<').trim_end_matches('>');
                doc.params.push(Param {
                    name: bare.to_string(),
                    is_type,
                    text: text.to_string(),
                    span: Span::new(file, at, at + 1 + tag.len() as u32 + 1 + name.len() as u32),
                });
            }
            "throws" => {
                let (ty, text) = (first_word, after_word.as_str());
                if ty.is_empty() {
                    doc.problems
                        .push((tag_span, "`@throws` needs an exception type".to_string()));
                    return;
                }
                doc.throws.push((
                    ty.to_string(),
                    Tagged {
                        text: text.to_string(),
                        span: tag_span,
                    },
                ));
            }
            _ => {
                let tagged = Tagged {
                    text,
                    span: tag_span,
                };
                match tag {
                    "return" => doc.returns = Some(tagged),
                    "see" => doc.see.push(tagged),
                    "since" => doc.since = Some(tagged),
                    "deprecated" => doc.deprecated = Some(tagged),
                    "example" => doc.examples.push(tagged),
                    _ => unreachable!("only known tags are collected"),
                }
            }
        }
    };
    for line in &lines {
        if line.text.trim_start().starts_with("```") {
            in_fence = !in_fence;
        }
        // A block tag starts a line, outside code fences; inside an example only a known
        // tag ends it, so examples can contain annotations.
        let tag = (!in_fence)
            .then(|| line.text.strip_prefix('@'))
            .flatten()
            .map(|rest| {
                rest.split(|c: char| !c.is_ascii_alphanumeric())
                    .next()
                    .unwrap_or("")
            })
            .filter(|name| !name.is_empty());
        let in_example = matches!(current, Some(("example", _, _)));
        match tag {
            Some(name) if TAGS.contains(&name) || !in_example => {
                if let Some((tag, at, body)) = current.take() {
                    finish(&mut doc, tag, at, body);
                }
                let rest = &line.text[1 + name.len()..];
                if TAGS.contains(&name) {
                    let first = rest.strip_prefix(' ').unwrap_or(rest);
                    let known = TAGS.iter().find(|t| **t == name).unwrap();
                    current = Some((known, line.start, vec![first]));
                } else {
                    let span = Span::new(file, line.start, line.start + 1 + name.len() as u32);
                    doc.problems
                        .push((span, format!("unknown documentation tag `@{name}`")));
                }
            }
            _ => match &mut current {
                Some((_, _, body)) => body.push(line.text),
                None => description.push(line.text),
            },
        }
    }
    if let Some((tag, at, body)) = current.take() {
        finish(&mut doc, tag, at, body);
    }
    doc.description = description.join("\n").trim().to_string();
    doc
}

/// The first word, and the rest without the space after it.
fn split_word(text: &str) -> (&str, &str) {
    let text = text.trim_start();
    match text.find(char::is_whitespace) {
        Some(end) => (&text[..end], text[end..].trim()),
        None => (text, ""),
    }
}

/// Code lines without blank lines around them, as written (a ```lynx fence is dropped).
fn trim_block(lines: &[&str]) -> String {
    let mut lines: Vec<&str> = lines.to_vec();
    while lines.first().is_some_and(|l| l.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    if lines
        .first()
        .is_some_and(|l| l.trim_start().starts_with("```"))
        && lines.last().is_some_and(|l| l.trim() == "```")
        && lines.len() >= 2
    {
        lines.remove(0);
        lines.pop();
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use lynx_diagnostics::SourceMap;

    fn doc(source: &str) -> (String, Doc) {
        let mut sources = SourceMap::new();
        let file = sources.add("test.lynx", source);
        let start = source.find("/**").unwrap() as u32;
        let end = source.find("*/").unwrap() as u32 + 2;
        (
            source.to_string(),
            parse(source, Span::new(file, start, end)),
        )
    }

    #[test]
    fn a_comment_has_a_description_and_tags() {
        let (source, doc) = doc(
            "/**\n * Adds two numbers. Overflow throws.\n *\n * Uses {@code +}.\n *\n * @param a the first\n *     number\n * @param <T> the type\n * @return the sum\n * @throws OverflowException when it overflows\n * @see subtract\n * @since 0.2\n * @deprecated use {@link sum}\n * @example\n * integer three = add(1, 2);\n */",
        );
        assert_eq!(
            doc.description,
            "Adds two numbers. Overflow throws.\n\nUses {@code +}."
        );
        assert_eq!(doc.summary(), "Adds two numbers.");
        assert_eq!(doc.params.len(), 2);
        assert_eq!(doc.params[0].name, "a");
        assert_eq!(doc.params[0].text, "the first\n    number");
        assert_eq!(
            &source[doc.params[0].span.start as usize..doc.params[0].span.end as usize],
            "@param a"
        );
        assert!(doc.params[1].is_type && doc.params[1].name == "T");
        assert_eq!(doc.returns.as_ref().unwrap().text, "the sum");
        assert_eq!(doc.throws[0].0, "OverflowException");
        assert_eq!(doc.throws[0].1.text, "when it overflows");
        assert_eq!(doc.see[0].text, "subtract");
        assert_eq!(doc.since.as_ref().unwrap().text, "0.2");
        assert_eq!(doc.deprecated.as_ref().unwrap().text, "use {@link sum}");
        assert_eq!(doc.examples[0].text, "integer three = add(1, 2);");
        assert!(doc.problems.is_empty());
    }

    #[test]
    fn one_line_comments_and_comments_without_stars_work() {
        assert_eq!(doc("/** Short. */").1.description, "Short.");
        let (_, plain) = doc("/**\n  No stars here.\n  @return it\n*/");
        assert_eq!(plain.description, "No stars here.");
        assert_eq!(plain.returns.unwrap().text, "it");
    }

    #[test]
    fn annotations_in_examples_and_fences_are_not_tags() {
        let (_, d) = doc(
            "/**\n * ```\n * @Override\n * ```\n * @example\n * @Test\n * void f() {}\n * @since 1\n */",
        );
        assert!(d.problems.is_empty(), "{:?}", d.problems);
        assert_eq!(d.examples[0].text, "@Test\nvoid f() {}");
        assert_eq!(d.since.unwrap().text, "1");
    }

    #[test]
    fn unknown_and_incomplete_tags_are_problems() {
        let (source, d) = doc("/**\n * @author me\n * @param\n * @throws\n */");
        let problems: Vec<_> = d
            .problems
            .iter()
            .map(|(span, message)| {
                (
                    &source[span.start as usize..span.end as usize],
                    message.as_str(),
                )
            })
            .collect();
        assert_eq!(
            problems,
            [
                ("@author", "unknown documentation tag `@author`"),
                ("@param", "`@param` needs the parameter's name"),
                ("@throws", "`@throws` needs an exception type"),
            ]
        );
    }

    #[test]
    fn inline_tags_split_text() {
        assert_eq!(
            inline("see {@link Point} and {@code x + 1}."),
            [
                Inline::Text("see "),
                Inline::Link("Point"),
                Inline::Text(" and "),
                Inline::Code("x + 1"),
                Inline::Text("."),
            ]
        );
        assert_eq!(plain_inline("a {@link B}"), "a `B`");
    }
}
