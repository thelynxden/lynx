//! Turns a syntax tree back into Lynx source in the house style (braces on their own lines,
//! four-space indentation).
//!
//! [`PrintMode::Source`] adds only the parentheses needed to keep the meaning.
//! [`PrintMode::Parenthesized`] wraps every compound subexpression, which shows exactly how
//! the parser grouped an expression; `lynxc parse --dump-ast` and the snapshot tests use it.
//! Doc comments are not printed yet.
//!
//! [`format_module`] is the printer `lynxc fmt` uses: source mode, plus what it keeps from
//! the source text: comments, blank lines (at most one in a row), literals as written, and
//! parentheses. Comments sit between declarations, members, and statements; one inside an
//! expression moves to the end of the line the statement ends on.

use lynx_diagnostics::Span;

use crate::ast::*;
use crate::token::{FloatSuffix, IntSuffix};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrintMode {
    Source,
    Parenthesized,
}

pub fn print_module(module: &Module, mode: PrintMode) -> String {
    let mut printer = Printer {
        ast: &module.ast,
        out: String::new(),
        indent: 0,
        mode,
        fmt: None,
        flat: false,
        decided: Default::default(),
        forced: Default::default(),
        signature_only: false,
    };
    printer.module(module);
    printer.out
}

/// Formats a module parsed from `text`, keeping its `comments` (from [`crate::lex`]).
pub fn format_module(module: &Module, text: &str, comments: &[Span]) -> String {
    let mut printer = Printer {
        ast: &module.ast,
        out: String::new(),
        indent: 0,
        mode: PrintMode::Source,
        fmt: Some(Fmt {
            text,
            comments,
            next: 0,
            line_closed: false,
        }),
        flat: false,
        decided: Default::default(),
        forced: Default::default(),
        signature_only: false,
    };
    printer.module(module);
    printer.out
}

/// A declaration's signature, as documentation shows it: modifiers, annotations, types,
/// and parameters, without its body (a class without its members, an enum without its
/// constants).
pub fn print_signature(module: &Module, item: &Item) -> String {
    let mut printer = signature_printer(module);
    printer.item(item);
    printer.out
}

/// A class member's signature, as documentation shows it.
pub fn print_member_signature(module: &Module, member: &Member) -> String {
    let mut printer = signature_printer(module);
    match member {
        Member::Field(field) => printer.var_decl(field, "", false),
        Member::Method(method) => printer.function(method, ""),
        Member::Constructor(constructor) => {
            printer.modifiers(&constructor.modifiers, "");
            printer.push(&constructor.name.name);
            printer.params(&constructor.params);
        }
    }
    printer.out
}

fn signature_printer(module: &Module) -> Printer<'_> {
    Printer {
        ast: &module.ast,
        out: String::new(),
        indent: 0,
        mode: PrintMode::Source,
        fmt: None,
        flat: false,
        decided: Default::default(),
        forced: Default::default(),
        signature_only: true,
    }
}

/// What the formatter keeps from the source.
struct Fmt<'a> {
    text: &'a str,
    comments: &'a [Span],
    /// The first comment not printed yet.
    next: usize,
    /// A `//` comment ends the current output line: nothing more may follow on it.
    line_closed: bool,
}

fn has_body_member(member: &Member) -> bool {
    match member {
        Member::Field(_) => false,
        Member::Method(method) => method.body.is_some(),
        Member::Constructor(_) => true,
    }
}

fn has_body_item(item: &Item) -> bool {
    match item {
        Item::Decl { decl, .. } => match decl {
            Decl::Function(function) => function.body.is_some(),
            Decl::Variable(_) => false,
            _ => true,
        },
        Item::ReExport { .. } => false,
    }
}

/// Whether the whitespace right before `pos` holds a blank line.
fn blank_before(text: &str, pos: u32) -> bool {
    let before = &text[..pos as usize];
    let space = &before[before.trim_end().len()..];
    space.matches('\n').count() >= 2
}

/// Whether `pos` is the first non-blank text on its line.
fn starts_line(text: &str, pos: u32) -> bool {
    let before = text[..pos as usize].trim_end_matches([' ', '\t', '\u{0C}']);
    before.is_empty() || before.ends_with('\n') || before.ends_with('\r')
}

// Expression precedence for printing (higher binds tighter).
const LAMBDA: u8 = 0;
const ASSIGN: u8 = 1;
const CONDITIONAL: u8 = 2;
const BINARY_BASE: u8 = 2; // BinaryOp::precedence() 1..=11 maps to 3..=13
const AS: u8 = 14;
const UNARY: u8 = 15;
const POSTFIX: u8 = 16;
const ATOM: u8 = 17;

struct Printer<'a> {
    ast: &'a Ast,
    out: String,
    indent: usize,
    mode: PrintMode,
    fmt: Option<Fmt<'a>>,
    /// Measuring how wide an expression is on one line: no line breaks at all.
    flat: bool,
    /// Method and operator chains whose line breaks are decided (formatting).
    decided: std::collections::HashSet<ExprId>,
    /// The members of those method chains that start a new line, and the operators of
    /// those operator chains that start one when what follows does not fit.
    forced: std::collections::HashSet<ExprId>,
    /// Declarations without bodies, members, or `;` (documentation).
    signature_only: bool,
}

/// Formatting breaks lines that would be longer than this.
const WIDTH: usize = 100;

impl Printer<'_> {
    fn push(&mut self, text: &str) {
        self.out.push_str(text);
    }

    fn newline(&mut self) {
        // No trailing spaces on blank or finished lines.
        while self.out.ends_with(' ') {
            self.out.pop();
        }
        self.out.push('\n');
        for _ in 0..self.indent {
            self.out.push_str("    ");
        }
        if let Some(fmt) = &mut self.fmt {
            fmt.line_closed = false;
        }
    }

    /// Starts the line of a declaration, member, statement, or other line-level part at
    /// `start` in the source: first the comments before it, then a new line. `blank` asks
    /// for a blank line before it (when formatting, the source can ask for one too);
    /// `first` is the first part inside braces, which never has one.
    fn line(&mut self, start: u32, blank: bool, first: bool) {
        let Some(fmt) = &self.fmt else {
            if blank {
                self.push("\n");
            }
            self.newline();
            return;
        };
        let text = fmt.text;
        let mut blank = blank;
        let mut first = first;
        self.comments_before(start, &mut blank, &mut first);
        if (blank || blank_before(text, start)) && !first {
            self.push("\n");
        }
        if !self.out.is_empty() {
            self.newline();
        }
    }

    /// Before a closing `}` at `end`: the comments left inside the braces. `empty` says
    /// nothing was printed inside them.
    fn close(&mut self, end: u32, empty: bool) {
        let mut blank = false;
        let mut first = empty;
        self.comments_before(end, &mut blank, &mut first);
    }

    /// Prints the comments that start before `pos`: after the code on the current line when
    /// they follow code in the source, else each on a line of its own.
    fn comments_before(&mut self, pos: u32, blank: &mut bool, first: &mut bool) {
        loop {
            let Some(fmt) = &self.fmt else { return };
            let Some(&comment) = fmt.comments.get(fmt.next) else {
                return;
            };
            if comment.start >= pos {
                return;
            }
            let text = fmt.text;
            let body = text[comment.start as usize..comment.end as usize].replace('\r', "");
            let body = if body.starts_with("//") {
                body.trim_end().to_string()
            } else {
                body
            };
            let trailing =
                !starts_line(text, comment.start) && !fmt.line_closed && !self.out.is_empty();
            if trailing {
                while self.out.ends_with(' ') {
                    self.out.pop();
                }
                // The spaces written before it, so comments aligned in a column stay aligned.
                let before = &text[..comment.start as usize];
                let spaces = before.len() - before.trim_end_matches(' ').len();
                self.push(&" ".repeat(spaces.max(1)));
            } else {
                if (*blank || blank_before(text, comment.start)) && !*first {
                    self.push("\n");
                }
                if !self.out.is_empty() {
                    self.newline();
                }
                *blank = false;
                *first = false;
            }
            self.push(&body);
            let fmt = self.fmt.as_mut().expect("formatting");
            fmt.next += 1;
            if body.starts_with("//") {
                fmt.line_closed = true;
            }
        }
    }

    /// Comments right after `end` on its line (after an annotation, say) stay on that line.
    fn comments_after(&mut self, mut end: u32) {
        loop {
            let Some(fmt) = &self.fmt else { return };
            let Some(&comment) = fmt.comments.get(fmt.next) else {
                return;
            };
            let text = fmt.text;
            let between = &text[end.min(comment.start) as usize..comment.start as usize];
            if comment.start < end || !between.trim_matches([' ', '\t']).is_empty() {
                return;
            }
            let mut blank = false;
            let mut first = false;
            self.comments_before(comment.end, &mut blank, &mut first);
            end = comment.end;
        }
    }

    /// Before an opening brace at `open`, which the caller has put on a new line: comments
    /// on the header's line, before the brace, go back to the end of the header.
    fn header_comments(&mut self, open: u32) {
        let Some(fmt) = &self.fmt else { return };
        let Some(&comment) = fmt.comments.get(fmt.next) else {
            return;
        };
        if comment.start >= open || starts_line(fmt.text, comment.start) {
            return;
        }
        let header_end = self.out.trim_end_matches([' ', '\n']).len();
        let brace_line = self.out.split_off(header_end);
        loop {
            let Some(fmt) = &self.fmt else { return };
            let Some(&comment) = fmt.comments.get(fmt.next) else {
                break;
            };
            if comment.start >= open || starts_line(fmt.text, comment.start) {
                break;
            }
            let mut blank = false;
            let mut first = false;
            self.comments_before(comment.end, &mut blank, &mut first);
        }
        self.out.push_str(&brace_line);
        if brace_line.contains('\n')
            && let Some(fmt) = &mut self.fmt
        {
            fmt.line_closed = false;
        }
    }

    /// The `{` of a class body that ends before `before`, skipping braces in comments.
    fn open_brace_before(&self, before: u32) -> Option<u32> {
        let fmt = self.fmt.as_ref()?;
        let in_comment = |pos: u32| {
            fmt.comments
                .iter()
                .any(|comment| comment.start <= pos && pos < comment.end)
        };
        fmt.text[..before as usize]
            .rmatch_indices('{')
            .map(|(at, _)| at as u32)
            .find(|&at| !in_comment(at))
    }

    /// The rest of the comments, at the end of the file.
    fn end_of_file(&mut self) {
        if let Some(fmt) = &self.fmt {
            let end = fmt.text.len() as u32;
            let mut blank = false;
            let mut first = self.out.is_empty();
            self.comments_before(end, &mut blank, &mut first);
        }
    }

    /// Where an item starts in the source, `export` included (the declaration's span
    /// starts after it).
    fn item_start(&self, item: &Item) -> u32 {
        let start = item.start();
        let (Some(fmt), Item::Decl { export, .. }) = (&self.fmt, item) else {
            return start;
        };
        if *export == Export::None {
            return start;
        }
        let before = fmt.text[..start as usize].trim_end();
        let before = before.strip_suffix("default").map_or(before, str::trim_end);
        match before.strip_suffix("export") {
            Some(rest) => rest.len() as u32,
            None => start,
        }
    }

    /// When formatting, a lambda written as `() -> { one simple statement; }` on one line
    /// stays on one line.
    fn one_line_lambda(&self, block: &Block) -> bool {
        let Some(fmt) = &self.fmt else { return false };
        let [stmt] = block.stmts[..] else {
            return false;
        };
        let source = &fmt.text[block.span.start as usize..block.span.end as usize];
        !source.contains('\n')
            && !source.contains("/*")
            && !source.contains("//")
            && matches!(
                self.ast[stmt].kind,
                StmtKind::Expr(_)
                    | StmtKind::Return(_)
                    | StmtKind::Throw(_)
                    | StmtKind::Break
                    | StmtKind::Continue
            )
    }

    /// Prints ` { statement; }`, or nothing when the statement takes more than one line,
    /// such as when it has a longer lambda in it: then the block is printed as usual.
    fn lambda_inline(&mut self, block: &Block) -> bool {
        let start = self.out.len();
        let before = (self.decided.clone(), self.forced.clone());
        self.push(" { ");
        self.stmt(block.stmts[0]);
        if !self.out[start..].contains('\n') {
            self.push(" }");
            return true;
        }
        self.out.truncate(start);
        (self.decided, self.forced) = before;
        false
    }

    /// When formatting, whether the source breaks the line between `from` and `to`.
    fn broken(&self, from: u32, to: u32) -> bool {
        !self.flat
            && self
                .fmt
                .as_ref()
                .is_some_and(|fmt| from < to && fmt.text[from as usize..to as usize].contains('\n'))
    }

    /// When formatting (and not measuring), whether `width` more columns would pass
    /// [`WIDTH`] on the current line.
    fn too_wide(&self, width: usize) -> bool {
        if self.fmt.is_none() || self.flat {
            return false;
        }
        let line = &self.out[self.out.rfind('\n').map_or(0, |at| at + 1)..];
        line.chars().count() + width > WIDTH
    }

    /// How wide `id` is printed on one line (up to its first line break, for a lambda
    /// with a block).
    fn flat_width(&self, id: ExprId) -> usize {
        let Some(fmt) = &self.fmt else { return 0 };
        let mut scratch = Printer {
            ast: self.ast,
            out: String::new(),
            indent: 0,
            mode: PrintMode::Source,
            fmt: Some(Fmt {
                text: fmt.text,
                comments: fmt.comments,
                next: fmt.next,
                line_closed: false,
            }),
            flat: true,
            decided: Default::default(),
            forced: Default::default(),
            signature_only: false,
        };
        scratch.expr(id, LAMBDA);
        scratch.out.lines().next().unwrap_or("").chars().count()
    }

    /// Before printing a method chain (`a.b().c()`) or an operator chain (`a + b + c`)
    /// that has not been decided, and does not fit on the line: each member of the method
    /// chain starts a new line (except a first member right after a plain name, as in
    /// `ctx.project()`), and the operator chain fills lines, breaking before an operator
    /// when what follows it does not fit.
    fn decide_breaks(&mut self, id: ExprId) {
        if self.fmt.is_none() || self.flat || self.decided.contains(&id) {
            return;
        }
        let mut chain = Vec::new();
        let mut keep_first = false;
        match &self.ast[id].kind {
            ExprKind::Member { .. } | ExprKind::Call { .. } | ExprKind::Index { .. } => {
                let mut current = id;
                loop {
                    if current != id && self.ast.parenthesized.contains(&current) {
                        break;
                    }
                    match &self.ast[current].kind {
                        ExprKind::Call { callee, .. } => {
                            self.decided.insert(current);
                            current = *callee;
                        }
                        ExprKind::Index { object, .. } => {
                            self.decided.insert(current);
                            current = *object;
                        }
                        ExprKind::Member { object, .. } => {
                            self.decided.insert(current);
                            chain.push(current);
                            current = *object;
                        }
                        ExprKind::Name { .. } | ExprKind::This | ExprKind::Super => {
                            keep_first = true;
                            break;
                        }
                        _ => break,
                    }
                }
                if chain.len() < 2 {
                    return;
                }
                if keep_first {
                    chain.pop();
                }
            }
            ExprKind::Binary { op, .. } => {
                let precedence = op.precedence();
                let mut current = id;
                while let ExprKind::Binary { op, lhs, .. } = &self.ast[current].kind {
                    if op.precedence() != precedence
                        || (current != id && self.ast.parenthesized.contains(&current))
                    {
                        break;
                    }
                    self.decided.insert(current);
                    chain.push(current);
                    current = *lhs;
                }
            }
            _ => return,
        }
        if self.too_wide(self.flat_width(id)) {
            self.forced.extend(chain);
        }
    }

    /// Call arguments: one per line when the source starts them on a new line, or when
    /// they do not fit on this one.
    fn args(&mut self, args: &[ExprId], before: u32) {
        self.push("(");
        let broken = match args.first() {
            Some(first) if self.broken(before, self.ast[*first].span.start) => true,
            // A single operator chain wraps itself, after the parenthesis.
            Some(&only)
                if args.len() == 1
                    && matches!(self.ast[only].kind, ExprKind::Binary { .. })
                    && !self.ast.parenthesized.contains(&only) =>
            {
                false
            }
            Some(_) => {
                let width: usize = args.iter().map(|&arg| self.flat_width(arg)).sum::<usize>()
                    + 2 * (args.len() - 1)
                    + 1;
                self.too_wide(width)
            }
            None => false,
        };
        if broken {
            // Indented from the line the call is on, which may be a continuation line.
            let saved = self.indent;
            let line = &self.out[self.out.rfind('\n').map_or(0, |at| at + 1)..];
            self.indent = (line.len() - line.trim_start_matches(' ').len()) / 4 + 1;
            for (index, arg) in args.iter().enumerate() {
                self.newline();
                self.expr(*arg, LAMBDA);
                if index + 1 < args.len() {
                    self.push(",");
                }
            }
            self.indent -= 1;
            self.newline();
            self.indent = saved;
        } else {
            self.expr_list(args);
        }
        self.push(")");
    }

    /// Whether the source breaks the line before and after the operator `op` that stands
    /// between `lhs` and `rhs`.
    fn breaks_around(&self, lhs: ExprId, rhs: ExprId, op: &str) -> (bool, bool) {
        let Some(fmt) = &self.fmt else {
            return (false, false);
        };
        if self.flat {
            return (false, false);
        }
        let (from, to) = (
            self.ast[lhs].span.end as usize,
            self.ast[rhs].span.start as usize,
        );
        let gap = &fmt.text[from.min(to)..to];
        match gap.find(op) {
            Some(at) => (
                gap[..at].contains('\n'),
                gap[at + op.len()..].contains('\n'),
            ),
            None => (false, false),
        }
    }

    /// A line break inside an expression: the next line is indented one more level.
    fn continuation(&mut self) {
        self.indent += 1;
        self.newline();
        self.indent -= 1;
    }

    fn formatting(&self) -> bool {
        self.fmt.is_some()
    }

    fn module(&mut self, module: &Module) {
        if self.formatting() {
            for (index, import) in module.imports.iter().enumerate() {
                self.line(import.span.start, false, index == 0);
                self.import(import);
            }
            for (index, item) in module.items.iter().enumerate() {
                // A blank line around anything with a body; one-line declarations, such as
                // `native` functions, stay together as written.
                let blank = match index {
                    0 => !module.imports.is_empty(),
                    _ => has_body_item(item) || has_body_item(&module.items[index - 1]),
                };
                let first = index == 0 && module.imports.is_empty();
                self.line(self.item_start(item), blank, first);
                self.item(item);
            }
            self.end_of_file();
            if !self.out.is_empty() {
                self.push("\n");
            }
            return;
        }
        for import in &module.imports {
            self.import(import);
            self.push("\n");
        }
        for (index, item) in module.items.iter().enumerate() {
            if index > 0 || !module.imports.is_empty() {
                self.push("\n");
            }
            self.item(item);
            self.push("\n");
        }
    }

    fn import(&mut self, import: &Import) {
        self.push("import ");
        match &import.kind {
            ImportKind::SideEffect => {}
            ImportKind::Default(name) => {
                self.push(&name.name);
                self.push(" from ");
            }
            ImportKind::Named(specs) => {
                self.specs(specs);
                self.push(" from ");
            }
            ImportKind::Namespace(name) => {
                self.push("* as ");
                self.push(&name.name);
                self.push(" from ");
            }
        }
        self.string(&import.source.value);
        self.push(";");
    }

    fn specs(&mut self, specs: &[ImportSpec]) {
        self.push("{ ");
        for (index, spec) in specs.iter().enumerate() {
            if index > 0 {
                self.push(", ");
            }
            self.push(&spec.name.name);
            if let Some(alias) = &spec.alias {
                self.push(" as ");
                self.push(&alias.name);
            }
        }
        self.push(" }");
    }

    fn item(&mut self, item: &Item) {
        match item {
            Item::Decl { export, decl } => {
                let prefix = match export {
                    Export::None => "",
                    Export::Named => "export ",
                    Export::Default => "export default ",
                };
                self.decl(decl, prefix);
            }
            Item::ReExport { specs, source, .. } => {
                self.push("export ");
                self.specs(specs);
                self.push(" from ");
                self.string(&source.value);
                self.push(";");
            }
        }
    }

    /// Annotations on their own lines, then `prefix` and the modifier keywords.
    fn modifiers(&mut self, modifiers: &Modifiers, prefix: &str) {
        for annotation in &modifiers.annotations {
            self.annotation(annotation);
            self.comments_after(annotation.span.end);
            self.newline();
        }
        self.push(prefix);
        for (modifier, _) in &modifiers.list {
            self.push(modifier.as_str());
            self.push(" ");
        }
    }

    fn annotation(&mut self, annotation: &Annotation) {
        self.push("@");
        self.qualified(&annotation.name);
        match &annotation.args {
            AnnotationArgs::None => {}
            AnnotationArgs::Value(value) => {
                self.push("(");
                self.expr(*value, LAMBDA);
                self.push(")");
            }
            AnnotationArgs::Named(pairs) => {
                self.push("(");
                for (index, (name, value)) in pairs.iter().enumerate() {
                    if index > 0 {
                        self.push(", ");
                    }
                    self.push(&name.name);
                    self.push(" = ");
                    self.expr(*value, LAMBDA);
                }
                self.push(")");
            }
        }
    }

    fn decl(&mut self, decl: &Decl, prefix: &str) {
        match decl {
            Decl::Function(function) => self.function(function, prefix),
            Decl::Class(d) => self.type_decl(d, prefix, "class"),
            Decl::Interface(d) => self.type_decl(d, prefix, "interface"),
            Decl::Struct(d) => self.type_decl(d, prefix, "struct"),
            Decl::Enum(e) => {
                self.modifiers(&e.modifiers, prefix);
                self.push("enum ");
                self.push(&e.name.name);
                if self.signature_only {
                    return;
                }
                self.newline();
                self.push("{");
                self.indent += 1;
                for (index, constant) in e.constants.iter().enumerate() {
                    self.line(constant.span.start, false, index == 0);
                    self.push(&constant.name);
                    if index + 1 < e.constants.len() {
                        self.push(",");
                    }
                }
                self.close(e.span.end - 1, e.constants.is_empty());
                self.indent -= 1;
                self.newline();
                self.push("}");
            }
            Decl::Annotation(a) => {
                self.modifiers(&a.modifiers, prefix);
                self.push("annotation ");
                self.push(&a.name.name);
                self.newline();
                self.push("{");
                self.indent += 1;
                for (index, element) in a.elements.iter().enumerate() {
                    self.line(element.span.start, false, index == 0);
                    self.ty(element.ty);
                    self.push(" ");
                    self.push(&element.name.name);
                    self.push("()");
                    if let Some(default) = element.default {
                        self.push(" default ");
                        self.expr(default, LAMBDA);
                    }
                    self.push(";");
                }
                self.close(a.span.end - 1, a.elements.is_empty());
                self.indent -= 1;
                self.newline();
                self.push("}");
            }
            Decl::Variable(v) => self.var_decl(v, prefix, !self.signature_only),
        }
    }

    fn type_params(&mut self, params: &[TypeParam]) {
        if params.is_empty() {
            return;
        }
        self.push("<");
        for (index, param) in params.iter().enumerate() {
            if index > 0 {
                self.push(", ");
            }
            self.push(&param.name.name);
            for (bound_index, bound) in param.bounds.iter().enumerate() {
                self.push(if bound_index == 0 { " extends " } else { " & " });
                self.ty(*bound);
            }
        }
        self.push(">");
    }

    fn params(&mut self, params: &[Param]) {
        self.push("(");
        for (index, param) in params.iter().enumerate() {
            if index > 0 {
                self.push(", ");
            }
            for annotation in &param.annotations {
                self.annotation(annotation);
                self.push(" ");
            }
            if param.is_final {
                self.push("final ");
            }
            self.ty(param.ty);
            self.push(" ");
            self.push(&param.name.name);
        }
        self.push(")");
    }

    fn function(&mut self, function: &Function, prefix: &str) {
        self.modifiers(&function.modifiers, prefix);
        self.ty(function.return_type);
        self.push(" ");
        self.push(&function.name.name);
        self.type_params(&function.type_params);
        self.params(&function.params);
        if self.signature_only {
            return;
        }
        match &function.body {
            Some(body) => {
                self.newline();
                self.block(body);
            }
            None => self.push(";"),
        }
    }

    fn type_decl(&mut self, decl: &TypeDecl, prefix: &str, keyword: &str) {
        self.modifiers(&decl.modifiers, prefix);
        self.push(keyword);
        self.push(" ");
        self.push(&decl.name.name);
        self.type_params(&decl.type_params);
        if !decl.extends.is_empty() {
            self.push(" extends ");
            self.type_list(&decl.extends);
        }
        if !decl.implements.is_empty() {
            self.push(" implements ");
            self.type_list(&decl.implements);
        }
        if self.signature_only {
            return;
        }
        self.newline();
        self.members(&decl.members, decl.span.end - 1);
    }

    fn type_list(&mut self, types: &[TypeId]) {
        for (index, ty) in types.iter().enumerate() {
            if index > 0 {
                self.push(", ");
            }
            self.ty(*ty);
        }
    }

    /// A class body; `end` is its `}` in the source.
    fn members(&mut self, members: &[Member], end: u32) {
        let first = members.first().map_or(end, |member| member.span().start);
        if let Some(open) = self.open_brace_before(first) {
            self.header_comments(open);
        }
        self.push("{");
        self.indent += 1;
        for (index, member) in members.iter().enumerate() {
            // Formatting keeps fields and bodiless methods together as written, but methods
            // with bodies apart.
            let blank = index > 0
                && (!self.formatting()
                    || has_body_member(member)
                    || has_body_member(&members[index - 1]));
            self.line(member.span().start, blank, index == 0);
            match member {
                Member::Field(field) => self.var_decl(field, "", true),
                Member::Method(method) => self.function(method, ""),
                Member::Constructor(constructor) => {
                    self.modifiers(&constructor.modifiers, "");
                    self.push(&constructor.name.name);
                    self.params(&constructor.params);
                    self.newline();
                    self.block(&constructor.body);
                }
            }
        }
        self.close(end, members.is_empty());
        self.indent -= 1;
        self.newline();
        self.push("}");
    }

    fn var_decl(&mut self, decl: &VarDecl, prefix: &str, semicolon: bool) {
        self.modifiers(&decl.modifiers, prefix);
        match decl.ty {
            Some(ty) => self.ty(ty),
            None => self.push("var"),
        }
        self.push(" ");
        self.push(&decl.name.name);
        if let Some(init) = decl.init {
            self.push(" = ");
            self.expr(init, LAMBDA);
        }
        if semicolon {
            self.push(";");
        }
    }

    /// Annotations and `final` inline, for locals in `for` and `try (...)`.
    fn inline_var_decl(&mut self, decl: &VarDecl) {
        for annotation in &decl.modifiers.annotations {
            self.annotation(annotation);
            self.push(" ");
        }
        let plain = Modifiers {
            doc: None,
            annotations: Vec::new(),
            list: decl.modifiers.list.clone(),
        };
        let without_annotations = VarDecl {
            modifiers: plain,
            ty: decl.ty,
            name: decl.name.clone(),
            init: decl.init,
            span: decl.span,
        };
        self.var_decl(&without_annotations, "", false);
    }

    fn block(&mut self, block: &Block) {
        self.header_comments(block.span.start);
        self.push("{");
        self.indent += 1;
        for (index, &stmt) in block.stmts.iter().enumerate() {
            self.line(self.ast[stmt].span.start, false, index == 0);
            self.stmt(stmt);
        }
        self.close(block.span.end - 1, block.stmts.is_empty());
        self.indent -= 1;
        self.newline();
        self.push("}");
    }

    /// The body of `if`, `while`, and `for`: a block on the next line, or an indented
    /// statement.
    fn body(&mut self, stmt: StmtId) {
        if matches!(self.ast[stmt].kind, StmtKind::Block(_)) {
            self.newline();
            self.stmt(stmt);
        } else {
            self.indent += 1;
            self.line(self.ast[stmt].span.start, false, true);
            self.stmt(stmt);
            self.indent -= 1;
        }
    }

    fn stmt(&mut self, id: StmtId) {
        match &self.ast[id].kind {
            StmtKind::Block(block) => self.block(block),
            StmtKind::Var(decl) => {
                // Locals keep annotations inline.
                self.inline_var_decl(decl);
                self.push(";");
            }
            StmtKind::If { .. } => self.if_chain(id),
            StmtKind::While { cond, body } => {
                self.push("while (");
                self.expr(*cond, LAMBDA);
                self.push(")");
                self.body(*body);
            }
            StmtKind::DoWhile { body, cond } => {
                self.push("do");
                self.body(*body);
                self.newline();
                self.push("while (");
                self.expr(*cond, LAMBDA);
                self.push(");");
            }
            StmtKind::For {
                init,
                cond,
                update,
                body,
            } => {
                self.push("for (");
                match init {
                    ForInit::None => {}
                    ForInit::Var(decl) => self.inline_var_decl(decl),
                    ForInit::Exprs(exprs) => self.expr_list(exprs),
                }
                self.push(";");
                if let Some(cond) = cond {
                    self.push(" ");
                    self.expr(*cond, LAMBDA);
                }
                self.push(";");
                if !update.is_empty() {
                    self.push(" ");
                    self.expr_list(update);
                }
                self.push(")");
                self.body(*body);
            }
            StmtKind::ForEach {
                is_final,
                ty,
                name,
                iterable,
                body,
            } => {
                self.push("for (");
                if *is_final {
                    self.push("final ");
                }
                match ty {
                    Some(ty) => self.ty(*ty),
                    None => self.push("var"),
                }
                self.push(" ");
                self.push(&name.name);
                self.push(" : ");
                self.expr(*iterable, LAMBDA);
                self.push(")");
                self.body(*body);
            }
            StmtKind::Switch(switch) => self.switch(switch, self.ast[id].span.end - 1),
            StmtKind::Try(t) => self.try_stmt(t),
            StmtKind::Return(value) => {
                self.push("return");
                if let Some(value) = value {
                    self.push(" ");
                    self.expr(*value, LAMBDA);
                }
                self.push(";");
            }
            StmtKind::Throw(value) => {
                self.push("throw ");
                self.expr(*value, LAMBDA);
                self.push(";");
            }
            StmtKind::Break => self.push("break;"),
            StmtKind::Continue => self.push("continue;"),
            StmtKind::Expr(expr) => {
                self.expr(*expr, LAMBDA);
                self.push(";");
            }
            StmtKind::Empty => self.push(";"),
            StmtKind::Error => self.push("<error>;"),
        }
    }

    /// Prints `if ... else if ...` in a loop, mirroring how the parser builds the chain.
    fn if_chain(&mut self, mut id: StmtId) {
        loop {
            let StmtKind::If {
                cond,
                then,
                otherwise,
            } = &self.ast[id].kind
            else {
                unreachable!("if_chain starts at an if statement");
            };
            self.push("if (");
            self.expr(*cond, LAMBDA);
            self.push(")");
            self.body(*then);
            let Some(otherwise) = otherwise else {
                return;
            };
            self.newline();
            self.push("else");
            if matches!(self.ast[*otherwise].kind, StmtKind::If { .. }) {
                self.push(" ");
                id = *otherwise;
            } else {
                self.body(*otherwise);
                return;
            }
        }
    }

    fn try_stmt(&mut self, t: &Try) {
        self.push("try");
        if !t.resources.is_empty() {
            self.push(" (");
            for (index, resource) in t.resources.iter().enumerate() {
                if index > 0 {
                    self.push("; ");
                }
                self.inline_var_decl(resource);
            }
            self.push(")");
        }
        self.newline();
        self.block(&t.body);
        for catch in &t.catches {
            self.newline();
            self.push("catch (");
            for (index, ty) in catch.types.iter().enumerate() {
                if index > 0 {
                    self.push(" | ");
                }
                self.ty(*ty);
            }
            self.push(" ");
            self.push(&catch.name.name);
            self.push(")");
            self.newline();
            self.block(&catch.body);
        }
        if let Some(finally) = &t.finally {
            self.newline();
            self.push("finally");
            self.newline();
            self.block(finally);
        }
    }

    /// A switch; `end` is its `}` in the source.
    fn switch(&mut self, switch: &Switch, end: u32) {
        self.push("switch (");
        self.expr(switch.scrutinee, LAMBDA);
        self.push(")");
        self.newline();
        self.push("{");
        self.indent += 1;
        for (index, arm) in switch.arms.iter().enumerate() {
            self.line(arm.span.start, false, index == 0);
            self.arm(arm);
        }
        self.close(end, switch.arms.is_empty());
        self.indent -= 1;
        self.newline();
        self.push("}");
    }

    /// When formatting, a switch expression written on one line, with no block arms.
    fn one_line_switch(&self, switch: &Switch, span: Span) -> bool {
        let Some(fmt) = &self.fmt else { return false };
        let source = &fmt.text[span.start as usize..span.end as usize];
        !source.contains('\n')
            && !source.contains("/*")
            && !source.contains("//")
            && switch
                .arms
                .iter()
                .all(|arm| !matches!(arm.body, ArmBody::Block(_)))
    }

    fn switch_inline(&mut self, switch: &Switch) {
        self.push("switch (");
        self.expr(switch.scrutinee, LAMBDA);
        self.push(") {");
        for arm in &switch.arms {
            self.push(" ");
            self.arm(arm);
        }
        self.push(" }");
    }

    fn arm(&mut self, arm: &SwitchArm) {
        {
            if arm.patterns.is_empty() {
                self.push("default");
            } else {
                self.push("case ");
                for (index, pattern) in arm.patterns.iter().enumerate() {
                    if index > 0 {
                        self.push(", ");
                    }
                    match pattern {
                        Pattern::Literal(expr) => self.expr(*expr, LAMBDA),
                        Pattern::Name(name) => self.push(&name.name),
                        Pattern::Type { ty, binding } => {
                            self.ty(*ty);
                            self.push(" ");
                            self.push(&binding.name);
                        }
                    }
                }
            }
            self.push(" ->");
            match &arm.body {
                ArmBody::Expr(expr) => {
                    self.push(" ");
                    self.expr(*expr, LAMBDA);
                    self.push(";");
                }
                ArmBody::Throw(expr) => {
                    self.push(" throw ");
                    self.expr(*expr, LAMBDA);
                    self.push(";");
                }
                ArmBody::Block(block) => {
                    self.newline();
                    self.block(block);
                }
            }
        }
    }

    fn expr_list(&mut self, exprs: &[ExprId]) {
        for (index, expr) in exprs.iter().enumerate() {
            if index > 0 {
                self.push(", ");
            }
            self.expr(*expr, LAMBDA);
        }
    }

    fn precedence(&self, id: ExprId) -> u8 {
        match &self.ast[id].kind {
            ExprKind::Lambda { .. } => LAMBDA,
            ExprKind::Assign { .. } => ASSIGN,
            ExprKind::Conditional { .. } => CONDITIONAL,
            ExprKind::Binary { op, .. } => BINARY_BASE + op.precedence(),
            ExprKind::Is { .. } => BINARY_BASE + IS_PRECEDENCE,
            ExprKind::As { .. } => AS,
            ExprKind::Unary { .. } => UNARY,
            ExprKind::Postfix { .. }
            | ExprKind::Member { .. }
            | ExprKind::Call { .. }
            | ExprKind::Index { .. } => POSTFIX,
            _ => ATOM,
        }
    }

    fn is_compound(&self, id: ExprId) -> bool {
        matches!(
            self.ast[id].kind,
            ExprKind::Lambda { .. }
                | ExprKind::Assign { .. }
                | ExprKind::Conditional { .. }
                | ExprKind::Binary { .. }
                | ExprKind::Is { .. }
                | ExprKind::As { .. }
                | ExprKind::Unary { .. }
                | ExprKind::Postfix { .. }
        )
    }

    /// Prints `id` where an expression of at least `context` precedence is needed.
    fn expr(&mut self, id: ExprId, context: u8) {
        let wrap = match self.mode {
            PrintMode::Source => {
                self.precedence(id) < context
                    || (self.formatting() && self.ast.parenthesized.contains(&id))
            }
            PrintMode::Parenthesized => context > LAMBDA && self.is_compound(id),
        };
        if wrap {
            self.push("(");
            self.expr_inner(id);
            self.push(")");
        } else {
            self.expr_inner(id);
        }
    }

    fn expr_inner(&mut self, id: ExprId) {
        self.decide_breaks(id);
        match &self.ast[id].kind {
            ExprKind::Literal(literal) => match &self.fmt {
                // As written: `0xFF` stays `0xFF`, and escapes stay as they were.
                Some(fmt) => {
                    let span = self.ast[id].span;
                    let written = &fmt.text[span.start as usize..span.end as usize];
                    self.push(written);
                }
                None => self.literal(literal),
            },
            ExprKind::Name { name, type_args } => {
                self.push(&name.name);
                self.type_args(type_args);
            }
            ExprKind::This => self.push("this"),
            ExprKind::Super => self.push("super"),
            ExprKind::Unary { op, operand } => {
                self.push(op.as_str());
                // `- -x`, not `--x` (which would lex as a decrement).
                let start = self.out.len();
                self.expr(*operand, UNARY);
                let operand_text = &self.out[start..];
                let clash = matches!(
                    op,
                    UnaryOp::Neg | UnaryOp::Plus | UnaryOp::PreIncrement | UnaryOp::PreDecrement
                ) && (operand_text.starts_with('-') || operand_text.starts_with('+'));
                if clash {
                    self.out.insert(start, ' ');
                }
            }
            ExprKind::Postfix { op, operand } => {
                self.expr(*operand, POSTFIX);
                self.push(op.as_str());
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let precedence = BINARY_BASE + op.precedence();
                let (left, right) = if op.is_right_associative() {
                    (precedence + 1, precedence)
                } else {
                    (precedence, precedence + 1)
                };
                self.expr(*lhs, left);
                let (before, after) = self.breaks_around(*lhs, *rhs, op.as_str());
                let before = before
                    || (self.forced.contains(&id)
                        && !after
                        && self.too_wide(op.as_str().len() + 2 + self.flat_width(*rhs)));
                if before {
                    self.continuation();
                } else {
                    self.push(" ");
                }
                self.push(op.as_str());
                if after {
                    self.continuation();
                } else {
                    self.push(" ");
                }
                self.expr(*rhs, right);
            }
            ExprKind::Assign { op, target, value } => {
                self.expr(*target, CONDITIONAL + 1);
                self.push(" ");
                self.push(op.as_str());
                self.push(" ");
                self.expr(*value, LAMBDA);
            }
            ExprKind::Conditional {
                cond,
                then,
                otherwise,
            } => {
                self.expr(*cond, CONDITIONAL + 1);
                self.push(" ? ");
                self.expr(*then, LAMBDA);
                self.push(" : ");
                self.expr(*otherwise, CONDITIONAL);
            }
            ExprKind::Is { expr, ty, binding } => {
                self.expr(*expr, BINARY_BASE + IS_PRECEDENCE);
                self.push(" is ");
                self.ty(*ty);
                if let Some(binding) = binding {
                    self.push(" ");
                    self.push(&binding.name);
                }
            }
            ExprKind::As { expr, ty } => {
                self.expr(*expr, AS);
                self.push(" as ");
                self.ty(*ty);
            }
            ExprKind::Member {
                object,
                name,
                type_args,
                null_safe,
            } => {
                self.expr(*object, POSTFIX);
                if self.broken(self.ast[*object].span.end, name.span.start)
                    || self.forced.contains(&id)
                {
                    self.continuation();
                }
                self.push(if *null_safe { "?." } else { "." });
                self.push(&name.name);
                self.type_args(type_args);
            }
            ExprKind::Call { callee, args } => {
                self.expr(*callee, POSTFIX);
                self.args(args, self.ast[*callee].span.end);
            }
            ExprKind::Index { object, index } => {
                self.expr(*object, POSTFIX);
                self.push("[");
                self.expr(*index, LAMBDA);
                self.push("]");
            }
            ExprKind::New { ty, args, body } => {
                self.push("new ");
                self.ty(*ty);
                self.args(args, self.ast[*ty].span.end);
                if let Some(members) = body {
                    self.newline();
                    self.members(members, self.ast[id].span.end - 1);
                }
            }
            ExprKind::NewArray {
                element,
                len,
                extra_dims,
            } => {
                self.push("new ");
                self.ty(*element);
                self.push("[");
                self.expr(*len, LAMBDA);
                self.push("]");
                for _ in 0..*extra_dims {
                    self.push("[]");
                }
            }
            ExprKind::Array(elements) => {
                self.push("[");
                self.expr_list(elements);
                self.push("]");
            }
            ExprKind::Struct {
                name,
                type_args,
                fields,
            } => {
                self.qualified(name);
                self.type_args(type_args);
                if fields.is_empty() {
                    self.push(" {}");
                    return;
                }
                if self.broken(name.span.end, fields[0].0.span.start) {
                    // Braces on their own lines and one field per line, as written.
                    self.newline();
                    self.push("{");
                    self.indent += 1;
                    for (index, (field, value)) in fields.iter().enumerate() {
                        self.newline();
                        self.push(&field.name);
                        self.push(": ");
                        self.expr(*value, LAMBDA);
                        if index + 1 < fields.len() {
                            self.push(",");
                        }
                    }
                    self.indent -= 1;
                    self.newline();
                    self.push("}");
                    return;
                }
                self.push(" { ");
                for (index, (field, value)) in fields.iter().enumerate() {
                    if index > 0 {
                        self.push(", ");
                    }
                    self.push(&field.name);
                    self.push(": ");
                    self.expr(*value, LAMBDA);
                }
                self.push(" }");
            }
            ExprKind::Switch(switch) if self.one_line_switch(switch, self.ast[id].span) => {
                self.switch_inline(switch)
            }
            ExprKind::Switch(switch) => self.switch(switch, self.ast[id].span.end - 1),
            ExprKind::Lambda { params, body } => {
                let bare = params.len() == 1 && params[0].ty.is_none();
                if bare {
                    self.push(&params[0].name.name);
                } else {
                    self.push("(");
                    for (index, param) in params.iter().enumerate() {
                        if index > 0 {
                            self.push(", ");
                        }
                        if let Some(ty) = param.ty {
                            self.ty(ty);
                            self.push(" ");
                        }
                        self.push(&param.name.name);
                    }
                    self.push(")");
                }
                self.push(" ->");
                match body {
                    LambdaBody::Expr(expr) => {
                        self.push(" ");
                        self.expr(*expr, LAMBDA);
                    }
                    LambdaBody::Block(block)
                        if self.one_line_lambda(block) && self.lambda_inline(block) => {}
                    LambdaBody::Block(block) => {
                        self.newline();
                        self.block(block);
                    }
                }
            }
            ExprKind::Error => self.push("<error>"),
        }
    }

    fn literal(&mut self, literal: &Literal) {
        match literal {
            Literal::Int { value, suffix } => {
                self.push(&value.to_string());
                self.push(match suffix {
                    IntSuffix::None => "",
                    IntSuffix::Long => "L",
                    IntSuffix::Unsigned => "u",
                    IntSuffix::UnsignedLong => "uL",
                });
            }
            Literal::Float { text, suffix } => {
                self.push(text);
                if *suffix == FloatSuffix::Float {
                    self.push("f");
                }
            }
            Literal::Char(c) => {
                self.push("'");
                let escaped = escape(*c, '\'');
                self.push(&escaped);
                self.push("'");
            }
            Literal::String(value) => self.string(value),
            Literal::Bool(value) => self.push(if *value { "true" } else { "false" }),
            Literal::Null => self.push("null"),
        }
    }

    fn string(&mut self, value: &str) {
        self.push("\"");
        for c in value.chars() {
            let escaped = escape(c, '"');
            self.push(&escaped);
        }
        self.push("\"");
    }

    fn qualified(&mut self, name: &QualifiedName) {
        for (index, part) in name.parts.iter().enumerate() {
            if index > 0 {
                self.push(".");
            }
            self.push(&part.name);
        }
    }

    fn type_args(&mut self, args: &[TypeId]) {
        if args.is_empty() {
            return;
        }
        self.push("<");
        self.type_list(args);
        self.push(">");
    }

    fn ty(&mut self, id: TypeId) {
        match &self.ast[id].kind {
            TypeKind::Primitive(primitive) => self.push(primitive.as_str()),
            TypeKind::Named { name, args } => {
                self.qualified(name);
                match args {
                    None => {}
                    Some(args) if args.is_empty() => self.push("<>"),
                    Some(args) => self.type_args(args),
                }
            }
            TypeKind::Nullable(inner) => {
                self.ty(*inner);
                self.push("?");
            }
            TypeKind::Array(inner) => {
                self.ty(*inner);
                self.push("[]");
            }
            TypeKind::Error => self.push("<error>"),
        }
    }
}

/// A character as it appears inside a literal delimited by `quote`.
fn escape(c: char, quote: char) -> String {
    match c {
        '\\' => "\\\\".to_string(),
        '\n' => "\\n".to_string(),
        '\r' => "\\r".to_string(),
        '\t' => "\\t".to_string(),
        '\0' => "\\0".to_string(),
        c if c == quote => format!("\\{c}"),
        c if c.is_control() => format!("\\u{{{:X}}}", c as u32),
        c => c.to_string(),
    }
}
