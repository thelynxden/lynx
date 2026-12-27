//! Completion: first what kind of place the cursor is in, from the tokens before it, then
//! what is in scope there, then which of it was probably meant.

use std::collections::HashMap;

use lynx_diagnostics::{FileId, Span};
use lynx_sema::types::{Ty, TyKind, Types};
use lynx_sema::{Access, BuiltinMethod, Checked, DefId, DefKind, FnKind};
use lynx_syntax::ast::{
    ArmBody, Block, Decl, Export, ExprKind, ForInit, Function, Ident, ImportKind, Item, LambdaBody,
    Member, Modifier, Param, Pattern, PrimitiveType, StmtKind, Switch,
};
use lynx_syntax::{Keyword as K, Keyword, Token, TokenKind};

use crate::analysis::{Analysis, Completion, CompletionKind as Kind};
use crate::features::word_start;

/// What can be written at the cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// A new name, text, or a number: nothing to offer.
    Nothing,
    /// The start of a declaration at the top of a file.
    TopLevel,
    /// The start of a member in a class, struct, or interface.
    Member,
    /// The start of a statement.
    Statement,
    Expression,
    /// After a value: `is` and `as`.
    AfterValue,
    /// A type.
    Type,
    /// The type of a parameter or loop variable, which can be `final`.
    Parameter,
    /// After `new`.
    New,
    /// The type in a `catch`.
    Caught,
    /// After `extends` of a class, and after `implements` or an interface's `extends`.
    Superclass,
    Superinterface,
    /// After a class's name: `extends` and `implements`.
    Header,
    /// The start of a `switch` arm.
    Arm,
    /// After `case`.
    Pattern,
    /// After a type parameter's name: `extends`.
    Bound,
    /// After an import's names: `from`.
    From,
    /// After an annotation's element: `default`.
    Default,
}

impl Place {
    /// Whether an import of a declaration of this kind helps here.
    pub fn takes(self, kind: Kind, name: &str) -> bool {
        let is_type = matches!(
            kind,
            Kind::Class | Kind::Struct | Kind::Interface | Kind::Enum
        );
        match self {
            Place::Statement | Place::Expression => true,
            Place::TopLevel | Place::Member | Place::Type | Place::Parameter => is_type,
            Place::New => is_type && kind != Kind::Enum,
            Place::Caught => kind == Kind::Class && name.ends_with("Exception"),
            Place::Superclass => kind == Kind::Class,
            Place::Superinterface => kind == Kind::Interface,
            _ => false,
        }
    }
}

/// What an open bracket before the cursor belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Open {
    /// The body of a class, struct, interface, or annotation.
    Type,
    Enum,
    Block {
        is_loop: bool,
    },
    Switch,
    /// A struct literal.
    Literal,
    Names,
    /// The parameters of a declaration.
    Params,
    Catch,
    Paren,
    Bracket,
}

/// A name in scope: its declaration, and how near it is (0 is a local).
struct Named {
    label: String,
    kind: Kind,
    /// `None` for a namespace.
    span: Option<Span>,
    rank: u8,
    detail: Option<String>,
}

const PRIMITIVES: [K; 14] = [
    K::Boolean,
    K::Byte,
    K::Character,
    K::Double,
    K::Float,
    K::Integer,
    K::Isize,
    K::Long,
    K::Short,
    K::String,
    K::Ubyte,
    K::Uinteger,
    K::Ulong,
    K::Usize,
];

struct Completer<'a> {
    a: &'a Analysis,
    checked: &'a Checked,
    /// The checker's types, and the ones made here by filling in type arguments.
    types: Types,
    params: HashMap<Span, Vec<String>>,
    offset: u32,
    /// The tokens before the word at the cursor.
    tokens: Vec<Token>,
    /// The types whose code this is, innermost first, and whether it is `static` there.
    enclosing: Vec<(DefId, bool)>,
    out: Vec<Completion>,
    seen: HashMap<String, usize>,
}

impl Analysis {
    /// What fits at `offset`, and the kind of place it is.
    pub fn complete(&self, offset: u32) -> (Vec<Completion>, Place) {
        let text = self.text();
        let end = (offset as usize).min(text.len());
        let word = word_start(&text[..end]);
        if self.in_literal(end as u32) || text[word..].starts_with(|c: char| c.is_ascii_digit()) {
            return (Vec::new(), Place::Nothing);
        }
        let mut tokens = lynx_syntax::lex(self.file, &text[..word]).tokens;
        tokens.retain(|t| t.kind != TokenKind::Eof);
        let nothing = Checked::default();
        let checked = self.checked.as_ref().unwrap_or(&nothing);
        let mut completer = Completer {
            a: self,
            checked,
            types: checked.types.clone(),
            params: self.param_names(),
            offset: end as u32,
            tokens,
            enclosing: self.enclosing_types(checked, end as u32),
            out: Vec::new(),
            seen: HashMap::new(),
        };
        let place = completer.run();
        (completer.out, place)
    }

    /// Whether `offset` is inside a string or character literal.
    fn in_literal(&self, offset: u32) -> bool {
        let text = self.text();
        lynx_syntax::lex(self.file, text).tokens.iter().any(|t| {
            let quote = match t.kind {
                TokenKind::Str(_) => '"',
                TokenKind::Char(_) => '\'',
                _ => return false,
            };
            let written = &text[t.span.start as usize..t.span.end as usize];
            let closed = written.len() > 1 && written.ends_with(quote);
            t.span.start < offset && (offset < t.span.end || !closed && offset == t.span.end)
        })
    }

    /// The types around `offset`, innermost first, with whether the code there is `static`.
    fn enclosing_types(&self, checked: &Checked, offset: u32) -> Vec<(DefId, bool)> {
        let is_static = |members: &[Member]| {
            members
                .iter()
                .find(|m| self.here(m.span(), offset))
                .is_some_and(|m| match m {
                    Member::Field(f) => f.modifiers.has(Modifier::Static),
                    Member::Method(m) => m.modifiers.has(Modifier::Static),
                    Member::Constructor(_) => false,
                })
        };
        // Anonymous classes, the smallest first.
        let mut anonymous: Vec<(u32, DefId, bool)> = checked
            .closures
            .iter()
            .filter_map(|(&id, &def)| {
                let expr = &self.module.ast[id];
                match &expr.kind {
                    ExprKind::New {
                        body: Some(members),
                        ..
                    } if members.iter().any(|m| self.here(m.span(), offset)) => {
                        Some((expr.span.end - expr.span.start, def, is_static(members)))
                    }
                    _ => None,
                }
            })
            .collect();
        anonymous.sort_by_key(|&(size, ..)| size);
        let mut out: Vec<(DefId, bool)> = anonymous.into_iter().map(|(_, d, s)| (d, s)).collect();
        for item in &self.module.items {
            if let Item::Decl {
                decl: Decl::Class(d) | Decl::Struct(d) | Decl::Interface(d),
                ..
            } = item
                && self.here(d.span, offset)
                && let Some(def) = checked.defs.iter().position(|x| x.span == d.name.span)
            {
                out.push((DefId(def as u32), is_static(&d.members)));
            }
        }
        out
    }

    /// Everything the module in `file` declares at its top level.
    fn declared_in(&self, file: FileId) -> Vec<(String, Kind, Span, bool)> {
        let Some(unit) = self.module.units.iter().find(|u| u.file == file) else {
            return Vec::new();
        };
        self.module.items[unit.items.clone()]
            .iter()
            .filter_map(|item| match item {
                Item::Decl { export, decl } => {
                    let (name, kind, _) = crate::features::declared(decl);
                    let span = crate::features::decl_name_span(decl);
                    // Annotations are only used after `@`.
                    (!matches!(decl, Decl::Annotation(_))).then(|| {
                        (
                            name.to_string(),
                            kind,
                            span,
                            matches!(export, Export::Default),
                        )
                    })
                }
                Item::ReExport { .. } => None,
            })
            .collect()
    }

    /// The names that code at `offset` can use of those declared inside functions, the
    /// nearest first.
    fn locals_at(&self, offset: u32) -> Vec<Ident> {
        let text = self.text();
        let mut found: Vec<(u32, u32, Ident)> = Vec::new();
        let mut bind = |name: &Ident, from: u32, to: u32| {
            if name.span.file != self.file || offset < from {
                return;
            }
            // Code that is still being typed can end before the cursor.
            let open = !text[..to as usize].ends_with(['}', ';']);
            let inside = offset < to
                || open && offset >= to && text[to as usize..offset as usize].trim().is_empty();
            if inside {
                found.push((from, name.span.start, name.clone()));
            }
        };
        let ast = &self.module.ast;
        let block = |b: &Block, bind: &mut dyn FnMut(&Ident, u32, u32)| {
            for &stmt in &b.stmts {
                if let StmtKind::Var(v) = &ast[stmt].kind {
                    bind(&v.name, v.span.end, b.span.end);
                }
            }
        };
        let params = |params: &[Param], span: Span, bind: &mut dyn FnMut(&Ident, u32, u32)| {
            for p in params {
                bind(&p.name, p.span.end, span.end);
            }
        };
        let arms = |switch: &Switch, bind: &mut dyn FnMut(&Ident, u32, u32)| {
            for arm in &switch.arms {
                for pattern in &arm.patterns {
                    if let Pattern::Type { binding, .. } = pattern {
                        bind(binding, binding.span.end, arm.span.end);
                    }
                }
                if let ArmBody::Block(b) = &arm.body {
                    block(b, bind);
                }
            }
        };
        let function = |f: &Function, bind: &mut dyn FnMut(&Ident, u32, u32)| {
            params(&f.params, f.span, bind);
            if let Some(body) = &f.body {
                block(body, bind);
            }
        };
        let members = |members: &[Member], bind: &mut dyn FnMut(&Ident, u32, u32)| {
            for member in members {
                match member {
                    Member::Method(m) => function(m, bind),
                    Member::Constructor(c) => {
                        params(&c.params, c.span, bind);
                        block(&c.body, bind);
                    }
                    Member::Field(_) => {}
                }
            }
        };
        for stmt in ast.stmts.iter().filter(|s| s.span.file == self.file) {
            match &stmt.kind {
                StmtKind::Block(b) => block(b, &mut bind),
                StmtKind::For {
                    init: ForInit::Var(v),
                    ..
                } => bind(&v.name, v.span.end, stmt.span.end),
                StmtKind::ForEach { name, body, .. } => {
                    bind(name, ast[*body].span.start, ast[*body].span.end)
                }
                StmtKind::Switch(s) => arms(s, &mut bind),
                StmtKind::Try(t) => {
                    for v in &t.resources {
                        bind(&v.name, v.span.end, t.body.span.end);
                    }
                    block(&t.body, &mut bind);
                    for c in &t.catches {
                        bind(&c.name, c.body.span.start, c.body.span.end);
                        block(&c.body, &mut bind);
                    }
                    if let Some(b) = &t.finally {
                        block(b, &mut bind);
                    }
                }
                _ => {}
            }
        }
        for expr in ast.exprs.iter().filter(|e| e.span.file == self.file) {
            match &expr.kind {
                ExprKind::Lambda { params, body } => {
                    for p in params {
                        bind(&p.name, p.name.span.end, expr.span.end);
                    }
                    if let LambdaBody::Block(b) = body {
                        block(b, &mut bind);
                    }
                }
                ExprKind::Switch(s) => arms(s, &mut bind),
                ExprKind::New { body: Some(m), .. } => members(m, &mut bind),
                // `if (x is Circle c)`: in the statement around it.
                ExprKind::Is {
                    binding: Some(name),
                    ..
                } => {
                    let around = ast
                        .stmts
                        .iter()
                        .map(|s| s.span)
                        .filter(|s| self.here(*s, expr.span.start) && s.end >= expr.span.end)
                        .min_by_key(|s| s.end - s.start);
                    if let Some(around) = around {
                        bind(name, expr.span.end, around.end);
                    }
                }
                _ => {}
            }
        }
        for item in &self.module.items {
            match item {
                Item::Decl {
                    decl: Decl::Function(f),
                    ..
                } => function(f, &mut bind),
                Item::Decl {
                    decl: Decl::Class(d) | Decl::Struct(d) | Decl::Interface(d),
                    ..
                } => members(&d.members, &mut bind),
                _ => {}
            }
        }
        found.sort_by_key(|&(from, at, _)| std::cmp::Reverse((from, at)));
        found.into_iter().map(|(.., name)| name).collect()
    }
}

impl Completer<'_> {
    fn run(&mut self) -> Place {
        if matches!(self.last(0), Some(TokenKind::Dot | TokenKind::QuestionDot)) {
            self.after_dot();
            return Place::Nothing;
        }
        let place = self.place(&self.tokens);
        let names = self.names_in_scope();
        let expected = self.expected();
        match place {
            Place::Nothing => {}
            // Not a reserved word.
            Place::From => self.add(Completion {
                label: "from".to_string(),
                kind: Kind::Keyword,
                rank: 8,
                ..Completion::default()
            }),
            Place::Default => self.keywords(&[K::Default]),
            Place::Bound => self.keywords(&[K::Extends]),
            Place::Arm => self.keywords(&[K::Case, K::Default]),
            Place::Pattern => self.patterns(&names),
            Place::Header => {
                let interface = self.header().contains(&TokenKind::Keyword(K::Interface));
                self.keywords(if interface {
                    &[K::Extends]
                } else {
                    &[K::Extends, K::Implements]
                });
            }
            Place::AfterValue => self.keywords(&[K::Is, K::As]),
            Place::Statement | Place::Expression => {
                if let Some(expected) = expected {
                    self.constants_of(expected, &names);
                }
                self.values();
                for name in &names {
                    self.add_name(name);
                }
                self.intrinsics();
                self.value_keywords(place);
            }
            _ => {
                for name in &names {
                    if name.kind == Kind::Module || self.suits(place, name) {
                        self.add_name(name);
                    }
                }
                self.type_keywords(place);
            }
        }
        if let Some(expected) = expected {
            let mut out = std::mem::take(&mut self.out);
            for item in &mut out {
                item.fits = item.ty.is_some_and(|ty| self.fits(ty, expected));
                // Constructing one of these is what was asked for.
                if place == Place::New
                    && let Some(span) = names
                        .iter()
                        .find(|n| n.label == item.label)
                        .and_then(|n| n.span)
                    && let Some(def) = self.checked.defs.iter().find(|d| d.span == span)
                {
                    item.fits = self.fits(def.ty, expected);
                }
            }
            self.out = out;
        }
        if place == Place::New {
            let constructors: HashMap<String, bool> = names
                .iter()
                .filter_map(|n| {
                    let def = self.checked.defs.iter().find(|d| Some(d.span) == n.span)?;
                    let takes = def
                        .constructors
                        .iter()
                        .any(|c| !self.checked.functions[c.0 as usize].params.is_empty());
                    (def.kind == DefKind::Class && def.type_params.is_empty())
                        .then(|| (n.label.clone(), takes))
                })
                .collect();
            for item in &mut self.out {
                item.call = constructors.get(&item.label).copied();
            }
        }
        place
    }

    /// The kind of the `n`th token before the word, counted from 0.
    fn last(&self, n: usize) -> Option<TokenKind> {
        let index = self.tokens.len().checked_sub(n + 1)?;
        Some(self.tokens[index].kind)
    }

    fn slice(&self, token: &Token) -> &str {
        &self.a.text()[token.span.start as usize..token.span.end as usize]
    }

    // Where the cursor is.

    /// The brackets that are open after `tokens`, outermost first.
    fn open(&self, tokens: &[Token]) -> Vec<Open> {
        let mut stack: Vec<(Open, usize)> = Vec::new();
        // The opening bracket of each closing one.
        let mut opened: HashMap<usize, usize> = HashMap::new();
        for (i, token) in tokens.iter().enumerate() {
            match token.kind {
                TokenKind::LBrace => {
                    let kind = self.brace(tokens, i, &opened);
                    stack.push((kind, i));
                }
                TokenKind::LBracket => stack.push((Open::Bracket, i)),
                TokenKind::LParen => {
                    let kind = self.paren(tokens, i, stack.last().map(|s| s.0));
                    stack.push((kind, i));
                }
                TokenKind::RBrace | TokenKind::RParen | TokenKind::RBracket => {
                    if let Some((_, at)) = stack.pop() {
                        opened.insert(i, at);
                    }
                }
                _ => {}
            }
        }
        stack.into_iter().map(|(kind, _)| kind).collect()
    }

    fn brace(&self, tokens: &[Token], at: usize, opened: &HashMap<usize, usize>) -> Open {
        let Some(previous) = at.checked_sub(1).map(|i| tokens[i].kind) else {
            return Open::Block { is_loop: false };
        };
        for token in statement(&tokens[..at]) {
            match token.kind {
                TokenKind::Keyword(K::Class | K::Interface | K::Struct | K::Annotation) => {
                    return Open::Type;
                }
                TokenKind::Keyword(K::Enum) => return Open::Enum,
                _ => {}
            }
        }
        match previous {
            TokenKind::RParen => {
                let before = opened.get(&(at - 1)).and_then(|&open| open.checked_sub(1));
                match before.map(|i| tokens[i].kind) {
                    Some(TokenKind::Keyword(K::Switch)) => Open::Switch,
                    Some(TokenKind::Keyword(K::While | K::For)) => Open::Block { is_loop: true },
                    Some(TokenKind::Ident | TokenKind::Gt)
                        if before.is_some_and(|i| self.after_new(&tokens[..=i])) =>
                    {
                        Open::Type
                    }
                    _ => Open::Block { is_loop: false },
                }
            }
            TokenKind::Keyword(K::Do) => Open::Block { is_loop: true },
            TokenKind::Keyword(K::Import | K::Export) => Open::Names,
            TokenKind::Ident | TokenKind::Gt => Open::Literal,
            _ => Open::Block { is_loop: false },
        }
    }

    fn paren(&self, tokens: &[Token], at: usize, around: Option<Open>) -> Open {
        match at.checked_sub(1).map(|i| tokens[i].kind) {
            Some(TokenKind::Keyword(K::Catch)) => Open::Catch,
            Some(TokenKind::Ident | TokenKind::Gt)
                if matches!(around, None | Some(Open::Type))
                    && !statement(&tokens[..at]).iter().any(|t| {
                        matches!(t.kind, TokenKind::Eq | TokenKind::At)
                            && !self.annotated(&tokens[..at], t)
                    }) =>
            {
                Open::Params
            }
            _ => Open::Paren,
        }
    }

    /// Whether the `@` at `token` is of an annotation that ended before the last name, so
    /// that a `(` now starts parameters.
    fn annotated(&self, tokens: &[Token], token: &Token) -> bool {
        let after = tokens
            .iter()
            .filter(|t| t.span.start > token.span.start)
            .count();
        token.kind == TokenKind::At && after > 1
    }

    /// Whether `tokens` end in `new Name` or `new Name<...>`.
    fn after_new(&self, tokens: &[Token]) -> bool {
        let mut rest = tokens;
        while let Some((last, before)) = rest.split_last() {
            match last.kind {
                TokenKind::Keyword(K::New) => return true,
                kind if in_type(kind) => rest = before,
                _ => return false,
            }
        }
        false
    }

    /// The tokens of the unfinished statement or declaration before the word.
    fn header(&self) -> Vec<TokenKind> {
        statement(&self.tokens).iter().map(|t| t.kind).collect()
    }

    fn place(&self, tokens: &[Token]) -> Place {
        let around = self.open(tokens);
        let around_here = around.last().copied();
        let Some((last, before)) = tokens.split_last() else {
            return Place::TopLevel;
        };
        match last.kind {
            TokenKind::Keyword(K::New) => return Place::New,
            TokenKind::Keyword(K::Is | K::As) => return Place::Type,
            TokenKind::Keyword(
                K::Class | K::Interface | K::Struct | K::Enum | K::Annotation | K::Var,
            ) => return Place::Nothing,
            TokenKind::Keyword(K::Import) => return Place::Nothing,
            // `import { A }`, and `import * as a`
            TokenKind::RBrace
                if matches!(
                    before_group(before),
                    Some(TokenKind::Keyword(K::Import | K::Export))
                ) =>
            {
                return Place::From;
            }
            _ => {}
        }
        if let [first, rest @ ..] = statement(tokens)
            && first.kind == TokenKind::Keyword(K::Import)
        {
            return match rest.last().map(|t| t.kind) {
                Some(TokenKind::Ident) => Place::From,
                _ => Place::Nothing,
            };
        }
        match around_here {
            Some(Open::Enum | Open::Names) => return Place::Nothing,
            Some(Open::Catch) => {
                return match last.kind {
                    TokenKind::LParen | TokenKind::Pipe | TokenKind::Keyword(K::Final) => {
                        Place::Caught
                    }
                    _ => Place::Nothing,
                };
            }
            Some(Open::Switch) => {
                for token in tokens.iter().rev() {
                    match token.kind {
                        TokenKind::Keyword(K::Case) => {
                            return match last.kind {
                                TokenKind::Keyword(K::Case) | TokenKind::Comma => Place::Pattern,
                                _ => Place::Nothing,
                            };
                        }
                        TokenKind::Semi | TokenKind::LBrace | TokenKind::RBrace => break,
                        TokenKind::Arrow => break,
                        _ => {}
                    }
                }
                if matches!(
                    last.kind,
                    TokenKind::Semi | TokenKind::LBrace | TokenKind::RBrace
                ) {
                    return Place::Arm;
                }
            }
            _ => {}
        }
        // `class Name extends A implements B, C`.
        let statement = statement(tokens);
        let declares = matches!(around_here, None | Some(Open::Type));
        // `class Name<A, B`, and `void name<A`: new names, which can have bounds.
        if declares
            && !statement
                .iter()
                .any(|t| matches!(t.kind, TokenKind::Eq | TokenKind::LParen))
            && let Some(open) = self.type_params(statement)
        {
            return match last.kind {
                TokenKind::Lt | TokenKind::Comma if open => Place::Nothing,
                TokenKind::Ident
                    if matches!(
                        before.last().map(|t| t.kind),
                        Some(TokenKind::Lt | TokenKind::Comma)
                    ) =>
                {
                    Place::Bound
                }
                _ => Place::Type,
            };
        }
        if declares
            && let Some(kind) = statement.iter().find_map(|t| match t.kind {
                TokenKind::Keyword(k @ (K::Class | K::Interface | K::Struct)) => Some(k),
                _ => None,
            })
        {
            let clause = statement.iter().rev().find_map(|t| match t.kind {
                TokenKind::Keyword(k @ (K::Extends | K::Implements)) => Some(k),
                _ => None,
            });
            let in_args = self.in_type_args(tokens);
            return match (clause, last.kind) {
                (Some(_), _) if in_args => Place::Type,
                (Some(K::Extends), TokenKind::Keyword(K::Extends) | TokenKind::Comma) => {
                    if kind == K::Interface {
                        Place::Superinterface
                    } else {
                        Place::Superclass
                    }
                }
                (Some(_), TokenKind::Keyword(K::Implements) | TokenKind::Comma) => {
                    Place::Superinterface
                }
                (_, TokenKind::Ident | TokenKind::Gt) => Place::Header,
                _ => Place::Nothing,
            };
        }
        if last.kind == TokenKind::Keyword(K::Extends) || self.in_type_args(tokens) {
            return Place::Type;
        }
        // Annotations come before what they are on.
        let annotated = {
            let mut rest = tokens;
            if last.kind == TokenKind::RParen {
                let mut depth = 0;
                while let Some((t, more)) = rest.split_last() {
                    depth += match t.kind {
                        TokenKind::RParen => 1,
                        TokenKind::LParen => -1,
                        _ => 0,
                    };
                    rest = more;
                    if depth == 0 {
                        break;
                    }
                }
            }
            while let [more @ .., dot, name] = rest
                && dot.kind == TokenKind::Dot
                && name.kind == TokenKind::Ident
            {
                rest = more;
            }
            matches!(rest, [.., at, name]
                if at.kind == TokenKind::At && name.kind == TokenKind::Ident)
        };
        if around_here == Some(Open::Params) {
            return match last.kind {
                TokenKind::LParen | TokenKind::Comma | TokenKind::Keyword(K::Final) => {
                    Place::Parameter
                }
                _ if annotated => Place::Parameter,
                _ => Place::Nothing,
            };
        }
        if !annotated && self.is_type(tokens) {
            return Place::Nothing;
        }
        let starts = annotated
            || matches!(
                last.kind,
                TokenKind::Semi | TokenKind::LBrace | TokenKind::RBrace
            );
        if declares {
            if around_here == Some(Open::Type)
                && last.kind == TokenKind::RParen
                && self.in_annotation(tokens)
            {
                return Place::Default;
            }
            let modifier = matches!(
                last.kind,
                TokenKind::Keyword(
                    K::Public
                        | K::Protected
                        | K::Private
                        | K::Static
                        | K::Final
                        | K::Abstract
                        | K::Async
                        | K::Native
                        | K::Export
                        | K::Default
                )
            );
            if starts || modifier {
                return if around_here.is_none() {
                    Place::TopLevel
                } else {
                    Place::Member
                };
            }
            if !statement.iter().any(|t| t.kind == TokenKind::Eq) {
                return Place::Nothing;
            }
        }
        if matches!(around_here, Some(Open::Block { .. })) {
            let closes_condition = last.kind == TokenKind::RParen
                && matches!(
                    before_group(before),
                    Some(TokenKind::Keyword(K::If | K::While | K::For))
                );
            if starts
                || closes_condition
                || matches!(last.kind, TokenKind::Keyword(K::Else | K::Do))
            {
                return Place::Statement;
            }
        }
        match last.kind {
            TokenKind::Keyword(K::Final) => Place::Type,
            TokenKind::Ident
            | TokenKind::RParen
            | TokenKind::RBracket
            | TokenKind::RBrace
            | TokenKind::BangBang
            | TokenKind::PlusPlus
            | TokenKind::MinusMinus
            | TokenKind::Int { .. }
            | TokenKind::Float { .. }
            | TokenKind::Char(_)
            | TokenKind::Str(_)
            | TokenKind::Keyword(K::This | K::True | K::False | K::Null) => Place::AfterValue,
            TokenKind::LParen
                if matches!(
                    before.last().map(|t| t.kind),
                    Some(TokenKind::Keyword(K::For | K::Try))
                ) =>
            {
                Place::Parameter
            }
            TokenKind::Keyword(K::Break | K::Continue | K::Super) => Place::Nothing,
            _ => Place::Expression,
        }
    }

    /// Whether a declaration's `<...>` of type parameters is open at the end of `statement`,
    /// and if so, whether the cursor is outside the type arguments of a bound.
    fn type_params(&self, statement: &[Token]) -> Option<bool> {
        let mut open = Vec::new();
        for (i, token) in statement.iter().enumerate() {
            match token.kind {
                TokenKind::Lt => open.push(i),
                TokenKind::Gt => {
                    open.pop();
                }
                _ => {}
            }
        }
        let &first = open.first()?;
        let name = first.checked_sub(1)?;
        // A name after a type or `class` is declared here; `List<` alone is a type.
        let declared = statement[name].kind == TokenKind::Ident
            && name.checked_sub(1).is_some_and(|i| {
                matches!(
                    statement[i].kind,
                    TokenKind::Keyword(K::Class | K::Interface | K::Struct)
                ) || self.is_type(&statement[..name])
            });
        declared.then_some(open.len() == 1)
    }

    /// Whether the body around the end of `tokens` is an annotation's.
    fn in_annotation(&self, tokens: &[Token]) -> bool {
        let mut depth = 0;
        let open = tokens.iter().rposition(|t| {
            match t.kind {
                TokenKind::RBrace => depth += 1,
                TokenKind::LBrace if depth == 0 => return true,
                TokenKind::LBrace => depth -= 1,
                _ => {}
            }
            false
        });
        open.is_some_and(|open| {
            statement(&tokens[..open])
                .iter()
                .any(|t| t.kind == TokenKind::Keyword(K::Annotation))
        })
    }

    /// Whether `tokens` end inside the `<...>` of a type or a generic call.
    fn in_type_args(&self, tokens: &[Token]) -> bool {
        if !matches!(
            tokens.last().map(|t| t.kind),
            Some(TokenKind::Lt | TokenKind::Comma)
        ) {
            return false;
        }
        let mut depth = 0;
        for (i, token) in tokens.iter().enumerate().rev() {
            match token.kind {
                TokenKind::Gt => depth += 1,
                TokenKind::Lt if depth == 0 => {
                    // `List<`, not `a < b`.
                    return i > 0
                        && tokens[i - 1].kind == TokenKind::Ident
                        && tokens[i - 1].is_joined_to(token)
                        && !self.is_variable(self.slice(&tokens[i - 1]));
                }
                TokenKind::Lt => depth -= 1,
                kind if in_type(kind) => {}
                _ => return false,
            }
        }
        false
    }

    fn is_variable(&self, name: &str) -> bool {
        self.a
            .locals_at(self.offset)
            .iter()
            .any(|local| local.name == name)
            || self.a.module.items.iter().any(|item| {
                matches!(item, Item::Decl { decl: Decl::Variable(v), .. }
                    if v.name.name == name && v.name.span.file == self.a.file)
            })
    }

    /// Whether `tokens` end in a type, so that a name follows.
    fn is_type(&self, tokens: &[Token]) -> bool {
        let Some((last, before)) = tokens.split_last() else {
            return false;
        };
        match last.kind {
            TokenKind::Keyword(k) => k == K::Void || k == K::Ushort || PRIMITIVES.contains(&k),
            TokenKind::Ident => {
                let name = self.slice(last);
                // `value.Name` is a member unless `value` is a namespace.
                if let [.., space, dot] = before
                    && matches!(dot.kind, TokenKind::Dot | TokenKind::QuestionDot)
                {
                    return dot.kind == TokenKind::Dot
                        && space.kind == TokenKind::Ident
                        && self.namespace(self.slice(space)).is_some();
                }
                if self.is_variable(name) {
                    return false;
                }
                name.starts_with(|c: char| c.is_ascii_uppercase())
            }
            TokenKind::Question => {
                last.span.start == before.last().map_or(0, |t| t.span.end) && self.is_type(before)
            }
            TokenKind::RBracket => match before.split_last() {
                Some((open, rest)) if open.kind == TokenKind::LBracket => self.is_type(rest),
                _ => false,
            },
            TokenKind::Gt => {
                let mut depth = 1;
                for (i, token) in before.iter().enumerate().rev() {
                    match token.kind {
                        TokenKind::Gt => depth += 1,
                        TokenKind::Lt => depth -= 1,
                        kind if in_type(kind) => {}
                        _ => return false,
                    }
                    if depth == 0 {
                        return self.is_type(&before[..i]);
                    }
                }
                false
            }
            _ => false,
        }
    }

    // Names.

    /// The module a namespace import names.
    fn namespace(&self, name: &str) -> Option<FileId> {
        let import = self
            .a
            .own_unit()?
            .imports
            .iter()
            .find(|i| matches!(&i.kind, ImportKind::Namespace(n) if n.name == name))?;
        self.a.link(&import.source)
    }

    /// What the file declares and imports, and what every program sees: everything in
    /// scope but the locals and the members of the types around.
    fn names_in_scope(&self) -> Vec<Named> {
        let mut out = Vec::new();
        let mut add = |label: String, kind, span, rank, detail| {
            out.push(Named {
                label,
                kind,
                span,
                rank,
                detail,
            })
        };
        // Type parameters of the declarations around.
        for param in &self.checked.type_params {
            let owner = self.a.module.items.iter().any(|item| {
                let Item::Decl { decl, .. } = item else {
                    return false;
                };
                let inside = |span: Span| self.a.here(span, self.offset);
                match decl {
                    Decl::Function(f) => {
                        inside(f.span) && f.type_params.iter().any(|p| p.name.span == param.span)
                    }
                    Decl::Class(d) | Decl::Struct(d) | Decl::Interface(d) => {
                        inside(d.span)
                            && (d.type_params.iter().any(|p| p.name.span == param.span)
                                || d.members.iter().any(|m| match m {
                                    Member::Method(m) => {
                                        inside(m.span)
                                            && m.type_params
                                                .iter()
                                                .any(|p| p.name.span == param.span)
                                    }
                                    _ => false,
                                }))
                    }
                    _ => false,
                }
            });
            if owner {
                let detail = Some("type parameter".to_string());
                add(param.name.clone(), Kind::TypeParameter, None, 1, detail);
            }
        }
        // This file, and what annotation processors added to it.
        let module = &self.a.module;
        let mut files = vec![self.a.file];
        files.extend(
            module
                .generated
                .iter()
                .filter(|(_, g)| g.module == self.a.file)
                .map(|(&file, _)| file),
        );
        for file in files {
            for (name, kind, span, _) in self.a.declared_in(file) {
                add(name, kind, Some(span), 2, None);
            }
        }
        for import in self.a.own_unit().map_or(&[][..], |u| &u.imports) {
            let target = self.a.link(&import.source);
            match &import.kind {
                ImportKind::SideEffect => {}
                ImportKind::Namespace(name) => {
                    let detail = Some(format!("module \"{}\"", import.source.value));
                    add(name.name.clone(), Kind::Module, None, 3, detail);
                }
                ImportKind::Default(name) => {
                    let found = target.and_then(|file| {
                        self.a
                            .declared_in(file)
                            .into_iter()
                            .find(|(.., default)| *default)
                    });
                    let (kind, span) = found.map_or((Kind::Class, None), |f| (f.1, Some(f.2)));
                    add(name.name.clone(), kind, span, 3, None);
                }
                ImportKind::Named(specs) => {
                    let theirs = target.map(|file| self.a.exports_of(file, 0));
                    for spec in specs {
                        let name = spec.alias.as_ref().unwrap_or(&spec.name);
                        // Every overload has the name.
                        let mut found = theirs
                            .iter()
                            .flatten()
                            .filter(|(n, ..)| *n == spec.name.name)
                            .peekable();
                        if found.peek().is_none() && !name.name.is_empty() {
                            add(name.name.clone(), Kind::Class, None, 3, None);
                        }
                        for (_, kind, span) in found {
                            // Annotations are only used after `@`.
                            let annotation = module.items.iter().any(|item| {
                                matches!(item, Item::Decl { decl: Decl::Annotation(a), .. }
                                    if a.name.span == *span)
                            });
                            if !annotation {
                                add(name.name.clone(), *kind, Some(*span), 3, None);
                            }
                        }
                    }
                }
            }
        }
        // The prelude, without its internals (`__eventLoop`, the `lynx_*` natives).
        // The compiler's own.
        add(
            "Object".to_string(),
            Kind::Class,
            None,
            5,
            Some("class Object".to_string()),
        );
        let build = module
            .build_script
            .filter(|(file, _)| *file == self.a.file)
            .map(|(_, library)| library);
        for file in module.core.into_iter().chain(build) {
            for (name, kind, span, _) in self.a.declared_in(file) {
                if !name.starts_with("__") && !name.starts_with("lynx_") {
                    add(name, kind, Some(span), 5, None);
                }
            }
        }
        out
    }

    /// Whether a type fits a place that takes only some.
    fn suits(&self, place: Place, name: &Named) -> bool {
        if name.kind == Kind::TypeParameter {
            return matches!(
                place,
                Place::Type | Place::Parameter | Place::Member | Place::TopLevel
            );
        }
        let def = self
            .checked
            .defs
            .iter()
            .position(|d| Some(d.span) == name.span);
        match place {
            Place::Caught => def.is_some_and(|def| self.is_exception(def)),
            Place::Superclass => {
                name.kind == Kind::Class
                    && def.is_none_or(|d| {
                        !self.checked.defs[d].is_final
                            && !self.enclosing.iter().any(|(e, _)| e.0 as usize == d)
                    })
            }
            _ => place.takes(name.kind, &name.label),
        }
    }

    fn is_exception(&self, def: usize) -> bool {
        let mut next = Some(def);
        while let Some(def) = next {
            let info = &self.checked.defs[def];
            if info.name == "Exception" && Some(info.span.file) == self.a.module.core {
                return true;
            }
            next = info.parent.map(|p| p.0 as usize);
        }
        false
    }

    // Items.

    /// Adds an item, unless something nearer has its name. Functions of the same name in
    /// the same place are overloads of one item.
    fn add(&mut self, item: Completion) {
        match self.seen.get(&item.label) {
            Some(&at) => {
                let there = &mut self.out[at];
                let functions = matches!(item.kind, Kind::Function | Kind::Method);
                if functions
                    && there.kind == item.kind
                    && there.rank == item.rank
                    && there.detail != item.detail
                {
                    there.overloads += 1;
                    if item.call == Some(true) {
                        there.call = item.call;
                    }
                }
            }
            None => {
                self.seen.insert(item.label.clone(), self.out.len());
                self.out.push(item);
            }
        }
    }

    fn keywords(&mut self, keywords: &[Keyword]) {
        for keyword in keywords {
            self.add(Completion {
                label: keyword.as_str().to_string(),
                kind: Kind::Keyword,
                rank: 8,
                ..Completion::default()
            });
        }
    }

    fn add_name(&mut self, name: &Named) {
        let item = self.described(name);
        self.add(item);
    }

    /// The item for a declaration.
    fn described(&self, name: &Named) -> Completion {
        let mut item = Completion {
            label: name.label.clone(),
            kind: name.kind,
            detail: name.detail.clone(),
            rank: name.rank,
            ..Completion::default()
        };
        let Some(span) = name.span else {
            return item;
        };
        item.documentation = self.a.documentation(span);
        if let Some(index) = self
            .checked
            .functions
            .iter()
            .position(|f| f.span == span && f.kind == FnKind::Function)
        {
            let f = &self.checked.functions[index];
            item.detail = Some(self.signature(index, &|ty| ty, &self.types));
            item.call = Some(!f.params.is_empty());
            item.ty = Some(f.ret);
            return item;
        }
        if let Some(global) = self.checked.globals.iter().find(|g| g.span == span) {
            item.detail = Some(format!("{} {}", self.types.display(global.ty), global.name));
            item.ty = Some(global.ty);
            return item;
        }
        item.detail = self.a.declaration_text(self.checked, span);
        item
    }

    /// A function's declaration, with the names of its parameters.
    fn signature(&self, index: usize, seen: &dyn Fn(Ty) -> Ty, types: &Types) -> String {
        let f = &self.checked.functions[index];
        let names = self.params.get(&f.span);
        let params: Vec<String> = f
            .params
            .iter()
            .enumerate()
            .map(|(i, &ty)| {
                let ty = types.display(seen(ty));
                match names.and_then(|n| n.get(i)) {
                    Some(name) => format!("{ty} {name}"),
                    None => ty,
                }
            })
            .collect();
        format!(
            "{} {}({})",
            types.display(seen(f.ret)),
            f.name,
            params.join(", ")
        )
    }

    /// Locals, and the members that can be used without `this`.
    fn values(&mut self) {
        for name in self.a.locals_at(self.offset) {
            let ty = self
                .checked
                .locals
                .iter()
                .find(|l| l.span == name.span)
                .map(|l| l.ty)
                .filter(|&ty| !self.types.is_error(ty));
            self.add(Completion {
                detail: ty.map(|ty| format!("{} {}", self.types.display(ty), name.name)),
                label: name.name,
                kind: Kind::Variable,
                ty,
                rank: 0,
                ..Completion::default()
            });
        }
        // Not those of the types further out: the compiler does not look there.
        if let Some(&(def, is_static)) = self.enclosing.first() {
            let ty = self.checked.defs[def.0 as usize].ty;
            if !is_static {
                self.instance_members(ty, 1);
            }
            self.static_members(def, 1);
        }
    }

    /// `print` and `println`, when the prelude could not be read.
    fn intrinsics(&mut self) {
        for name in ["print", "println"] {
            if self.seen.contains_key(name) {
                continue;
            }
            let about = if name == "print" {
                "Writes a value to standard output."
            } else {
                "Writes a value and a line break to standard output."
            };
            self.add(Completion {
                label: name.to_string(),
                kind: Kind::Function,
                detail: Some(format!("void {name}(value)")),
                documentation: Some(about.to_string()),
                call: Some(true),
                rank: 5,
                ..Completion::default()
            });
        }
    }

    /// The constants of an expected enum, with its name.
    fn constants_of(&mut self, expected: Ty, names: &[Named]) {
        let TyKind::Enum { id, .. } = *self.types.kind(self.without_null(expected)) else {
            return;
        };
        let info = &self.checked.enums[id as usize];
        let mut enum_name = names
            .iter()
            .find(|n| n.span == Some(info.span))
            .map(|n| n.label.clone());
        if enum_name.is_none() {
            // `shapes.Fill`, through a namespace.
            enum_name = names
                .iter()
                .filter(|n| n.kind == Kind::Module)
                .find_map(|space| {
                    let file = self.namespace(&space.label)?;
                    let (name, ..) = self
                        .a
                        .exports_of(file, 0)
                        .into_iter()
                        .find(|(.., span)| *span == info.span)?;
                    Some(format!("{}.{name}", space.label))
                });
        }
        let Some(enum_name) = enum_name else {
            return;
        };
        for (ordinal, constant) in info.constants.iter().enumerate() {
            let documentation = self
                .a
                .enum_constant_span(info.span, ordinal as u32)
                .and_then(|span| self.a.documentation(span));
            self.add(Completion {
                label: format!("{enum_name}.{constant}"),
                kind: Kind::EnumMember,
                detail: Some(info.name.clone()),
                documentation,
                ty: Some(info.ty),
                rank: 1,
                ..Completion::default()
            });
        }
    }

    /// What `case` can match: an enum's constants that no arm has yet, or literals and types.
    fn patterns(&mut self, names: &[Named]) {
        let ast = &self.a.module.ast;
        let switches = ast
            .stmts
            .iter()
            .filter_map(|s| match &s.kind {
                StmtKind::Switch(switch) => Some((s.span, switch)),
                _ => None,
            })
            .chain(ast.exprs.iter().filter_map(|e| match &e.kind {
                ExprKind::Switch(switch) => Some((e.span, switch)),
                _ => None,
            }));
        let switch = switches
            .filter(|(span, _)| self.a.here(*span, self.offset))
            .min_by_key(|(span, _)| span.end - span.start)
            .map(|(_, switch)| switch);
        let scrutinee = switch.and_then(|s| self.checked.expr_types.get(&s.scrutinee).copied());
        let nullable =
            scrutinee.is_some_and(|ty| matches!(self.types.kind(ty), TyKind::Nullable(_)));
        let kind = scrutinee.map(|ty| self.types.kind(self.without_null(ty)).clone());
        match kind {
            Some(TyKind::Enum { id, .. }) => {
                let used: Vec<&str> = switch
                    .iter()
                    .flat_map(|s| &s.arms)
                    .flat_map(|arm| &arm.patterns)
                    .filter_map(|p| match p {
                        Pattern::Name(name) if !self.a.here(name.span, self.offset) => {
                            Some(name.name.as_str())
                        }
                        _ => None,
                    })
                    .collect();
                let info = &self.checked.enums[id as usize];
                for (ordinal, constant) in info.constants.iter().enumerate() {
                    if used.contains(&constant.as_str()) {
                        continue;
                    }
                    let documentation = self
                        .a
                        .enum_constant_span(info.span, ordinal as u32)
                        .and_then(|span| self.a.documentation(span));
                    self.add(Completion {
                        label: constant.clone(),
                        kind: Kind::EnumMember,
                        detail: Some(info.name.clone()),
                        documentation,
                        rank: 0,
                        ..Completion::default()
                    });
                }
            }
            Some(TyKind::Primitive(PrimitiveType::Boolean)) => {
                self.keywords(&[K::True, K::False]);
            }
            Some(TyKind::Primitive(_)) => {}
            _ => {
                for name in names {
                    if name.kind == Kind::Module || self.suits(Place::Type, name) {
                        self.add_name(name);
                    }
                }
            }
        }
        if nullable {
            self.keywords(&[K::Null]);
        }
    }

    fn value_keywords(&mut self, place: Place) {
        let instance = self.enclosing.first().is_some_and(|(_, s)| !s);
        let in_async = self
            .function_here()
            .is_some_and(|f| self.checked.functions[f].is_async);
        let mut keywords = vec![K::New, K::Null, K::True, K::False, K::Switch];
        if instance {
            keywords.extend([K::This, K::Super]);
        }
        if in_async {
            keywords.push(K::Await);
        }
        if place == Place::Statement {
            keywords.extend([
                K::If,
                K::While,
                K::Do,
                K::For,
                K::Try,
                K::Return,
                K::Throw,
                K::Var,
                K::Final,
            ]);
            let around = self.open(&self.tokens);
            if around.contains(&Open::Block { is_loop: true }) {
                keywords.extend([K::Break, K::Continue]);
            }
            keywords.extend(self.continues());
        }
        // A lambda's parameters can have types.
        if place == Place::Statement || self.last(0) == Some(TokenKind::LParen) {
            keywords.extend(PRIMITIVES);
            keywords.push(K::Ushort);
        }
        self.keywords(&keywords);
    }

    /// `else`, `catch`, and `finally`, after what they belong to.
    fn continues(&self) -> Vec<Keyword> {
        let Some((last, before)) = self.tokens.split_last() else {
            return Vec::new();
        };
        match last.kind {
            TokenKind::RBrace => match before_block(before) {
                Some(K::If) => vec![K::Else],
                Some(K::Try | K::Catch) => vec![K::Catch, K::Finally],
                _ => Vec::new(),
            },
            // `if (a) b();`
            TokenKind::Semi
                if statement(before)
                    .iter()
                    .any(|t| t.kind == TokenKind::Keyword(K::If)) =>
            {
                vec![K::Else]
            }
            _ => Vec::new(),
        }
    }

    fn type_keywords(&mut self, place: Place) {
        let mut keywords = Vec::new();
        if matches!(
            place,
            Place::Type | Place::Parameter | Place::New | Place::TopLevel | Place::Member
        ) {
            keywords.extend(PRIMITIVES);
            keywords.push(K::Ushort);
        }
        match place {
            Place::Parameter => {
                keywords.push(K::Final);
                if self.open(&self.tokens).last() == Some(&Open::Paren) {
                    keywords.push(K::Var);
                }
            }
            Place::TopLevel => keywords.extend([
                K::Import,
                K::Export,
                K::Class,
                K::Interface,
                K::Struct,
                K::Enum,
                K::Annotation,
                K::Abstract,
                K::Final,
                K::Async,
                K::Native,
                K::Void,
            ]),
            Place::Member => keywords.extend([
                K::Public,
                K::Protected,
                K::Private,
                K::Static,
                K::Final,
                K::Abstract,
                K::Async,
                K::Native,
                K::Default,
                K::Void,
            ]),
            _ => {}
        }
        // Not the modifiers that are already there.
        let there = self.header();
        keywords.retain(|k| {
            PRIMITIVES.contains(k) || *k == K::Ushort || !there.contains(&TokenKind::Keyword(*k))
        });
        if !there.is_empty() {
            keywords.retain(|k| *k != K::Import);
        }
        self.keywords(&keywords);
    }

    // After a dot.

    fn after_dot(&mut self) {
        let count = self.tokens.len();
        let dot = self.tokens[count - 1];
        let Some(end) = count.checked_sub(2).map(|i| self.tokens[i].span.end) else {
            return;
        };
        let receiver = self.tokens[count - 2];
        let name = self.slice(&receiver).to_string();
        let chained = count > 2
            && matches!(
                self.tokens[count - 3].kind,
                TokenKind::Dot | TokenKind::QuestionDot
            );
        let is_name = receiver.kind == TokenKind::Ident;
        // `namespace.`
        if is_name
            && !chained
            && !self.is_variable(&name)
            && let Some(file) = self.namespace(&name)
        {
            let place = self.place(&self.tokens[..count - 2]);
            for (label, kind, span) in self.a.exports_of(file, 0) {
                let name = Named {
                    label,
                    kind,
                    span: Some(span),
                    rank: 2,
                    detail: None,
                };
                let everything = matches!(
                    place,
                    Place::Statement | Place::Expression | Place::Nothing | Place::AfterValue
                );
                if everything || self.suits(place, &name) {
                    self.add_name(&name);
                }
            }
            return;
        }
        // A value.
        if receiver.kind == TokenKind::Keyword(K::Super) {
            let Some(&(def, _)) = self.enclosing.first() else {
                return;
            };
            if let Some(parent) = self.checked.defs[def.0 as usize].parent_ty {
                self.instance_members(parent, 2);
            }
            return;
        }
        let ty = self.type_ending_at(end).or_else(|| {
            (receiver.kind == TokenKind::Keyword(K::This))
                .then(|| self.enclosing.first())
                .flatten()
                .map(|(def, _)| self.checked.defs[def.0 as usize].ty)
        });
        // Code that does not parse yet can hide the expression, but not the variable.
        let ty = ty.or_else(|| {
            let locals = self.a.locals_at(self.offset);
            let local = locals
                .iter()
                .find(|l| is_name && !chained && l.name == name)?;
            let known = &self.checked.locals;
            known.iter().find(|l| l.span == local.span).map(|l| l.ty)
        });
        if let Some(ty) = ty.filter(|&ty| !self.types.is_error(ty)) {
            self.instance_members(ty, 2);
            // A value that can be null needs `?.`.
            if dot.kind == TokenKind::Dot && matches!(self.types.kind(ty), TyKind::Nullable(_)) {
                for item in &mut self.out {
                    item.replace = Some((dot.span.start, self.offset));
                    item.insert = Some(format!("?.{}", item.label));
                }
            }
            return;
        }
        // A type: what is `static` in it, or an enum's constants.
        if !is_name {
            return;
        }
        let span = if chained {
            let space = count.checked_sub(4).map(|i| self.tokens[i]);
            space
                .and_then(|space| self.namespace(self.slice(&space)))
                .and_then(|file| {
                    self.a
                        .exports_of(file, 0)
                        .into_iter()
                        .find(|(n, ..)| *n == name)
                })
                .map(|(.., span)| span)
        } else {
            self.names_in_scope()
                .into_iter()
                .find(|n| n.label == name && n.span.is_some())
                .and_then(|n| n.span)
        };
        let Some(span) = span else {
            return;
        };
        if let Some(def) = self.checked.defs.iter().position(|d| d.span == span) {
            self.static_members(DefId(def as u32), 2);
        }
        let Some(info) = self.checked.enums.iter().find(|e| e.span == span) else {
            return;
        };
        for (ordinal, constant) in info.constants.iter().enumerate() {
            let documentation = self
                .a
                .enum_constant_span(info.span, ordinal as u32)
                .and_then(|span| self.a.documentation(span));
            self.add(Completion {
                label: constant.clone(),
                kind: Kind::EnumMember,
                detail: Some(info.name.clone()),
                documentation,
                rank: 0,
                ..Completion::default()
            });
        }
        self.add(Completion {
            label: "values".to_string(),
            kind: Kind::Method,
            detail: Some(format!("{}[] values()", info.name)),
            documentation: Some("Every constant, in order.".to_string()),
            call: Some(false),
            rank: 2,
            ..Completion::default()
        });
    }

    /// The type of the variable or expression that ends at `end`.
    fn type_ending_at(&self, end: u32) -> Option<Ty> {
        let ends = |span: Span| span.file == self.a.file && span.end == end;
        self.checked
            .expr_types
            .iter()
            .filter(|(expr, _)| ends(self.a.module.ast[**expr].span))
            // The outermost: `a.b`, not `b`.
            .min_by_key(|(expr, _)| self.a.module.ast[**expr].span.start)
            .map(|(_, &ty)| ty)
            .or_else(|| {
                let locals = self.checked.locals.iter().filter(|l| l.name != "this");
                locals.into_iter().find(|l| ends(l.span)).map(|l| l.ty)
            })
            .or_else(|| {
                let globals = &self.checked.globals;
                globals.iter().find(|g| ends(g.span)).map(|g| g.ty)
            })
            .or_else(|| {
                let mut fields = self.checked.defs.iter().flat_map(|d| &d.fields);
                fields.find(|f| ends(f.span)).map(|f| f.ty)
            })
    }

    fn can_access(&self, owner: DefId, access: Access) -> bool {
        let Some(&(here, _)) = self.enclosing.first() else {
            return access == Access::Public;
        };
        match access {
            Access::Public => true,
            Access::Private => here == owner,
            Access::Protected => {
                let mut next = Some(here);
                while let Some(def) = next {
                    if def == owner {
                        return true;
                    }
                    next = self.checked.defs[def.0 as usize].parent;
                }
                false
            }
        }
    }

    /// The members of a value of type `ty`: its own at `rank`, then inherited ones.
    fn instance_members(&mut self, ty: Ty, rank: u8) {
        use BuiltinMethod as B;
        const ARRAY: [(&str, BuiltinMethod); 4] = [
            ("length", B::Length),
            ("toString", B::ToString),
            ("hashCode", B::HashCode),
            ("equals", B::Equals),
        ];
        match self.types.kind(ty).clone() {
            TyKind::Nullable(inner) => self.instance_members(inner, rank),
            TyKind::Primitive(p) => self.built_in(B::of(p), ty, rank),
            TyKind::Array(_) => self.built_in(&ARRAY, ty, rank),
            TyKind::Enum { .. } => self.built_in(&B::ENUM, ty, rank),
            TyKind::Param { id, .. } => {
                for bound in self.checked.type_params[id as usize].bounds.clone() {
                    self.instance_members(bound, rank);
                }
                self.built_in(&B::VALUE, ty, rank + 1);
            }
            TyKind::Class { id, args, .. }
            | TyKind::Struct { id, args, .. }
            | TyKind::Interface { id, args, .. } => {
                let def = &self.checked.defs[id as usize];
                let own: HashMap<u32, Ty> = def.type_params.iter().copied().zip(args).collect();
                let mut supertypes = vec![ty];
                for &above in &def.supertypes {
                    let above = self.types.substitute(above, &|p| own.get(&p).copied());
                    supertypes.push(above);
                }
                for (depth, above) in supertypes.into_iter().enumerate() {
                    self.members_declared_in(above, rank + u8::from(depth > 0));
                }
                self.built_in(&B::VALUE, ty, rank + 2);
            }
            TyKind::Null | TyKind::Error => {}
        }
    }

    fn members_declared_in(&mut self, ty: Ty, rank: u8) {
        let Some(id) = self.types.def_of(ty) else {
            return;
        };
        let owner = DefId(id);
        let def = &self.checked.defs[id as usize];
        let args = self.types.args(ty).to_vec();
        let map: HashMap<u32, Ty> = def.type_params.iter().copied().zip(args).collect();
        for field in &def.fields {
            if !self.can_access(owner, field.access) {
                continue;
            }
            let ty = self.types.substitute(field.ty, &|p| map.get(&p).copied());
            self.add(Completion {
                label: field.name.clone(),
                kind: Kind::Field,
                detail: Some(format!("{} {}", self.types.display(ty), field.name)),
                documentation: self.a.documentation(field.span),
                ty: Some(ty),
                rank,
                ..Completion::default()
            });
        }
        for overloads in def.methods.values() {
            for id in overloads {
                self.method(id.0 as usize, owner, false, &map, rank);
            }
        }
    }

    fn static_members(&mut self, owner: DefId, rank: u8) {
        let def = &self.checked.defs[owner.0 as usize];
        for (name, &id) in &def.statics {
            let global = &self.checked.globals[id.0 as usize];
            if !self.can_access(owner, global.access) {
                continue;
            }
            self.add(Completion {
                label: name.clone(),
                kind: Kind::Field,
                detail: Some(format!("{} {name}", self.types.display(global.ty))),
                documentation: self.a.documentation(global.span),
                ty: Some(global.ty),
                rank,
                ..Completion::default()
            });
        }
        for overloads in def.methods.values() {
            for id in overloads {
                self.method(id.0 as usize, owner, true, &HashMap::new(), rank);
            }
        }
    }

    fn method(
        &mut self,
        index: usize,
        owner: DefId,
        is_static: bool,
        map: &HashMap<u32, Ty>,
        rank: u8,
    ) {
        let f = &self.checked.functions[index];
        if (f.kind == FnKind::Static) != is_static
            || !self.can_access(owner, f.access)
            || f.name.contains('$')
            || f.name.starts_with("__")
        {
            return;
        }
        let mut seen: HashMap<Ty, Ty> = HashMap::new();
        for ty in f.params.iter().copied().chain([f.ret]) {
            let through = self.types.substitute(ty, &|p| map.get(&p).copied());
            seen.insert(ty, through);
        }
        self.add(Completion {
            label: f.name.clone(),
            kind: Kind::Method,
            detail: Some(self.signature(index, &|ty| seen[&ty], &self.types)),
            documentation: self.a.documentation(f.span),
            call: Some(!f.params.is_empty()),
            ty: Some(seen[&f.ret]),
            rank,
            ..Completion::default()
        });
    }

    /// The methods that the compiler gives a type.
    fn built_in(&mut self, methods: &[(&'static str, BuiltinMethod)], receiver: Ty, rank: u8) {
        use BuiltinMethod as B;
        use PrimitiveType as P;
        for &(name, method) in methods {
            // One that is declared is there already.
            if self.seen.contains_key(name) {
                continue;
            }
            let types = &mut self.types;
            let (params, ret): (&[(Option<P>, &str)], Ty) = match method {
                B::ToString | B::Name | B::Trim | B::ToUpperCase | B::ToLowerCase => {
                    (&[], types.prim(P::String))
                }
                B::Length | B::Ordinal | B::HashCode => (&[], types.prim(P::Integer)),
                B::IsEmpty => (&[], types.prim(P::Boolean)),
                B::Contains => (&[(Some(P::String), "text")], types.prim(P::Boolean)),
                B::StartsWith => (&[(Some(P::String), "prefix")], types.prim(P::Boolean)),
                B::EndsWith => (&[(Some(P::String), "suffix")], types.prim(P::Boolean)),
                B::IndexOf => (&[(Some(P::String), "text")], types.prim(P::Integer)),
                B::Substring => (
                    &[(Some(P::Integer), "start"), (Some(P::Integer), "end")],
                    types.prim(P::String),
                ),
                B::Chars => {
                    let character = types.prim(P::Character);
                    (&[], types.array(character))
                }
                B::Values => (&[], types.array(receiver)),
                B::CompareTo => (&[(None, "other")], types.prim(P::Integer)),
                B::Equals => (&[(None, "other")], types.prim(P::Boolean)),
                B::Checked(_) => (&[(None, "other")], types.nullable(receiver)),
                B::Wrapping(_) | B::Saturating(_) => (&[(None, "other")], receiver),
            };
            let shown: Vec<String> = params
                .iter()
                .map(|(ty, name)| {
                    let ty = ty.map_or(receiver, |p| types.prim(p));
                    format!("{} {name}", types.display(ty))
                })
                .collect();
            let detail = format!("{} {name}({})", types.display(ret), shown.join(", "));
            self.add(Completion {
                label: name.to_string(),
                kind: Kind::Method,
                detail: Some(detail),
                call: Some(!params.is_empty()),
                ty: Some(ret),
                rank,
                ..Completion::default()
            });
        }
    }

    // What was probably meant.

    fn without_null(&self, ty: Ty) -> Ty {
        match self.types.kind(ty) {
            TyKind::Nullable(inner) => *inner,
            _ => ty,
        }
    }

    /// The innermost function of this file around the cursor.
    fn function_here(&self) -> Option<usize> {
        let mut best: Option<(u32, Span)> = None;
        let mut consider = |span: Span, name: Span| {
            if self.a.here(span, self.offset)
                && best.is_none_or(|(size, _)| span.end - span.start < size)
            {
                best = Some((span.end - span.start, name));
            }
        };
        for item in &self.a.module.items {
            match item {
                Item::Decl {
                    decl: Decl::Function(f),
                    ..
                } => consider(f.span, f.name.span),
                Item::Decl {
                    decl: Decl::Class(d) | Decl::Struct(d) | Decl::Interface(d),
                    ..
                } => {
                    for member in &d.members {
                        if let Member::Method(m) = member {
                            consider(m.span, m.name.span);
                        }
                    }
                }
                _ => {}
            }
        }
        let (_, name) = best?;
        self.checked.functions.iter().position(|f| f.span == name)
    }

    /// The type that a value here should have, when the code says it.
    fn expected(&mut self) -> Option<Ty> {
        let count = self.tokens.len();
        // `A a = new `: what `new` makes.
        let count = if self.last(0) == Some(TokenKind::Keyword(K::New)) {
            count - 1
        } else {
            count
        };
        let last = self.tokens[..count].last()?.kind;
        let before = count.checked_sub(2).map(|i| self.tokens[i]);
        let ty = match last {
            TokenKind::Eq | TokenKind::EqEq | TokenKind::BangEq | TokenKind::QuestionQuestion => {
                self.type_ending_at(before?.span.end)?
            }
            TokenKind::Bang => self.types.prim(PrimitiveType::Boolean),
            TokenKind::LParen if matches!(before?.kind, TokenKind::Keyword(K::If | K::While)) => {
                self.types.prim(PrimitiveType::Boolean)
            }
            TokenKind::Keyword(K::Return) => {
                // A lambda returns for itself.
                let in_lambda = self.a.module.ast.exprs.iter().any(|e| {
                    matches!(e.kind, ExprKind::Lambda { .. }) && self.a.here(e.span, self.offset)
                });
                if in_lambda {
                    return None;
                }
                let f = &self.checked.functions[self.function_here()?];
                if f.is_async {
                    *self.types.args(f.ret).first()?
                } else {
                    f.ret
                }
            }
            TokenKind::LParen | TokenKind::Comma => {
                let (candidates, index) = self.a.call_at(self.offset)?;
                candidates.iter().find_map(|&f| {
                    self.checked.functions[f]
                        .params
                        .get(index as usize)
                        .copied()
                })?
            }
            _ => return None,
        };
        let general = match self.types.kind(self.without_null(ty)) {
            TyKind::Param { .. } | TyKind::Error | TyKind::Null => true,
            TyKind::Class { name, .. } => name == "Object",
            _ => false,
        };
        (!general).then_some(ty)
    }

    /// Whether a value of type `ty` can be used where `expected` is.
    fn fits(&self, ty: Ty, expected: Ty) -> bool {
        let wanted = self.without_null(expected);
        if ty == expected || ty == wanted {
            return true;
        }
        let (Some(have), Some(want)) = (self.types.def_of(ty), self.types.def_of(wanted)) else {
            return false;
        };
        have == want
            || self.checked.defs[have as usize]
                .supertypes
                .iter()
                .any(|&above| self.types.def_of(above) == Some(want))
    }
}

/// Tokens that types are made of.
fn in_type(kind: TokenKind) -> bool {
    match kind {
        TokenKind::Ident
        | TokenKind::Dot
        | TokenKind::Comma
        | TokenKind::Question
        | TokenKind::LBracket
        | TokenKind::RBracket
        | TokenKind::Lt
        | TokenKind::Gt => true,
        TokenKind::Keyword(k) => {
            matches!(k, K::Extends | K::Void | K::Ushort) || PRIMITIVES.contains(&k)
        }
        _ => false,
    }
}

/// The last tokens, back to the end of the statement or declaration before them.
fn statement(tokens: &[Token]) -> &[Token] {
    let start = tokens
        .iter()
        .rposition(|t| {
            matches!(
                t.kind,
                TokenKind::Semi | TokenKind::LBrace | TokenKind::RBrace
            )
        })
        .map_or(0, |i| i + 1);
    &tokens[start..]
}

/// What is before the brackets whose closing one came right after `tokens`.
fn before_group(tokens: &[Token]) -> Option<TokenKind> {
    let mut depth = 1;
    for (i, token) in tokens.iter().enumerate().rev() {
        match token.kind {
            TokenKind::RParen | TokenKind::RBrace | TokenKind::RBracket => depth += 1,
            TokenKind::LParen | TokenKind::LBrace | TokenKind::LBracket => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return i.checked_sub(1).map(|i| tokens[i].kind);
        }
    }
    None
}

/// The keyword of the block whose `}` came right after `tokens`.
fn before_block(tokens: &[Token]) -> Option<Keyword> {
    let mut depth = 1;
    let open = tokens.iter().rposition(|t| {
        match t.kind {
            TokenKind::RBrace => depth += 1,
            TokenKind::LBrace => depth -= 1,
            _ => {}
        }
        depth == 0
    })?;
    match tokens[..open].split_last()? {
        (t, _) if matches!(t.kind, TokenKind::Keyword(_)) => match t.kind {
            TokenKind::Keyword(k) => Some(k),
            _ => None,
        },
        (t, before) if t.kind == TokenKind::RParen => match before_group(before)? {
            TokenKind::Keyword(k) => Some(k),
            _ => None,
        },
        _ => None,
    }
}
