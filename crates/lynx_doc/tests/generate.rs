//! `lynxc doc` on `tests/fixture`: the pages, their links, and what they leave out.

use std::path::{Path, PathBuf};

use lynx_doc::{Options, generate};

fn fixture() -> PathBuf {
    std::path::absolute(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixture")).unwrap()
}

/// Generates the fixture's documentation into a fresh directory named `name`.
fn pages(name: &str, private: bool) -> PathBuf {
    let root = fixture();
    let loaded = lynx_driver::load_program(&root.join("main.lynx"), &Default::default()).unwrap();
    assert!(!loaded.parsed.has_errors());
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&out);
    let options = Options {
        title: "Shapes".to_string(),
        private,
        version: "test".to_string(),
        library: false,
    };
    generate(
        &loaded.parsed.module,
        &loaded.sources,
        &root,
        &out,
        &options,
    )
    .unwrap();
    out
}

fn read(dir: &Path, file: &str) -> String {
    std::fs::read_to_string(dir.join(file)).unwrap()
}

#[test]
fn pages_for_the_exported_declarations() {
    let out = pages("doc-public", false);
    let mut files: Vec<String> = std::fs::read_dir(&out)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    files.sort();
    // main.lynx exports nothing, so it has no page.
    assert_eq!(
        files,
        [
            "index.html",
            "logo.png",
            "shapes.geometry.html",
            "style.css"
        ]
    );
    let geometry = read(&out, "shapes.geometry.html");
    assert!(
        !geometry.contains("helper"),
        "unexported functions are left out"
    );
    assert!(!geometry.contains("cached"), "private fields are left out");
    insta::assert_snapshot!("index", read(&out, "index.html"));
    insta::assert_snapshot!("geometry", geometry);
}

#[test]
fn private_documents_everything() {
    let out = pages("doc-private", true);
    let geometry = read(&out, "shapes.geometry.html");
    assert!(geometry.contains("id=\"helper\""));
    assert!(geometry.contains("cached"));
    assert!(out.join("main.html").is_file());
}

/// Every `href` names a page that exists and an `id` on it.
#[test]
fn every_link_resolves() {
    let out = pages("doc-links", true);
    for entry in std::fs::read_dir(&out).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "html") {
            continue;
        }
        let page = std::fs::read_to_string(&path).unwrap();
        for href in page
            .split("href=\"")
            .skip(1)
            .map(|rest| &rest[..rest.find('"').unwrap()])
        {
            let (file, anchor) = match href.split_once('#') {
                Some((file, anchor)) => (file, Some(anchor)),
                None => (href, None),
            };
            let target = if file.is_empty() {
                path.clone()
            } else {
                out.join(file)
            };
            assert!(target.is_file(), "{}: {href} names no page", path.display());
            if let Some(anchor) = anchor {
                let text = std::fs::read_to_string(&target).unwrap();
                assert!(
                    text.contains(&format!("id=\"{anchor}\"")),
                    "{}: {href} names no anchor",
                    path.display()
                );
            }
        }
    }
}

#[test]
fn html_in_a_comment_is_text() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("doc-html-src");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let dir = std::path::absolute(&dir).unwrap();
    std::fs::write(
        dir.join("main.lynx"),
        "/** Bold: <b>no</b> <script>alert(1)</script>. */\nexport void shout() {}\n\nvoid main() {}\n",
    )
    .unwrap();
    let loaded = lynx_driver::load_program(&dir.join("main.lynx"), &Default::default()).unwrap();
    let out = dir.join("doc");
    let options = Options {
        title: "<T>".to_string(),
        private: false,
        version: "test".to_string(),
        library: false,
    };
    generate(&loaded.parsed.module, &loaded.sources, &dir, &out, &options).unwrap();
    let page = read(&out, "main.html");
    assert!(page.contains("&lt;b&gt;no&lt;/b&gt;"), "{page}");
    assert!(!page.contains("<script>"));
    assert!(page.contains("<title>main - &lt;T&gt;</title>"));
}
