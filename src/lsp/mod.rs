pub mod completion;
pub mod install;
#[cfg(test)]
mod install_tests;
mod server;
#[cfg(test)]
pub mod tests;
mod transport;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::SystemTime;

use eframe::egui;
use serde_json::{Value, json};

use crate::editor::buffer::{Buffer, Pos, name_at};
use crate::editor::highlight::Highlighter;
use crate::panels::search::{FileFound, Found};
use crate::ui::status::Item;
use completion::{Completion, TextEdit, text_edits};
use install::{Installer, Method, Progress};
pub use server::{Encoding, Message, Server};

pub struct Language {
    pub name: &'static str,
    files: &'static [(&'static str, &'static str)],
    program: &'static str,
    args: &'static [&'static str],
    check: &'static [&'static str],
    method: Method,
}

pub const LANGUAGES: &[Language] = &[
    Language {
        name: "Kotlin",
        files: &[("kt", "kotlin"), ("kts", "kotlin")],
        program: "kotlin-lsp",
        args: &["--stdio"],
        check: &[],
        method: Method::JetBrains,
    },
    Language {
        name: "Java",
        files: &[("java", "java")],
        program: "jdtls",
        args: &[],
        check: &[],
        method: Method::Manual,
    },
    Language {
        name: "Rust",
        files: &[("rs", "rust")],
        program: "rust-analyzer",
        args: &[],
        check: &["--version"],
        method: Method::Release {
            repo: "rust-lang/rust-analyzer",
            asset: "rust-analyzer",
        },
    },
    Language {
        name: "TypeScript",
        files: &[
            ("ts", "typescript"),
            ("tsx", "typescriptreact"),
            ("js", "javascript"),
            ("jsx", "javascriptreact"),
            ("mjs", "javascript"),
            ("cjs", "javascript"),
        ],
        program: "typescript-language-server",
        args: &["--stdio"],
        check: &["--version"],
        method: Method::Npm {
            packages: &["typescript-language-server", "typescript@6"],
            entry: "node_modules/typescript-language-server/lib/cli.mjs",
        },
    },
    Language {
        name: "Svelte",
        files: &[("svelte", "svelte")],
        program: "svelteserver",
        args: &["--stdio"],
        check: &[],
        method: Method::Npm {
            packages: &["svelte-language-server", "typescript@6"],
            entry: "node_modules/svelte-language-server/bin/server.js",
        },
    },
    Language {
        name: "Python",
        files: &[("py", "python")],
        program: "pyright-langserver",
        args: &["--stdio"],
        check: &[],
        method: Method::Npm {
            packages: &["pyright"],
            entry: "node_modules/pyright/langserver.index.js",
        },
    },
    Language {
        name: "Go",
        files: &[("go", "go")],
        program: "gopls",
        args: &[],
        check: &["version"],
        method: Method::Go {
            module: "golang.org/x/tools/gopls",
        },
    },
];

pub fn language_of(path: &str) -> Option<(&'static Language, &'static str)> {
    let extension = Path::new(path).extension()?.to_str()?;
    LANGUAGES.iter().find_map(|language| {
        language
            .files
            .iter()
            .find(|(held, _)| *held == extension)
            .map(|(_, id)| (language, *id))
    })
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Severity {
    Error,
    Warning,
    Information,
}

impl Severity {
    fn name(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Information => "info",
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Diagnostic {
    pub start: Pos,
    pub end: Pos,
    pub severity: Severity,
    pub message: String,
    pub raw: Value,
}

impl Diagnostic {
    pub fn covers(&self, pos: Pos) -> bool {
        if self.start == self.end {
            return pos.line == self.start.line && pos.col.abs_diff(self.start.col) <= 1;
        }
        self.start <= pos && pos < self.end
    }
}

#[derive(Debug, PartialEq)]
pub enum Change {
    Edit {
        path: String,
        edits: Vec<TextEdit>,
    },
    Create {
        path: String,
        overwrite: bool,
    },
    Rename {
        from: String,
        to: String,
        overwrite: bool,
    },
    Delete {
        path: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OnDisk {
    Created = 1,
    Changed = 2,
    Deleted = 3,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Action {
    pub title: String,
    pub item: Value,
}

#[derive(Debug, PartialEq)]
pub enum Event {
    Hover {
        path: String,
        pos: Pos,
        text: String,
    },
    Definition {
        path: String,
        start: Pos,
        end: Pos,
    },
    Usages {
        path: String,
        name: String,
        found: Vec<FileFound>,
    },
    Completion {
        path: String,
        pos: Pos,
        items: Vec<Completion>,
        incomplete: bool,
    },
    Resolved {
        path: String,
        pos: Pos,
        index: usize,
        item: Value,
    },
    Renamed {
        path: String,
        changes: Result<Vec<Change>, String>,
    },
    Actions {
        path: String,
        pos: Pos,
        actions: Vec<Action>,
    },
    Apply {
        path: Option<String>,
        changes: Vec<Change>,
    },
    Failed {
        path: String,
        message: String,
    },
}

enum Request {
    Hover {
        path: String,
        pos: Pos,
    },
    Completion {
        path: String,
        pos: Pos,
    },
    Resolve {
        path: String,
        pos: Pos,
        index: usize,
    },
    Definition {
        path: String,
        pos: Pos,
    },
    Usages {
        path: String,
        name: String,
    },
    Rename {
        path: String,
    },
    Format {
        path: String,
        revision: u64,
    },
    Actions {
        path: String,
        pos: Pos,
        organize: bool,
    },
    ResolveAction {
        path: String,
    },
    Command {
        path: String,
    },
    Content {
        uri: String,
        range: Value,
    },
}

struct Running {
    server: Server,
    pending: HashMap<u64, Request>,
}

enum Slot {
    Finding {
        found: Receiver<Result<Vec<String>, String>>,
        progress: Progress,
    },
    Running(Running),
    Failed(String),
}

impl Slot {
    fn status(&self, name: &str) -> Option<Item> {
        match self {
            Slot::Failed(error) => Some(Item::error(error.as_str())),
            Slot::Finding { progress, .. } => {
                Some(Item::busy(progress.text().unwrap_or_else(|| {
                    format!("Looking for the {name} language server…")
                })))
            }
            Slot::Running(running) if running.server.stopped => {
                Some(Item::error(match running.server.last_complaint() {
                    Some(complaint) => format!(
                        "The {name} language server stopped: {}",
                        complaint.trim_end_matches('.')
                    ),
                    None => format!("The {name} language server stopped"),
                }))
            }
            Slot::Running(running) if !running.server.is_ready() => {
                Some(Item::busy(format!("Starting the {name} language server…")))
            }
            Slot::Running(running) => running
                .server
                .progress()
                .map(|progress| Item::busy(format!("{name}: {progress}"))),
        }
    }

    fn running(&mut self) -> Option<&mut Running> {
        match self {
            Slot::Running(running) if !running.server.stopped => Some(running),
            _ => None,
        }
    }

    fn is_running(&self) -> bool {
        matches!(self, Slot::Running(running) if !running.server.stopped)
    }
}

struct Document {
    uri: String,
    language: &'static str,
    version: i64,
    revision: u64,
    lines: Vec<String>,
}

struct Start {
    ctx: egui::Context,
    installer: Installer,
    env: Vec<(String, String)>,
}

pub struct Lsp {
    root: PathBuf,
    canonical_root: PathBuf,
    sources: PathBuf,
    start: Option<Start>,
    servers: HashMap<&'static str, Slot>,
    documents: HashMap<String, Document>,
    diagnostics: HashMap<String, Arc<Vec<Diagnostic>>>,
    stamps: Option<HashMap<String, SystemTime>>,
    queued: Vec<Event>,
}

impl Lsp {
    pub fn new(root: PathBuf) -> Self {
        Self {
            canonical_root: root.canonicalize().unwrap_or_else(|_| root.clone()),
            root,
            sources: crate::dirs::cache()
                .unwrap_or_else(std::env::temp_dir)
                .join("sources"),
            start: None,
            servers: HashMap::new(),
            documents: HashMap::new(),
            diagnostics: HashMap::new(),
            stamps: None,
            queued: Vec::new(),
        }
    }

    pub fn enable(&mut self, ctx: egui::Context, installer: Installer, env: Vec<(String, String)>) {
        self.start = Some(Start {
            ctx,
            installer,
            env,
        });
    }

    #[cfg(test)]
    pub fn connect(&mut self, language: &'static str, server: Server) {
        self.start.get_or_insert_with(|| Start {
            ctx: egui::Context::default(),
            installer: Installer::new(PathBuf::new(), String::new(), false),
            env: Vec::new(),
        });
        self.servers.insert(
            language,
            Slot::Running(Running {
                server,
                pending: HashMap::new(),
            }),
        );
    }

    fn running(&mut self, path: &str) -> Option<(&mut Running, &Document)> {
        let document = self.documents.get(path)?;
        let running = self.servers.get_mut(document.language)?.running()?;
        Some((running, document))
    }

    pub fn has_server(&self, path: &str) -> bool {
        self.documents.get(path).is_some_and(|document| {
            self.servers
                .get(document.language)
                .is_some_and(Slot::is_running)
        })
    }

    pub fn sync(&mut self, path: &str, buffer: &Buffer) {
        let Some((language, id)) = language_of(path) else {
            return;
        };
        if Path::new(path).starts_with(&self.sources) {
            return;
        }
        if self
            .documents
            .get(path)
            .is_some_and(|document| document.revision == buffer.revision())
        {
            return;
        }
        let uri = uri(&self.root.join(path));
        let Some(Start { ctx, installer, .. }) = &self.start else {
            return;
        };
        let Some(running) = self
            .servers
            .entry(language.name)
            .or_insert_with(|| find(language, installer, ctx))
            .running()
        else {
            return;
        };
        let text = buffer.text();
        match self.documents.get_mut(path) {
            Some(document) => {
                document.version += 1;
                document.revision = buffer.revision();
                document.lines = buffer.lines().to_vec();
                running.server.notify(
                    "textDocument/didChange",
                    json!({
                        "textDocument": {"uri": uri, "version": document.version},
                        "contentChanges": [{"text": text}],
                    }),
                );
            }
            None => {
                running.server.notify(
                    "textDocument/didOpen",
                    json!({"textDocument": {
                        "uri": uri, "languageId": id, "version": 1, "text": text,
                    }}),
                );
                self.documents.insert(
                    path.to_string(),
                    Document {
                        uri,
                        language: language.name,
                        version: 1,
                        revision: buffer.revision(),
                        lines: buffer.lines().to_vec(),
                    },
                );
            }
        }
    }

    pub fn files_on_disk(&mut self, stamps: &[(String, SystemTime)]) {
        let now: HashMap<String, SystemTime> = stamps.iter().cloned().collect();
        let Some(before) = self.stamps.replace(now.clone()) else {
            return;
        };
        let mut changes: Vec<(String, OnDisk)> = now
            .iter()
            .filter_map(|(path, stamp)| match before.get(path) {
                None => Some((path.clone(), OnDisk::Created)),
                Some(was) if was != stamp => Some((path.clone(), OnDisk::Changed)),
                Some(_) => None,
            })
            .chain(
                before
                    .keys()
                    .filter(|path| !now.contains_key(*path))
                    .map(|path| (path.clone(), OnDisk::Deleted)),
            )
            .collect();
        changes.sort_by(|a, b| a.0.cmp(&b.0));
        self.tell_watched(&changes);
    }

    pub fn changed_on_disk(&mut self, changes: &[(String, OnDisk)]) {
        if let Some(stamps) = &mut self.stamps {
            for (path, change) in changes {
                let stamp = std::fs::metadata(self.root.join(path)).and_then(|m| m.modified());
                match (change, stamp) {
                    (OnDisk::Deleted, _) | (_, Err(_)) => stamps.remove(path),
                    (_, Ok(stamp)) => stamps.insert(path.clone(), stamp),
                };
            }
        }
        self.tell_watched(changes);
    }

    fn tell_watched(&mut self, changes: &[(String, OnDisk)]) {
        let mut by_language: BTreeMap<&'static str, Vec<Value>> = BTreeMap::new();
        for (path, change) in changes {
            if *change == OnDisk::Changed && self.documents.contains_key(path) {
                continue;
            }
            if let Some((language, _)) = language_of(path) {
                by_language
                    .entry(language.name)
                    .or_default()
                    .push(json!({"uri": uri(&self.root.join(path)), "type": *change as u8}));
            }
        }
        for (language, changes) in by_language {
            if let Some(running) = self.servers.get_mut(language).and_then(Slot::running) {
                running.server.notify(
                    "workspace/didChangeWatchedFiles",
                    json!({"changes": changes}),
                );
            }
        }
    }

    pub fn saved(&mut self, path: &str) {
        self.tell(path, "textDocument/didSave");
    }

    pub fn close(&mut self, path: &str) {
        self.tell(path, "textDocument/didClose");
        self.documents.remove(path);
    }

    fn tell(&mut self, path: &str, method: &str) {
        if let Some((running, document)) = self.running(path)
            && document.uri.starts_with("file://")
        {
            let uri = document.uri.clone();
            running
                .server
                .notify(method, json!({"textDocument": {"uri": uri}}));
        }
    }

    fn ask(&mut self, path: &str, pos: Pos, method: &str, request: Request) {
        if let Some((running, document)) = self.running(path) {
            ask_at(running, document, pos, method, json!({}), request);
        }
    }

    pub fn hover(&mut self, path: &str, pos: Pos) {
        let request = Request::Hover {
            path: path.to_string(),
            pos,
        };
        self.ask(path, pos, "textDocument/hover", request);
    }

    pub fn definition(&mut self, path: &str, pos: Pos) {
        let request = Request::Definition {
            path: path.to_string(),
            pos,
        };
        self.ask(path, pos, "textDocument/definition", request);
    }

    pub fn usages(&mut self, path: &str, pos: Pos) {
        if let Some((running, document)) = self.running(path) {
            ask_usages(running, document, path, pos);
        }
    }

    pub fn rename(&mut self, path: &str, pos: Pos, name: &str) {
        if let Some((running, document)) = self.running(path) {
            let request = Request::Rename {
                path: path.to_string(),
            };
            let params = json!({"newName": name});
            ask_at(
                running,
                document,
                pos,
                "textDocument/rename",
                params,
                request,
            );
        }
    }

    pub fn format(&mut self, path: &str, selection: Option<(Pos, Pos)>, indent: &str) {
        let Some((running, document)) = self.running(path) else {
            return;
        };
        let encoding = running.server.encoding;
        let mut params = json!({
            "textDocument": {"uri": document.uri},
            "options": {"tabSize": 4, "insertSpaces": indent != "\t"},
        });
        let selection =
            selection.filter(|_| running.server.supports("documentRangeFormattingProvider"));
        let method = match selection {
            Some((start, end)) => {
                params["range"] = range(&document.lines, start, end, encoding);
                "textDocument/rangeFormatting"
            }
            None => "textDocument/formatting",
        };
        let request = Request::Format {
            path: path.to_string(),
            revision: document.revision,
        };
        let id = running.server.request(method, params);
        running.pending.insert(id, request);
    }

    pub fn code_actions(&mut self, path: &str, start: Pos, end: Pos) {
        self.ask_actions(path, start, end, false);
    }

    pub fn organize_imports(&mut self, path: &str) {
        let end = self.documents.get(path).map_or(Pos::default(), |document| {
            let last = document.lines.len().saturating_sub(1);
            Pos::new(
                last,
                document
                    .lines
                    .get(last)
                    .map_or(0, |line| line.chars().count()),
            )
        });
        self.ask_actions(path, Pos::default(), end, true);
    }

    fn ask_actions(&mut self, path: &str, start: Pos, end: Pos, organize: bool) {
        let diagnostics: Vec<Value> = self
            .diagnostics
            .get(path)
            .into_iter()
            .flat_map(|all| all.iter())
            .filter(|diagnostic| !organize && diagnostic.start <= end && start <= diagnostic.end)
            .map(|diagnostic| diagnostic.raw.clone())
            .collect();
        let Some((running, document)) = self.running(path) else {
            return;
        };
        let mut context = json!({"diagnostics": diagnostics, "triggerKind": 1});
        if organize {
            context["only"] = json!([ORGANIZE_IMPORTS]);
        }
        let params = json!({
            "textDocument": {"uri": document.uri},
            "range": range(&document.lines, start, end, running.server.encoding),
            "context": context,
        });
        let request = Request::Actions {
            path: path.to_string(),
            pos: start,
            organize,
        };
        let id = running.server.request("textDocument/codeAction", params);
        running.pending.insert(id, request);
    }

    pub fn run_action(&mut self, path: &str, action: Value) {
        let Some((running, _)) = self.running(path) else {
            return;
        };
        if action["command"].is_string() {
            execute(running, path, &action);
        } else if action["edit"].is_null()
            && running.server.capabilities["codeActionProvider"]["resolveProvider"] == true
        {
            let id = running.server.request("codeAction/resolve", action);
            let request = Request::ResolveAction {
                path: path.to_string(),
            };
            running.pending.insert(id, request);
        } else {
            self.perform(path, &action);
        }
    }

    fn perform(&mut self, path: &str, action: &Value) {
        let Some((running, _)) = self.running(path) else {
            return;
        };
        let encoding = running.server.encoding;
        if action["command"].is_object() {
            execute(running, path, &action["command"]);
        }
        if action["edit"].is_object() {
            let changes = self.workspace_changes(&action["edit"], encoding);
            self.queued.push(Event::Apply {
                path: Some(path.to_string()),
                changes,
            });
        }
    }

    pub fn complete(&mut self, path: &str, pos: Pos) {
        let request = Request::Completion {
            path: path.to_string(),
            pos,
        };
        self.ask(path, pos, "textDocument/completion", request);
    }

    pub fn resolve(&mut self, path: &str, pos: Pos, index: usize, item: Value) {
        let Some((running, _)) = self.running(path) else {
            return;
        };
        let id = running.server.request("completionItem/resolve", item);
        let request = Request::Resolve {
            path: path.to_string(),
            pos,
            index,
        };
        running.pending.insert(id, request);
    }

    pub fn poll(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        let mut published = Vec::new();
        let mut locations = Vec::new();
        let mut contents = Vec::new();
        let mut completed = Vec::new();
        let mut usages = Vec::new();
        let mut renamed = Vec::new();
        let mut formatted = Vec::new();
        let mut actions = Vec::new();
        let mut resolved = Vec::new();
        let mut applied = Vec::new();
        if let Some(Start {
            ctx,
            installer,
            env,
        }) = &self.start
        {
            for slot in self.servers.values_mut() {
                let Slot::Finding { found, .. } = slot else {
                    continue;
                };
                let started = match found.try_recv() {
                    Err(TryRecvError::Empty) => continue,
                    Err(TryRecvError::Disconnected) => {
                        Err("The language server could not be found".to_string())
                    }
                    Ok(command) => command.and_then(|command| {
                        Server::spawn(&command, &self.root, &installer.path_env, env, ctx.clone())
                    }),
                };
                *slot = match started {
                    Ok(server) => Slot::Running(Running {
                        server,
                        pending: HashMap::new(),
                    }),
                    Err(error) => Slot::Failed(error),
                };
            }
        }
        for (language, slot) in &mut self.servers {
            let Some(running) = slot.running() else {
                continue;
            };
            let messages = running.server.poll();
            let encoding = running.server.encoding;
            for message in messages {
                match message {
                    Message::Response { id, result, error } => match running.pending.remove(&id) {
                        Some(Request::Hover { path, pos }) => {
                            if let Some(text) = hover_text(&result["contents"]) {
                                events.push(Event::Hover { path, pos, text });
                            }
                        }
                        Some(Request::Completion { path, pos }) => {
                            completed.push((path, pos, result, encoding));
                        }
                        Some(Request::Resolve { path, pos, index }) => {
                            events.push(Event::Resolved {
                                path,
                                pos,
                                index,
                                item: result,
                            });
                        }
                        Some(Request::Definition { path, pos }) => match location(&result) {
                            Some((uri, range))
                                if self.documents.get(&path).is_some_and(|document| {
                                    declares(document, &uri, &range, pos, encoding)
                                }) =>
                            {
                                ask_usages(running, &self.documents[&path], &path, pos);
                            }
                            Some((uri, range)) if !uri.starts_with("file://") => {
                                let id = running
                                    .server
                                    .request("workspace/textDocumentContent", json!({"uri": uri}));
                                running.pending.insert(id, Request::Content { uri, range });
                            }
                            Some(location) => locations.push((location, encoding)),
                            None => {}
                        },
                        Some(Request::Usages { path, name }) => {
                            usages.push((path, name, result, encoding));
                        }
                        Some(Request::Rename { path }) => {
                            renamed.push((path, result, error, encoding));
                        }
                        Some(Request::Format { path, revision }) => {
                            formatted.push((path, revision, result, error, encoding));
                        }
                        Some(Request::Actions {
                            path,
                            pos,
                            organize,
                        }) => actions.push((path, pos, organize, result, error)),
                        Some(Request::ResolveAction { path }) => {
                            resolved.push((path, result, error));
                        }
                        Some(Request::Command { path }) => {
                            if let Some(message) = error {
                                events.push(Event::Failed { path, message });
                            }
                        }
                        Some(Request::Content { uri, range }) => {
                            if let Some(text) = result["text"].as_str() {
                                contents.push((*language, uri, range, text.to_string(), encoding));
                            }
                        }
                        None => {}
                    },
                    Message::Notification { method, params }
                        if method == "textDocument/publishDiagnostics" =>
                    {
                        published.push((params, encoding));
                    }
                    Message::Notification { .. } => {}
                    Message::Request { id, params } => {
                        running.server.respond(id, json!({"applied": true}));
                        applied.push((params, encoding));
                    }
                }
            }
        }
        for (params, encoding) in published {
            let Some(path) = params["uri"].as_str().and_then(|uri| self.relative(uri)) else {
                continue;
            };
            let lines = self.lines_of(&path);
            let diagnostics: Vec<Diagnostic> = params["diagnostics"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|diagnostic| self::diagnostic(diagnostic, &lines, encoding))
                .collect();
            if diagnostics.is_empty() {
                self.diagnostics.remove(&path);
            } else {
                self.diagnostics.insert(path, Arc::new(diagnostics));
            }
        }
        for (path, pos, result, encoding) in completed {
            let (items, incomplete) = completion::parse(&result, &self.lines_of(&path), encoding);
            events.push(Event::Completion {
                path,
                pos,
                items,
                incomplete,
            });
        }
        for (path, name, result, encoding) in usages {
            let found = self.found(&result, encoding);
            events.push(Event::Usages { path, name, found });
        }
        for (path, result, error, encoding) in renamed {
            let changes = match error {
                Some(error) => Err(error),
                None => Some(self.workspace_changes(&result, encoding))
                    .filter(|edits| !edits.is_empty())
                    .ok_or_else(|| "Nothing to rename here".to_string()),
            };
            events.push(Event::Renamed { path, changes });
        }
        for (path, revision, result, error, encoding) in formatted {
            if let Some(message) = error {
                events.push(Event::Failed { path, message });
            } else if self
                .documents
                .get(&path)
                .is_some_and(|document| document.revision == revision)
            {
                let edits = text_edits(&result, &self.lines_of(&path), encoding);
                if !edits.is_empty() {
                    events.push(Event::Apply {
                        path: Some(path.clone()),
                        changes: vec![Change::Edit { path, edits }],
                    });
                }
            }
        }
        for (path, pos, organize, result, error) in actions {
            let found: Vec<Value> = result
                .as_array()
                .into_iter()
                .flatten()
                .filter(|action| action["disabled"].is_null())
                .filter(|action| {
                    !organize
                        || action["kind"]
                            .as_str()
                            .is_some_and(|kind| kind.starts_with(ORGANIZE_IMPORTS))
                })
                .cloned()
                .collect();
            match (error, organize, found.first()) {
                (Some(message), _, _) => events.push(Event::Failed { path, message }),
                (None, true, Some(action)) => self.run_action(&path, action.clone()),
                (None, true, None) => events.push(Event::Failed {
                    path,
                    message: "Nothing to organize in the imports".to_string(),
                }),
                (None, false, _) => events.push(Event::Actions {
                    path,
                    pos,
                    actions: listed(found),
                }),
            }
        }
        for (path, result, error) in resolved {
            match error {
                Some(message) => events.push(Event::Failed { path, message }),
                None => self.perform(&path, &result),
            }
        }
        for (params, encoding) in applied {
            let changes = self.workspace_changes(&params["edit"], encoding);
            events.push(Event::Apply {
                path: None,
                changes,
            });
        }
        for (language, uri, range, text, encoding) in contents {
            if let Some(path) = self.keep_source(language, uri, &text) {
                events.push(self.definition_event(path, &range, encoding));
            }
        }
        for ((uri, range), encoding) in locations {
            if let Some(path) = self.relative(&uri) {
                events.push(self.definition_event(path, &range, encoding));
            }
        }
        events.append(&mut self.queued);
        events
    }

    fn definition_event(&self, path: String, range: &Value, encoding: Encoding) -> Event {
        let lines = self.lines_of(&path);
        Event::Definition {
            start: from_lsp(&lines, &range["start"], encoding),
            end: from_lsp(&lines, &range["end"], encoding),
            path,
        }
    }

    fn found(&self, result: &Value, encoding: Encoding) -> Vec<FileFound> {
        let mut files: BTreeMap<String, (Vec<String>, Vec<Found>)> = BTreeMap::new();
        for location in result.as_array().into_iter().flatten() {
            let Some(path) = location["uri"].as_str().and_then(|uri| self.relative(uri)) else {
                continue;
            };
            let (lines, found) = files
                .entry(path)
                .or_insert_with_key(|path| (self.lines_of(path), Vec::new()));
            let start = from_lsp(lines, &location["range"]["start"], encoding);
            let end = from_lsp(lines, &location["range"]["end"], encoding);
            let text = lines.get(start.line).cloned().unwrap_or_default();
            let end = if end.line == start.line {
                end.col
            } else {
                text.chars().count()
            };
            found.push(Found {
                line: start.line,
                cols: start.col..end.max(start.col),
                text,
                spans: Vec::new(),
            });
        }
        files
            .into_iter()
            .map(|(path, (lines, mut found))| {
                found.sort_by_key(|found| (found.line, found.cols.start));
                found.dedup();
                let spans = Highlighter::spans_of(Path::new(&path), &lines);
                for found in &mut found {
                    found.spans = spans.get(found.line).cloned().unwrap_or_default();
                }
                FileFound { path, found }
            })
            .collect()
    }

    fn workspace_changes(&self, result: &Value, encoding: Encoding) -> Vec<Change> {
        let mut changes = Vec::new();
        for (uri, edits) in result["changes"].as_object().into_iter().flatten() {
            if let Some(path) = self.relative(uri) {
                let edits = text_edits(edits, &self.lines_of(&path), encoding);
                changes.push(Change::Edit { path, edits });
            }
        }
        let mut moved: HashMap<String, String> = HashMap::new();
        for change in result["documentChanges"].as_array().into_iter().flatten() {
            let path_at = |key: &str| change[key].as_str().and_then(|uri| self.relative(uri));
            let overwrite = change["options"]["overwrite"].as_bool().unwrap_or(false);
            let change = match change["kind"].as_str() {
                Some("create") => path_at("uri").map(|path| Change::Create { path, overwrite }),
                Some("rename") => path_at("oldUri").zip(path_at("newUri")).map(|(from, to)| {
                    let source = moved.get(&from).cloned().unwrap_or_else(|| from.clone());
                    moved.insert(to.clone(), source);
                    Change::Rename {
                        from,
                        to,
                        overwrite,
                    }
                }),
                Some("delete") => path_at("uri").map(|path| Change::Delete { path }),
                _ => change["textDocument"]["uri"]
                    .as_str()
                    .and_then(|uri| self.relative(uri))
                    .map(|path| {
                        let lines = self.lines_of(moved.get(&path).unwrap_or(&path));
                        let edits = text_edits(&change["edits"], &lines, encoding);
                        Change::Edit { path, edits }
                    }),
            };
            changes.extend(change);
        }
        changes
    }

    fn keep_source(&mut self, language: &'static str, uri: String, text: &str) -> Option<String> {
        let (scheme, rest) = uri.split_once(':')?;
        let inner = path_of(&format!("file:///{}", rest.trim_start_matches('/')))?;
        let file = inner
            .components()
            .filter_map(|part| match part {
                std::path::Component::Normal(name) => Some(name),
                _ => None,
            })
            .fold(self.sources.join(scheme), |path, name| path.join(name));
        std::fs::create_dir_all(file.parent()?).ok()?;
        std::fs::write(&file, text).ok()?;
        let path = file.to_string_lossy().into_owned();
        self.documents.insert(
            path.clone(),
            Document {
                uri,
                language,
                version: 0,
                revision: 0,
                lines: text.lines().map(str::to_string).collect(),
            },
        );
        Some(path)
    }

    pub fn diagnostics(&self, path: &str) -> Arc<Vec<Diagnostic>> {
        self.diagnostics.get(path).cloned().unwrap_or_default()
    }

    pub fn problem_count(&self) -> usize {
        self.diagnostics.values().map(|all| all.len()).sum()
    }

    pub fn statuses(&self) -> Vec<Item> {
        if self.start.is_none() {
            return Vec::new();
        }
        let mut names: Vec<&&'static str> = self.servers.keys().collect();
        names.sort();
        names
            .into_iter()
            .filter_map(|name| self.servers[*name].status(name))
            .collect()
    }

    pub fn report(&self, only: Option<&str>) -> String {
        let mut paths: Vec<&String> = self
            .diagnostics
            .keys()
            .filter(|path| only.is_none_or(|only| only == path.as_str()))
            .collect();
        paths.sort();
        let lines: Vec<String> = paths
            .into_iter()
            .flat_map(|path| {
                self.diagnostics[path].iter().map(move |diagnostic| {
                    format!(
                        "{path}:{}:{}: {}: {}",
                        diagnostic.start.line + 1,
                        diagnostic.start.col + 1,
                        diagnostic.severity.name(),
                        diagnostic.message
                    )
                })
            })
            .collect();
        if !lines.is_empty() {
            return lines.join("\n");
        }
        let running: Vec<&str> = self
            .servers
            .iter()
            .filter(|(_, slot)| slot.is_running())
            .map(|(name, _)| *name)
            .collect();
        match (only, running.is_empty()) {
            (_, true) => {
                "No problems: no language server is running; one starts when a file of its \
                          language is open"
                    .to_string()
            }
            (Some(path), false) => format!("No problems found in {path}"),
            (None, false) => format!(
                "No problems found by the language servers ({})",
                running.join(", ")
            ),
        }
    }

    pub fn shutdown(&mut self) {
        self.servers.clear();
    }

    fn relative(&self, uri: &str) -> Option<String> {
        let path = path_of(uri)?;
        let canonical = path.ancestors().find_map(|existing| {
            let rest = path.strip_prefix(existing).ok()?;
            Some(existing.canonicalize().ok()?.join(rest))
        });
        let relative = [Some(&path), canonical.as_ref()]
            .into_iter()
            .flatten()
            .find_map(|path| {
                path.strip_prefix(&self.root)
                    .or_else(|_| path.strip_prefix(&self.canonical_root))
                    .ok()
            })
            .unwrap_or(&path);
        Some(relative.to_string_lossy().into_owned())
    }

    fn lines_of(&self, path: &str) -> Vec<String> {
        match self.documents.get(path) {
            Some(document) => document.lines.clone(),
            None => crate::editor::file_view::read(&self.root.join(path))
                .map(|text| text.lines().map(str::to_string).collect())
                .unwrap_or_default(),
        }
    }
}

fn ask_at(
    running: &mut Running,
    document: &Document,
    pos: Pos,
    method: &str,
    mut params: Value,
    request: Request,
) {
    params["textDocument"] = json!({"uri": document.uri});
    params["position"] = to_lsp(&document.lines, pos, running.server.encoding);
    let id = running.server.request(method, params);
    running.pending.insert(id, request);
}

fn execute(running: &mut Running, path: &str, command: &Value) {
    let mut params = json!({"command": command["command"]});
    if !command["arguments"].is_null() {
        params["arguments"] = command["arguments"].clone();
    }
    let id = running.server.request("workspace/executeCommand", params);
    let request = Request::Command {
        path: path.to_string(),
    };
    running.pending.insert(id, request);
}

fn listed(found: Vec<Value>) -> Vec<Action> {
    let mut actions: Vec<Action> = found
        .into_iter()
        .filter_map(|item| {
            Some(Action {
                title: item["title"].as_str()?.to_string(),
                item,
            })
        })
        .collect();
    actions.sort_by_key(|action| action.item["isPreferred"] != true);
    actions
}

fn range(lines: &[String], start: Pos, end: Pos, encoding: Encoding) -> Value {
    json!({"start": to_lsp(lines, start, encoding), "end": to_lsp(lines, end, encoding)})
}

fn ask_usages(running: &mut Running, document: &Document, path: &str, pos: Pos) {
    let line = document.lines.get(pos.line).map_or("", String::as_str);
    let request = Request::Usages {
        path: path.to_string(),
        name: name_at(line, pos.col),
    };
    let params = json!({"context": {"includeDeclaration": false}});
    ask_at(
        running,
        document,
        pos,
        "textDocument/references",
        params,
        request,
    );
}

fn declares(document: &Document, uri: &str, range: &Value, pos: Pos, encoding: Encoding) -> bool {
    let start = from_lsp(&document.lines, &range["start"], encoding);
    let end = from_lsp(&document.lines, &range["end"], encoding);
    document.uri == uri && start <= pos && pos <= end
}

fn find(language: &'static Language, installer: &Installer, ctx: &egui::Context) -> Slot {
    let (sender, found) = mpsc::channel();
    let progress = Progress::new(ctx.clone());
    let (installer, ctx, held) = (installer.clone(), ctx.clone(), progress.clone());
    std::thread::spawn(move || {
        let _ = sender.send(installer.find(language, &held));
        ctx.request_repaint();
    });
    Slot::Finding { found, progress }
}

const ORGANIZE_IMPORTS: &str = "source.organizeImports";

const UNRESERVED: &[u8] = b"-._~/";

pub fn uri(path: &Path) -> String {
    let mut out = String::from("file://");
    for byte in path.to_string_lossy().bytes() {
        if byte.is_ascii_alphanumeric() || UNRESERVED.contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

pub fn path_of(uri: &str) -> Option<PathBuf> {
    let encoded = uri.strip_prefix("file://")?.as_bytes();
    let mut bytes = Vec::with_capacity(encoded.len());
    let mut at = 0;
    while at < encoded.len() {
        let hex = encoded
            .get(at + 1..at + 3)
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match (encoded[at], hex) {
            (b'%', Some(byte)) => {
                bytes.push(byte);
                at += 3;
            }
            (byte, _) => {
                bytes.push(byte);
                at += 1;
            }
        }
    }
    Some(PathBuf::from(String::from_utf8_lossy(&bytes).into_owned()))
}

fn units(c: char, encoding: Encoding) -> usize {
    match encoding {
        Encoding::Utf16 => c.len_utf16(),
        Encoding::Utf32 => 1,
    }
}

pub fn to_lsp(lines: &[String], pos: Pos, encoding: Encoding) -> Value {
    let line = lines.get(pos.line).map_or("", String::as_str);
    let character: usize = line.chars().take(pos.col).map(|c| units(c, encoding)).sum();
    json!({"line": pos.line, "character": character})
}

pub fn from_lsp(lines: &[String], position: &Value, encoding: Encoding) -> Pos {
    let line = position["line"].as_u64().unwrap_or(0) as usize;
    let character = position["character"].as_u64().unwrap_or(0) as usize;
    let mut used = 0;
    let col = lines
        .get(line)
        .map_or("", String::as_str)
        .chars()
        .take_while(|c| {
            used += units(*c, encoding);
            used <= character
        })
        .count();
    Pos::new(line, col)
}

fn diagnostic(value: &Value, lines: &[String], encoding: Encoding) -> Option<Diagnostic> {
    let severity = match value["severity"].as_u64().unwrap_or(1) {
        1 => Severity::Error,
        2 => Severity::Warning,
        3 => Severity::Information,
        _ => return None,
    };
    Some(Diagnostic {
        start: from_lsp(lines, &value["range"]["start"], encoding),
        end: from_lsp(lines, &value["range"]["end"], encoding),
        severity,
        message: value["message"].as_str()?.to_string(),
        raw: value.clone(),
    })
}

fn location(result: &Value) -> Option<(String, Value)> {
    let first = match result {
        Value::Array(all) => all.first()?,
        other => other,
    };
    let uri = first["uri"].as_str().or(first["targetUri"].as_str())?;
    let range = [&first["targetSelectionRange"], &first["range"]]
        .into_iter()
        .find(|range| range.is_object())?;
    Some((uri.to_string(), range.clone()))
}

fn hover_text(contents: &Value) -> Option<String> {
    let text = match contents {
        Value::String(text) => text.clone(),
        Value::Array(all) => all
            .iter()
            .filter_map(hover_text)
            .collect::<Vec<_>>()
            .join("\n\n"),
        Value::Object(_) => {
            let value = contents["value"].as_str()?;
            match contents["language"].as_str() {
                Some(language) => format!("```{language}\n{value}\n```"),
                None => value.to_string(),
            }
        }
        _ => return None,
    };
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}
