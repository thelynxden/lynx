//! A canonical text form of one file's tokens, syntax tree, and syntax diagnostics
//! (`lynxc dump-syntax`). The front end written in Lynx (`compiler/`) prints the same form,
//! and the differential tests of T24.1 compare the two (docs/TASKS.md).
//!
//! Spans are byte offsets, `start-end`. Every node is one line, `kind span details`,
//! with its parts on the lines below it, indented by two spaces and labeled where a node
//! has several. Strings escape `\`, `"`, and control characters only.

use std::fmt::Write as _;

use lynx_diagnostics::{Severity, SourceMap, Span};

use crate::ast::*;
use crate::lexer::{Lexed, lex};
use crate::parser::parse;
use crate::token::{FloatSuffix, IntSuffix, TokenKind};

/// The dump of `text` as one file.
pub fn dump_syntax(text: &str) -> String {
    let mut sources = SourceMap::default();
    let file = sources.add("input.lynx", text.to_string());
    let lexed = lex(file, text);
    let mut out = String::from("tokens\n");
    for token in &lexed.tokens {
        writeln!(
            out,
            "{} {}",
            span(token.span),
            token_kind(&lexed, token.kind)
        )
        .unwrap();
    }
    let parsed = parse(file, text);
    let mut d = Dumper {
        ast: &parsed.module.ast,
        out,
        depth: 0,
    };
    d.out.push_str("imports\n");
    for import in &parsed.module.imports {
        d.import(import);
    }
    d.out.push_str("items\n");
    for item in &parsed.module.items {
        d.item(item);
    }
    let mut out = d.out;
    out.push_str("diagnostics\n");
    for diagnostic in &parsed.diagnostics {
        let severity = match diagnostic.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Note => "note",
        };
        let code = diagnostic.code.map_or("-", |c| c.code);
        let at = diagnostic.primary_span().map_or("-".to_string(), span);
        writeln!(out, "{severity} {code} {at} {}", quote(&diagnostic.message)).unwrap();
    }
    out
}

fn span(span: Span) -> String {
    format!("{}-{}", span.start, span.end)
}

/// `"text"`, with `\`, `"`, newlines, tabs, and other control characters escaped.
pub fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || c as u32 == 0x7F => {
                write!(out, "\\u{{{:x}}}", c as u32).unwrap();
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn int_suffix(suffix: IntSuffix) -> &'static str {
    match suffix {
        IntSuffix::None => "none",
        IntSuffix::Long => "long",
        IntSuffix::Unsigned => "unsigned",
        IntSuffix::UnsignedLong => "unsigned-long",
    }
}

fn float_suffix(suffix: FloatSuffix) -> &'static str {
    match suffix {
        FloatSuffix::None => "none",
        FloatSuffix::Float => "float",
    }
}

fn token_kind(lexed: &Lexed, kind: TokenKind) -> String {
    match kind {
        TokenKind::Ident => "ident".into(),
        TokenKind::Keyword(k) => format!("keyword {}", k.as_str()),
        TokenKind::Int { value, suffix } => format!("int {value} {}", int_suffix(suffix)),
        TokenKind::Float { suffix } => format!("float {}", float_suffix(suffix)),
        TokenKind::Char(c) => format!("char {}", c as u32),
        TokenKind::Str(id) => format!("string {}", quote(lexed.string(id))),
        // Punctuation by its name: `LParen`, `QuestionQuestionEq`, `Eof`.
        other => format!("{other:?}"),
    }
}

struct Dumper<'a> {
    ast: &'a Ast,
    out: String,
    depth: usize,
}

impl Dumper<'_> {
    /// One line at the current depth.
    fn line(&mut self, text: &str) {
        for _ in 0..self.depth {
            self.out.push_str("  ");
        }
        self.out.push_str(text);
        self.out.push('\n');
    }

    /// A labeled group of parts, one level deeper.
    fn group(&mut self, label: &str, f: impl FnOnce(&mut Self)) {
        self.line(&format!("{label}:"));
        self.depth += 1;
        f(self);
        self.depth -= 1;
    }

    fn nested(&mut self, f: impl FnOnce(&mut Self)) {
        self.depth += 1;
        f(self);
        self.depth -= 1;
    }

    fn ident(ident: &Ident) -> String {
        format!("{}@{}", ident.name, span(ident.span))
    }

    fn qualified(name: &QualifiedName) -> String {
        let parts: Vec<String> = name.parts.iter().map(Self::ident).collect();
        format!("{} {}", span(name.span), parts.join("."))
    }

    fn import_spec(&mut self, spec: &ImportSpec) {
        let alias = spec.alias.as_ref().map_or("-".to_string(), Self::ident);
        self.line(&format!(
            "spec {} {} as {alias}",
            span(spec.span),
            Self::ident(&spec.name)
        ));
    }

    fn import(&mut self, import: &Import) {
        let source = format!(
            "{}@{}",
            quote(&import.source.value),
            span(import.source.span)
        );
        match &import.kind {
            ImportKind::SideEffect => self.line(&format!(
                "import {} side-effect {source}",
                span(import.span)
            )),
            ImportKind::Default(name) => self.line(&format!(
                "import {} default {} {source}",
                span(import.span),
                Self::ident(name)
            )),
            ImportKind::Namespace(name) => self.line(&format!(
                "import {} namespace {} {source}",
                span(import.span),
                Self::ident(name)
            )),
            ImportKind::Named(specs) => {
                self.line(&format!("import {} named {source}", span(import.span)));
                self.nested(|d| {
                    for spec in specs {
                        d.import_spec(spec);
                    }
                });
            }
        }
    }

    fn item(&mut self, item: &Item) {
        match item {
            Item::Decl { export, decl } => {
                let export = match export {
                    Export::None => "none",
                    Export::Named => "named",
                    Export::Default => "default",
                };
                self.line(&format!("item export {export}"));
                self.nested(|d| d.decl(decl));
            }
            Item::ReExport {
                specs,
                source,
                span: s,
            } => {
                self.line(&format!(
                    "re-export {} {}@{}",
                    span(*s),
                    quote(&source.value),
                    span(source.span)
                ));
                self.nested(|d| {
                    for spec in specs {
                        d.import_spec(spec);
                    }
                });
            }
        }
    }

    fn modifiers(&mut self, modifiers: &Modifiers) {
        let doc = modifiers.doc.map_or("-".to_string(), span);
        let list: Vec<String> = modifiers
            .list
            .iter()
            .map(|&(m, s)| format!("{}@{}", m.as_str(), span(s)))
            .collect();
        self.line(&format!("modifiers doc {doc} [{}]", list.join(" ")));
        self.nested(|d| {
            for annotation in &modifiers.annotations {
                d.annotation(annotation);
            }
        });
    }

    fn annotation(&mut self, annotation: &Annotation) {
        self.line(&format!(
            "annotation {} {}",
            span(annotation.span),
            Self::qualified(&annotation.name)
        ));
        self.nested(|d| match &annotation.args {
            AnnotationArgs::None => d.line("args none"),
            AnnotationArgs::Value(value) => d.group("value", |d| d.expr(*value)),
            AnnotationArgs::Named(pairs) => {
                for (name, value) in pairs {
                    d.group(&format!("named {}", Self::ident(name)), |d| d.expr(*value));
                }
            }
        });
    }

    fn type_params(&mut self, params: &[TypeParam]) {
        for param in params {
            self.line(&format!(
                "type-param {} {}",
                span(param.span),
                Self::ident(&param.name)
            ));
            self.nested(|d| {
                for &bound in &param.bounds {
                    d.ty(bound);
                }
            });
        }
    }

    fn params(&mut self, params: &[Param]) {
        for param in params {
            self.line(&format!(
                "param {} {} final {}",
                span(param.span),
                Self::ident(&param.name),
                param.is_final
            ));
            self.nested(|d| {
                for annotation in &param.annotations {
                    d.annotation(annotation);
                }
                d.ty(param.ty);
            });
        }
    }

    fn function(&mut self, f: &Function) {
        self.line(&format!(
            "function {} {}",
            span(f.span),
            Self::ident(&f.name)
        ));
        self.nested(|d| {
            d.modifiers(&f.modifiers);
            d.group("returns", |d| d.ty(f.return_type));
            d.group("type-params", |d| d.type_params(&f.type_params));
            d.group("params", |d| d.params(&f.params));
            match &f.body {
                Some(body) => d.group("body", |d| d.block(body)),
                None => d.line("body none"),
            }
        });
    }

    fn members(&mut self, members: &[Member]) {
        for member in members {
            match member {
                Member::Field(field) => {
                    self.line("field");
                    self.nested(|d| d.var(field));
                }
                Member::Method(method) => self.function(method),
                Member::Constructor(c) => {
                    self.line(&format!(
                        "constructor {} {}",
                        span(c.span),
                        Self::ident(&c.name)
                    ));
                    self.nested(|d| {
                        d.modifiers(&c.modifiers);
                        d.group("params", |d| d.params(&c.params));
                        d.group("body", |d| d.block(&c.body));
                    });
                }
            }
        }
    }

    fn type_decl(&mut self, kind: &str, t: &TypeDecl) {
        self.line(&format!("{kind} {} {}", span(t.span), Self::ident(&t.name)));
        self.nested(|d| {
            d.modifiers(&t.modifiers);
            d.group("type-params", |d| d.type_params(&t.type_params));
            d.group("extends", |d| {
                for &ty in &t.extends {
                    d.ty(ty);
                }
            });
            d.group("implements", |d| {
                for &ty in &t.implements {
                    d.ty(ty);
                }
            });
            d.group("members", |d| d.members(&t.members));
        });
    }

    fn decl(&mut self, decl: &Decl) {
        match decl {
            Decl::Function(f) => self.function(f),
            Decl::Class(t) => self.type_decl("class", t),
            Decl::Interface(t) => self.type_decl("interface", t),
            Decl::Struct(t) => self.type_decl("struct", t),
            Decl::Enum(e) => {
                self.line(&format!("enum {} {}", span(e.span), Self::ident(&e.name)));
                self.nested(|d| {
                    d.modifiers(&e.modifiers);
                    for (constant, doc) in e.constants.iter().zip(&e.constant_docs) {
                        let doc = doc.map_or("-".to_string(), span);
                        d.line(&format!("constant {} doc {doc}", Self::ident(constant)));
                    }
                });
            }
            Decl::Annotation(a) => {
                self.line(&format!(
                    "annotation-decl {} {}",
                    span(a.span),
                    Self::ident(&a.name)
                ));
                self.nested(|d| {
                    d.modifiers(&a.modifiers);
                    for element in &a.elements {
                        d.line(&format!(
                            "element {} {}",
                            span(element.span),
                            Self::ident(&element.name)
                        ));
                        d.nested(|d| {
                            d.ty(element.ty);
                            if let Some(default) = element.default {
                                d.group("default", |d| d.expr(default));
                            }
                        });
                    }
                });
            }
            Decl::Variable(v) => {
                self.line("variable");
                self.nested(|d| d.var(v));
            }
        }
    }

    fn var(&mut self, v: &VarDecl) {
        self.line(&format!("var {} {}", span(v.span), Self::ident(&v.name)));
        self.nested(|d| {
            d.modifiers(&v.modifiers);
            match v.ty {
                Some(ty) => d.group("type", |d| d.ty(ty)),
                None => d.line("type none"),
            }
            match v.init {
                Some(init) => d.group("init", |d| d.expr(init)),
                None => d.line("init none"),
            }
        });
    }

    fn block(&mut self, block: &Block) {
        self.line(&format!("block {}", span(block.span)));
        self.nested(|d| {
            for &stmt in &block.stmts {
                d.stmt(stmt);
            }
        });
    }

    fn stmt(&mut self, id: StmtId) {
        let stmt = &self.ast[id];
        let at = span(stmt.span);
        match &stmt.kind {
            StmtKind::Block(block) => {
                self.line(&format!("stmt-block {at}"));
                self.nested(|d| d.block(block));
            }
            StmtKind::Var(v) => {
                self.line(&format!("stmt-var {at}"));
                self.nested(|d| d.var(v));
            }
            StmtKind::If {
                cond,
                then,
                otherwise,
            } => {
                self.line(&format!("if {at}"));
                self.nested(|d| {
                    d.group("cond", |d| d.expr(*cond));
                    d.group("then", |d| d.stmt(*then));
                    if let Some(otherwise) = otherwise {
                        d.group("else", |d| d.stmt(*otherwise));
                    }
                });
            }
            StmtKind::While { cond, body } => {
                self.line(&format!("while {at}"));
                self.nested(|d| {
                    d.group("cond", |d| d.expr(*cond));
                    d.group("body", |d| d.stmt(*body));
                });
            }
            StmtKind::DoWhile { body, cond } => {
                self.line(&format!("do-while {at}"));
                self.nested(|d| {
                    d.group("body", |d| d.stmt(*body));
                    d.group("cond", |d| d.expr(*cond));
                });
            }
            StmtKind::For {
                init,
                cond,
                update,
                body,
            } => {
                self.line(&format!("for {at}"));
                self.nested(|d| {
                    match init {
                        ForInit::None => d.line("init none"),
                        ForInit::Var(v) => d.group("init var", |d| d.var(v)),
                        ForInit::Exprs(exprs) => d.group("init exprs", |d| {
                            for &e in exprs {
                                d.expr(e);
                            }
                        }),
                    }
                    match cond {
                        Some(cond) => d.group("cond", |d| d.expr(*cond)),
                        None => d.line("cond none"),
                    }
                    d.group("update", |d| {
                        for &e in update {
                            d.expr(e);
                        }
                    });
                    d.group("body", |d| d.stmt(*body));
                });
            }
            StmtKind::ForEach {
                is_final,
                ty,
                name,
                iterable,
                body,
            } => {
                self.line(&format!(
                    "for-each {at} {} final {is_final}",
                    Self::ident(name)
                ));
                self.nested(|d| {
                    match ty {
                        Some(ty) => d.group("type", |d| d.ty(*ty)),
                        None => d.line("type none"),
                    }
                    d.group("iterable", |d| d.expr(*iterable));
                    d.group("body", |d| d.stmt(*body));
                });
            }
            StmtKind::Switch(switch) => {
                self.line(&format!("stmt-switch {at}"));
                self.nested(|d| d.switch(switch));
            }
            StmtKind::Try(t) => {
                self.line(&format!("try {at}"));
                self.nested(|d| {
                    d.group("resources", |d| {
                        for v in &t.resources {
                            d.var(v);
                        }
                    });
                    d.group("body", |d| d.block(&t.body));
                    for catch in &t.catches {
                        d.line(&format!(
                            "catch {} {}",
                            span(catch.span),
                            Self::ident(&catch.name)
                        ));
                        d.nested(|d| {
                            for &ty in &catch.types {
                                d.ty(ty);
                            }
                            d.block(&catch.body);
                        });
                    }
                    if let Some(finally) = &t.finally {
                        d.group("finally", |d| d.block(finally));
                    }
                });
            }
            StmtKind::Return(value) => {
                self.line(&format!("return {at}"));
                if let Some(value) = value {
                    self.nested(|d| d.expr(*value));
                }
            }
            StmtKind::Throw(value) => {
                self.line(&format!("throw {at}"));
                self.nested(|d| d.expr(*value));
            }
            StmtKind::Break => self.line(&format!("break {at}")),
            StmtKind::Continue => self.line(&format!("continue {at}")),
            StmtKind::Expr(e) => {
                self.line(&format!("stmt-expr {at}"));
                self.nested(|d| d.expr(*e));
            }
            StmtKind::Empty => self.line(&format!("empty {at}")),
            StmtKind::Error => self.line(&format!("stmt-error {at}")),
        }
    }

    fn switch(&mut self, switch: &Switch) {
        self.group("scrutinee", |d| d.expr(switch.scrutinee));
        for arm in &switch.arms {
            self.line(&format!("arm {}", span(arm.span)));
            self.nested(|d| {
                for pattern in &arm.patterns {
                    match pattern {
                        Pattern::Literal(e) => d.group("pattern literal", |d| d.expr(*e)),
                        Pattern::Name(name) => {
                            d.line(&format!("pattern name {}", Self::ident(name)))
                        }
                        Pattern::Type { ty, binding } => d
                            .group(&format!("pattern type {}", Self::ident(binding)), |d| {
                                d.ty(*ty)
                            }),
                    }
                }
                match &arm.body {
                    ArmBody::Expr(e) => d.group("body expr", |d| d.expr(*e)),
                    ArmBody::Block(b) => d.group("body block", |d| d.block(b)),
                    ArmBody::Throw(e) => d.group("body throw", |d| d.expr(*e)),
                }
            });
        }
    }

    fn type_args(&mut self, args: &[TypeId]) {
        if !args.is_empty() {
            self.group("type-args", |d| {
                for &ty in args {
                    d.ty(ty);
                }
            });
        }
    }

    fn exprs(&mut self, label: &str, exprs: &[ExprId]) {
        self.group(label, |d| {
            for &e in exprs {
                d.expr(e);
            }
        });
    }

    fn expr(&mut self, id: ExprId) {
        let expr = &self.ast[id];
        let mut at = span(expr.span);
        if self.ast.parenthesized.contains(&id) {
            at.push_str(" parenthesized");
        }
        match &expr.kind {
            ExprKind::Literal(literal) => {
                let text = match literal {
                    Literal::Int { value, suffix } => {
                        format!("int {value} {}", int_suffix(*suffix))
                    }
                    Literal::Float { text, suffix } => {
                        format!("float {} {}", quote(text), float_suffix(*suffix))
                    }
                    Literal::Char(c) => format!("char {}", *c as u32),
                    Literal::String(s) => format!("string {}", quote(s)),
                    Literal::Bool(b) => format!("bool {b}"),
                    Literal::Null => "null".to_string(),
                };
                self.line(&format!("literal {at} {text}"));
            }
            ExprKind::Name { name, type_args } => {
                self.line(&format!("name {at} {}", Self::ident(name)));
                self.nested(|d| d.type_args(type_args));
            }
            ExprKind::This => self.line(&format!("this {at}")),
            ExprKind::Super => self.line(&format!("super {at}")),
            ExprKind::Unary { op, operand } => {
                self.line(&format!("unary {at} {}", op.as_str().trim_end()));
                self.nested(|d| d.expr(*operand));
            }
            ExprKind::Postfix { op, operand } => {
                self.line(&format!("postfix {at} {}", op.as_str()));
                self.nested(|d| d.expr(*operand));
            }
            ExprKind::Binary { op, lhs, rhs } => {
                self.line(&format!("binary {at} {}", op.as_str()));
                self.nested(|d| {
                    d.expr(*lhs);
                    d.expr(*rhs);
                });
            }
            ExprKind::Assign { op, target, value } => {
                self.line(&format!("assign {at} {}", op.as_str()));
                self.nested(|d| {
                    d.expr(*target);
                    d.expr(*value);
                });
            }
            ExprKind::Conditional {
                cond,
                then,
                otherwise,
            } => {
                self.line(&format!("conditional {at}"));
                self.nested(|d| {
                    d.expr(*cond);
                    d.expr(*then);
                    d.expr(*otherwise);
                });
            }
            ExprKind::Is { expr, ty, binding } => {
                let binding = binding.as_ref().map_or("-".to_string(), Self::ident);
                self.line(&format!("is {at} {binding}"));
                self.nested(|d| {
                    d.expr(*expr);
                    d.ty(*ty);
                });
            }
            ExprKind::As { expr, ty } => {
                self.line(&format!("as {at}"));
                self.nested(|d| {
                    d.expr(*expr);
                    d.ty(*ty);
                });
            }
            ExprKind::Member {
                object,
                name,
                type_args,
                null_safe,
            } => {
                self.line(&format!(
                    "member {at} {} null-safe {null_safe}",
                    Self::ident(name)
                ));
                self.nested(|d| {
                    d.expr(*object);
                    d.type_args(type_args);
                });
            }
            ExprKind::Call { callee, args } => {
                self.line(&format!("call {at}"));
                self.nested(|d| {
                    d.expr(*callee);
                    d.exprs("args", args);
                });
            }
            ExprKind::Index { object, index } => {
                self.line(&format!("index {at}"));
                self.nested(|d| {
                    d.expr(*object);
                    d.expr(*index);
                });
            }
            ExprKind::New { ty, args, body } => {
                self.line(&format!("new {at}"));
                self.nested(|d| {
                    d.ty(*ty);
                    d.exprs("args", args);
                    if let Some(body) = body {
                        d.group("body", |d| d.members(body));
                    }
                });
            }
            ExprKind::NewArray {
                element,
                len,
                extra_dims,
            } => {
                self.line(&format!("new-array {at} extra-dims {extra_dims}"));
                self.nested(|d| {
                    d.ty(*element);
                    d.expr(*len);
                });
            }
            ExprKind::Array(elements) => {
                self.line(&format!("array {at}"));
                self.nested(|d| {
                    for &e in elements {
                        d.expr(e);
                    }
                });
            }
            ExprKind::Struct {
                name,
                type_args,
                fields,
            } => {
                self.line(&format!("struct-literal {at} {}", Self::qualified(name)));
                self.nested(|d| {
                    d.type_args(type_args);
                    for (field, value) in fields {
                        d.group(&format!("field {}", Self::ident(field)), |d| d.expr(*value));
                    }
                });
            }
            ExprKind::Switch(switch) => {
                self.line(&format!("switch {at}"));
                self.nested(|d| d.switch(switch));
            }
            ExprKind::Lambda { params, body } => {
                self.line(&format!("lambda {at}"));
                self.nested(|d| {
                    for param in params {
                        d.line(&format!(
                            "lambda-param {} {}",
                            span(param.span),
                            Self::ident(&param.name)
                        ));
                        if let Some(ty) = param.ty {
                            d.nested(|d| d.ty(ty));
                        }
                    }
                    match body {
                        LambdaBody::Expr(e) => d.group("body expr", |d| d.expr(*e)),
                        LambdaBody::Block(b) => d.group("body block", |d| d.block(b)),
                    }
                });
            }
            ExprKind::Error => self.line(&format!("expr-error {at}")),
        }
    }

    fn ty(&mut self, id: TypeId) {
        let ty = &self.ast[id];
        let at = span(ty.span);
        match &ty.kind {
            TypeKind::Primitive(p) => self.line(&format!("type {at} {}", p.as_str())),
            TypeKind::Named { name, args } => {
                let shape = if args.is_some() { "generic" } else { "plain" };
                self.line(&format!(
                    "type-named {at} {shape} {}",
                    Self::qualified(name)
                ));
                if let Some(args) = args {
                    self.nested(|d| {
                        for &arg in args {
                            d.ty(arg);
                        }
                    });
                }
            }
            TypeKind::Nullable(inner) => {
                self.line(&format!("type-nullable {at}"));
                self.nested(|d| d.ty(*inner));
            }
            TypeKind::Array(inner) => {
                self.line(&format!("type-array {at}"));
                self.nested(|d| d.ty(*inner));
            }
            TypeKind::Error => self.line(&format!("type-error {at}")),
        }
    }
}
