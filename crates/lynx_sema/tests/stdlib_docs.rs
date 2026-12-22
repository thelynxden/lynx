//! The standard library is documented (LynxDoc, Specification §3.2): every exported
//! declaration, and every public member of an exported type, has a documentation comment,
//! and no comment has a mistake E0151 would report.

use std::path::{Path, PathBuf};

use lynx_diagnostics::SourceMap;
use lynx_syntax::ast::{Decl, Export, Item, Member, Modifier, Modifiers};

fn stdlib() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../stdlib")
}

/// Internal names: the compiler's (`__...`) and the runtime's (`lynx_...`).
fn internal(name: &str) -> bool {
    name.starts_with("__") || name.starts_with("lynx_")
}

#[test]
fn every_public_declaration_is_documented_without_mistakes() {
    let core_text = std::fs::read_to_string(stdlib().join("core.lynx")).unwrap();
    let mut files: Vec<PathBuf> = std::fs::read_dir(stdlib())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lynx"))
        .collect();
    files.sort();
    let mut problems = Vec::new();
    for path in &files {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let text = std::fs::read_to_string(path).unwrap();
        let mut sources = SourceMap::new();
        let mut builder = lynx_syntax::ProgramBuilder::default();
        // Each module on its own, with lynx:core as the library it sees, so the check
        // (which skips library files) looks at this one.
        let core = if name == "core.lynx" {
            None
        } else {
            let core = sources.add("lynx:core", core_text.clone());
            builder.add(core, &core_text);
            builder.library(core);
            Some(core)
        };
        let file = sources.add(name.clone(), text.clone());
        let unit = builder.add(file, &text);
        let items = builder.unit(unit).items.clone();
        let parsed = builder.finish(file, core);
        for warning in lynx_sema::check_docs(&parsed.module) {
            let span = warning.primary_span().unwrap();
            let line = text[..span.start as usize].matches('\n').count() + 1;
            problems.push(format!("{name}:{line}: {}", warning.message));
        }
        let mut need = |what: String, modifiers: &Modifiers| {
            if modifiers.doc.is_none() {
                problems.push(format!("{name}: `{what}` has no documentation comment"));
            }
        };
        for item in &parsed.module.items[items] {
            let Item::Decl { export, decl } = item else {
                continue;
            };
            let (decl_name, modifiers) = match decl {
                Decl::Function(f) => (&f.name.name, &f.modifiers),
                Decl::Class(d) | Decl::Interface(d) | Decl::Struct(d) => {
                    (&d.name.name, &d.modifiers)
                }
                Decl::Enum(e) => (&e.name.name, &e.modifiers),
                Decl::Annotation(a) => (&a.name.name, &a.modifiers),
                Decl::Variable(v) => (&v.name.name, &v.modifiers),
            };
            if *export == Export::None || internal(decl_name) {
                continue;
            }
            need(decl_name.clone(), modifiers);
            if let Decl::Class(d) | Decl::Interface(d) | Decl::Struct(d) = decl {
                let interface = matches!(decl, Decl::Interface(_));
                for member in &d.members {
                    let (member_name, member_modifiers) = match member {
                        Member::Field(f) => (&f.name.name, &f.modifiers),
                        Member::Method(m) => (&m.name.name, &m.modifiers),
                        Member::Constructor(c) => (&c.name.name, &c.modifiers),
                    };
                    let public = interface
                        || member_modifiers.has(Modifier::Public)
                        || member_modifiers.has(Modifier::Protected);
                    if public && !internal(member_name) {
                        need(format!("{decl_name}.{member_name}"), member_modifiers);
                    }
                }
            }
        }
    }
    assert!(
        problems.is_empty(),
        "{} problems:\n{}",
        problems.len(),
        problems.join("\n")
    );
}
