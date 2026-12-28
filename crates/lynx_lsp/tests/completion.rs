//! What completion offers at the cursor, `|`, in small programs: `expect` lists labels that
//! must be there, and with `!` ones that must not. `(import)` after a label means that it
//! comes with an import, `= text` what it inserts, and `: text` its detail.

use lsp_server::{Connection, Message, Notification, Request, RequestId};
use lsp_types::{CompletionItem, CompletionTextEdit};
use serde_json::{Value, json};

struct Client {
    connection: Connection,
    next: i32,
    server: std::thread::JoinHandle<()>,
    root: String,
    dir: std::path::PathBuf,
}

impl Client {
    fn start(name: &str) -> Client {
        let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("shapes.lynx"), SHAPES).unwrap();
        let json = include_str!("../../../tests/run/processors/json.lynx");
        std::fs::write(root.join("json.lynx"), json).unwrap();
        std::fs::write(root.join("lynx.yaml"), "").unwrap();
        let uri = lynx_lsp::position::path_to_uri(&std::path::absolute(&root).unwrap());
        let (connection, server) = Connection::memory();
        let reference = root.join("reference");
        let server = std::thread::spawn(move || {
            lynx_lsp::run_with(&server, Box::new(|_| None), reference).unwrap();
        });
        let mut client = Client {
            connection,
            next: 0,
            server,
            root: uri.clone(),
            dir: root,
        };
        client.request(
            "initialize",
            json!({ "rootUri": uri, "capabilities": { "textDocument": { "completion": {
                "completionItem": { "snippetSupport": true } } } } }),
        );
        client.notify("initialized", json!({}));
        client
    }

    fn notify(&self, method: &str, params: serde_json::Value) {
        let message = Notification::new(method.to_string(), params);
        self.connection.sender.send(message.into()).unwrap();
    }

    fn request(&mut self, method: &str, params: serde_json::Value) -> serde_json::Value {
        self.next += 1;
        let id = RequestId::from(self.next);
        let message = Request::new(id.clone(), method.to_string(), params);
        self.connection.sender.send(message.into()).unwrap();
        loop {
            if let Message::Response(response) = self.connection.receiver.recv().unwrap()
                && response.id == id
            {
                let response = serde_json::to_value(response).unwrap();
                assert!(response["error"].is_null(), "{response}");
                return response["result"].clone();
            }
        }
    }

    /// The items at `|` in `code`, and whether typing on asks again.
    fn complete(&mut self, code: &str) -> (Vec<CompletionItem>, bool) {
        self.complete_after(code, json!({ "triggerKind": 1 }))
    }

    /// What pops up by itself once `trigger` is typed.
    fn typed(&mut self, code: &str, trigger: &str) -> Vec<CompletionItem> {
        let context = json!({ "triggerKind": 2, "triggerCharacter": trigger });
        self.complete_after(code, context).0
    }

    fn complete_after(&mut self, code: &str, context: Value) -> (Vec<CompletionItem>, bool) {
        let at = code.find('|').expect("a cursor");
        let text = code.replacen('|', "", 1);
        let line = text[..at].matches('\n').count();
        let character = at - text[..at].rfind('\n').map_or(0, |n| n + 1);
        let name = format!("case{}.lynx", self.next);
        let uri = format!("{}/{name}", self.root);
        // A file finds its neighbors once it is saved.
        std::fs::write(self.dir.join(&name), &text).unwrap();
        self.notify(
            "textDocument/didOpen",
            json!({ "textDocument": { "uri": uri, "languageId": "lynx", "version": 1, "text": text } }),
        );
        let result = self.request(
            "textDocument/completion",
            json!({ "textDocument": { "uri": uri }, "position": { "line": line, "character": character }, "context": context }),
        );
        self.notify(
            "textDocument/didClose",
            json!({ "textDocument": { "uri": uri } }),
        );
        std::fs::remove_file(self.dir.join(&name)).unwrap();
        let incomplete = result["isIncomplete"].as_bool().unwrap_or(false);
        let items = if result.is_object() {
            result["items"].clone()
        } else {
            result
        };
        (
            serde_json::from_value(items).unwrap_or_default(),
            incomplete,
        )
    }

    fn stop(mut self) {
        self.request("shutdown", json!(null));
        self.notify("exit", json!(null));
        self.server.join().unwrap();
    }
}

fn inserted(item: &CompletionItem) -> &str {
    match &item.text_edit {
        Some(CompletionTextEdit::Edit(edit)) => &edit.new_text,
        _ => item.insert_text.as_ref().unwrap_or(&item.label),
    }
}

/// What is wrong with `items`, for one expectation.
fn problem(items: &[CompletionItem], expect: &str) -> Option<String> {
    if let Some(label) = expect.strip_prefix('!') {
        let there = if label == "*" {
            !items.is_empty()
        } else {
            items.iter().any(|i| i.label == label)
        };
        return there.then(|| format!("offers {label}"));
    }
    let (label, rest) = expect.split_once(' ').unwrap_or((expect, ""));
    let matching: Vec<_> = items.iter().filter(|i| i.label == label).collect();
    let Some(item) = matching.first() else {
        return Some(format!("lacks {label}"));
    };
    if rest == "(import)" {
        return matching
            .iter()
            .all(|i| i.additional_text_edits.is_none())
            .then(|| format!("{label} has no import"));
    }
    if matching
        .iter()
        .filter(|i| i.additional_text_edits.is_none())
        .count()
        > 1
    {
        return Some(format!("offers {label} more than once"));
    }
    if let Some(text) = rest.strip_prefix("= ") {
        return (inserted(item) != text).then(|| format!("{label} inserts {:?}", inserted(item)));
    }
    if let Some(text) = rest.strip_prefix(": ") {
        let detail = item.detail.as_deref().unwrap_or("nothing");
        return (detail != text).then(|| format!("{label} says {detail:?}"));
    }
    if rest == "first" {
        let key = |i: &CompletionItem| i.sort_text.clone().unwrap_or_else(|| i.label.clone());
        let first = items.iter().min_by_key(|i| key(i)).unwrap();
        return (first.label != label).then(|| format!("{} is before {label}", first.label));
    }
    None
}

const SHAPES: &str = r#"
/** A circle. */
export class Circle
{
    public double radius = 1.0;
    private integer secret = 2;

    public static Circle unit()
    {
        return new Circle();
    }

    /** Its area. */
    public double area(double scale)
    {
        return radius * scale + secret;
    }
}

export enum Fill
{
    SOLID,
    EMPTY
}

export integer count = 3;

/** Draws a circle. */
export void draw(Circle circle)
{
}

export default class Canvas
{
}

void hidden()
{
}
"#;

#[test]
fn offers_what_fits() {
    let mut client = Client::start("completion");
    let mut wrong = Vec::new();
    for (code, expect) in CASES {
        let (items, _) = client.complete(code);
        for expect in *expect {
            if let Some(problem) = problem(&items, expect) {
                let mut labels: Vec<_> = items.iter().map(|i| i.label.as_str()).collect();
                labels.truncate(12);
                wrong.push(format!("{problem}: {}\n    {labels:?}", code.trim()));
            }
        }
    }
    client.stop();
    assert!(
        wrong.is_empty(),
        "{} wrong\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

#[test]
fn quotes_and_slashes_only_open_import_paths() {
    let mut client = Client::start("completion-triggers");
    let main = |code: &str| format!("void main()\n{{\n    {code}\n}}\n");
    for (code, trigger) in [
        ("string s = \"a\"|", "\""),
        ("string s = \"|", "\""),
        ("double half = 1.0 /|", "/"),
    ] {
        assert!(client.typed(&main(code), trigger).is_empty(), "{code}");
    }
    assert!(!client.typed("import { List } from \"|", "\"").is_empty());
    // Asking for it still works.
    assert!(!client.complete(&main("string s = \"a\" |")).0.is_empty());
    client.stop();
}

#[test]
fn asks_again_until_a_name_is_started() {
    let mut client = Client::start("completion-again");
    // Imports are offered only once there is something to look for.
    assert!(client.complete("void main()\n{\n    |\n}\n").1);
    assert!(!client.complete("void main()\n{\n    pr|\n}\n").1);
    client.stop();
}

const CASES: &[(&str, &[&str])] = &[
    // Imports.
    (
        "import * as shapes from \"./shapes.lynx\";\nvoid main()\n{\n    sha|\n}\n",
        &["shapes"],
    ),
    (
        "import * as shapes from \"./shapes.lynx\";\nvoid main()\n{\n    |\n}\n",
        &["shapes : module \"./shapes.lynx\""],
    ),
    (
        "import * as shapes from \"./shapes.lynx\";\nvoid main()\n{\n    shapes.|\n}\n",
        &["Circle", "Fill", "count", "draw", "!hidden", "!println"],
    ),
    (
        "import * as shapes from \"./shapes.lynx\";\nvoid main()\n{\n    shapes.Circle.|\n}\n",
        &["unit", "!area", "!Circle"],
    ),
    (
        "import * as shapes from \"./shapes.lynx\";\nvoid main()\n{\n    var f = shapes.Fill.|;\n}\n",
        &["SOLID", "EMPTY", "values"],
    ),
    (
        "import * as shapes from \"./shapes.lynx\";\nvoid main()\n{\n    shapes.|\n    println(\"after\");\n}\n",
        &["Circle", "draw"],
    ),
    (
        "import * as shapes from \"./shapes.lynx\";\nvoid show(sha|)\n{\n}\n",
        &["shapes"],
    ),
    (
        "import * as shapes from \"./shapes.lynx\";\nvoid show(shapes.|)\n{\n}\n",
        &["Circle", "Fill", "!draw", "!count"],
    ),
    (
        "import * as shapes from \"./shapes.lynx\";\nvoid main()\n{\n    var c = new shapes.|;\n}\n",
        &["Circle", "!draw"],
    ),
    (
        "import * as shapes from \"./shapes.lynx\";\nvoid main()\n{\n    shapes.draw(shapes.Circle.unit().|);\n}\n",
        &["area", "radius", "!secret", "!unit"],
    ),
    (
        "import { Circle, draw, Fill, count } from \"./shapes.lynx\";\nvoid main()\n{\n    |\n}\n",
        &[
            "Circle : class Circle",
            "draw : void draw(Circle circle)",
            "Fill : enum Fill",
            "count : integer count",
        ],
    ),
    (
        "import { Circle as Round } from \"./shapes.lynx\";\nvoid main()\n{\n    Round.|\n}\n",
        &["unit", "!radius"],
    ),
    (
        "import { Circle as Round } from \"./shapes.lynx\";\nvoid main()\n{\n    Rou|\n}\n",
        &["Round", "!Circle"],
    ),
    (
        "import Canvas from \"./shapes.lynx\";\nvoid main()\n{\n    Can|\n}\n",
        &["Canvas"],
    ),
    (
        "import { | } from \"./shapes.lynx\";\n",
        &["Circle = Circle", "draw = draw", "!hidden"],
    ),
    ("void main()\n{\n    Circ|\n}\n", &["Circle (import)"]),
    // Members.
    (
        "import { Circle } from \"./shapes.lynx\";\nvoid main()\n{\n    Circle? c = null;\n    c?.|\n}\n",
        &["area", "radius", "!secret"],
    ),
    (
        "import { Circle } from \"./shapes.lynx\";\nvoid main()\n{\n    Circle? c = null;\n    c.|\n}\n",
        &["radius = ?.radius", "area = ?.area($0)"],
    ),
    (
        "import { Circle } from \"./shapes.lynx\";\nvoid use(Circle? c)\n{\n    if (c != null)\n    {\n        c.|\n    }\n}\n",
        &["radius = radius"],
    ),
    (
        "void main()\n{\n    string s = \"a\";\n    s.|\n}\n",
        &[
            "length : integer length()",
            "substring : string substring(integer start, integer end)",
            "length = length()",
            "substring = substring($0)",
        ],
    ),
    (
        "void main()\n{\n    integer[] a = [1];\n    a.|\n}\n",
        &["length : integer length()", "!substring"],
    ),
    (
        "void main()\n{\n    integer[] a = [1];\n    a[0].|\n}\n",
        &["compareTo", "!length"],
    ),
    ("void main()\n{\n    \"text\".|\n}\n", &["length"]),
    (
        "void main()\n{\n    \"text\".trim().to|\n}\n",
        &["toUpperCase"],
    ),
    (
        "import { List } from \"lynx:collections\";\nvoid main()\n{\n    List<string> l = new List<string>();\n    l.|\n}\n",
        &[
            "add : void add(string item)",
            "get : string get(integer index)",
        ],
    ),
    (
        "import { List } from \"lynx:collections\";\nvoid main()\n{\n    List<string> l = new List<string>();\n    l.get(0).|\n}\n",
        &["trim"],
    ),
    (
        "import { List } from \"lynx:collections\";\nvoid main()\n{\n    List<string> l = new List<string>();\n    for (var each : l)\n    {\n        each.|\n    }\n}\n",
        &["trim"],
    ),
    (
        "class A\n{\n    private integer hidden = 1;\n    protected integer kept = 1;\n    public integer open = 1;\n}\nvoid main()\n{\n    new A().|\n}\n",
        &["open", "!hidden", "!kept", "toString"],
    ),
    (
        "class A\n{\n    private integer hidden = 1;\n    protected integer kept = 1;\n}\nclass B extends A\n{\n    void go()\n    {\n        this.|\n    }\n}\n",
        &["kept", "!hidden", "go"],
    ),
    (
        "class A\n{\n    public integer one()\n    {\n        return 1;\n    }\n}\nclass B extends A\n{\n    void go()\n    {\n        super.|\n    }\n}\n",
        &["one", "!go"],
    ),
    (
        "class A\n{\n    private integer own = 1;\n    void go(A other)\n    {\n        other.|\n    }\n}\n",
        &["own"],
    ),
    (
        "interface Shape\n{\n    double area();\n}\nvoid use<T extends Shape>(T value)\n{\n    value.|\n}\n",
        &["area"],
    ),
    (
        "void go(integer a)\n{\n}\nclass A\n{\n    public void put(integer a)\n    {\n    }\n    public void put(string a)\n    {\n    }\n}\nvoid main()\n{\n    new A().|\n}\n",
        &["put : void put(integer a) (+1 overload)"],
    ),
    (
        "enum Color\n{\n    RED\n}\nvoid main()\n{\n    Color c = Color.RED;\n    c.|\n}\n",
        &["name", "ordinal", "!RED"],
    ),
    (
        "void main()\n{\n    string s = \"\";\n    s.le|(1);\n}\n",
        &["length = length"],
    ),
    // Names in scope.
    (
        "void main()\n{\n    {\n        integer inner = 1;\n    }\n    integer outer = 1;\n    |\n    integer later = 1;\n}\n",
        &[
            "outer : integer outer",
            "!inner",
            "!later",
            "main",
            "println",
        ],
    ),
    (
        "void main()\n{\n    for (integer i = 0; i < 3; i++)\n    {\n    }\n    |\n}\n",
        &["!i"],
    ),
    (
        "void main()\n{\n    for (integer i = 0; i < 3; i++)\n    {\n        |\n    }\n}\n",
        &["i"],
    ),
    (
        "void main()\n{\n    for (integer i = 0; |; i++)\n    {\n    }\n}\n",
        &["i"],
    ),
    (
        "void main()\n{\n    try\n    {\n    }\n    catch (Exception problem)\n    {\n        |\n    }\n}\n",
        &["problem : Exception problem"],
    ),
    (
        "void main()\n{\n    try\n    {\n    }\n    catch (Exception problem)\n    {\n    }\n    |\n}\n",
        &["!problem"],
    ),
    (
        "void use(Function<integer, integer> f)\n{\n}\nvoid main()\n{\n    use(value -> |);\n}\n",
        &["value"],
    ),
    (
        "void use(Function<integer, integer> f)\n{\n}\nvoid main()\n{\n    use((integer value) -> value);\n    |\n}\n",
        &["!value", "use"],
    ),
    (
        "void show(integer size)\n{\n    println(si|);\n}\n",
        &["size"],
    ),
    ("T first<T>(T one)\n{\n    |\n}\n", &["T", "one"]),
    (
        "class Box<T>\n{\n    private |\n}\n",
        &["T", "string", "static", "!while", "!return"],
    ),
    (
        "class A\n{\n    integer size = 1;\n    static integer total = 0;\n    integer grow(integer by)\n    {\n        |\n    }\n}\n",
        &[
            "size : integer size",
            "grow : integer grow(integer by)",
            "total",
            "by",
            "this",
        ],
    ),
    (
        "class A\n{\n    integer size = 1;\n    static integer total = 0;\n    static void go()\n    {\n        |\n    }\n}\n",
        &["total", "go", "!size", "!this"],
    ),
    (
        "void main()\n{\n    integer size = 1;\n    integer x = size + |;\n}\n",
        &["size", "!x", "new", "!class", "!import", "!while"],
    ),
    // What was meant first.
    (
        "integer apple = 1;\nstring banana = \"\";\nvoid main()\n{\n    string cherry = \"\";\n    string s = |;\n}\n",
        &["cherry first"],
    ),
    (
        "void take(boolean yes)\n{\n}\nvoid main()\n{\n    integer a = 1;\n    boolean b = true;\n    take(|);\n}\n",
        &["b first"],
    ),
    (
        "enum Color\n{\n    RED,\n    BLUE\n}\nvoid main()\n{\n    Color c = |;\n}\n",
        &["Color.RED", "Color.BLUE"],
    ),
    (
        "enum Color\n{\n    RED,\n    BLUE\n}\nvoid use(Color c)\n{\n    if (c == |)\n    {\n    }\n}\n",
        &["Color.RED"],
    ),
    (
        "enum Color\n{\n    RED,\n    BLUE\n}\nColor pick()\n{\n    return |;\n}\n",
        &["Color.RED"],
    ),
    // Places.
    (
        "enum Color\n{\n    RED,\n    BLUE\n}\nvoid use(Color c)\n{\n    switch (c)\n    {\n        case RED -> println(1);\n        case |\n    }\n}\n",
        &["BLUE", "!RED", "!println", "!while"],
    ),
    (
        "void use(integer c)\n{\n    switch (c)\n    {\n        |\n    }\n}\n",
        &["case", "default", "!while", "!println"],
    ),
    ("void main()\n{\n    string s = \"pr|\";\n}\n", &["!*"]),
    ("void main()\n{\n    // pr|\n}\n", &["!*"]),
    ("void main()\n{\n    integer x = 12|;\n}\n", &["!*"]),
    ("void main()\n{\n    string na|\n}\n", &["!*"]),
    (
        "import { List } from \"lynx:collections\";\nvoid main()\n{\n    List<string> na|\n}\n",
        &["!*"],
    ),
    ("void main()\n{\n    string? na|\n}\n", &["!*"]),
    ("void main()\n{\n    var na|\n}\n", &["!*"]),
    ("void show(Exception e|)\n{\n}\n", &["!*"]),
    (
        "void main()\n{\n    Object o = \"\";\n    boolean b = o i|;\n}\n",
        &["is", "!if", "!import"],
    ),
    (
        "void main()\n{\n    Object o = \"\";\n    boolean b = o is |;\n}\n",
        &["string", "Exception", "!println", "!o", "!while"],
    ),
    (
        "class A\n{\n}\nvoid main()\n{\n    A a = new |;\n}\n",
        &["A first", "A = A()", "!println", "!a", "!while"],
    ),
    (
        "class A\n{\n    A(integer x)\n    {\n    }\n}\nvoid main()\n{\n    var a = new |;\n}\n",
        &["A = A($0)"],
    ),
    (
        "interface I\n{\n}\nclass A\n{\n}\nclass B |\n{\n}\n",
        &["extends", "implements", "!while", "!A"],
    ),
    (
        "interface I\n{\n}\nclass A\n{\n}\nclass B extends |\n{\n}\n",
        &["A", "!I", "!string", "!while", "!println"],
    ),
    (
        "interface I\n{\n}\nclass A\n{\n}\nclass B implements |\n{\n}\n",
        &["I", "!A", "!string"],
    ),
    (
        "import { List } from \"lynx:collections\";\nvoid main()\n{\n    List<|\n}\n",
        &["string", "List", "!println", "!while"],
    ),
    (
        "void main()\n{\n    try\n    {\n    }\n    catch (|\n}\n",
        &["Exception", "!println", "!string"],
    ),
    (
        "|\nvoid main()\n{\n}\n",
        &[
            "import", "class", "void", "string", "!while", "!return", "!this", "!println",
        ],
    ),
    (
        "void main()\n{\n    |\n}\n",
        &[
            "if",
            "while",
            "return",
            "var",
            "string",
            "println = println($0)",
            "!import",
            "!extends",
            "!class",
            "!case",
            "!break",
            "!this",
        ],
    ),
    (
        "void main()\n{\n    while (true)\n    {\n        |\n    }\n}\n",
        &["break", "continue"],
    ),
    (
        "void main()\n{\n    if (true)\n    {\n    }\n    el|\n}\n",
        &["else"],
    ),
    (
        "struct Point\n{\n    integer x;\n    integer y;\n}\nvoid main()\n{\n    Point p = Point { | };\n}\n",
        &["x = x: ", "y"],
    ),
    // Harder ones.
    (
        "void show(string[] all)\n{\n}\nvoid main()\n{\n    string s = \"\";\n    show([s.|(\"x\"), \"1\"]);\n}\n",
        &["trim"],
    ),
    (
        "void main()\n{\n    pri|\n}\n",
        &[
            "print : void print(T value)",
            "println : void println(T value) (+1 overload)",
        ],
    ),
    (
        "import { Json } from \"./json.lynx\";\n@Json\nclass Dog\n{\n    public string name = \"\";\n}\nvoid main()\n{\n    DogJson.|\n}\n",
        &["toJson = toJson($0)"],
    ),
    (
        "import { Json } from \"./json.lynx\";\n@Json\nclass Dog\n{\n    public string name = \"\";\n}\nvoid main()\n{\n    Dog|\n}\n",
        &["DogJson : class DogJson", "Dog"],
    ),
    (
        "export { | } from \"./shapes.lynx\";\n",
        &["Circle = Circle", "!hidden"],
    ),
    ("T most<T |\n", &["extends", "!class"]),
    (
        "T most<T extends |\n",
        &["Comparable", "string", "!println"],
    ),
    ("class Box<T|\n{\n}\n", &["!*"]),
    ("class Box<T extends List<|\n{\n}\n", &["string"]),
    ("void go(integer a, i|)\n{\n}\n", &["integer"]),
    (
        "import { List } from \"lynx:collections\";\nvoid main()\n{\n    List<integer> l = new List<i|>();\n}\n",
        &["integer"],
    ),
    ("import { Circle } f| \"./shapes.lynx\";\n", &["from"]),
    ("import * as shapes |", &["from", "!class"]),
    (
        "annotation Named\n{\n    string value() |;\n}\n",
        &["default", "!string"],
    ),
    (
        "void main()\n{\n    dra|\n}\n",
        &["draw = draw($0)", "draw (import)"],
    ),
    (
        "import * as shapes from \"./shapes.lynx\";\nvoid main()\n{\n    shapes.Fill f = |;\n}\n",
        &["shapes.Fill.SOLID"],
    ),
    (
        "import { Map } from \"lynx:collections\";\nvoid main()\n{\n    Map<string, integer[]> m = new Map<string, integer[]>();\n    m.|\n}\n",
        &["put : void put(string key, integer[] value)"],
    ),
    (
        "class Node\n{\n    public Node? next = null;\n    public string text = \"\";\n}\nvoid main()\n{\n    Node n = new Node();\n    println(n.next?.next?.|);\n}\n",
        &["text", "next"],
    ),
    (
        "class Node\n{\n    public Node next()\n    {\n        return this;\n    }\n}\nvoid main()\n{\n    new Node()\n        .next()\n        .|\n}\n",
        &["next"],
    ),
    (
        "void main()\n{\n    Function<integer, integer> f = (integer n) ->\n    {\n        integer twice = n * 2;\n        return |;\n    };\n}\n",
        &["twice", "n"],
    ),
    (
        "class A\n{\n    public integer size = 1;\n    public void go()\n    {\n        integer near = 1;\n        Action a = new Action()\n        {\n            integer inner = 2;\n            @Override\n            public void run()\n            {\n                |\n            }\n        };\n    }\n}\n",
        &["inner", "near", "run", "this", "!size", "!go"],
    ),
    (
        "void main()\n{\n    Object o = \"\";\n    if (o is string text)\n    {\n        text.|\n    }\n}\n",
        &["trim"],
    ),
    (
        "void main()\n{\n    Object o = \"\";\n    if (o is string text)\n    {\n        te|\n    }\n}\n",
        &["text"],
    ),
    (
        "integer total = 1;\nclass A\n{\n    integer total = to|\n}\n",
        &["total"],
    ),
    (
        "struct Point\n{\n    integer x;\n}\nvoid main()\n{\n    Point p = Point { x: | };\n}\n",
        &["main", "!import"],
    ),
    (
        "void main()\n{\n    if (1 < |)\n    {\n    }\n}\n",
        &["main", "!if"],
    ),
    (
        "void main()\n{\n    integer a = 1;\n    integer b = 2;\n    boolean c = a < b|;\n}\n",
        &["b"],
    ),
    (
        "Exception make()\n{\n    return new Exception(\"\");\n}\nvoid main()\n{\n    throw |;\n}\n",
        &["new", "make"],
    ),
    (
        "async Task<integer> one()\n{\n    return 1;\n}\nasync Task<void> main()\n{\n    integer x = |;\n}\n",
        &["await", "one"],
    ),
    (
        "@Deprecated(message = \"no\")\n|\n",
        &["class", "void", "!import"],
    ),
    ("class A\n{\n    @Override\n    |\n}\n", &["public"]),
    (
        "void main()\n{\n    println(\"é\");\n    pri|\n}\n",
        &["println"],
    ),
    ("void main()\n{\n    string s = \"a|", &["!*"]),
    ("void main()\n{\n    pri|", &["println"]),
    ("void main()\n{\n    string s = \"\";\n    s.|", &["trim"]),
    ("vo|", &["void"]),
    ("|", &["import", "class"]),
    (
        "void main()\n{\n    List<string> l = new Li|\n}\n",
        &["List (import)"],
    ),
    ("void show(Li|)\n{\n}\n", &["List (import)"]),
    ("void main()\n{\n    \"a\".Li|\n}\n", &["!List"]),
    (
        "void main()\n{\n    string s = \"\";\n    s.case|\n}\n",
        &["toUpperCase", "toLowerCase"],
    ),
    (
        "class A\n{\n    private A()\n    {\n    }\n    public static A make()\n    {\n        return new A();\n    }\n}\nvoid main()\n{\n    A a = A.|;\n}\n",
        &["make first"],
    ),
];
