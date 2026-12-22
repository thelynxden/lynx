//! LSP protocol tests with recorded sessions (T22.4).
//!
//! Each `tests/sessions/<name>.json` holds the files of a small project and the messages a
//! client sends. The harness starts the server on an in-memory connection, initializes it,
//! sends the messages, and records every message the server sends back; the recording must
//! match `tests/snapshots/sessions__<name>.snap` (`cargo insta review` to update it).
//! `${ROOT}` in a session stands for the project directory's `file:` URI, and `${ROOT_PATH}`
//! in a file for its path. A project's `den-metadata.json` stands in for `den metadata`.

use std::path::{Path, PathBuf};

use lsp_server::{Connection, Message, Notification, Request, RequestId};

fn sessions_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/sessions")
}

/// Runs one session and returns its recording.
fn replay(name: &str, session: &serde_json::Value) -> String {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("lsp")
        .join(name);
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let root = std::path::absolute(&root).unwrap();
    let root_path = root.to_string_lossy().replace('\\', "/");
    if let Some(files) = session["files"].as_object() {
        for (file, text) in files {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let text = text.as_str().unwrap().replace("${ROOT_PATH}", &root_path);
            std::fs::write(path, text).unwrap();
        }
    }
    let root_uri = lynx_lsp::position::path_to_uri(&root);
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let repo_uri = lynx_lsp::position::path_to_uri(&std::path::absolute(repo).unwrap());

    let (client, server) = Connection::memory();
    let thread = std::thread::spawn(move || {
        let den: lynx_lsp::PackageSource = Box::new(|dir| {
            let json = std::fs::read(dir.join("den-metadata.json")).ok()?;
            lynx_lsp::packages_from_metadata(&json)
        });
        lynx_lsp::run_with(&server, den).map_err(|e| e.to_string())
    });
    let mut recording = String::new();
    let call = |method: &str, id: i32, params: serde_json::Value, recording: &mut String| {
        client
            .sender
            .send(Message::Request(Request::new(
                RequestId::from(id),
                method.to_string(),
                params,
            )))
            .unwrap();
        // Everything the server sends until the response, which ends the exchange.
        loop {
            let message = client.receiver.recv().unwrap();
            let done = matches!(&message, Message::Response(r) if r.id == RequestId::from(id));
            let text = serde_json::to_string_pretty(&message).unwrap();
            let text = text
                .replace(&root_uri, "${ROOT}")
                .replace(&repo_uri, "${REPO}");
            recording.push_str(&format!("<-- {text}\n"));
            if done {
                break;
            }
        }
    };
    let notify = |method: &str, params: serde_json::Value| {
        client
            .sender
            .send(Message::Notification(Notification::new(
                method.to_string(),
                params,
            )))
            .unwrap();
    };

    let initialize = serde_json::json!({ "capabilities": {}, "rootUri": root_uri });
    call("initialize", 0, initialize, &mut String::new());
    notify("initialized", serde_json::json!({}));
    for message in session["messages"]
        .as_array()
        .expect("a session has messages")
    {
        let text = serde_json::to_string(message)
            .unwrap()
            .replace("${ROOT}", &root_uri);
        let message: serde_json::Value = serde_json::from_str(&text).unwrap();
        let method = message["method"].as_str().unwrap();
        let params = message["params"].clone();
        match message["id"].as_i64() {
            Some(id) => {
                recording.push_str(&format!("--> {method} ({id})\n"));
                call(method, id as i32, params, &mut recording);
            }
            None => {
                recording.push_str(&format!("--> {method}\n"));
                notify(method, params);
            }
        }
    }
    recording.push_str("--> shutdown (999)\n");
    call("shutdown", 999, serde_json::Value::Null, &mut recording);
    notify("exit", serde_json::Value::Null);
    thread.join().unwrap().unwrap();
    recording
}

#[test]
fn sessions() {
    let mut names: Vec<String> = std::fs::read_dir(sessions_dir())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .map(|path| path.file_stem().unwrap().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert!(!names.is_empty());
    for name in names {
        let text = std::fs::read_to_string(sessions_dir().join(format!("{name}.json"))).unwrap();
        let session: serde_json::Value =
            serde_json::from_str(&text).unwrap_or_else(|e| panic!("{name}.json: {e}"));
        let recording = replay(&name, &session);
        insta::assert_snapshot!(name, recording);
    }
}

#[test]
fn initialize_announces_the_capabilities() {
    let capabilities = serde_json::to_string_pretty(&lynx_lsp::capabilities()).unwrap();
    insta::assert_snapshot!(capabilities);
}
