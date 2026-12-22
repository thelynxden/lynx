//! Warnings about documentation comments (LynxDoc, Specification §3.2): tags LynxDoc does
//! not know, `@param` tags that name no parameter, and `@return` on what returns nothing.
//! Only the program's own files: the standard library is checked by its own tests.

use std::collections::HashSet;

use lynx_diagnostics::{Diagnostic, Span, codes};
use lynx_syntax::ast::{Decl, Item, Member, Modifiers, Module, PrimitiveType, TypeKind};
use lynx_syntax::doc::Doc;

/// What a documentation comment documents.
struct Target<'a> {
    /// "function `add`", "class `Point`", ...
    what: String,
    /// Parameter names, for functions, methods, and constructors.
    params: Option<Vec<&'a str>>,
    type_params: Vec<&'a str>,
    /// Whether `@return` makes sense: a function or method that returns a value.
    returns: bool,
}

pub fn check(module: &Module) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let skip: HashSet<_> = module.library.iter().chain(&module.core).copied().collect();
    for item in &module.items {
        let Item::Decl { decl, .. } = item else {
            continue;
        };
        if skip.contains(&decl.span().file) {
            continue;
        }
        match decl {
            Decl::Function(f) => {
                let target = function_target(module, "function", f);
                check_doc(module, &f.modifiers, &target, &mut out);
            }
            Decl::Class(d) | Decl::Interface(d) | Decl::Struct(d) => {
                let kind = match decl {
                    Decl::Class(_) => "class",
                    Decl::Interface(_) => "interface",
                    _ => "struct",
                };
                let target = Target {
                    what: format!("{kind} `{}`", d.name.name),
                    params: None,
                    type_params: d.type_params.iter().map(|p| p.name.name.as_str()).collect(),
                    returns: false,
                };
                check_doc(module, &d.modifiers, &target, &mut out);
                for member in &d.members {
                    match member {
                        Member::Field(field) => {
                            let target = plain(format!("field `{}`", field.name.name));
                            check_doc(module, &field.modifiers, &target, &mut out);
                        }
                        Member::Method(method) => {
                            let target = function_target(module, "method", method);
                            check_doc(module, &method.modifiers, &target, &mut out);
                        }
                        Member::Constructor(constructor) => {
                            let target = Target {
                                what: format!("constructor `{}`", constructor.name.name),
                                params: Some(
                                    constructor
                                        .params
                                        .iter()
                                        .map(|p| p.name.name.as_str())
                                        .collect(),
                                ),
                                type_params: Vec::new(),
                                returns: false,
                            };
                            check_doc(module, &constructor.modifiers, &target, &mut out);
                        }
                    }
                }
            }
            Decl::Enum(e) => {
                check_doc(
                    module,
                    &e.modifiers,
                    &plain(format!("enum `{}`", e.name.name)),
                    &mut out,
                );
                for (constant, doc) in e.constants.iter().zip(&e.constant_docs) {
                    if let Some(doc) = doc.and_then(|span| module.docs.get(&span)) {
                        let target = plain(format!("constant `{}`", constant.name));
                        check_tags(doc, &target, &mut out);
                    }
                }
            }
            Decl::Annotation(a) => {
                let target = plain(format!("annotation `{}`", a.name.name));
                check_doc(module, &a.modifiers, &target, &mut out);
            }
            Decl::Variable(v) => {
                let target = plain(format!("variable `{}`", v.name.name));
                check_doc(module, &v.modifiers, &target, &mut out);
            }
        }
    }
    out
}

fn plain(what: String) -> Target<'static> {
    Target {
        what,
        params: None,
        type_params: Vec::new(),
        returns: false,
    }
}

fn function_target<'a>(
    module: &Module,
    kind: &str,
    f: &'a lynx_syntax::ast::Function,
) -> Target<'a> {
    let void = matches!(
        module.ast[f.return_type].kind,
        TypeKind::Primitive(PrimitiveType::Void)
    );
    Target {
        what: format!("{kind} `{}`", f.name.name),
        params: Some(f.params.iter().map(|p| p.name.name.as_str()).collect()),
        type_params: f.type_params.iter().map(|p| p.name.name.as_str()).collect(),
        returns: !void,
    }
}

fn check_doc(module: &Module, modifiers: &Modifiers, target: &Target, out: &mut Vec<Diagnostic>) {
    if let Some(doc) = modifiers.doc.and_then(|span| module.docs.get(&span)) {
        check_tags(doc, target, out);
    }
}

fn warn(span: Span, message: String, label: &str) -> Diagnostic {
    Diagnostic::warning(message)
        .with_code(codes::E0151)
        .with_primary(span, label)
}

fn check_tags(doc: &Doc, target: &Target, out: &mut Vec<Diagnostic>) {
    for (span, problem) in &doc.problems {
        let mut diagnostic = warn(*span, problem.clone(), "in this documentation comment");
        if problem.starts_with("unknown") {
            diagnostic = diagnostic.with_help(
                "the tags are @param, @return, @throws, @see, @since, @deprecated, and @example",
            );
        }
        out.push(diagnostic);
    }
    let mut seen = HashSet::new();
    for param in &doc.params {
        let shown = if param.is_type {
            format!("<{}>", param.name)
        } else {
            param.name.clone()
        };
        if !seen.insert((param.is_type, param.name.as_str())) {
            out.push(warn(
                param.span,
                format!("`{shown}` is documented twice"),
                "documented again here",
            ));
            continue;
        }
        let (names, kind): (&[&str], &str) = if param.is_type {
            (&target.type_params, "type parameter")
        } else {
            match &target.params {
                Some(params) => (params, "parameter"),
                None => {
                    let mut diagnostic = warn(
                        param.span,
                        format!(
                            "`@param {shown}` on {}, which has no parameters",
                            target.what
                        ),
                        "no parameter has this name",
                    );
                    if !target.type_params.is_empty() {
                        diagnostic =
                            diagnostic.with_help("document a type parameter as `@param <T>`");
                    }
                    out.push(diagnostic);
                    continue;
                }
            }
        };
        if !names.contains(&param.name.as_str()) {
            let help = if names.is_empty() {
                format!("{} has no {kind}s", target.what)
            } else {
                format!("its {kind}s are {}", names.join(", "))
            };
            out.push(
                warn(
                    param.span,
                    format!("`@param {shown}` names no {kind} of {}", target.what),
                    "no parameter has this name",
                )
                .with_help(help),
            );
        }
    }
    if let Some(returns) = &doc.returns
        && !target.returns
    {
        out.push(warn(
            returns.span,
            format!("`@return` on {}, which returns nothing", target.what),
            "nothing is returned",
        ));
    }
}
