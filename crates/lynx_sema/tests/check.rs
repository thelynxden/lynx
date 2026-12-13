use lynx_diagnostics::{SourceMap, render_human};
use lynx_sema::{Checked, Options, check_module, dump_types};
use lynx_syntax::parse_with;

/// `lynx:core`, which every program gets (`print`, `println`, exceptions, ...).
const CORE: &str = include_str!("../../../stdlib/core.lynx");

fn check(text: &str) -> (SourceMap, lynx_syntax::Parsed, Checked) {
    let mut sources = SourceMap::new();
    let file = sources.add("test.lynx", text);
    let core = sources.add("lynx:core", CORE);
    let parsed = parse_with(file, sources.file(file).text(), &[(core, CORE)]);
    assert!(
        parsed.diagnostics.is_empty(),
        "syntax errors: {:?}",
        parsed.diagnostics
    );
    let checked = check_module(&parsed.module, Options { require_main: true });
    (sources, parsed, checked)
}

fn check_clean(text: &str) -> String {
    let (sources, parsed, checked) = check(text);
    let rendered: Vec<String> = checked
        .diagnostics
        .iter()
        .map(|d| render_human(d, &sources, false))
        .collect();
    assert!(
        checked.diagnostics.is_empty(),
        "unexpected diagnostics:\n{}",
        rendered.join("\n")
    );
    dump_types(&parsed.module, &checked, &sources)
}

/// T3.3: the type of every expression in a program that uses each typing rule.
#[test]
fn expression_types() {
    let dump = check_clean(
        r#"final integer LIMIT = 10 * 6 + 4;

integer add(integer a, integer b)
{
    return a + b;
}

long add(long a, long b)
{
    return a + b;
}

double average(double total, integer count)
{
    return total / count;
}

void main()
{
    byte b = 10;
    byte c = b + 1;
    byte d = -128;
    short s = b;
    var total = add(1, 2);
    long big = add(3000000000, 1);
    double ratio = 7 / 2 as double;
    integer cents = (9.99 * 100) as integer;
    ubyte low = 300 as ubyte;
    integer code = 'A' as integer;
    uinteger unsigned = 4u;
    long mixed = total + unsigned;
    string message = "total: " + total + ", ok: " + true;
    boolean ok = total > 2 && LIMIT == 64 || !(ratio < 1.0);
    integer bits = (total << 2) | 0xF0 & ~3;
    character letter = 'z';
    boolean ordered = letter > 'a';
    integer picked = ok ? total : 0;
    double widened = ok ? total : 1.5;
    total += 5;
    total++;
    println(average(10, 4));
    println(message);
    println();
}
"#,
    );
    insta::assert_snapshot!(dump);
}

/// The examples for this phase type-check without any diagnostics.
#[test]
fn phase_3_examples_are_clean() {
    for name in ["01-hello-world", "03-functions"] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("../../docs/examples/{name}.lynx"));
        check_clean(&std::fs::read_to_string(path).unwrap());
    }
}

#[test]
fn definite_assignment_through_loops() {
    check_clean(
        "void main()
{
    integer x;
    while (true)
    {
        x = 1;
        break;
    }
    println(x);

    integer y;
    for (;;)
    {
        y = 2;
        break;
    }
    println(y);

    integer z;
    do
    {
        z = 3;
    }
    while (z < 0);
    println(z);
}
",
    );
}

#[test]
fn loop_without_break_makes_the_end_unreachable() {
    let (_, _, checked) = check(
        "integer forever()
{
    for (;;)
    {
    }
}

void main()
{
}
",
    );
    assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
}

#[test]
fn constants_fold_through_final_variables() {
    let (_, _, checked) = check(
        "final integer BIG = 2147483647;

void main()
{
    final integer half = 64;
    byte fits = half;
    integer over = BIG + 1;
}
",
    );
    let codes: Vec<&str> = checked
        .diagnostics
        .iter()
        .map(|d| d.code.unwrap().code)
        .collect();
    assert_eq!(codes, ["E0114"], "only `BIG + 1` overflows");
}

#[test]
fn errors_do_not_cascade() {
    let (_, _, checked) = check(
        "void main()
{
    integer x = missing + 1;
    integer y = x * 2;
    println(y);
}
",
    );
    assert_eq!(checked.diagnostics.len(), 1, "{:?}", checked.diagnostics);
}

/// T12.1: an interface is functional when it has exactly one abstract method, counting
/// inherited ones and leaving out those with a default somewhere in the family.
#[test]
fn functional_interfaces() {
    let common = r#"
interface Named { string name(); }
interface Greeter extends Named { default string greet() { return "Hi " + name(); } }
interface Two { integer a(); integer b(); }
interface Defaulted extends Two { @Override default integer b() { return 2; } }
interface Again extends Named { @Override string name(); }
interface Both extends Named, Again { }
interface None { default void nothing() { } }
"#;
    let accepted = [
        "Named n = () -> \"x\";",
        "Greeter g = () -> \"x\";",
        "Defaulted d = () -> 1;",
        "Again a = () -> \"x\";",
        "Both b = () -> \"x\";",
    ];
    for line in accepted {
        check_clean(&format!("{common}\nvoid main() {{ {line} }}\n"));
    }
    let rejected = ["Two t = () -> 1;", "None n = () -> 1;"];
    for line in rejected {
        let (_, _, checked) = check(&format!("{common}\nvoid main() {{ {line} }}\n"));
        assert!(
            checked
                .diagnostics
                .iter()
                .any(|d| d.code.is_some_and(|c| c.code == "E0140")),
            "`{line}` should need a functional interface: {:?}",
            checked.diagnostics
        );
    }
}
