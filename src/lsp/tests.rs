use std::fs;
use std::io::{BufReader, PipeWriter};
use std::time::{Duration, Instant};

use super::*;
use crate::editor::highlight::Highlighter;
use crate::lsp::completion::TextEdit;
use crate::panels::search::{FileFound, Found};
use crate::testing::TempDir;

pub struct Peer {
    messages: std::sync::mpsc::Receiver<Value>,
    writer: PipeWriter,
}

impl Peer {
    pub fn next(&mut self) -> Value {
        self.messages
            .recv_timeout(Duration::from_secs(5))
            .expect("no message from the editor")
    }

    pub fn try_next(&mut self) -> Option<Value> {
        self.messages.try_recv().ok()
    }

    pub fn send(&mut self, message: Value) {
        transport::write(&mut self.writer, &message).unwrap();
    }

    pub fn answer_initialize(&mut self) {
        self.answer_initialize_with(json!({}));
    }

    pub fn answer_initialize_with(&mut self, capabilities: Value) {
        let initialize = self.next();
        assert_eq!(initialize["method"], "initialize");
        self.send(
            json!({"jsonrpc": "2.0", "id": initialize["id"], "result": {"capabilities": capabilities}}),
        );
    }
}

pub fn connect(root: &Path) -> (Server, Peer) {
    let (from_server, to_peer) = std::io::pipe().unwrap();
    let (from_peer, to_server) = std::io::pipe().unwrap();
    let server = Server::connect(from_peer, to_peer, root, egui::Context::default());
    let (sender, messages) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(from_server);
        while let Ok(Some(message)) = transport::read(&mut reader) {
            if sender.send(message).is_err() {
                break;
            }
        }
    });
    let peer = Peer {
        messages,
        writer: to_server,
    };
    (server, peer)
}

fn lsp_with_peer(dir: &TempDir) -> (Lsp, Peer) {
    let (server, peer) = connect(dir.path());
    let mut lsp = Lsp::new(dir.path().to_path_buf());
    lsp.connect("Kotlin", server);
    (lsp, peer)
}

fn status(lsp: &Lsp) -> Option<String> {
    lsp.statuses().first().map(|item| item.text.clone())
}

fn ready(lsp: &mut Lsp, peer: &mut Peer) {
    peer.answer_initialize();
    poll_until(lsp, |lsp| status(lsp).is_none());
    assert_eq!(peer.next()["method"], "initialized");
}

fn started_with(dir: &TempDir, capabilities: Value) -> (Lsp, Peer) {
    let (mut lsp, mut peer) = lsp_with_peer(dir);
    peer.answer_initialize_with(capabilities);
    poll_until(&mut lsp, |lsp| status(lsp).is_none());
    assert_eq!(peer.next()["method"], "initialized");
    lsp.sync("a.kt", &Buffer::new("fun  main( ) {}\nval x = y\n"));
    peer.next();
    (lsp, peer)
}

fn started(dir: &TempDir) -> (Lsp, Peer) {
    let (mut lsp, mut peer) = lsp_with_peer(dir);
    ready(&mut lsp, &mut peer);
    (lsp, peer)
}

fn poll_until(lsp: &mut Lsp, done: impl Fn(&Lsp) -> bool) -> Vec<Event> {
    let start = Instant::now();
    let mut events = Vec::new();
    loop {
        events.extend(lsp.poll());
        if done(lsp) {
            return events;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn next_while_polling(lsp: &mut Lsp, peer: &mut Peer) -> Value {
    let start = Instant::now();
    loop {
        lsp.poll();
        if let Some(message) = peer.try_next() {
            return message;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn events_until(lsp: &mut Lsp, count: usize) -> Vec<Event> {
    let start = Instant::now();
    let mut events = Vec::new();
    while events.len() < count {
        events.extend(lsp.poll());
        assert!(start.elapsed() < Duration::from_secs(5), "timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
    events
}

#[test]
fn knows_the_language_of_a_file() {
    assert_eq!(
        language_of("src/Main.kt").map(|(l, id)| (l.name, id)),
        Some(("Kotlin", "kotlin"))
    );
    assert_eq!(
        language_of("build.gradle.kts").map(|(_, id)| id),
        Some("kotlin")
    );
    assert_eq!(
        language_of("web/App.tsx").map(|(l, id)| (l.name, id)),
        Some(("TypeScript", "typescriptreact"))
    );
    assert_eq!(
        language_of("src/routes/+page.svelte").map(|(l, id)| (l.name, id)),
        Some(("Svelte", "svelte"))
    );
    assert!(language_of("README.md").is_none());
    assert!(language_of("Makefile").is_none());
}

#[test]
fn turns_paths_into_uris_and_back() {
    let path = Path::new("/work/my project/Ä.kt");
    assert_eq!(uri(path), "file:///work/my%20project/%C3%84.kt");
    assert_eq!(path_of(&uri(path)).unwrap(), path);
    assert_eq!(path_of("jar:file:///a.jar!/b.kt"), None);
}

#[test]
fn counts_columns_in_the_units_of_the_server() {
    let lines = vec!["a😀b".to_string()];
    assert_eq!(
        to_lsp(&lines, Pos::new(0, 2), Encoding::Utf16)["character"],
        3
    );
    assert_eq!(
        to_lsp(&lines, Pos::new(0, 2), Encoding::Utf32)["character"],
        2
    );
    let at = |character: usize, encoding| {
        from_lsp(
            &lines,
            &json!({"line": 0, "character": character}),
            encoding,
        )
    };
    assert_eq!(at(3, Encoding::Utf16), Pos::new(0, 2));
    assert_eq!(at(0, Encoding::Utf16), Pos::new(0, 0));
    assert_eq!(at(1, Encoding::Utf16), Pos::new(0, 1));
    assert_eq!(at(9, Encoding::Utf16), Pos::new(0, 3));
    assert_eq!(at(2, Encoding::Utf32), Pos::new(0, 2));
}

#[test]
fn opens_a_file_once_the_server_is_ready_and_sends_its_edits() {
    let dir = TempDir::new("lsp-sync");
    let (mut lsp, mut peer) = lsp_with_peer(&dir);
    let mut buffer = Buffer::new("fun main() {}\n");
    lsp.sync("a.kt", &buffer);
    lsp.sync("a.kt", &buffer);
    assert_eq!(
        status(&lsp).unwrap(),
        "Starting the Kotlin language server…"
    );

    ready(&mut lsp, &mut peer);
    let opened = peer.next();
    assert_eq!(opened["method"], "textDocument/didOpen");
    let document = &opened["params"]["textDocument"];
    assert_eq!(document["uri"], uri(&dir.path().join("a.kt")));
    assert_eq!(document["languageId"], "kotlin");
    assert_eq!(document["text"], "fun main() {}\n");

    buffer.type_text("// ");
    lsp.sync("a.kt", &buffer);
    let changed = peer.next();
    assert_eq!(changed["method"], "textDocument/didChange");
    assert_eq!(changed["params"]["textDocument"]["version"], 2);
    assert_eq!(
        changed["params"]["contentChanges"][0]["text"],
        "// fun main() {}\n"
    );

    lsp.saved("a.kt");
    assert_eq!(peer.next()["method"], "textDocument/didSave");
    lsp.close("a.kt");
    assert_eq!(peer.next()["method"], "textDocument/didClose");
    lsp.saved("a.kt");
    lsp.sync("b.txt", &buffer);
    lsp.hover("a.kt", Pos::default());
    lsp.sync("a.kt", &buffer);
    assert_eq!(peer.next()["method"], "textDocument/didOpen");
}

#[test]
fn shows_the_diagnostics_of_a_file_in_characters() {
    let dir = TempDir::new("lsp-diagnostics");
    let (mut lsp, mut peer) = started(&dir);
    lsp.sync("a.kt", &Buffer::new("val ä = 😀x\n"));
    peer.next();
    let range = |line, from, to| json!({"start": {"line": line, "character": from}, "end": {"line": line, "character": to}});
    peer.send(
        json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": {
            "uri": uri(&dir.path().join("a.kt")),
            "diagnostics": [
                {"range": range(0, 10, 11), "severity": 1, "message": "Unresolved reference 'x'"},
                {"range": range(0, 4, 5), "severity": 2, "message": "Unused variable"},
                {"range": range(0, 0, 3), "severity": 4, "message": "Hint"},
            ],
        }}),
    );
    poll_until(&mut lsp, |lsp| lsp.problem_count() > 0);
    let diagnostics = lsp.diagnostics("a.kt");
    assert_eq!(diagnostics.len(), 2);
    assert_eq!(
        (diagnostics[0].start, diagnostics[0].end),
        (Pos::new(0, 9), Pos::new(0, 10))
    );
    assert_eq!(diagnostics[0].severity, Severity::Error);
    assert!(diagnostics[0].covers(Pos::new(0, 9)));
    assert!(!diagnostics[0].covers(Pos::new(0, 10)));
    assert_eq!(
        lsp.report(None),
        "a.kt:1:10: error: Unresolved reference 'x'\na.kt:1:5: warning: Unused variable"
    );
    assert_eq!(lsp.report(Some("b.kt")), "No problems found in b.kt");

    peer.send(
        json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": {
            "uri": uri(&dir.path().join("a.kt")), "diagnostics": [],
        }}),
    );
    poll_until(&mut lsp, |lsp| lsp.problem_count() == 0);
    assert!(lsp.diagnostics("a.kt").is_empty());
}

#[test]
fn asks_for_hover_text_at_a_place() {
    let dir = TempDir::new("lsp-hover");
    let (mut lsp, mut peer) = started(&dir);
    lsp.sync("a.kt", &Buffer::new("😀 main()\n"));
    peer.next();
    lsp.hover("a.kt", Pos::new(0, 3));
    let request = peer.next();
    assert_eq!(request["method"], "textDocument/hover");
    assert_eq!(
        request["params"]["position"],
        json!({"line": 0, "character": 4})
    );
    peer.send(json!({"jsonrpc": "2.0", "id": request["id"], "result": {
        "contents": {"kind": "markdown", "value": "```kotlin\nfun main(): Unit\n```\n\nRuns it"},
    }}));
    let events = events_until(&mut lsp, 1);
    assert_eq!(
        events,
        [Event::Hover {
            path: "a.kt".to_string(),
            pos: Pos::new(0, 3),
            text: "```kotlin\nfun main(): Unit\n```\n\nRuns it".to_string(),
        }]
    );
}

#[test]
fn goes_to_a_definition_in_another_file() {
    let dir = TempDir::new("lsp-definition");
    dir.write("src/B.kt", "class 😀B\n");
    let (mut lsp, mut peer) = started(&dir);
    lsp.sync("a.kt", &Buffer::new("val b = B()\n"));
    peer.next();
    lsp.definition("a.kt", Pos::new(0, 8));
    let request = peer.next();
    assert_eq!(request["method"], "textDocument/definition");
    peer.send(json!({"jsonrpc": "2.0", "id": request["id"], "result": [{
        "targetUri": uri(&dir.path().join("src/B.kt")),
        "targetRange": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 9}},
        "targetSelectionRange": {"start": {"line": 0, "character": 8}, "end": {"line": 0, "character": 9}},
    }]}));
    let events = events_until(&mut lsp, 1);
    assert_eq!(
        events,
        [Event::Definition {
            path: "src/B.kt".to_string(),
            start: Pos::new(0, 7),
            end: Pos::new(0, 8),
        }]
    );
}

#[test]
fn finds_the_usages_of_a_name_by_file_and_line() {
    let dir = TempDir::new("lsp-usages");
    dir.write("src/B.kt", "class B\nval b = \"😀\" to B()\nval c = B()\n");
    let (mut lsp, mut peer) = started(&dir);
    lsp.sync("a.kt", &Buffer::new("val b = B()\n"));
    peer.next();
    lsp.usages("a.kt", Pos::new(0, 9));
    let request = peer.next();
    assert_eq!(request["method"], "textDocument/references");
    assert_eq!(request["params"]["position"]["character"], 9);
    assert_eq!(request["params"]["context"]["includeDeclaration"], false);
    let range = |line: u32, from: u32, to: u32| json!({"start": {"line": line, "character": from}, "end": {"line": line, "character": to}});
    let other = uri(&dir.path().join("src/B.kt"));
    peer.send(json!({"jsonrpc": "2.0", "id": request["id"], "result": [
        {"uri": other, "range": range(2, 8, 9)},
        {"uri": uri(&dir.path().join("a.kt")), "range": range(0, 8, 9)},
        {"uri": other, "range": range(1, 16, 17)},
        {"uri": "jar:///libs/b.jar!/B.kt", "range": range(0, 0, 1)},
    ]}));
    let found = |line, cols, text: &str| Found {
        line,
        cols,
        text: text.to_string(),
        spans: Highlighter::spans_of(Path::new("B.kt"), &[text.to_string()]).remove(0),
    };
    assert_eq!(found(0, 0..1, "val b = B()").spans[0], (0..3, "keyword"));
    assert_eq!(
        events_until(&mut lsp, 1),
        [Event::Usages {
            path: "a.kt".to_string(),
            name: "B".to_string(),
            found: vec![
                FileFound {
                    path: "a.kt".to_string(),
                    found: vec![found(0, 8..9, "val b = B()")],
                },
                FileFound {
                    path: "src/B.kt".to_string(),
                    found: vec![
                        found(1, 15..16, "val b = \"😀\" to B()"),
                        found(2, 8..9, "val c = B()"),
                    ],
                },
            ],
        }]
    );
}

#[test]
fn renames_a_name_with_the_edits_of_every_file() {
    let dir = TempDir::new("lsp-rename");
    dir.write("src/B.kt", "val b = \"😀\" + run()\n");
    let (mut lsp, mut peer) = started(&dir);
    lsp.sync("a.kt", &Buffer::new("fun run() = 1\n"));
    peer.next();
    lsp.rename("a.kt", Pos::new(0, 5), "start");
    let request = peer.next();
    assert_eq!(request["method"], "textDocument/rename");
    assert_eq!(request["params"]["position"]["character"], 5);
    assert_eq!(request["params"]["newName"], "start");
    let edit = |from: u32, to: u32| json!({"range": {"start": {"line": 0, "character": from}, "end": {"line": 0, "character": to}}, "newText": "start"});
    let file = |path: &str| uri(&dir.path().join(path));
    peer.send(json!({"jsonrpc": "2.0", "id": request["id"], "result": {
        "changes": {file("a.kt"): [edit(4, 7)]},
        "documentChanges": [
            {"kind": "rename", "oldUri": file("src/B.kt"), "newUri": file("src/C.kt")},
            {"textDocument": {"uri": file("src/C.kt"), "version": null}, "edits": [edit(15, 18)]},
            {"kind": "create", "uri": file("src/D.kt"), "options": {"overwrite": true}},
            {"kind": "delete", "uri": file("src/E.kt")},
        ],
    }}));
    let renamed = |start: Pos, end: Pos| TextEdit {
        start,
        end,
        text: "start".to_string(),
    };
    assert_eq!(
        events_until(&mut lsp, 1),
        [Event::Renamed {
            path: "a.kt".to_string(),
            changes: Ok(vec![
                Change::Edit {
                    path: "a.kt".to_string(),
                    edits: vec![renamed(Pos::new(0, 4), Pos::new(0, 7))],
                },
                Change::Rename {
                    from: "src/B.kt".to_string(),
                    to: "src/C.kt".to_string(),
                    overwrite: false,
                },
                Change::Edit {
                    path: "src/C.kt".to_string(),
                    edits: vec![renamed(Pos::new(0, 14), Pos::new(0, 17))],
                },
                Change::Create {
                    path: "src/D.kt".to_string(),
                    overwrite: true,
                },
                Change::Delete {
                    path: "src/E.kt".to_string(),
                },
            ]),
        }]
    );

    lsp.rename("a.kt", Pos::new(0, 0), "x");
    let request = peer.next();
    peer.send(json!({"jsonrpc": "2.0", "id": request["id"], "error": {"code": -32600, "message": "Cannot rename a keyword"}}));
    lsp.rename("a.kt", Pos::new(0, 11), "x");
    let request = peer.next();
    peer.send(json!({"jsonrpc": "2.0", "id": request["id"], "result": null}));
    assert_eq!(
        events_until(&mut lsp, 2),
        [
            Event::Renamed {
                path: "a.kt".to_string(),
                changes: Err("Cannot rename a keyword".to_string()),
            },
            Event::Renamed {
                path: "a.kt".to_string(),
                changes: Err("Nothing to rename here".to_string()),
            },
        ]
    );
}

#[test]
fn tells_the_server_about_files_changed_on_disk_but_not_open() {
    let dir = TempDir::new("lsp-on-disk");
    let (mut lsp, mut peer) = started(&dir);
    lsp.sync("a.kt", &Buffer::new("val a = 1\n"));
    peer.next();
    let at = |seconds: u64| SystemTime::UNIX_EPOCH + Duration::from_secs(seconds);
    let stamps = |all: &[(&str, u64)]| -> Vec<(String, SystemTime)> {
        all.iter()
            .map(|(path, seconds)| (path.to_string(), at(*seconds)))
            .collect()
    };
    lsp.files_on_disk(&stamps(&[
        ("a.kt", 1),
        ("b.kt", 1),
        ("c.kt", 1),
        ("main.rs", 1),
    ]));
    lsp.files_on_disk(&stamps(&[
        ("a.kt", 2),
        ("b.kt", 2),
        ("d.kt", 1),
        ("main.rs", 2),
    ]));
    let change = |path: &str, kind: u8| json!({"uri": uri(&dir.path().join(path)), "type": kind});
    let told = peer.next();
    assert_eq!(told["method"], "workspace/didChangeWatchedFiles");
    assert_eq!(
        told["params"]["changes"],
        json!([change("b.kt", 2), change("c.kt", 3), change("d.kt", 1)])
    );

    dir.write("e.kt", "val e = 1\n");
    lsp.changed_on_disk(&[("e.kt".to_string(), OnDisk::Created)]);
    assert_eq!(peer.next()["params"]["changes"], json!([change("e.kt", 1)]));
    let mut now = stamps(&[("a.kt", 2), ("b.kt", 2), ("d.kt", 1), ("main.rs", 2)]);
    now.push((
        "e.kt".to_string(),
        fs::metadata(dir.path().join("e.kt"))
            .unwrap()
            .modified()
            .unwrap(),
    ));
    lsp.files_on_disk(&now);
    lsp.hover("a.kt", Pos::new(0, 4));
    assert_eq!(peer.next()["method"], "textDocument/hover");
}

#[test]
fn finds_the_usages_when_going_to_the_definition_from_it() {
    let dir = TempDir::new("lsp-declaration");
    let (mut lsp, mut peer) = started(&dir);
    lsp.sync("a.kt", &Buffer::new("fun run() = 1\n"));
    peer.next();
    lsp.definition("a.kt", Pos::new(0, 7));
    let request = peer.next();
    peer.send(json!({"jsonrpc": "2.0", "id": request["id"], "result": [{
        "uri": uri(&dir.path().join("a.kt")),
        "range": {"start": {"line": 0, "character": 4}, "end": {"line": 0, "character": 7}},
    }]}));
    let usages = next_while_polling(&mut lsp, &mut peer);
    assert_eq!(usages["method"], "textDocument/references");
    assert_eq!(usages["params"]["position"]["character"], 7);
    peer.send(json!({"jsonrpc": "2.0", "id": usages["id"], "result": []}));
    assert_eq!(
        events_until(&mut lsp, 1),
        [Event::Usages {
            path: "a.kt".to_string(),
            name: "run".to_string(),
            found: Vec::new(),
        }]
    );
}

#[test]
fn opens_a_definition_inside_a_library_archive() {
    let dir = TempDir::new("lsp-library");
    let (mut lsp, mut peer) = started(&dir);
    lsp.sources = dir.path().join("sources");
    lsp.sync("a.kt", &Buffer::new("val b = listOf(1)\n"));
    peer.next();
    lsp.definition("a.kt", Pos::new(0, 9));
    let request = peer.next();
    let library = "jar:///libs/stdlib-sources.jar!/kotlin/Collections.kt";
    peer.send(json!({"jsonrpc": "2.0", "id": request["id"], "result": [{
        "targetUri": library,
        "targetSelectionRange": {"start": {"line": 1, "character": 4}, "end": {"line": 1, "character": 10}},
    }]}));
    let content = next_while_polling(&mut lsp, &mut peer);
    assert_eq!(content["method"], "workspace/textDocumentContent");
    assert_eq!(content["params"]["uri"], library);
    peer.send(json!({"jsonrpc": "2.0", "id": content["id"], "result": {
        "text": "package kotlin\nfun listOf() = 1\n",
    }}));
    let events = events_until(&mut lsp, 1);
    let path = dir
        .path()
        .join("sources/jar/libs/stdlib-sources.jar!/kotlin/Collections.kt");
    assert_eq!(
        events,
        [Event::Definition {
            path: path.to_string_lossy().into_owned(),
            start: Pos::new(1, 4),
            end: Pos::new(1, 10),
        }]
    );
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "package kotlin\nfun listOf() = 1\n"
    );
    let path = path.to_string_lossy();
    lsp.sync(&path, &Buffer::new("package kotlin\nfun listOf() = 1\n"));
    lsp.hover(&path, Pos::new(1, 5));
    let hover = peer.next();
    assert_eq!(hover["method"], "textDocument/hover");
    assert_eq!(hover["params"]["textDocument"]["uri"], library);
}

#[test]
fn answers_what_the_server_asks() {
    let dir = TempDir::new("lsp-requests");
    let (mut lsp, mut peer) = started(&dir);
    peer.send(
        json!({"jsonrpc": "2.0", "id": 7, "method": "workspace/configuration",
        "params": {"items": [{"section": "a"}, {"section": "b"}]}}),
    );
    peer.send(
        json!({"jsonrpc": "2.0", "id": "x", "method": "window/workDoneProgress/create",
        "params": {"token": "t"}}),
    );
    peer.send(json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": {
        "uri": uri(&dir.path().join("a.kt")),
        "diagnostics": [{"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}}, "message": "m"}],
    }}));
    poll_until(&mut lsp, |lsp| lsp.problem_count() > 0);
    assert_eq!(
        peer.next(),
        json!({"jsonrpc": "2.0", "id": 7, "result": [null, null]})
    );
    assert_eq!(
        peer.next(),
        json!({"jsonrpc": "2.0", "id": "x", "result": null})
    );
}

#[test]
fn shows_what_the_server_is_busy_with() {
    let dir = TempDir::new("lsp-progress");
    let (mut lsp, mut peer) = started(&dir);
    lsp.sync("a.kt", &Buffer::new(""));
    peer.next();
    let progress = |value: Value| json!({"jsonrpc": "2.0", "method": "$/progress", "params": {"token": 1, "value": value}});
    peer.send(progress(
        json!({"kind": "begin", "title": "Importing Gradle project"}),
    ));
    poll_until(&mut lsp, |lsp| status(lsp).is_some());
    assert_eq!(status(&lsp).unwrap(), "Kotlin: Importing Gradle project");
    peer.send(progress(json!({"kind": "report", "message": "3/10"})));
    poll_until(&mut lsp, |lsp| {
        status(lsp).is_some_and(|s| s.ends_with("3/10"))
    });
    assert_eq!(
        status(&lsp).unwrap(),
        "Kotlin: Importing Gradle project 3/10"
    );
    peer.send(progress(json!({"kind": "end"})));
    poll_until(&mut lsp, |lsp| status(lsp).is_none());
}

#[test]
fn tells_when_the_server_stops() {
    let dir = TempDir::new("lsp-stopped");
    let (mut lsp, peer) = started(&dir);
    lsp.sync("a.kt", &Buffer::new(""));
    assert!(lsp.has_server("a.kt"));
    drop(peer);
    poll_until(&mut lsp, |lsp| status(lsp).is_some());
    assert_eq!(status(&lsp).unwrap(), "The Kotlin language server stopped");
    assert!(!lsp.has_server("a.kt"));
}

#[test]
fn tells_why_a_server_stopped() {
    let dir = TempDir::new("lsp-complaint");
    let command = ["/bin/sh", "-c", "echo 'no such toolchain' >&2"].map(str::to_string);
    let server = Server::spawn(&command, dir.path(), "", &[], egui::Context::default()).unwrap();
    let mut lsp = Lsp::new(dir.path().to_path_buf());
    lsp.connect("Kotlin", server);
    poll_until(&mut lsp, |lsp| {
        status(lsp).is_some_and(|status| status.contains("toolchain"))
    });
    assert_eq!(
        status(&lsp).unwrap(),
        "The Kotlin language server stopped: no such toolchain"
    );
}

#[test]
fn looks_for_a_server_away_from_the_editor() {
    let dir = TempDir::new("lsp-missing");
    let mut lsp = Lsp::new(dir.path().to_path_buf());
    lsp.sync("a.kt", &Buffer::new(""));
    assert_eq!(status(&lsp), None);
    let installer = Installer::new(
        dir.path().join("servers"),
        dir.path().display().to_string(),
        false,
    );
    lsp.enable(egui::Context::default(), installer, Vec::new());
    lsp.sync("a.kt", &Buffer::new(""));
    lsp.sync("notes.md", &Buffer::new(""));
    assert!(status(&lsp).is_some());
    assert_eq!(lsp.statuses().len(), 1);
    poll_until(&mut lsp, |lsp| {
        status(lsp).is_some_and(|status| status.starts_with("No Kotlin"))
    });
    assert_eq!(
        status(&lsp).unwrap(),
        "No Kotlin language server found: kotlin-lsp is not on the PATH and downloading \
         language servers is turned off"
    );
    assert!(
        lsp.report(None)
            .starts_with("No problems: no language server is running")
    );
}

#[test]
fn asks_for_completions_and_reads_their_edits() {
    let dir = TempDir::new("lsp-completion");
    let (mut lsp, mut peer) = started(&dir);
    lsp.sync("a.kt", &Buffer::new("package a\n\nval x = 😀li\n"));
    peer.next();
    lsp.complete("a.kt", Pos::new(2, 11));
    let request = peer.next();
    assert_eq!(request["method"], "textDocument/completion");
    assert_eq!(
        request["params"]["position"],
        json!({"line": 2, "character": 12})
    );
    let range = |line: u32, from: u32, to: u32| json!({"start": {"line": line, "character": from}, "end": {"line": line, "character": to}});
    peer.send(json!({"jsonrpc": "2.0", "id": request["id"], "result": {
        "isIncomplete": true,
        "items": [
            {"label": "listOf", "kind": 3, "sortText": "2", "detail": "(vararg elements: T)",
             "insertTextFormat": 2, "textEdit": {"newText": "listOf($0)", "insert": range(2, 10, 12), "replace": range(2, 10, 12)}},
            {"label": "LinkedList", "kind": 7, "sortText": "1", "filterText": "LinkedList",
             "labelDetails": {"detail": " (java.util)"},
             "textEdit": {"newText": "LinkedList", "range": range(2, 10, 12)},
             "additionalTextEdits": [{"newText": "\nimport java.util.LinkedList\n", "range": range(1, 0, 0)}]},
            {"label": "lines"},
        ],
    }}));
    let events = events_until(&mut lsp, 1);
    let [
        Event::Completion {
            path,
            pos,
            items,
            incomplete,
        },
    ] = events.as_slice()
    else {
        panic!("{events:?}");
    };
    assert_eq!(
        (path.as_str(), *pos, *incomplete),
        ("a.kt", Pos::new(2, 11), true)
    );
    let labels: Vec<&str> = items.iter().map(|item| item.label.as_str()).collect();
    assert_eq!(labels, ["LinkedList", "listOf", "lines"]);
    assert_eq!(items[0].detail, "(java.util)");
    assert_eq!(items[0].range, Some((Pos::new(2, 9), Pos::new(2, 11))));
    assert_eq!(
        items[0].extra,
        [completion::TextEdit {
            start: Pos::new(1, 0),
            end: Pos::new(1, 0),
            text: "\nimport java.util.LinkedList\n".to_string(),
        }]
    );
    assert_eq!(items[1].expanded(), ("listOf()".to_string(), 7..7));
    assert_eq!(items[2].range, None);
    assert_eq!(items[2].expanded(), ("lines".to_string(), 5..5));
}

#[test]
fn resolves_a_completion_for_its_documentation() {
    let dir = TempDir::new("lsp-resolve");
    let (mut lsp, mut peer) = started(&dir);
    lsp.sync("a.kt", &Buffer::new("val x = li\n"));
    peer.next();
    let item = json!({"label": "listOf", "data": {"id": 7}});
    lsp.resolve("a.kt", Pos::new(0, 10), 3, item.clone());
    let request = peer.next();
    assert_eq!(request["method"], "completionItem/resolve");
    assert_eq!(request["params"], item);
    let resolved = json!({"label": "listOf", "detail": "fun <T> listOf(): List<T>",
        "documentation": {"kind": "markdown", "value": "Returns an empty list"}});
    peer.send(json!({"jsonrpc": "2.0", "id": request["id"], "result": resolved}));
    let events = events_until(&mut lsp, 1);
    assert_eq!(
        events,
        [Event::Resolved {
            path: "a.kt".to_string(),
            pos: Pos::new(0, 10),
            index: 3,
            item: resolved.clone(),
        }]
    );

    let (mut items, _) = completion::parse(&json!([item]), &[], Encoding::Utf16);
    assert!(!items[0].resolved);
    assert_eq!(items[0].docs(), None);
    items[0].resolve(&resolved);
    assert_eq!(
        items[0].docs().unwrap(),
        "```\nfun <T> listOf(): List<T>\n```\n\nReturns an empty list"
    );
    items[0].resolve(&Value::Null);
    assert!(items[0].docs().is_some());

    let (items, _) = completion::parse(
        &json!([{"label": "x", "detail": "Int", "documentation": "The x"}]),
        &[],
        Encoding::Utf16,
    );
    assert!(items[0].resolved);
    assert_eq!(items[0].docs().unwrap(), "The x");

    let (items, _) = completion::parse(
        &json!([{"label": "Point {…}", "detail": "Point { x$1, y$2 }: Point$0",
            "labelDetails": {"detail": " (as ${1:Point})"}},
            {"label": "price", "detail": "let $price: number"}]),
        &[],
        Encoding::Utf16,
    );
    assert_eq!(items[0].signature, "Point { x, y }: Point");
    assert_eq!(items[0].detail, "(as Point)");
    assert_eq!(items[1].signature, "let $price: number");
}

#[test]
fn expands_snippets_choosing_the_first_place_to_type() {
    let expand = completion::expand_snippet;
    assert_eq!(expand("println($0)"), ("println()".to_string(), 8..8));
    assert_eq!(
        expand("foo(${1:bar}, ${2:baz})$0"),
        ("foo(bar, baz)".to_string(), 4..7)
    );
    assert_eq!(
        expand("if ($1) {\n\t$0\n}"),
        ("if () {\n\t\n}".to_string(), 4..4)
    );
    assert_eq!(expand("${1|a,b|}"), ("a".to_string(), 0..1));
    assert_eq!(
        expand("${1:outer ${2:inner}}"),
        ("outer inner".to_string(), 0..11)
    );
    assert_eq!(
        expand("cost \\$5 ${TM_FILENAME}"),
        ("cost $5 ".to_string(), 8..8)
    );
    assert_eq!(expand("plain"), ("plain".to_string(), 5..5));
}

fn lsp_range(from: (u32, u32), to: (u32, u32)) -> Value {
    json!({"start": {"line": from.0, "character": from.1}, "end": {"line": to.0, "character": to.1}})
}

fn removed(from: (u32, u32), to: (u32, u32)) -> Value {
    json!({"range": lsp_range(from, to), "newText": ""})
}

fn removal(path: &str, from: (usize, usize), to: (usize, usize)) -> Change {
    Change::Edit {
        path: path.to_string(),
        edits: vec![TextEdit {
            start: Pos::new(from.0, from.1),
            end: Pos::new(to.0, to.1),
            text: String::new(),
        }],
    }
}

fn apply(changes: Vec<Change>) -> Event {
    Event::Apply {
        path: Some("a.kt".to_string()),
        changes,
    }
}

fn failed(message: &str) -> Event {
    Event::Failed {
        path: "a.kt".to_string(),
        message: message.to_string(),
    }
}

fn answer(peer: &mut Peer, request: &Value, result: Value) {
    peer.send(json!({"jsonrpc": "2.0", "id": request["id"], "result": result}));
}

fn refuse(peer: &mut Peer, request: &Value, message: &str) {
    peer.send(json!({"jsonrpc": "2.0", "id": request["id"], "error": {"code": -32603, "message": message}}));
}

#[test]
fn formats_the_file_or_the_selection() {
    let dir = TempDir::new("lsp-format");
    let (mut lsp, mut peer) = started_with(&dir, json!({"documentRangeFormattingProvider": true}));
    lsp.format("a.kt", None, "    ");
    let request = peer.next();
    assert_eq!(request["method"], "textDocument/formatting");
    assert_eq!(
        request["params"]["options"],
        json!({"tabSize": 4, "insertSpaces": true})
    );
    answer(&mut peer, &request, json!([removed((0, 3), (0, 4))]));
    assert_eq!(
        events_until(&mut lsp, 1),
        [apply(vec![removal("a.kt", (0, 3), (0, 4))])]
    );

    lsp.format("a.kt", Some((Pos::new(0, 0), Pos::new(1, 0))), "\t");
    let request = peer.next();
    assert_eq!(request["method"], "textDocument/rangeFormatting");
    assert_eq!(request["params"]["range"], lsp_range((0, 0), (1, 0)));
    assert_eq!(request["params"]["options"]["insertSpaces"], false);
    answer(&mut peer, &request, json!([]));

    lsp.format("a.kt", None, "    ");
    let stale = peer.next();
    let mut buffer = Buffer::new("fun  main( ) {}\nval x = y\n");
    buffer.type_text("x");
    lsp.sync("a.kt", &buffer);
    peer.next();
    answer(&mut peer, &stale, json!([removed((0, 3), (0, 4))]));
    lsp.format("a.kt", None, "    ");
    let request = peer.next();
    refuse(&mut peer, &request, "Cannot format");
    assert_eq!(events_until(&mut lsp, 1), [failed("Cannot format")]);
}

#[test]
fn formats_the_whole_file_when_the_server_cannot_format_a_selection() {
    let dir = TempDir::new("lsp-format-whole");
    let (mut lsp, mut peer) = started_with(&dir, json!({}));
    lsp.format("a.kt", Some((Pos::new(0, 0), Pos::new(1, 0))), "    ");
    assert_eq!(peer.next()["method"], "textDocument/formatting");
}

#[test]
fn lists_the_quick_fixes_at_the_cursor_and_runs_them() {
    let dir = TempDir::new("lsp-actions");
    let (mut lsp, mut peer) = started_with(&dir, json!({}));
    let unresolved = json!({"range": lsp_range((1, 8), (1, 9)), "severity": 1, "message": "Unresolved y", "code": 7});
    let unused = json!({"range": lsp_range((0, 5), (0, 9)), "severity": 2, "message": "Unused"});
    peer.send(
        json!({"jsonrpc": "2.0", "method": "textDocument/publishDiagnostics", "params": {
            "uri": uri(&dir.path().join("a.kt")), "diagnostics": [unused, unresolved],
        }}),
    );
    poll_until(&mut lsp, |lsp| lsp.problem_count() > 0);
    lsp.code_actions("a.kt", Pos::new(1, 8), Pos::new(1, 8));
    let request = peer.next();
    assert_eq!(request["method"], "textDocument/codeAction");
    assert_eq!(request["params"]["range"], lsp_range((1, 8), (1, 8)));
    assert_eq!(
        request["params"]["context"],
        json!({"diagnostics": [unresolved], "triggerKind": 1})
    );
    let import = json!({"title": "Import y", "kind": "quickfix", "edit": {"changes": {
        uri(&dir.path().join("a.kt")): [removed((0, 3), (0, 4))],
    }}});
    let preferred = json!({"title": "Create y", "isPreferred": true, "command": {"title": "Create", "command": "create"}});
    let bare = json!({"title": "Explain", "command": "explain", "arguments": [1]});
    let disabled = json!({"title": "Inline", "disabled": {"reason": "No"}});
    answer(
        &mut peer,
        &request,
        json!([import, preferred, bare, disabled]),
    );
    let actions = |items: &[&Value]| -> Vec<Action> {
        items
            .iter()
            .map(|item| Action {
                title: item["title"].as_str().unwrap().to_string(),
                item: (*item).clone(),
            })
            .collect()
    };
    assert_eq!(
        events_until(&mut lsp, 1),
        [Event::Actions {
            path: "a.kt".to_string(),
            pos: Pos::new(1, 8),
            actions: actions(&[&preferred, &import, &bare]),
        }]
    );

    lsp.run_action("a.kt", import);
    assert_eq!(
        events_until(&mut lsp, 1),
        [apply(vec![removal("a.kt", (0, 3), (0, 4))])]
    );

    lsp.run_action("a.kt", bare);
    let request = peer.next();
    assert_eq!(request["method"], "workspace/executeCommand");
    assert_eq!(
        request["params"],
        json!({"command": "explain", "arguments": [1]})
    );
    refuse(&mut peer, &request, "Cannot explain");
    assert_eq!(events_until(&mut lsp, 1), [failed("Cannot explain")]);

    lsp.run_action("a.kt", preferred);
    let request = peer.next();
    assert_eq!(request["params"], json!({"command": "create"}));
    peer.send(json!({"jsonrpc": "2.0", "id": 40, "method": "workspace/applyEdit", "params": {"edit": {"changes": {
        uri(&dir.path().join("a.kt")): [removed((1, 0), (1, 4))],
    }}}}));
    answer(&mut peer, &request, Value::Null);
    assert_eq!(
        events_until(&mut lsp, 1),
        [Event::Apply {
            path: None,
            changes: vec![removal("a.kt", (1, 0), (1, 4))],
        }]
    );
    assert_eq!(
        peer.next(),
        json!({"jsonrpc": "2.0", "id": 40, "result": {"applied": true}})
    );
}

#[test]
fn resolves_a_quick_fix_before_running_it() {
    let dir = TempDir::new("lsp-actions-resolve");
    let (mut lsp, mut peer) = started_with(
        &dir,
        json!({"codeActionProvider": {"resolveProvider": true}}),
    );
    lsp.run_action("a.kt", json!({"title": "Import y", "data": 3}));
    let request = peer.next();
    assert_eq!(request["method"], "codeAction/resolve");
    assert_eq!(request["params"], json!({"title": "Import y", "data": 3}));
    answer(
        &mut peer,
        &request,
        json!({"title": "Import y", "command": {"command": "imported"}, "edit": {"documentChanges": [
            {"textDocument": {"uri": uri(&dir.path().join("a.kt")), "version": 1}, "edits": [removed((0, 3), (0, 4))]},
        ]}}),
    );
    assert_eq!(
        events_until(&mut lsp, 1),
        [apply(vec![removal("a.kt", (0, 3), (0, 4))])]
    );
    assert_eq!(peer.next()["params"], json!({"command": "imported"}));
}

#[test]
fn organizes_the_imports_of_a_file() {
    let dir = TempDir::new("lsp-organize-imports");
    let (mut lsp, mut peer) = started_with(&dir, json!({}));
    lsp.organize_imports("a.kt");
    let request = peer.next();
    assert_eq!(request["method"], "textDocument/codeAction");
    assert_eq!(request["params"]["range"], lsp_range((0, 0), (2, 0)));
    assert_eq!(
        request["params"]["context"],
        json!({"diagnostics": [], "triggerKind": 1, "only": ["source.organizeImports"]})
    );
    let edit = json!({"changes": {uri(&dir.path().join("a.kt")): [removed((0, 3), (0, 4))]}});
    answer(
        &mut peer,
        &request,
        json!([
            {"title": "Fix all", "kind": "source.fixAll", "edit": {}},
            {"title": "Organize imports", "kind": "source.organizeImports", "edit": edit},
        ]),
    );
    assert_eq!(
        events_until(&mut lsp, 1),
        [apply(vec![removal("a.kt", (0, 3), (0, 4))])]
    );

    lsp.organize_imports("a.kt");
    let request = peer.next();
    answer(&mut peer, &request, json!([]));
    assert_eq!(
        events_until(&mut lsp, 1),
        [failed("Nothing to organize in the imports")]
    );
}
