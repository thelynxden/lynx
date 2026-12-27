//! Annotation processors (docs/TASKS.md Phase 25): the model, rounds, errors, limits, and
//! what stays out of programs. `tests/run/processors` runs programs that use them.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use lynx_diagnostics::render_human;
use lynx_driver::{Compiled, Mode, Packages, ProcessorLimits, front_end_with, load_program};

/// A project in a directory of its own, removed at the end.
struct Project(PathBuf);

impl Project {
    fn new(files: &[(&str, &str)]) -> Project {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("processors-{}-{number}", std::process::id()));
        for (name, text) in files {
            let path = dir.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        Project(dir)
    }

    fn compile_with(&self, packages: &Packages) -> Compiled {
        front_end_with(&self.0.join("main.lynx"), Mode::Debug, packages).unwrap()
    }

    /// The program's IR; it must compile.
    fn ir(&self) -> String {
        let compiled = self.compile_with(&Packages::default());
        let errors = self.rendered(&compiled);
        lynx_ir::print_program(compiled.program.as_ref().expect(&errors))
    }

    /// Every diagnostic, as people see it, without this directory's path.
    fn rendered(&self, compiled: &Compiled) -> String {
        let text: String = compiled
            .diagnostics
            .iter()
            .map(|d| render_human(d, &compiled.sources, false))
            .collect();
        let dir = format!("{}{}", self.0.display(), std::path::MAIN_SEPARATOR);
        text.replace(&dir, "").replace("./", "")
    }

    fn errors(&self) -> String {
        let compiled = self.compile_with(&Packages::default());
        assert!(compiled.program.is_none(), "it compiles");
        self.rendered(&compiled)
    }

    fn generated(&self) -> String {
        let loaded = load_program(&self.0.join("main.lynx"), &Packages::default()).unwrap();
        let texts: Vec<String> = loaded.generated().into_iter().map(|g| g.text).collect();
        texts.join("\n")
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A module with `@Make`, whose processor runs `body` for each annotated declaration `d`.
fn processor(body: &str) -> String {
    format!(
        "import {{ AnnotationProcessor, Declaration, ProcessingContext, Processor }} from \"lynx:compiler\";

@Processor(\"Maker\")
export annotation Make
{{
}}

class Maker implements AnnotationProcessor
{{
    @Override
    public void process(ProcessingContext context)
    {{
        for (Declaration d : context.annotated(\"Make\"))
        {{
            {body}
        }}
    }}
}}
"
    )
}

const USER: &str = "import { Make } from \"./make.lynx\";

@Make
struct Point
{
    integer x;
}

void main()
{
}
";

fn made(body: &str) -> Project {
    Project::new(&[("make.lynx", &processor(body)), ("main.lynx", USER)])
}

#[test]
fn the_model_matches_its_schema() {
    let make = processor("");
    let project = Project::new(&[
        ("make.lynx", &make),
        (
            "main.lynx",
            r#"import { Make } from "./make.lynx";
import { List } from "lynx:collections";
import * as Shapes from "./lib/shapes.lynx";

enum Level
{
    LOW,
    HIGH
}

final integer BASE = 40;

annotation Range
{
    double min() default -0.5;
    long max();
    Level[] levels() default [Level.LOW, Level.HIGH];
    character mark() default 'x';
    string text() default "a\n\"b\"";
    boolean on() default true;
}

/**
 * A player.
 *
 * @since 1.0
 */
@Make
export class Player<T extends Comparable<T>> extends Base implements Named, Closeable
{
    public static final integer LIMIT = 3;
    @Range(max = BASE + 2)
    private string? name = null;
    protected List<T?>[] items;
    public Shapes.Circle shape;
    public PlayerHelper helper;

    public Player(List<T?>[] items, Shapes.Circle shape, PlayerHelper helper)
    {
        this.items = items;
        this.shape = shape;
        this.helper = helper;
    }

    @Override
    public string getName()
    {
        return name ?? "";
    }

    @Override
    public void close()
    {
    }

    public static async Task<U> load<U>(U value, @Range(max = 1) integer count)
    {
        return value;
    }
}

abstract class Base
{
    public abstract string getName();
}

interface Named
{
    string getName();
}

@Make
double total = 1.5;

@Make
integer twice(integer x)
{
    return x * 2;
}

// Nothing annotated names this one.
class Unrelated
{
}

void main()
{
}
"#,
        ),
        (
            "lib/shapes.lynx",
            "export struct Circle\n{\n    double radius;\n}\n",
        ),
    ]);
    let model =
        lynx_driver::processor_model(&project.0.join("main.lynx"), &Packages::default()).unwrap();
    let model = model.unwrap().expect("something to process");
    let model: serde_json::Value = serde_json::from_str(&model).unwrap();
    let schema =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schemas/processor-model.schema.json");
    let schema: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(schema).unwrap()).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    let problems: Vec<String> = validator
        .iter_errors(&model)
        .map(|e| format!("{}: {e}", e.instance_path()))
        .collect();
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    insta::assert_snapshot!(serde_json::to_string_pretty(&model).unwrap());
}

/// T25.1: a signature that names a type generated later.
#[test]
fn signatures_can_name_types_that_are_generated_later() {
    let project = Project::new(&[
        (
            "make.lynx",
            &processor(
                "context.emit(d, \"class \" + d.name() + \"Helper\\n{\\n}\\n\\n@Make2\\nclass Extra\\n{\\n    public \" + d.name() + \"Helper? helper;\\n}\");",
            )
            .replace(
                "import {",
                "@Processor(\"Second\")
export annotation Make2
{
}

class Second implements AnnotationProcessor
{
    @Override
    public void process(ProcessingContext context)
    {
        for (TypeDeclaration type : context.annotatedTypes(\"Make2\"))
        {
            // In the second round, the type of the first round's field is known.
            context.emit(type, \"final boolean KNOWN = \" + type.fields().get(0).type().isResolved() + \";\");
        }
    }
}
import {",
            )
            .replace("Processor }", "Processor, TypeDeclaration }"),
        ),
        (
            "main.lynx",
            "import { Make, Make2 } from \"./make.lynx\";

@Make
class Point
{
    public PointHelper? helper;
}

PointHelper make(PointHelper given)
{
    return given;
}

void main()
{
    println(KNOWN);
    make(new PointHelper());
}
",
        ),
    ]);
    // Imports come before declarations.
    let source = std::fs::read_to_string(project.0.join("make.lynx")).unwrap();
    let (first, rest) = source.split_once("\nimport {").unwrap();
    let (import, rest) = rest.split_once('\n').unwrap();
    std::fs::write(
        project.0.join("make.lynx"),
        format!("import {{{import}\n\n{first}\n{rest}"),
    )
    .unwrap();
    project.ir();
    assert!(
        project.generated().contains("KNOWN = true"),
        "{}",
        project.generated()
    );
}

#[test]
fn rounds_that_never_end_are_an_error() {
    let project = made("context.emit(d, \"@Make\\nclass \" + d.name() + \"X\\n{\\n}\");");
    insta::assert_snapshot!(project.errors());
}

#[test]
fn a_name_that_exists_is_declared_twice() {
    let project = made("context.emit(d, \"void main()\\n{\\n}\\n\\nclass Point\\n{\\n}\");");
    insta::assert_snapshot!(project.errors());
}

#[test]
fn syntax_and_type_errors_point_into_the_generated_code() {
    let project = made("context.emit(d, \"integer broken() { return 1 }\");");
    insta::assert_snapshot!(project.errors());
    let project = made("context.emit(d, \"integer broken()\\n{\\n    return \\\"text\\\";\\n}\");");
    insta::assert_snapshot!(project.errors());
    let project = made("context.emit(d, \"import { A } from \\\"./nowhere.lynx\\\";\");");
    insta::assert_snapshot!(project.errors());
}

#[test]
fn processors_report_errors_and_warnings() {
    let project = made("context.error(d, \"no \" + d.kind() + \" can be made\");");
    insta::assert_snapshot!(project.errors());
    let project = made("context.warning(d, \"slow\"); println(\"seen \" + d.name());");
    let compiled = project.compile_with(&Packages::default());
    assert!(compiled.program.is_some());
    insta::assert_snapshot!(project.rendered(&compiled));
}

#[test]
fn exceptions_stop_the_build_with_a_trace() {
    let project = made("integer[] none = []; println(none[3]);");
    insta::assert_snapshot!(project.errors());
}

#[test]
fn endless_loops_and_allocation_reach_the_limits() {
    let limits = ProcessorLimits {
        steps: 2_000_000,
        memory: 50_000_000,
    };
    let packages = Packages(Default::default(), limits);
    let project = made("while (true)\n{\n}");
    let text = project.rendered(&project.compile_with(&packages));
    assert!(
        text.contains("[E0152]") && text.contains("more than 2000000 instructions"),
        "{text}"
    );
    // A `catch` cannot hide it.
    let grow = "try { string text = \"xxxxxxxx\"; while (true) { text = text + text; } } catch (Exception e) { }";
    let project = made(grow);
    let text = project.rendered(&project.compile_with(&packages));
    assert!(
        text.contains("[E0152]") && text.contains("more than 50000000 bytes"),
        "{text}"
    );
    let project = made("integer[] big = new integer[2000000000];");
    let text = project.rendered(&project.compile_with(&packages));
    assert!(text.contains("more than 50000000 bytes"), "{text}");
}

#[test]
fn processors_cannot_reach_the_machine() {
    let uses = [
        ("lynx:filesystem", "read", "read(\"main.lynx\")"),
        ("lynx:filesystem", "exists", "exists(\"main.lynx\")"),
        (
            "lynx:process",
            "run",
            "run(\"hostname\", new List<string>())",
        ),
        ("lynx:system", "environment", "environment(\"PATH\")"),
    ];
    for (module, name, call) in uses {
        let source = processor(&format!("{call};"));
        let source = format!(
            "import {{ {name} }} from \"{module}\";\nimport {{ List }} from \"lynx:collections\";\n{source}"
        );
        let project = Project::new(&[("make.lynx", &source), ("main.lynx", USER)]);
        let text = project.errors();
        assert!(
            text.contains("[E0152]") && text.contains("tried to use files, the network"),
            "{module} {name}: {text}"
        );
    }
}

#[test]
fn processors_cannot_use_generated_code() {
    let source = processor("context.emit(d, \"class Made\\n{\\n}\");")
        + "\n@Make\nclass Own\n{\n    public Made made = new Made();\n}\n";
    let project = Project::new(&[("make.lynx", &source), ("main.lynx", USER)]);
    insta::assert_snapshot!(project.errors());
}

/// T25.7: nothing of a processor is in the program.
#[test]
fn processors_are_not_in_programs() {
    let project = made("context.emit(d, \"string made()\\n{\\n    return \\\"made\\\";\\n}\");");
    std::fs::write(
        project.0.join("main.lynx"),
        USER.replace("void main()\n{\n", "void main()\n{\n    println(made());\n"),
    )
    .unwrap();
    insta::assert_snapshot!(project.ir());
}

#[test]
fn programs_cannot_run_lynx_compiler() {
    let project = Project::new(&[(
        "main.lynx",
        "import { SourceBuilder } from \"lynx:compiler\";

void main()
{
    SourceBuilder out = new SourceBuilder();
    println(out.line(\"x\").toString());
}
",
    )]);
    insta::assert_snapshot!(project.errors());
}

/// Processors usually come from packages, wherever these are on the machine.
#[test]
fn a_processor_from_a_package() {
    let package = Project::new(&[(
        "src/main.lynx",
        &processor("context.emit(d, \"final integer MADE = 1;\");"),
    )]);
    let user = USER.replace("./make.lynx", "maker");
    let project = Project::new(&[("main.lynx", &user)]);
    let mut packages = Packages::default();
    packages.0.insert(
        "maker".to_string(),
        lynx_driver::Package {
            root: package.0.join("src"),
            entry: "main.lynx".into(),
        },
    );
    let compiled = project.compile_with(&packages);
    assert!(
        compiled.program.is_some(),
        "{}",
        project.rendered(&compiled)
    );
    assert_eq!(
        compiled.generated[0].text,
        "// Generated by Maker (maker/main.lynx) for `Point` (main.lynx). Do not edit.\nfinal integer MADE = 1;\n"
    );
}

/// `den test` finds generated tests through the module they belong to.
#[test]
fn generated_tests_are_found() {
    let project = made(
        "context.emit(d, \"import { Test } from \\\"lynx:testing\\\";\\n@Test\\nvoid generatedTest()\\n{\\n}\");",
    );
    let main = project.0.join("main.lynx");
    let (_, _, tests) = lynx_driver::find_tests(&main, &Packages::default()).unwrap();
    let tests = tests.expect("it checks");
    assert_eq!(tests.len(), 1);
    assert_eq!(
        (tests[0].name.as_str(), tests[0].file.as_str()),
        ("generatedTest", "main.lynx")
    );
    assert_eq!(tests[0].line, 4, "the annotated declaration");
    let runner = lynx_driver::test_front_end(&main, &tests, Mode::Debug, &Packages::default());
    assert!(runner.program.is_some(), "{}", project.rendered(&runner));
}

/// The same program gives the same result, wherever it is.
#[test]
fn output_does_not_depend_on_the_directory() {
    let body = "context.emit(d, \"final string WHERE = \\\"\" + d.module() + \"\\\";\");";
    let (a, b) = (made(body), made(body));
    assert!(a.generated().contains("WHERE = \"main.lynx\""));
    assert_eq!(a.generated(), b.generated());
}
