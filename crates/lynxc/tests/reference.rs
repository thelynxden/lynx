//! The standard library's reference (`docs/reference`), which docs.lynxlang.dev shows.
//!
//! `library.json` is what `lynxc doc --stdlib --json` prints. `<module>.md` has the
//! explanations and examples: `## Name` or `## Type.member`, then text and code. Every
//! `java` block is a program, or statements that a `main` goes around, and the `output`
//! block after it is what it prints. Blocks marked `no-run` are only checked.
//!
//! `LYNX_UPDATE_REFERENCE=1 cargo test -p lynxc --test reference` writes `library.json` and
//! the outputs; look at the difference before keeping it. With `LYNX_REFERENCE_NATIVE=1`,
//! the examples run as compiled programs instead of in the interpreter, which takes minutes.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

fn directory() -> PathBuf {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    crates.parent().unwrap().join("docs/reference")
}

fn updating() -> bool {
    std::env::var_os("LYNX_UPDATE_REFERENCE").is_some()
}

fn read(path: &Path) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    text.replace("\r\n", "\n")
}

fn lynxc(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_lynxc"))
        .args(args)
        .env("NO_COLOR", "1")
        .output()
        .expect("lynxc starts")
}

fn library() -> serde_json::Value {
    let output = lynxc(&["doc", "--stdlib", "--json"]);
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

/// The modules with explanations. lynx:build and lynx:compiler have only what their source
/// says.
fn modules() -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(directory())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "md"))
        .collect();
    files.sort();
    files
}

#[test]
fn library_data_is_current() {
    let path = directory().join("library.json");
    let now = serde_json::to_string_pretty(&library()).unwrap() + "\n";
    if updating() {
        std::fs::write(&path, now).unwrap();
        return;
    }
    assert!(
        read(&path) == now,
        "docs/reference/library.json is old: run `LYNX_UPDATE_REFERENCE=1 cargo test -p lynxc --test reference`"
    );
}

#[test]
fn everything_public_is_explained() {
    let library = library();
    let mut problems = Vec::new();
    for path in modules() {
        let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
        let module = library
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["name"] == format!("lynx:{stem}"))
            .unwrap_or_else(|| panic!("there is no lynx:{stem}"));
        let mut public = HashSet::new();
        let mut known = HashSet::new();
        for entry in module["entries"].as_array().unwrap() {
            let name = entry["name"].as_str().unwrap();
            public.insert(name.to_string());
            for member in entry["members"].as_array().unwrap() {
                if member["kind"] != "method" {
                    continue;
                }
                let full = format!("{name}.{}", member["name"].as_str().unwrap());
                // What it overrides explains it.
                let signature = member["signature"].as_str().unwrap();
                if !signature.contains("@Override") {
                    public.insert(full.clone());
                }
                known.insert(full);
            }
        }
        known.extend(public.iter().cloned());
        let text = read(&path);
        let mut explained = HashSet::new();
        let mut parts = text.split("\n## ");
        parts.next();
        for part in parts {
            let name = part.lines().next().unwrap().to_string();
            // `declare` stands for what the compiler makes, such as `string.length`.
            if !known.contains(&name)
                && !part.contains("```declare")
                && name != "string"
                && !matches!(name.as_str(), "integer" | "array" | "enum")
            {
                problems.push(format!("{stem}.md explains `{name}`, which does not exist"));
            }
            if !part.contains("```java") {
                problems.push(format!("{stem}.md has no example of `{name}`"));
            }
            if !explained.insert(name.clone()) {
                problems.push(format!("{stem}.md explains `{name}` twice"));
            }
        }
        for name in public.difference(&explained) {
            problems.push(format!("{stem}.md does not explain `{name}`"));
        }
    }
    problems.sort();
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// The website stops with an error at a link to a page it does not have:
/// `/std/<module>/<Name>/<member>`.
#[test]
fn links_lead_to_pages() {
    let mut problems = Vec::new();
    let mut count = 0;
    for path in modules() {
        for link in read(&path).split("](/std/").skip(1) {
            let link = &link[..link.find([')', '#']).unwrap_or(link.len())];
            count += 1;
            let mut parts = link.splitn(2, '/');
            let module = directory().join(format!("{}.md", parts.next().unwrap()));
            let found = module.is_file()
                && parts.next().is_none_or(|name| {
                    let heading = format!("## {}", name.replacen('/', ".", 1));
                    !name.contains('.') && read(&module).lines().any(|line| line == heading)
                });
            if !found {
                problems.push(format!("{}: /std/{link}", path.display()));
            }
        }
    }
    assert!(count > 0);
    assert!(
        problems.is_empty(),
        "no such page:\n{}",
        problems.join("\n")
    );
}

/// An example, and where its output goes.
struct Example {
    module: usize,
    place: String,
    program: String,
    run: bool,
    /// After its code block, in the module's text.
    end: usize,
    /// The `output` block there is, with its fences.
    output: Option<std::ops::Range<usize>>,
}

/// The program an example stands for: its imports, and a `main` around the rest unless it
/// has one.
fn program(code: &str) -> String {
    if code.contains(" main()") {
        return format!("{code}\n");
    }
    let (imports, rest): (Vec<&str>, Vec<&str>) =
        code.lines().partition(|line| line.starts_with("import "));
    let body: String = rest.iter().map(|line| format!("    {line}\n")).collect();
    format!("{}\n\nvoid main()\n{{\n{body}}}\n", imports.join("\n"))
}

fn examples(module: usize, name: &str, text: &str) -> Vec<Example> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(found) = text[at..].find("```java") {
        let start = at + found;
        let code = start + text[start..].find('\n').unwrap() + 1;
        let end = code + text[code..].find("\n```").expect("the block ends") + "\n```".len();
        let heading = text[..start]
            .rfind("\n## ")
            .map_or("", |h| text[h + 4..].lines().next().unwrap_or_default());
        const OUTPUT: &str = "\n\n```output\n";
        let output = text[end..].starts_with(OUTPUT).then(|| {
            let body = end + OUTPUT.len();
            let close = if text[body..].starts_with("```") {
                body
            } else {
                body + text[body..].find("\n```").expect("the output ends") + 1
            };
            end..close + "```".len()
        });
        out.push(Example {
            module,
            place: format!("{name}: {heading}"),
            program: program(&text[code..end - "\n```".len()]),
            run: !text[start..code].contains("no-run"),
            end,
            output,
        });
        at = end;
    }
    out
}

#[test]
fn examples_print_what_the_reference_says() {
    let files = modules();
    let mut texts: Vec<String> = files.iter().map(|path| read(path)).collect();
    let mut all = Vec::new();
    for (index, path) in files.iter().enumerate() {
        let name = path.file_name().unwrap().to_string_lossy();
        all.extend(examples(index, &name, &texts[index]));
    }
    assert!(!all.is_empty());
    let work = Path::new(env!("CARGO_TARGET_TMPDIR")).join("reference");
    std::fs::create_dir_all(&work).unwrap();
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<(usize, Result<String, String>)>> = Mutex::default();
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get().div_ceil(2));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(example) = all.get(index) else {
                        return;
                    };
                    let file = work.join(format!("example{index}.lynx"));
                    std::fs::write(&file, &example.program).unwrap();
                    let path = file.to_str().unwrap();
                    let output = if example.run {
                        // The interpreter is much faster, but its mutexes do not lock.
                        let native = example.place.starts_with("threading.md")
                            || std::env::var_os("LYNX_REFERENCE_NATIVE").is_some();
                        let backend = if native { "c" } else { "interp" };
                        lynxc(&["run", "--backend", backend, path])
                    } else {
                        lynxc(&["check", path])
                    };
                    let printed = String::from_utf8_lossy(&output.stdout).replace("\r\n", "\n");
                    let errors = String::from_utf8_lossy(&output.stderr).into_owned();
                    let result = if output.status.success() && errors.is_empty() {
                        Ok(printed)
                    } else {
                        Err(format!("{printed}{errors}"))
                    };
                    results.lock().unwrap().push((index, result));
                }
            });
        }
    });
    let mut results = results.into_inner().unwrap();
    // From the end of each text, so that earlier positions stay right.
    results.sort_by_key(|(index, _)| std::cmp::Reverse(*index));
    let mut problems = Vec::new();
    for (index, result) in results {
        let example = &all[index];
        let printed = match result {
            Ok(printed) => printed,
            Err(error) => {
                problems.push(format!(
                    "== {}\n{error}\n{}",
                    example.place, example.program
                ));
                continue;
            }
        };
        if !example.run {
            continue;
        }
        let line = if printed.is_empty() || printed.ends_with('\n') {
            ""
        } else {
            "\n"
        };
        let block = format!("\n\n```output\n{printed}{line}```");
        let text = &mut texts[example.module];
        let range = example.output.clone().unwrap_or(example.end..example.end);
        if text[range.clone()] == block {
            continue;
        }
        if updating() {
            text.replace_range(range, &block);
        } else {
            problems.push(format!(
                "== {} prints{block}\nbut the reference says{}",
                example.place, &text[range]
            ));
        }
    }
    if updating() {
        for (path, text) in files.iter().zip(&texts) {
            std::fs::write(path, text).unwrap();
        }
    }
    problems.reverse();
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
