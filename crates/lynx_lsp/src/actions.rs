//! Quick fixes, refactorings, and completions that write code.

use std::collections::HashSet;

use lynx_diagnostics::Span;
use lynx_sema::types::TyKind;
use lynx_sema::{Checked, DefKind};
use lynx_syntax::ast::{
    Decl, ExprKind, Import, ImportKind, Item, Member, Modifiers, StmtKind, Switch,
};
use lynx_syntax::{Keyword, TokenKind};

use crate::analysis::{Analysis, Completion, CompletionKind};

/// A change to the open file: byte ranges and their new text, not overlapping.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub title: String,
    pub edits: Vec<(u32, u32, String)>,
    /// The one to offer first.
    pub preferred: bool,
}

impl Change {
    fn new(title: impl Into<String>, edits: Vec<(u32, u32, String)>) -> Change {
        Change {
            title: title.into(),
            edits,
            preferred: false,
        }
    }

    fn preferred(mut self) -> Change {
        self.preferred = true;
        self
    }
}

/// What code usually starts with until somebody writes the real one.
const TODO: &str = "throw new InvalidStateException(\"not written yet\");";

impl Analysis {
    /// Fixes for a problem with `code` at `start..end`, besides imports.
    pub fn fixes(&self, code: &str, message: &str, start: u32, end: u32) -> Vec<Change> {
        let text = self.text();
        let end = end.min(text.len() as u32);
        let start = start.min(end);
        let at = &text[start as usize..end as usize];
        match code {
            "E0100" | "E0119" => self.spelling(at, start, end, self.names_in_scope(start)),
            "E0124" | "E0126" => {
                let names = self
                    .completions(start)
                    .into_iter()
                    .filter(|c| c.kind != CompletionKind::Keyword)
                    .map(|c| c.label)
                    .collect();
                self.spelling(at, start, end, names)
            }
            "E0128" => self.missing_cases(start),
            "E0132" if message.contains("does not override anything") => {
                let rest = &text[end as usize..];
                let gap = (rest.len() - rest.trim_start().len()) as u32;
                vec![
                    Change::new(
                        "Remove `@Override`",
                        vec![(start, end + gap, String::new())],
                    )
                    .preferred(),
                ]
            }
            "E0132" if message.contains("without `@Override`") => {
                let line = text[..start as usize].rfind('\n').map_or(0, |n| n + 1);
                let indent: String = text[line..]
                    .chars()
                    .take_while(|c| *c == ' ' || *c == '\t')
                    .collect();
                vec![
                    Change::new(
                        "Add `@Override`",
                        vec![(line as u32, line as u32, format!("{indent}@Override\n"))],
                    )
                    .preferred(),
                ]
            }
            "E0134" if message.contains("does not implement") => self.implement_missing(start),
            "E0136" => self.null_fixes(message, end),
            _ => Vec::new(),
        }
    }

    fn names_in_scope(&self, offset: u32) -> Vec<String> {
        self.completions(offset)
            .into_iter()
            .filter(|c| c.kind != CompletionKind::Keyword)
            .map(|c| c.label)
            .collect()
    }

    /// Names one or two typing mistakes away.
    fn spelling(&self, typed: &str, start: u32, end: u32, names: Vec<String>) -> Vec<Change> {
        if typed.len() < 3 || !crate::features::valid_name(typed) {
            return Vec::new();
        }
        let most = if typed.len() < 6 { 1 } else { 2 };
        let mut close: Vec<(usize, String)> = names
            .into_iter()
            .filter(|name| name != typed)
            .map(|name| (distance(&typed.to_lowercase(), &name.to_lowercase()), name))
            .filter(|(changes, _)| *changes <= most)
            .collect();
        close.sort();
        close.dedup();
        close
            .into_iter()
            .take(3)
            .enumerate()
            .map(|(index, (_, name))| {
                let change = Change::new(format!("Change to `{name}`"), vec![(start, end, name)]);
                if index == 0 {
                    change.preferred()
                } else {
                    change
                }
            })
            .collect()
    }

    fn null_fixes(&self, message: &str, end: u32) -> Vec<Change> {
        let text = self.text();
        let mut out = Vec::new();
        if message.contains("is never null") {
            return out;
        }
        if text[end as usize..].starts_with('.') {
            out.push(
                Change::new(
                    "Use `?.`, which gives null when it is null",
                    vec![(end, end + 1, "?.".to_string())],
                )
                .preferred(),
            );
        }
        out.push(Change::new(
            "Add `!!`, which throws when it is null",
            vec![(end, end, "!!".to_string())],
        ));
        out
    }

    fn missing_cases(&self, start: u32) -> Vec<Change> {
        let Some(checked) = &self.checked else {
            return Vec::new();
        };
        let ast = &self.module.ast;
        // The smallest switch at the problem.
        let found: Option<(&Switch, Span)> = ast
            .exprs
            .iter()
            .filter_map(|e| match &e.kind {
                ExprKind::Switch(s) => Some((s, e.span)),
                _ => None,
            })
            .chain(ast.stmts.iter().filter_map(|s| match &s.kind {
                StmtKind::Switch(switch) => Some((switch, s.span)),
                _ => None,
            }))
            .filter(|(_, span)| self.here(*span, start))
            .min_by_key(|(_, span)| span.end - span.start);
        let Some((switch, span)) = found else {
            return Vec::new();
        };
        let text = self.text();
        let close = span.end - 1;
        let line = text[..close as usize].rfind('\n').map_or(0, |n| n + 1);
        let indent =
            " ".repeat(text[line..].len() - text[line..].trim_start_matches(' ').len() + 4);
        let insert = |cases: Vec<String>| {
            let arms: String = cases
                .iter()
                .map(|case| format!("{indent}{case} -> {TODO}\n"))
                .collect();
            vec![(line as u32, line as u32, arms)]
        };
        let mut out = Vec::new();
        if let Some(&ty) = checked.expr_types.get(&switch.scrutinee)
            && let TyKind::Enum { id, .. } = checked.types.kind(self.not_null(checked, ty))
        {
            let handled: HashSet<&str> = switch
                .arms
                .iter()
                .flat_map(|arm| &arm.patterns)
                .filter_map(|p| match p {
                    lynx_syntax::ast::Pattern::Name(name) => Some(name.name.as_str()),
                    _ => None,
                })
                .collect();
            let missing: Vec<String> = checked.enums[*id as usize]
                .constants
                .iter()
                .filter(|c| !handled.contains(c.as_str()))
                .map(|c| format!("case {c}"))
                .collect();
            if !missing.is_empty() {
                out.push(Change::new("Add the missing cases", insert(missing)).preferred());
            }
        }
        out.push(Change::new(
            "Add a `default` case",
            insert(vec!["default".to_string()]),
        ));
        out
    }

    /// The class or struct declaration whose name is at `offset`.
    fn type_decl_at(&self, offset: u32) -> Option<&lynx_syntax::ast::TypeDecl> {
        self.module.items.iter().find_map(|item| match item {
            Item::Decl {
                decl: Decl::Class(d) | Decl::Struct(d) | Decl::Interface(d),
                ..
            } if self.here(d.name.span, offset) => Some(d),
            _ => None,
        })
    }

    fn implement_missing(&self, start: u32) -> Vec<Change> {
        let (Some(checked), Some(decl)) = (&self.checked, self.type_decl_at(start)) else {
            return Vec::new();
        };
        let Some(def) = checked.defs.iter().position(|d| d.span == decl.name.span) else {
            return Vec::new();
        };
        let methods: Vec<String> = self
            .inherited_methods(checked, def)
            .into_iter()
            .filter(|(f, map)| {
                checked.functions[*f].is_abstract && !self.overrides(checked, def, *f, map)
            })
            .map(|(f, map)| self.override_text(checked, f, &map, TODO))
            .collect();
        if methods.is_empty() {
            return Vec::new();
        }
        let title = if methods.len() == 1 {
            "Write the missing method".to_string()
        } else {
            format!("Write the {} missing methods", methods.len())
        };
        vec![
            Change::new(
                title,
                vec![self.member_insertion(decl, &methods.join("\n\n"))],
            )
            .preferred(),
        ]
    }

    /// Adds `members` at the end of a class body.
    fn member_insertion(
        &self,
        decl: &lynx_syntax::ast::TypeDecl,
        members: &str,
    ) -> (u32, u32, String) {
        let text = self.text();
        let close = decl.span.end - 1;
        let before = text[..close as usize].trim_end();
        let at = before.len() as u32;
        let gap = if before.ends_with('{') { "\n" } else { "\n\n" };
        (at, close, format!("{gap}{members}\n"))
    }

    // Imports.

    /// The words of this file outside its imports.
    fn words_used(&self) -> HashSet<&str> {
        let text = self.text();
        let imports: Vec<Span> = self
            .own_unit()
            .map(|u| u.imports.iter().map(|i| i.span).collect())
            .unwrap_or_default();
        let mut out = HashSet::new();
        let mut at = 0;
        // Comments count: documentation can link to what is imported.
        for span in imports.iter().chain([&Span {
            file: self.file,
            start: text.len() as u32,
            end: text.len() as u32,
        }]) {
            out.extend(
                text[at..(span.start as usize).max(at)]
                    .split(|c: char| !(c.is_alphanumeric() || c == '_')),
            );
            at = (span.end as usize).max(at);
        }
        out
    }

    /// Imported names that nothing in the file uses: where, and whether the whole import
    /// is unused.
    pub fn unused_imports(&self) -> Vec<(Span, String, bool)> {
        let Some(unit) = self.own_unit() else {
            return Vec::new();
        };
        let used = self.words_used();
        let mut out = Vec::new();
        for import in &unit.imports {
            match &import.kind {
                ImportKind::SideEffect => {}
                ImportKind::Default(name) | ImportKind::Namespace(name) => {
                    if !used.contains(name.name.as_str()) {
                        out.push((import.span, name.name.clone(), true));
                    }
                }
                ImportKind::Named(specs) => {
                    let unused: Vec<_> = specs
                        .iter()
                        .filter(|s| {
                            !used.contains(s.alias.as_ref().unwrap_or(&s.name).name.as_str())
                        })
                        .collect();
                    if unused.len() == specs.len() && !specs.is_empty() {
                        let names: Vec<&str> =
                            unused.iter().map(|s| s.name.name.as_str()).collect();
                        out.push((import.span, names.join(", "), true));
                    } else {
                        out.extend(unused.iter().map(|s| (s.span, s.name.name.clone(), false)));
                    }
                }
            }
        }
        out
    }

    /// Sorts the imports, joins those of the same module, and leaves out unused names.
    /// Nothing when they are fine, or when something else is between them.
    pub fn organize_imports(&self) -> Option<Change> {
        let unit = self.own_unit()?;
        let (first, last) = (unit.imports.first()?, unit.imports.last()?);
        let text = self.text();
        let (start, end) = (first.span.start, last.span.end);
        let block = &text[start as usize..end as usize];
        let lexed = lynx_syntax::lex(self.file, text);
        let comment_inside = lexed
            .comments
            .iter()
            .any(|c| c.start >= start && c.end <= end);
        if comment_inside {
            return None;
        }
        let used = self.words_used();
        let mut named: Vec<(&str, Vec<String>)> = Vec::new();
        let mut lines: Vec<(u8, String, String)> = Vec::new();
        for import in &unit.imports {
            let source = import.source.value.as_str();
            let written = |import: &Import| {
                text[import.span.start as usize..import.span.end as usize].to_string()
            };
            match &import.kind {
                ImportKind::SideEffect => {
                    lines.push((group(source), source.to_string(), written(import)));
                }
                ImportKind::Default(name) | ImportKind::Namespace(name) => {
                    if used.contains(name.name.as_str()) {
                        lines.push((group(source), source.to_string(), written(import)));
                    }
                }
                ImportKind::Named(specs) => {
                    let names = specs
                        .iter()
                        .filter(|s| {
                            used.contains(s.alias.as_ref().unwrap_or(&s.name).name.as_str())
                        })
                        .map(|s| match &s.alias {
                            Some(alias) => format!("{} as {}", s.name.name, alias.name),
                            None => s.name.name.clone(),
                        });
                    match named.iter_mut().find(|(module, _)| *module == source) {
                        Some((_, all)) => all.extend(names),
                        None => named.push((source, names.collect())),
                    }
                }
            }
        }
        for (source, mut names) in named {
            names.sort();
            names.dedup();
            if !names.is_empty() {
                lines.push((
                    group(source),
                    source.to_string(),
                    format!("import {{ {} }} from \"{source}\";", names.join(", ")),
                ));
            }
        }
        lines.sort();
        let new: Vec<String> = lines.into_iter().map(|(.., line)| line).collect();
        let new = new.join("\n");
        if new == block.replace('\r', "") {
            return None;
        }
        // Without any import left, the blank lines after them go too.
        let end = if new.is_empty() {
            let rest = &text[end as usize..];
            end + (rest.len() - rest.trim_start().len()) as u32
        } else {
            end
        };
        Some(Change::new("Organize imports", vec![(start, end, new)]))
    }

    // Refactorings.

    /// Changes offered at `offset` without a problem there.
    pub fn refactorings(&self, offset: u32) -> Vec<Change> {
        let mut out = Vec::new();
        let Some(checked) = &self.checked else {
            return out;
        };
        out.extend(self.explicit_type(checked, offset));
        out.extend(self.write_documentation(checked, offset));
        out.extend(self.write_constructor(checked, offset));
        out
    }

    /// `var x = ...` with its type written out.
    fn explicit_type(&self, checked: &Checked, offset: u32) -> Option<Change> {
        let text = self.text();
        let local = checked.locals.iter().find(|l| {
            l.span.file == self.file && {
                let before = text[..l.span.start as usize].trim_end();
                before.ends_with("var")
                    && offset >= (before.len() - 3) as u32
                    && offset <= l.span.end
            }
        })?;
        let shown = checked.types.display(local.ty);
        if checked.types.is_error(local.ty) || shown.contains('$') || shown.contains('{') {
            return None;
        }
        let at = text[..local.span.start as usize].trim_end().len() as u32;
        Some(Change::new(
            format!("Write the type: `{shown}`"),
            vec![(at - 3, at, shown)],
        ))
    }

    /// A documentation comment for the declaration whose name is at `offset`.
    fn write_documentation(&self, checked: &Checked, offset: u32) -> Option<Change> {
        let (start, modifiers): (u32, &Modifiers) = self.module.items.iter().find_map(|item| {
            let Item::Decl { decl, .. } = item else {
                return None;
            };
            let name = match decl {
                Decl::Function(f) => f.name.span,
                Decl::Class(d) | Decl::Interface(d) | Decl::Struct(d) => {
                    let member = d.members.iter().find_map(|m| {
                        let (name, modifiers) = match m {
                            Member::Field(f) => (f.name.span, &f.modifiers),
                            Member::Method(f) => (f.name.span, &f.modifiers),
                            Member::Constructor(c) => (c.name.span, &c.modifiers),
                        };
                        self.here(name, offset)
                            .then_some((m.span().start, modifiers))
                    });
                    if member.is_some() {
                        return member;
                    }
                    d.name.span
                }
                Decl::Enum(e) => e.name.span,
                Decl::Annotation(a) => a.name.span,
                Decl::Variable(v) => v.name.span,
            };
            self.here(name, offset)
                .then_some((item.start(), decl.modifiers()))
        })?;
        if modifiers.doc.is_some() {
            return None;
        }
        let start = modifiers
            .annotations
            .first()
            .map_or(start, |a| a.span.start.min(start));
        let text = self.text();
        let line = text[..start as usize].rfind('\n').map_or(0, |n| n + 1);
        let indent: String = text[line..]
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        let mut doc = format!("{indent}/**\n{indent} * What it is for.\n");
        let function = checked
            .functions
            .iter()
            .find(|f| self.here(f.span, offset) && !f.implicit);
        if let Some(function) = function {
            let names = self.param_names_of(function.span);
            let returns = checked.types.display(function.ret) != "void"
                && function.kind != lynx_sema::FnKind::Constructor;
            if !names.is_empty() || returns {
                doc.push_str(&format!("{indent} *\n"));
            }
            for name in names {
                doc.push_str(&format!("{indent} * @param {name} \n"));
            }
            if returns {
                doc.push_str(&format!("{indent} * @return \n"));
            }
        }
        doc.push_str(&format!("{indent} */\n"));
        // `@param name ` waits for its text, but no line should end with a space.
        let doc = doc.replace(" \n", "\n");
        Some(Change::new(
            "Write a documentation comment",
            vec![(line as u32, line as u32, doc)],
        ))
    }

    /// A constructor that sets the fields without a value.
    fn write_constructor(&self, checked: &Checked, offset: u32) -> Option<Change> {
        let decl = self.type_decl_at(offset)?;
        let def = checked.defs.iter().find(|d| d.span == decl.name.span)?;
        let declared = decl
            .members
            .iter()
            .any(|m| matches!(m, Member::Constructor(_)));
        if def.kind != DefKind::Class || declared {
            return None;
        }
        let fields: Vec<(String, &str)> = def
            .fields
            .iter()
            .filter(|f| f.init.is_none())
            .map(|f| (checked.types.display(f.ty), f.name.as_str()))
            .collect();
        if fields.is_empty() {
            return None;
        }
        let params: Vec<String> = fields
            .iter()
            .map(|(ty, name)| format!("{ty} {name}"))
            .collect();
        let sets: String = fields
            .iter()
            .map(|(_, name)| format!("        this.{name} = {name};\n"))
            .collect();
        let constructor = format!(
            "    public {}({})\n    {{\n{sets}    }}",
            decl.name.name,
            params.join(", ")
        );
        // After the last field, before the methods.
        let text = self.text();
        let edit = match decl
            .members
            .iter()
            .rev()
            .find(|m| matches!(m, Member::Field(_)))
        {
            Some(field) => {
                let end = field.span().end;
                let at = end + u32::from(text[end as usize..].starts_with(';'));
                (at, at, format!("\n\n{constructor}"))
            }
            None => self.member_insertion(decl, &constructor),
        };
        Some(Change::new(
            "Write a constructor for the fields",
            vec![edit],
        ))
    }

    // Completions that depend on where the cursor is.

    /// What fits at special places: annotations after `@`, documentation tags in a comment,
    /// fields in a struct literal, and a namespace import's names. `None` elsewhere.
    pub fn special_completions(&self, offset: u32) -> Option<Vec<Completion>> {
        let text = self.text();
        let offset = (offset as usize).min(text.len());
        let word = offset - self.prefix_at(offset as u32).len();
        let item = |label: &str, kind, detail: &str| Completion {
            label: label.to_string(),
            kind,
            detail: Some(detail.to_string()),
            documentation: None,
            replace: None,
            import: None,
        };
        let comment = lynx_syntax::lex(self.file, text)
            .comments
            .into_iter()
            .find(|c| (c.start as usize) < offset && offset < c.end as usize);
        if let Some(comment) = comment {
            let doc = text[comment.start as usize..].starts_with("/**");
            if doc && text[..word].ends_with('@') {
                return Some(
                    [
                        ("param", "what a parameter is"),
                        ("return", "what it returns"),
                        ("throws", "an exception, and when"),
                        ("example", "code that uses it"),
                        ("see", "something related"),
                        ("since", "the version that added it"),
                        ("deprecated", "what to use instead"),
                        ("link", "{@link name}: a link in the text"),
                        ("code", "{@code text}: code in the text"),
                    ]
                    .map(|(tag, about)| item(tag, CompletionKind::Keyword, about))
                    .to_vec(),
                );
            }
            return Some(Vec::new());
        }
        let checked = self.checked.as_ref()?;
        if text[..word].ends_with('@') {
            let visible =
                |span: Span| span.file == self.file || Some(span.file) == self.module.core;
            let imported: HashSet<&str> = self
                .own_unit()
                .into_iter()
                .flat_map(|u| &u.imports)
                .filter_map(|i| match &i.kind {
                    ImportKind::Named(specs) => Some(specs),
                    _ => None,
                })
                .flatten()
                .map(|s| s.alias.as_ref().unwrap_or(&s.name).name.as_str())
                .collect();
            let mut out: Vec<Completion> = Vec::new();
            for declared in &self.module.items {
                if let Item::Decl {
                    decl: Decl::Annotation(a),
                    ..
                } = declared
                    && (visible(a.name.span) || imported.contains(a.name.name.as_str()))
                {
                    out.push(Completion {
                        documentation: self.documentation(a.name.span),
                        ..item(&a.name.name, CompletionKind::Class, "annotation")
                    });
                }
            }
            return Some(out);
        }
        if let Some(receiver) = text[..word].trim_end().strip_suffix('.') {
            let start = crate::features::word_start(receiver);
            let name = &receiver[start..];
            let import = self
                .own_unit()?
                .imports
                .iter()
                .find(|i| matches!(&i.kind, ImportKind::Namespace(n) if n.name == name))?;
            let target = self.link(&import.source)?;
            return Some(
                self.exports_of(target, 0)
                    .into_iter()
                    .map(|(name, kind, span)| Completion {
                        detail: self.declaration_text(checked, span),
                        documentation: self.documentation(span),
                        label: name,
                        kind,
                        replace: None,
                        import: None,
                    })
                    .collect(),
            );
        }
        self.literal_fields(checked, word)
    }

    /// The fields of the struct literal around `offset` that are not given yet, where a
    /// field's name can be.
    fn literal_fields(&self, checked: &Checked, offset: usize) -> Option<Vec<Completion>> {
        let text = self.text();
        let tokens = lynx_syntax::lex(self.file, &text[..offset]).tokens;
        let tokens: Vec<_> = tokens
            .iter()
            .filter(|t| t.span.end > t.span.start)
            .collect();
        let previous = tokens.last()?;
        if !matches!(previous.kind, TokenKind::LBrace | TokenKind::Comma) {
            return None;
        }
        let mut depth = 0;
        let mut open = None;
        for (index, token) in tokens.iter().enumerate().rev() {
            match token.kind {
                TokenKind::RBrace | TokenKind::RParen | TokenKind::RBracket => depth += 1,
                TokenKind::LBrace if depth == 0 => {
                    open = Some(index);
                    break;
                }
                TokenKind::LParen | TokenKind::LBracket if depth == 0 => return None,
                TokenKind::LBrace | TokenKind::LParen | TokenKind::LBracket => depth -= 1,
                _ => {}
            }
        }
        let open = open?;
        let slice = |index: usize| {
            let span = tokens[index].span;
            &text[span.start as usize..span.end as usize]
        };
        // Back over type arguments, to the struct's name.
        let mut name = open.checked_sub(1)?;
        if slice(name) == ">" {
            while name > 0 && slice(name) != "<" {
                name -= 1;
            }
            name = name.checked_sub(1)?;
        }
        // `struct Point {` declares it.
        if name > 0 && matches!(slice(name - 1), "struct" | "class" | "interface" | "enum") {
            return None;
        }
        let def = checked
            .defs
            .iter()
            .find(|d| d.kind == DefKind::Struct && d.name == slice(name))?;
        let given: HashSet<&str> = (open + 1..tokens.len().saturating_sub(1))
            .filter(|&i| slice(i + 1) == ":")
            .map(slice)
            .collect();
        Some(
            def.fields
                .iter()
                .filter(|f| !given.contains(f.name.as_str()))
                .map(|f| Completion {
                    label: f.name.clone(),
                    kind: CompletionKind::Field,
                    detail: Some(format!(
                        "{}{}",
                        checked.types.display(f.ty),
                        if f.init.is_some() {
                            ", has a default"
                        } else {
                            ""
                        }
                    )),
                    documentation: self.documentation(f.span),
                    replace: None,
                    import: None,
                })
                .collect(),
        )
    }

    /// Whole methods that the class around `offset` can override, when a member can start
    /// there: the method's name, its signature, and the text to insert.
    pub fn override_completions(&self, offset: u32) -> Vec<(String, String, String)> {
        let Some(checked) = &self.checked else {
            return Vec::new();
        };
        let text = self.text();
        let word = offset as usize - self.prefix_at(offset).len();
        // Only at the start of a line.
        let line = text[..word].rfind('\n').map_or(0, |n| n + 1);
        if !text[line..word].trim().is_empty() {
            return Vec::new();
        }
        let decl = self.module.items.iter().find_map(|item| match item {
            Item::Decl {
                decl: Decl::Class(d) | Decl::Struct(d),
                ..
            } if self.here(d.span, offset) => Some(d),
            _ => None,
        });
        let Some(decl) = decl else {
            return Vec::new();
        };
        let in_member = decl
            .members
            .iter()
            .any(|m| m.span().start < word as u32 && offset < m.span().end);
        let in_header = !text
            .get(decl.name.span.end as usize..word)
            .is_some_and(|header| header.contains('{'));
        if in_member || in_header {
            return Vec::new();
        }
        let Some(def) = checked.defs.iter().position(|d| d.span == decl.name.span) else {
            return Vec::new();
        };
        self.inherited_methods(checked, def)
            .into_iter()
            .filter(|(f, map)| !self.overrides(checked, def, *f, map))
            .map(|(f, map)| {
                let sig = &checked.functions[f];
                let full = self.override_text(checked, f, &map, TODO);
                let shown = full.lines().nth(1).unwrap_or_default().trim().to_string();
                (sig.name.clone(), shown, full.trim_start().to_string())
            })
            .collect()
    }

    /// The names a completion of keywords should leave out: those that cannot start
    /// anything here. At the top of a file, only declarations can start.
    pub fn at_top_level(&self, offset: u32) -> bool {
        let tokens = lynx_syntax::lex(self.file, &self.text()[..offset as usize]).tokens;
        let mut depth = 0i32;
        for token in &tokens {
            match token.kind {
                TokenKind::LBrace => depth += 1,
                TokenKind::RBrace => depth -= 1,
                _ => {}
            }
        }
        depth <= 0
    }

    /// Module strings of this file's imports and re-exports, with the files they name.
    pub fn module_links(&self) -> Vec<(Span, lynx_diagnostics::FileId)> {
        let Some(unit) = self.own_unit() else {
            return Vec::new();
        };
        let imports = unit.imports.iter().map(|i| &i.source);
        let exports = self.module.items[unit.items.clone()]
            .iter()
            .filter_map(|item| match item {
                Item::ReExport { source, .. } => Some(source),
                _ => None,
            });
        imports
            .chain(exports)
            .filter_map(|source| {
                let file = self.link(source)?;
                // Inside the quotes.
                let span = Span {
                    start: source.span.start + 1,
                    end: source.span.end - 1,
                    ..source.span
                };
                Some((span, file))
            })
            .collect()
    }
}

/// Keywords that can start something at the top of a file.
pub fn starts_declaration(keyword: &str) -> bool {
    use Keyword as K;
    Keyword::from_ident(keyword).is_some_and(|k| {
        !matches!(
            k,
            K::If
                | K::Else
                | K::While
                | K::Do
                | K::For
                | K::Switch
                | K::Case
                | K::Return
                | K::Break
                | K::Continue
                | K::Try
                | K::Catch
                | K::Finally
                | K::Throw
                | K::New
                | K::This
                | K::Super
                | K::Await
                | K::Var
        )
    })
}

/// The order of imports: the standard library, packages, then the project's own files.
fn group(source: &str) -> u8 {
    if source.starts_with("lynx:") {
        0
    } else if source.starts_with('.') {
        2
    } else {
        1
    }
}

/// How many characters to add, remove, replace, or swap with their neighbor.
fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut rows: Vec<Vec<usize>> = vec![(0..=b.len()).collect()];
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let mut best = (rows[i - 1][j] + 1)
                .min(row[j - 1] + 1)
                .min(rows[i - 1][j - 1] + usize::from(a[i - 1] != b[j - 1]));
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(rows[i - 2][j - 2] + 1);
            }
            row.push(best);
        }
        rows.push(row);
    }
    rows[a.len()][b.len()]
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_swap_is_one_mistake() {
        assert_eq!(super::distance("pritnln", "println"), 1);
        assert_eq!(super::distance("nam", "name"), 1);
        assert_eq!(super::distance("", "ab"), 2);
        assert_eq!(super::distance("same", "same"), 0);
    }
}
