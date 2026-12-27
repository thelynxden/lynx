//! Referenceable Lynx (Specification §19.7) of real modules.

use std::path::Path;

use lynx_diagnostics::SourceMap;
use lynx_syntax::{Keyword, TokenKind, lex, parse, reference};

fn of(text: &str) -> lynx_syntax::Reference {
    let file = SourceMap::new().add("test.lynx", text);
    let parsed = parse(file, text);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    reference(&parsed.module, file, text, "test")
}

#[test]
fn bodies_and_private_members_are_left_out() {
    let text = r#"import { List, Map } from "lynx:collections";
import * as Files from "lynx:filesystem";

integer secret = 1;

/** Adds. */
export integer add(integer a, integer b) // why
{
    return a + b + secret;
}

export final integer LIMIT = -10;
export integer counter = secret + 1;

@Deprecated("old")
export abstract class Box<T extends Comparable<T>> extends Object implements Closeable
{
    private List<T> items = new List<T>();
    protected Map<string, T>? named = null;
    public static final string KIND = "box";

    public Box(T first) { items.add(first); }

    /** Gets one. */
    public T get(integer index) { return items.get(index); }

    protected abstract void check();

    integer size() { return items.size(); }

    @Override
    public void close() { }
}

export struct Mixed
{
    integer a;
    integer b = 2;
    private integer c;
}

export interface Named
{
    string name();
    default string shout() { return name().toUpperCase(); }
}

export enum Side { LEFT, RIGHT }

class Hidden { }
"#;
    let expected = r#"// Referenceable Lynx: what "test" offers, without its code.
// Lynx wrote this file; changing it does nothing.

import { List, Map } from "lynx:collections";

/** Adds. */
export integer add(integer a, integer b);

export final integer LIMIT = -10;

export integer counter;

@Deprecated("old")
export abstract class Box<T extends Comparable<T>> extends Object implements Closeable
{
    protected Map<string, T>? named;
    public static final string KIND = "box";

    public Box(T first);

    /** Gets one. */
    public T get(integer index);

    protected abstract void check();

    @Override
    public void close();
}

export struct Mixed
{
    integer a;
    integer b = 2;
    // It also has private fields.
}

export interface Named
{
    string name();

    default string shout();
}

export enum Side { LEFT, RIGHT }
"#;
    assert_eq!(of(text).text, expected);
}

/// Every declaration keeps its place, and no code is left, in every module there is.
#[test]
fn every_library_module_maps_back_to_its_source() {
    let library = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../stdlib");
    let mut checked = 0;
    for entry in std::fs::read_dir(library).unwrap() {
        let path = entry.unwrap().path();
        let text = std::fs::read_to_string(&path).unwrap();
        let shown = of(&text);
        let file = SourceMap::new().add("shown.r.lynx", shown.text.as_str());
        let lexed = lex(file, &shown.text);
        let mut mapped = 0;
        for token in &lexed.tokens {
            assert!(
                !matches!(
                    token.kind,
                    TokenKind::Keyword(Keyword::Return | Keyword::If | Keyword::While)
                ),
                "{}: code is left at {:?}",
                path.display(),
                token.span
            );
            let (start, end) = (token.span.start, token.span.end);
            let word = &shown.text[start as usize..end as usize];
            if token.kind != TokenKind::Ident {
                continue;
            }
            let source = shown.to_source(start).expect("a name is from the source");
            assert!(text[source as usize..].starts_with(word), "{word}");
            assert_eq!(
                shown.to_reference(source, source + (end - start)),
                Some((start, end))
            );
            mapped += 1;
        }
        assert!(mapped > 0, "{} shows nothing", path.display());
        checked += 1;
    }
    assert!(checked >= 15);
}
