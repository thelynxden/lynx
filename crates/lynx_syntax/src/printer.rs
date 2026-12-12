//! Turns a syntax tree back into Lynx source in the house style (braces on their own lines,
//! four-space indentation).
//!
//! [`PrintMode::Source`] adds only the parentheses needed to keep the meaning.
//! [`PrintMode::Parenthesized`] wraps every compound subexpression, which shows exactly how
//! the parser grouped an expression; `lynxc parse --dump-ast` and the snapshot tests use it.
//! Doc comments are not printed yet.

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
    };
    printer.module(module);
    printer.out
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
}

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
    }

    // ===== module ================================================================

    fn module(&mut self, module: &Module) {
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

    // ===== declarations ==========================================================

    /// Annotations on their own lines, then `prefix` and the modifier keywords.
    fn modifiers(&mut self, modifiers: &Modifiers, prefix: &str) {
        for annotation in &modifiers.annotations {
            self.annotation(annotation);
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
                self.newline();
                self.push("{");
                self.indent += 1;
                for (index, constant) in e.constants.iter().enumerate() {
                    self.newline();
                    self.push(&constant.name);
                    if index + 1 < e.constants.len() {
                        self.push(",");
                    }
                }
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
                for element in &a.elements {
                    self.newline();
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
                self.indent -= 1;
                self.newline();
                self.push("}");
            }
            Decl::Variable(v) => self.var_decl(v, prefix, true),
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
        self.newline();
        self.members(&decl.members);
    }

    fn type_list(&mut self, types: &[TypeId]) {
        for (index, ty) in types.iter().enumerate() {
            if index > 0 {
                self.push(", ");
            }
            self.ty(*ty);
        }
    }

    fn members(&mut self, members: &[Member]) {
        self.push("{");
        self.indent += 1;
        for (index, member) in members.iter().enumerate() {
            if index > 0 {
                self.push("\n");
            }
            self.newline();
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

    // ===== statements ============================================================

    fn block(&mut self, block: &Block) {
        self.push("{");
        self.indent += 1;
        for &stmt in &block.stmts {
            self.newline();
            self.stmt(stmt);
        }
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
            self.newline();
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
            StmtKind::Switch(switch) => self.switch(switch),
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

    fn switch(&mut self, switch: &Switch) {
        self.push("switch (");
        self.expr(switch.scrutinee, LAMBDA);
        self.push(")");
        self.newline();
        self.push("{");
        self.indent += 1;
        for arm in &switch.arms {
            self.newline();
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
        self.indent -= 1;
        self.newline();
        self.push("}");
    }

    // ===== expressions ===========================================================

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
            PrintMode::Source => self.precedence(id) < context,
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
        match &self.ast[id].kind {
            ExprKind::Literal(literal) => self.literal(literal),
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
                self.push(" ");
                self.push(op.as_str());
                self.push(" ");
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
                self.push(if *null_safe { "?." } else { "." });
                self.push(&name.name);
                self.type_args(type_args);
            }
            ExprKind::Call { callee, args } => {
                self.expr(*callee, POSTFIX);
                self.push("(");
                self.expr_list(args);
                self.push(")");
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
                self.push("(");
                self.expr_list(args);
                self.push(")");
                if let Some(members) = body {
                    self.newline();
                    self.members(members);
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
            ExprKind::Switch(switch) => self.switch(switch),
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

    // ===== types =================================================================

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
