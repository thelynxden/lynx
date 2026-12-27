//! `lynxc doc`: HTML documentation of a program's modules from their LynxDoc comments
//! (Specification §3.2).
//!
//! The output is a directory of static pages: `index.html` lists the modules, each module
//! has a page with its exported declarations (all of them with `private`), and
//! `style.css` styles them, light or dark as the system prefers. There is no script.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use lynx_diagnostics::{FileId, SourceMap};
use lynx_syntax::ast::{Decl, Export, Item, Member, Modifier, Module};
use lynx_syntax::doc::{Doc, Inline, inline};
use lynx_syntax::{Keyword, TokenKind};

const STYLE: &str = include_str!("style.css");
/// The Lynx logo (assets/lynx.png, made small), in the header and as the icon.
const LOGO: &[u8] = include_bytes!("logo.png");

pub struct Options {
    /// The project's name, at the top of every page.
    pub title: String,
    /// Document what is not exported, and private members, too.
    pub private: bool,
    /// The toolchain version, in the footer.
    pub version: String,
    /// Document the standard library's modules (`lynx:core`, `lynx:collections`, ...)
    /// instead of the program's own.
    pub library: bool,
}

/// Writes the documentation of `module`'s files under `root` (the program's directory)
/// into `out`. Returns the pages written, `index.html` first.
pub fn generate(
    module: &Module,
    sources: &SourceMap,
    root: &Path,
    out: &Path,
    options: &Options,
) -> std::io::Result<Vec<PathBuf>> {
    let pages = collect(module, sources, root, options);
    let links = Links::new(&pages);
    std::fs::create_dir_all(out)?;
    let mut written = vec![out.join("index.html")];
    std::fs::write(&written[0], index_page(&pages, &links, options))?;
    for page in &pages {
        let path = out.join(&page.file);
        std::fs::write(&path, module_page(page, &pages, &links, module, options))?;
        written.push(path);
    }
    std::fs::write(out.join("style.css"), STYLE)?;
    std::fs::write(out.join("logo.png"), LOGO)?;
    Ok(written)
}

/// What [`generate`] would write, as data for other tools: each module with its
/// declarations, their members, signatures, and documentation in Markdown.
pub fn data(
    module: &Module,
    sources: &SourceMap,
    root: &Path,
    options: &Options,
) -> serde_json::Value {
    use serde_json::json;
    let doc = |doc: Option<&Doc>| {
        let Some(doc) = doc else {
            return json!(null);
        };
        json!({
            "description": doc.description,
            "params": doc.params.iter().map(|p| json!({
                "name": if p.is_type { format!("<{}>", p.name) } else { p.name.clone() },
                "text": p.text,
            })).collect::<Vec<_>>(),
            "returns": doc.returns.as_ref().map(|r| &r.text),
            "throws": doc.throws.iter()
                .map(|(ty, t)| json!({ "type": ty, "text": t.text }))
                .collect::<Vec<_>>(),
            "see": doc.see.iter().map(|s| &s.text).collect::<Vec<_>>(),
            "since": doc.since.as_ref().map(|s| &s.text),
            "deprecated": doc.deprecated.as_ref().map(|d| &d.text),
            "examples": doc.examples.iter().map(|e| &e.text).collect::<Vec<_>>(),
        })
    };
    // Names with `__` belong to the compiler.
    let public = |name: &str| !name.starts_with("__");
    let pages = collect(module, sources, root, options);
    pages
        .iter()
        .map(|page| {
            let entries: Vec<_> = page
                .entries
                .iter()
                .filter(|e| public(&e.name))
                .map(|e| {
                    let members: Vec<_> = e
                        .members
                        .iter()
                        .filter(|m| public(&m.name))
                        .map(|m| {
                            let kind = match m.member {
                                Member::Field(_) => "field",
                                Member::Method(_) => "method",
                                Member::Constructor(_) => "constructor",
                            };
                            json!({
                                "name": m.name,
                                "kind": kind,
                                "signature": lynx_syntax::print_member_signature(module, m.member),
                                "doc": doc(m.doc),
                            })
                        })
                        .collect();
                    json!({
                        "name": e.name,
                        "kind": e.kind,
                        "signature": lynx_syntax::print_signature(module, e.item),
                        "doc": doc(e.doc),
                        "members": members,
                        "constants": e.constants.iter()
                            .map(|(name, d)| json!({ "name": name, "doc": doc(*d) }))
                            .collect::<Vec<_>>(),
                    })
                })
                .collect();
            json!({ "name": page.name, "entries": entries })
        })
        .collect()
}

struct Page<'a> {
    /// The module as imports name it, without `.lynx`: `models/user`.
    name: String,
    /// `models.user.html`.
    file: String,
    entries: Vec<Entry<'a>>,
}

struct Entry<'a> {
    kind: &'static str,
    name: String,
    /// The HTML id.
    anchor: String,
    item: &'a Item,
    doc: Option<&'a Doc>,
    members: Vec<MemberEntry<'a>>,
    /// An enum's constants, with their documentation.
    constants: Vec<(String, Option<&'a Doc>)>,
}

struct MemberEntry<'a> {
    name: String,
    anchor: String,
    member: &'a Member,
    doc: Option<&'a Doc>,
}

/// The order of sections on a page.
const KINDS: [(&str, &str); 7] = [
    ("class", "Classes"),
    ("interface", "Interfaces"),
    ("struct", "Structs"),
    ("enum", "Enums"),
    ("annotation", "Annotations"),
    ("function", "Functions"),
    ("variable", "Variables"),
];

fn collect<'a>(
    module: &'a Module,
    sources: &SourceMap,
    root: &Path,
    options: &Options,
) -> Vec<Page<'a>> {
    let library: Vec<FileId> = module.library.iter().chain(&module.core).copied().collect();
    let generated: Vec<FileId> = module
        .test_runner
        .into_iter()
        .chain(module.build_script.map(|(_, api)| api))
        .collect();
    let doc = |span: Option<lynx_diagnostics::Span>| span.and_then(|s| module.docs.get(&s));
    let mut pages = Vec::new();
    for unit in &module.units {
        if generated.contains(&unit.file) || library.contains(&unit.file) != options.library {
            continue;
        }
        let path = Path::new(sources.file(unit.file).name());
        let name = if options.library {
            // `lynx:core` is built in; the other modules are files in the stdlib directory.
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            let stem = stem.strip_prefix("lynx:").unwrap_or(&stem);
            format!("lynx:{stem}")
        } else {
            // Only the program's own modules: packages live elsewhere.
            let Ok(relative) = path.strip_prefix(root) else {
                continue;
            };
            relative
                .with_extension("")
                .to_string_lossy()
                .replace('\\', "/")
        };
        let mut entries = Vec::new();
        for item in &module.items[unit.items.clone()] {
            let Item::Decl { export, decl } = item else {
                continue;
            };
            if *export == Export::None && !options.private {
                continue;
            }
            let (kind, name, modifiers) = match decl {
                Decl::Function(f) => ("function", &f.name.name, &f.modifiers),
                Decl::Class(d) => ("class", &d.name.name, &d.modifiers),
                Decl::Interface(d) => ("interface", &d.name.name, &d.modifiers),
                Decl::Struct(d) => ("struct", &d.name.name, &d.modifiers),
                Decl::Enum(e) => ("enum", &e.name.name, &e.modifiers),
                Decl::Annotation(a) => ("annotation", &a.name.name, &a.modifiers),
                Decl::Variable(v) => ("variable", &v.name.name, &v.modifiers),
            };
            let mut members = Vec::new();
            let mut taken: HashMap<String, usize> = HashMap::new();
            if let Decl::Class(d) | Decl::Interface(d) | Decl::Struct(d) = decl {
                let interface = matches!(decl, Decl::Interface(_));
                for member in &d.members {
                    let (member_name, member_modifiers) = match member {
                        Member::Field(f) => (&f.name.name, &f.modifiers),
                        Member::Method(m) => (&m.name.name, &m.modifiers),
                        Member::Constructor(c) => (&c.name.name, &c.modifiers),
                    };
                    let visible = interface
                        || member_modifiers.has(Modifier::Public)
                        || member_modifiers.has(Modifier::Protected);
                    if !visible && !options.private {
                        continue;
                    }
                    // Overloads get numbered anchors.
                    let count = taken.entry(member_name.clone()).or_default();
                    *count += 1;
                    let anchor = if *count == 1 {
                        format!("{name}.{member_name}")
                    } else {
                        format!("{name}.{member_name}-{count}")
                    };
                    members.push(MemberEntry {
                        name: member_name.clone(),
                        anchor,
                        member,
                        doc: doc(member_modifiers.doc),
                    });
                }
            }
            let constants = match decl {
                Decl::Enum(e) => e
                    .constants
                    .iter()
                    .zip(&e.constant_docs)
                    .map(|(c, d)| (c.name.clone(), doc(*d)))
                    .collect(),
                _ => Vec::new(),
            };
            entries.push(Entry {
                kind,
                name: name.clone(),
                anchor: name.clone(),
                item,
                doc: doc(modifiers.doc),
                members,
                constants,
            });
        }
        if entries.is_empty() && !options.private {
            continue;
        }
        pages.push(Page {
            file: format!(
                "{}.html",
                name.trim_start_matches("lynx:").replace('/', ".")
            ),
            name,
            entries,
        });
    }
    pages.sort_by(|a, b| a.name.cmp(&b.name));
    pages
}

/// Where each documented name's section is: `Point`, `Point.move`, and `Point#move` (as
/// `{@link}` may write it).
struct Links {
    /// Every place each name is documented.
    urls: HashMap<String, Vec<String>>,
}

impl Links {
    fn new(pages: &[Page]) -> Links {
        let mut urls: HashMap<String, Vec<String>> = HashMap::new();
        let mut add = |name: String, url: String| {
            let list = urls.entry(name).or_default();
            if !list.contains(&url) {
                list.push(url);
            }
        };
        for page in pages {
            for entry in &page.entries {
                add(
                    entry.name.clone(),
                    format!("{}#{}", page.file, entry.anchor),
                );
                for member in &entry.members {
                    let url = format!("{}#{}", page.file, member.anchor);
                    add(format!("{}.{}", entry.name, member.name), url.clone());
                    add(format!("{}#{}", entry.name, member.name), url);
                }
                for (constant, _) in &entry.constants {
                    let url = format!("{}#{}.{constant}", page.file, entry.anchor);
                    add(format!("{}.{constant}", entry.name), url);
                }
            }
        }
        Links { urls }
    }

    /// The place `name` is documented, if there is exactly one.
    fn get(&self, name: &str) -> Option<&str> {
        match self.urls.get(name).map(Vec::as_slice) {
            Some([url]) => Some(url),
            _ => None,
        }
    }

    fn scope<'a>(&'a self, page: &'a str, owner: Option<&'a str>) -> Scope<'a> {
        Scope {
            links: self,
            page,
            owner,
        }
    }
}

/// Where a name is looked up from: a page, and the type being documented on it.
#[derive(Clone, Copy)]
struct Scope<'a> {
    links: &'a Links,
    page: &'a str,
    owner: Option<&'a str>,
}

impl<'a> Scope<'a> {
    /// A member of the type being documented, then a declaration on this page, then the
    /// only declaration of that name anywhere. An ambiguous name gets no link.
    fn get(&self, name: &str) -> Option<&'a str> {
        // (The type's own name is the type, not its constructor.)
        if let Some(owner) = self.owner
            && owner != name
            && !name.contains(['.', '#'])
            && let Some(url) = self.links.get(&format!("{owner}.{name}"))
        {
            return Some(url);
        }
        let candidates = self.links.urls.get(name)?;
        let here = format!("{}#", self.page);
        let local: Vec<&String> = candidates.iter().filter(|u| u.starts_with(&here)).collect();
        match (local.as_slice(), candidates.as_slice()) {
            ([url], _) => Some(url),
            (_, [url]) => Some(url),
            _ => None,
        }
    }
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

fn head(title: &str) -> String {
    format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>{}</title>\n<link rel=\"icon\" href=\"logo.png\" type=\"image/png\">\n\
         <link rel=\"stylesheet\" href=\"style.css\">\n</head>\n<body>\n",
        escape(title)
    )
}

fn header(options: &Options) -> String {
    format!(
        "<header class=\"top\"><a class=\"project\" href=\"index.html\">\
         <img class=\"logo\" src=\"logo.png\" alt=\"\" width=\"24\" height=\"24\">{}</a>\
         <span class=\"what\">API reference</span></header>\n",
        escape(&options.title)
    )
}

fn footer(options: &Options) -> String {
    format!(
        "<footer>Generated by <code>lynxc doc</code> {}.</footer>\n",
        escape(&options.version)
    )
}

fn module_list(pages: &[Page], current: Option<&str>) -> String {
    let mut out = String::from("<h2>Modules</h2>\n<ul>\n");
    for page in pages {
        let here = if current == Some(page.name.as_str()) {
            " aria-current=\"page\""
        } else {
            ""
        };
        writeln!(
            out,
            "<li><a href=\"{}\"{here}><code>{}</code></a></li>",
            escape(&page.file),
            escape(&page.name)
        )
        .unwrap();
    }
    out.push_str("</ul>\n");
    out
}

fn index_page(pages: &[Page], links: &Links, options: &Options) -> String {
    let mut out = head(&options.title);
    out.push_str(&header(options));
    out.push_str("<div class=\"layout\">\n<nav class=\"side\">\n");
    out.push_str(&module_list(pages, None));
    out.push_str("</nav>\n<main>\n");
    writeln!(
        out,
        "<p class=\"eyebrow\">API reference</p>\n<h1>{}</h1>",
        escape(&options.title)
    )
    .unwrap();
    if pages.is_empty() {
        out.push_str(
            "<p class=\"empty\">Nothing is exported. Run <code>lynxc doc --private</code> \
             to document every declaration.</p>\n",
        );
    } else {
        out.push_str("<ul class=\"modules\">\n");
        for page in pages {
            write!(
                out,
                "<li><a href=\"{}\">{}</a>",
                escape(&page.file),
                escape(&page.name)
            )
            .unwrap();
            if !page.entries.is_empty() {
                let names: Vec<String> = page
                    .entries
                    .iter()
                    .map(|e| {
                        format!(
                            "<a href=\"{}#{}\">{}</a>",
                            escape(&page.file),
                            escape(&e.anchor),
                            escape(&e.name)
                        )
                    })
                    .collect();
                write!(out, "<p class=\"names\">{}</p>", names.join(", ")).unwrap();
            }
            out.push_str("</li>\n");
        }
        out.push_str("</ul>\n");
    }
    let _ = links;
    out.push_str(&footer(options));
    out.push_str("</main>\n</div>\n</body>\n</html>\n");
    out
}

fn module_page(
    page: &Page,
    pages: &[Page],
    links: &Links,
    module: &Module,
    options: &Options,
) -> String {
    let mut out = head(&format!("{} - {}", page.name, options.title));
    out.push_str(&header(options));
    out.push_str("<div class=\"layout\">\n<nav class=\"side\">\n");
    out.push_str(&module_list(pages, Some(&page.name)));
    out.push_str("<h2>On this page</h2>\n<ul>\n");
    for (kind, title) in KINDS {
        let entries: Vec<&Entry> = page.entries.iter().filter(|e| e.kind == kind).collect();
        if entries.is_empty() {
            continue;
        }
        writeln!(out, "<li class=\"group\">{title}</li>").unwrap();
        for entry in entries {
            writeln!(
                out,
                "<li><a href=\"#{}\"><code>{}</code></a></li>",
                escape(&entry.anchor),
                escape(&entry.name)
            )
            .unwrap();
        }
    }
    out.push_str("</ul>\n</nav>\n<main>\n");
    writeln!(
        out,
        "<p class=\"eyebrow\">Module</p>\n<h1>{}</h1>",
        escape(&page.name)
    )
    .unwrap();
    if page.entries.is_empty() {
        out.push_str("<p class=\"empty\">This module declares nothing.</p>\n");
    }
    for (kind, title) in KINDS {
        let entries: Vec<&Entry> = page.entries.iter().filter(|e| e.kind == kind).collect();
        if entries.is_empty() {
            continue;
        }
        writeln!(out, "<h2 id=\"{kind}-section\">{title}</h2>").unwrap();
        for entry in entries {
            entry_html(&mut out, entry, links, &page.file, module);
        }
    }
    out.push_str(&footer(options));
    out.push_str("</main>\n</div>\n</body>\n</html>\n");
    out
}

fn entry_html(out: &mut String, entry: &Entry, links: &Links, page: &str, module: &Module) {
    let owner =
        (!entry.members.is_empty() || !entry.constants.is_empty()).then_some(entry.name.as_str());
    let links = &links.scope(page, owner);
    let anchor = escape(&entry.anchor);
    writeln!(out, "<section class=\"decl\" id=\"{anchor}\">").unwrap();
    writeln!(
        out,
        "<h3><a href=\"#{anchor}\">{}</a><span class=\"kind\">{}</span></h3>",
        escape(&entry.name),
        entry.kind
    )
    .unwrap();
    let signature = lynx_syntax::print_signature(module, entry.item);
    let code = highlight(&signature, links, Some(&entry.name));
    writeln!(out, "<pre><code>{code}</code></pre>").unwrap();
    if let Some(doc) = entry.doc {
        doc_html(out, doc, links);
    }
    if !entry.constants.is_empty() || !entry.members.is_empty() {
        out.push_str("<div class=\"members\">\n");
        // A member's signature is its heading.
        for (constant, doc) in &entry.constants {
            let id = format!("{anchor}.{}", escape(constant));
            writeln!(
                out,
                "<section class=\"member\" id=\"{id}\">\n<pre class=\"sig\"><code>{}</code></pre>",
                escape(constant)
            )
            .unwrap();
            if let Some(doc) = doc {
                doc_html(out, doc, links);
            }
            out.push_str("</section>\n");
        }
        for member in &entry.members {
            let signature = lynx_syntax::print_member_signature(module, member.member);
            writeln!(
                out,
                "<section class=\"member\" id=\"{}\">\n<pre class=\"sig\"><code>{}</code></pre>",
                escape(&member.anchor),
                highlight(&signature, links, Some(&member.name))
            )
            .unwrap();
            if let Some(doc) = member.doc {
                doc_html(out, doc, links);
            }
            out.push_str("</section>\n");
        }
        out.push_str("</div>\n");
    }
    out.push_str("</section>\n");
}

fn doc_html(out: &mut String, doc: &Doc, links: &Scope) {
    if let Some(deprecated) = &doc.deprecated {
        let text = markdown_inline(&deprecated.text, links);
        writeln!(
            out,
            "<div class=\"notice\"><strong>Deprecated.</strong> {text}</div>"
        )
        .unwrap();
    }
    if !doc.description.is_empty() {
        writeln!(
            out,
            "<div class=\"description\">{}</div>",
            markdown(&doc.description, links)
        )
        .unwrap();
    }
    let mut rows = String::new();
    if !doc.params.is_empty() {
        rows.push_str("<dt>Parameters</dt><dd><ul class=\"params\">");
        for param in &doc.params {
            let name = if param.is_type {
                format!("&lt;{}&gt;", escape(&param.name))
            } else {
                escape(&param.name)
            };
            write!(
                rows,
                "<li><code>{name}</code>{}</li>",
                markdown_inline(&param.text, links)
            )
            .unwrap();
        }
        rows.push_str("</ul></dd>\n");
    }
    if let Some(returns) = &doc.returns {
        writeln!(
            rows,
            "<dt>Returns</dt><dd>{}</dd>",
            markdown_inline(&returns.text, links)
        )
        .unwrap();
    }
    if !doc.throws.is_empty() {
        rows.push_str("<dt>Throws</dt><dd><ul class=\"params\">");
        for (ty, text) in &doc.throws {
            let ty = match links.get(ty) {
                Some(url) => format!(
                    "<a href=\"{}\"><code>{}</code></a>",
                    escape(url),
                    escape(ty)
                ),
                None => format!("<code>{}</code>", escape(ty)),
            };
            write!(rows, "<li>{ty} {}</li>", markdown_inline(&text.text, links)).unwrap();
        }
        rows.push_str("</ul></dd>\n");
    }
    if let Some(since) = &doc.since {
        writeln!(rows, "<dt>Since</dt><dd>{}</dd>", escape(&since.text)).unwrap();
    }
    if !doc.see.is_empty() {
        let items: Vec<String> = doc
            .see
            .iter()
            .map(|see| {
                let target = see.text.trim();
                match links.get(target) {
                    Some(url) => format!(
                        "<a href=\"{}\"><code>{}</code></a>",
                        escape(url),
                        escape(target)
                    ),
                    None => markdown_inline(target, links),
                }
            })
            .collect();
        writeln!(rows, "<dt>See</dt><dd>{}</dd>", items.join(", ")).unwrap();
    }
    if !rows.is_empty() {
        writeln!(out, "<dl class=\"tags\">\n{rows}</dl>").unwrap();
    }
    for example in &doc.examples {
        writeln!(
            out,
            "<pre><code>{}</code></pre>",
            highlight(&example.text, links, None)
        )
        .unwrap();
    }
}

/// `{@link}` and `{@code}` as Markdown: a link where the name is documented, else code.
fn resolve_inline(text: &str, links: &Scope) -> String {
    let mut out = String::new();
    for piece in inline(text) {
        match piece {
            Inline::Text(t) => out.push_str(t),
            Inline::Code(code) => out.push_str(&code_span(code)),
            Inline::Link(target) => {
                let (target, label) = match target.split_once(' ') {
                    Some((target, label)) => (target, label.trim()),
                    None => (target, target),
                };
                match links.get(target) {
                    Some(url) => write!(out, "[{}]({url})", code_span(label)).unwrap(),
                    None => out.push_str(&code_span(label)),
                }
            }
        }
    }
    out
}

/// A Markdown code span that holds any text.
fn code_span(text: &str) -> String {
    let ticks = (1..).find(|n| !text.contains(&"`".repeat(*n))).unwrap_or(1);
    let fence = "`".repeat(ticks);
    format!("{fence} {text} {fence}")
}

/// Markdown to HTML. Raw HTML in a comment is shown as text, not markup; Lynx code blocks
/// are highlighted.
fn markdown(text: &str, links: &Scope) -> String {
    use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd};
    let source = resolve_inline(text, links);
    let mut events = Vec::new();
    let mut code: Option<String> = None;
    for event in Parser::new(&source) {
        match event {
            Event::Start(Tag::CodeBlock(kind)) => {
                let lynx = match &kind {
                    CodeBlockKind::Fenced(lang) => lang.is_empty() || lang.as_ref() == "lynx",
                    CodeBlockKind::Indented => true,
                };
                if lynx {
                    code = Some(String::new());
                } else {
                    events.push(Event::Start(Tag::CodeBlock(kind)));
                }
            }
            Event::Text(t) if code.is_some() => code.as_mut().unwrap().push_str(&t),
            Event::End(TagEnd::CodeBlock) if code.is_some() => {
                let block = code.take().unwrap();
                let html = format!(
                    "<pre><code>{}</code></pre>\n",
                    highlight(block.trim_end_matches('\n'), links, None)
                );
                events.push(Event::Html(html.into()));
            }
            Event::Html(raw) | Event::InlineHtml(raw) => events.push(Event::Text(raw)),
            other => events.push(other),
        }
    }
    let mut out = String::new();
    pulldown_cmark::html::push_html(&mut out, events.into_iter());
    out.trim_end().to_string()
}

/// One line of Markdown without the paragraph around it.
fn markdown_inline(text: &str, links: &Scope) -> String {
    let html = markdown(text, links);
    match html
        .strip_prefix("<p>")
        .and_then(|h| h.strip_suffix("</p>"))
    {
        Some(inner) if !inner.contains("<p>") => inner.to_string(),
        _ => html,
    }
}

/// Lynx code as HTML: keywords, types, literals, comments, and annotations in their own
/// classes, and documented names linked, except `own`, the declaration being shown.
fn highlight(code: &str, links: &Scope, own: Option<&str>) -> String {
    let mut sources = SourceMap::new();
    let file = sources.add("code.lynx", code);
    let lexed = lynx_syntax::lex(file, code);
    let mut out = String::new();
    let mut at = 0usize;
    let tokens = &lexed.tokens;
    for (index, token) in tokens.iter().enumerate() {
        let (start, end) = (token.span.start as usize, token.span.end as usize);
        if start > at {
            gap(&mut out, &code[at..start]);
        }
        let text = &code[start..end];
        let previous = index.checked_sub(1).map(|i| tokens[i].kind);
        let next = tokens.get(index + 1).map(|t| t.kind);
        match token.kind {
            TokenKind::Keyword(keyword) if is_type_keyword(keyword) => span(&mut out, "ty", text),
            TokenKind::Keyword(_) => span(&mut out, "kw", text),
            TokenKind::Str(_) | TokenKind::Char(_) => span(&mut out, "str", text),
            TokenKind::Int { .. } | TokenKind::Float { .. } => span(&mut out, "num", text),
            TokenKind::At => span(&mut out, "ann", text),
            TokenKind::Ident if previous == Some(TokenKind::At) => span(&mut out, "ann", text),
            // `.name` is a member, never a top-level declaration of that name.
            TokenKind::Ident if previous == Some(TokenKind::Dot) => out.push_str(&escape(text)),
            TokenKind::Ident => {
                // `Point` is a type; `ORIGIN`, in capitals, is a constant.
                let class = (text.starts_with(char::is_uppercase)
                    && text.chars().any(|c| c.is_ascii_lowercase()))
                .then_some("ty");
                let linked = links
                    .get(text)
                    .filter(|_| class.is_some() || next == Some(TokenKind::LParen))
                    .filter(|_| own != Some(text));
                match (linked, class) {
                    (Some(url), _) => write!(
                        out,
                        "<a href=\"{}\"{}>{}</a>",
                        escape(url),
                        class.map_or(String::new(), |c| format!(" class=\"{c}\"")),
                        escape(text)
                    )
                    .unwrap(),
                    (None, Some(class)) => span(&mut out, class, text),
                    (None, None) => out.push_str(&escape(text)),
                }
            }
            TokenKind::Eof => {}
            _ => out.push_str(&escape(text)),
        }
        at = end.max(at);
    }
    if at < code.len() {
        gap(&mut out, &code[at..]);
    }
    out
}

fn is_type_keyword(keyword: Keyword) -> bool {
    use Keyword as K;
    matches!(
        keyword,
        K::Void
            | K::Boolean
            | K::Byte
            | K::Short
            | K::Integer
            | K::Long
            | K::Ubyte
            | K::Ushort
            | K::Uinteger
            | K::Ulong
            | K::Isize
            | K::Usize
            | K::Float
            | K::Double
            | K::Character
            | K::String
            | K::Var
    )
}

fn span(out: &mut String, class: &str, text: &str) {
    write!(out, "<span class=\"{class}\">{}</span>", escape(text)).unwrap();
}

/// Text between tokens: spaces, and comments.
fn gap(out: &mut String, text: &str) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        out.push_str(&escape(text));
        return;
    }
    let lead = &text[..text.len() - text.trim_start().len()];
    let tail = &text[text.trim_end().len()..];
    out.push_str(&escape(lead));
    span(out, "com", trimmed);
    out.push_str(&escape(tail));
}
