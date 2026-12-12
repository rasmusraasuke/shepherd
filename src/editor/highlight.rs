use std::collections::HashSet;
use std::ops::Range;
use std::path::Path;
use std::sync::OnceLock;

use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{Color32, FontId};
use tree_sitter::{Language, Parser, Query, QueryCursor, StreamingIterator, Tree};
use tree_sitter_language::LanguageFn;

use crate::editor::buffer::{Buffer, Pos};
use crate::editor::outline::Symbol;
use crate::ui::icons::FileType;

const MAX_SIZE: usize = 2 * 1024 * 1024;

struct Definition {
    extensions: &'static [&'static str],
    language: LanguageFn,
    queries: &'static [&'static str],
    grammar: OnceLock<Grammar>,
}

struct Grammar {
    language: Language,
    query: Query,
}

macro_rules! define {
    ($extensions:expr, $language:expr, $($query:expr),+) => {
        Definition { extensions: $extensions, language: $language, queries: &[$($query),+], grammar: OnceLock::new() }
    };
}

static DEFINITIONS: [Definition; 18] = [
    define!(
        &["kt", "kts"],
        brokk_tree_sitter_kotlin::LANGUAGE,
        include_str!("../../queries/kotlin.scm")
    ),
    define!(
        &["java"],
        tree_sitter_java::LANGUAGE,
        tree_sitter_java::HIGHLIGHTS_QUERY
    ),
    define!(
        &["rs"],
        tree_sitter_rust::LANGUAGE,
        tree_sitter_rust::HIGHLIGHTS_QUERY
    ),
    define!(
        &["js", "mjs", "cjs", "jsx"],
        tree_sitter_javascript::LANGUAGE,
        tree_sitter_javascript::HIGHLIGHT_QUERY,
        tree_sitter_javascript::JSX_HIGHLIGHT_QUERY
    ),
    define!(
        &["ts", "mts", "cts"],
        tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
        tree_sitter_javascript::HIGHLIGHT_QUERY,
        tree_sitter_typescript::HIGHLIGHTS_QUERY
    ),
    define!(
        &["tsx"],
        tree_sitter_typescript::LANGUAGE_TSX,
        tree_sitter_javascript::HIGHLIGHT_QUERY,
        tree_sitter_javascript::JSX_HIGHLIGHT_QUERY,
        tree_sitter_typescript::HIGHLIGHTS_QUERY
    ),
    define!(
        &["py"],
        tree_sitter_python::LANGUAGE,
        tree_sitter_python::HIGHLIGHTS_QUERY
    ),
    define!(
        &["go"],
        tree_sitter_go::LANGUAGE,
        tree_sitter_go::HIGHLIGHTS_QUERY
    ),
    define!(
        &["json"],
        tree_sitter_json::LANGUAGE,
        tree_sitter_json::HIGHLIGHTS_QUERY
    ),
    define!(
        &["sh", "bash", "zsh"],
        tree_sitter_bash::LANGUAGE,
        tree_sitter_bash::HIGHLIGHT_QUERY
    ),
    define!(
        &["toml"],
        tree_sitter_toml_ng::LANGUAGE,
        tree_sitter_toml_ng::HIGHLIGHTS_QUERY
    ),
    define!(
        &["yml", "yaml"],
        tree_sitter_yaml::LANGUAGE,
        tree_sitter_yaml::HIGHLIGHTS_QUERY
    ),
    define!(
        &["html", "htm"],
        tree_sitter_html::LANGUAGE,
        tree_sitter_html::HIGHLIGHTS_QUERY
    ),
    define!(
        &["css"],
        tree_sitter_css::LANGUAGE,
        tree_sitter_css::HIGHLIGHTS_QUERY
    ),
    define!(
        &["dockerfile"],
        tree_sitter_containerfile::LANGUAGE,
        tree_sitter_containerfile::HIGHLIGHTS_QUERY
    ),
    define!(
        &["sql"],
        tree_sitter_sequel::LANGUAGE,
        tree_sitter_sequel::HIGHLIGHTS_QUERY
    ),
    define!(
        &["xml", "svg"],
        tree_sitter_xml::LANGUAGE_XML,
        tree_sitter_xml::XML_HIGHLIGHT_QUERY
    ),
    define!(
        &["svelte"],
        tree_sitter_svelte_ng::LANGUAGE,
        tree_sitter_html::HIGHLIGHTS_QUERY,
        tree_sitter_svelte_ng::HIGHLIGHTS_QUERY
    ),
];

impl Definition {
    fn grammar(&self) -> &Grammar {
        self.grammar.get_or_init(|| {
            let language = Language::new(self.language);
            let query = Query::new(&language, &self.queries.concat())
                .unwrap_or_else(|e| panic!("highlight query for {:?}: {e}", self.extensions));
            Grammar { language, query }
        })
    }
}

const COLORS: &[(&str, [u8; 3], [u8; 3])] = &[
    ("keyword", [0xCC, 0x78, 0x32], [0x00, 0x33, 0xB3]),
    ("label", [0xCC, 0x78, 0x32], [0x00, 0x33, 0xB3]),
    ("variable.builtin", [0xCC, 0x78, 0x32], [0x00, 0x33, 0xB3]),
    ("constant.builtin", [0xCC, 0x78, 0x32], [0x00, 0x33, 0xB3]),
    ("boolean", [0xCC, 0x78, 0x32], [0x00, 0x33, 0xB3]),
    (
        "punctuation.special",
        [0xCC, 0x78, 0x32],
        [0x00, 0x33, 0xB3],
    ),
    ("string", [0x6A, 0x87, 0x59], [0x06, 0x7D, 0x17]),
    ("string.escape", [0xCC, 0x78, 0x32], [0x00, 0x37, 0xA6]),
    ("escape", [0xCC, 0x78, 0x32], [0x00, 0x37, 0xA6]),
    ("string.special.key", [0x98, 0x76, 0xAA], [0x87, 0x10, 0x94]),
    ("comment", [0x80, 0x80, 0x80], [0x8C, 0x8C, 0x8C]),
    ("number", [0x68, 0x97, 0xBB], [0x17, 0x50, 0xEB]),
    ("constant", [0x98, 0x76, 0xAA], [0x87, 0x10, 0x94]),
    ("property", [0x98, 0x76, 0xAA], [0x87, 0x10, 0x94]),
    ("function", [0xFF, 0xC6, 0x6D], [0x00, 0x62, 0x7A]),
    ("function.call", [0xA9, 0xB7, 0xC6], [0x00, 0x00, 0x00]),
    ("function.macro", [0x90, 0x8B, 0x25], [0x9E, 0x88, 0x0D]),
    ("type", [0x6F, 0xAF, 0xBD], [0x00, 0x80, 0x80]),
    ("constructor", [0x6F, 0xAF, 0xBD], [0x00, 0x80, 0x80]),
    ("attribute", [0xBB, 0xB5, 0x29], [0x9E, 0x88, 0x0D]),
    ("tag", [0xE8, 0xBF, 0x6A], [0x00, 0x33, 0xB3]),
];

pub fn color(name: &str, dark: bool) -> Option<Color32> {
    let mut name = name;
    loop {
        if let Some((_, on_dark, on_light)) = COLORS.iter().find(|(known, _, _)| *known == name) {
            let [r, g, b] = if dark { *on_dark } else { *on_light };
            return Some(Color32::from_rgb(r, g, b));
        }
        name = name.rsplit_once('.')?.0;
    }
}

pub type Spans = Vec<(Range<usize>, &'static str)>;

#[derive(Clone, Debug, PartialEq)]
pub struct Fold {
    pub start: usize,
    pub hidden: Range<usize>,
    pub imports: bool,
}

fn is_foldable(kind: &str) -> bool {
    kind == "block"
        || kind.ends_with("_body")
        || kind.ends_with("_block")
        || kind.contains("comment")
        || matches!(kind, "object" | "array" | "element")
        || is_symbol(kind)
}

fn is_import(kind: &str) -> bool {
    kind.contains("import") || kind == "use_declaration"
}

fn is_symbol(kind: &str) -> bool {
    kind.ends_with("_declaration")
        || kind.ends_with("_definition")
        || kind.ends_with("_item")
        || kind.ends_with("_pair")
        || matches!(
            kind,
            "pair" | "table" | "table_array_element" | "element" | "type_alias"
        )
}

fn is_function(kind: &str) -> bool {
    kind.contains("function")
        || kind.contains("method")
        || kind.contains("constructor")
        || matches!(
            kind,
            "getter" | "setter" | "anonymous_initializer" | "lambda_literal"
        )
}

fn grammar_for(extension: &str) -> Option<&'static Grammar> {
    DEFINITIONS
        .iter()
        .find(|definition| definition.extensions.contains(&extension))
        .map(Definition::grammar)
}

struct Injection {
    grammar: &'static Grammar,
    tree: Tree,
}

fn injections(tree: &Tree, text: &str) -> Vec<Injection> {
    let mut embedded = Vec::new();
    let mut typescript = false;
    let mut cursor = tree.walk();
    let mut visiting = true;
    while visiting {
        let node = cursor.node();
        if matches!(node.kind(), "raw_text" | "svelte_raw_text") {
            let parent = node.parent();
            let extension = match parent.map(|parent| parent.kind()) {
                Some("script_element") => {
                    let tag = parent.and_then(|parent| parent.child(0));
                    let tag = tag.map_or("", |tag| &text[tag.byte_range()]);
                    let script_typescript = ["\"ts\"", "'ts'", "\"typescript\"", "'typescript'"]
                        .iter()
                        .any(|lang| tag.contains(&format!("lang={lang}")));
                    typescript |= script_typescript;
                    if script_typescript { "ts" } else { "js" }
                }
                Some("style_element") => "css",
                _ => "expression",
            };
            embedded.push((node.range(), extension));
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                visiting = false;
                break;
            }
        }
    }
    let expression = if typescript { "ts" } else { "js" };
    let mut parsers: Vec<(&str, Parser)> = Vec::new();
    embedded
        .into_iter()
        .filter_map(|(range, extension)| {
            let extension = if extension == "expression" {
                expression
            } else {
                extension
            };
            let grammar = grammar_for(extension)?;
            let at = match parsers.iter().position(|(known, _)| *known == extension) {
                Some(at) => at,
                None => {
                    let mut parser = Parser::new();
                    parser.set_language(&grammar.language).ok()?;
                    parsers.push((extension, parser));
                    parsers.len() - 1
                }
            };
            let parser = &mut parsers[at].1;
            parser.set_included_ranges(&[range]).ok()?;
            let tree = parser.parse(text, None)?;
            Some(Injection { grammar, tree })
        })
        .collect()
}

fn paint(
    grammar: &'static Grammar,
    tree: &Tree,
    text: &str,
    bytes: Range<usize>,
    byte_names: &mut [Option<&'static str>],
) {
    let names = grammar.query.capture_names();
    let mut painted = HashSet::new();
    let mut cursor = QueryCursor::new();
    cursor.set_byte_range(bytes.clone());
    let mut captures = cursor.captures(&grammar.query, tree.root_node(), text.as_bytes());
    while let Some((found, index)) = captures.next() {
        let capture = found.captures()[*index];
        if !painted.insert(capture.node.id()) {
            continue;
        }
        let range = capture.node.byte_range();
        let (from, to) = (
            range.start.clamp(bytes.start, bytes.end),
            range.end.clamp(bytes.start, bytes.end),
        );
        byte_names[from - bytes.start..to - bytes.start].fill(Some(names[capture.index as usize]));
    }
}

pub struct Highlighter {
    grammar: &'static Grammar,
    parser: Parser,
    tree: Option<Tree>,
    embeds: bool,
    injections: Vec<Injection>,
    text: String,
    line_starts: Vec<usize>,
    file_class: Option<String>,
    found: Option<(Range<usize>, Vec<Spans>)>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct RunTarget {
    pub class: String,
    pub method: Option<String>,
    pub method_is_test: bool,
}

impl Highlighter {
    pub fn for_path(path: &Path) -> Option<Self> {
        let extension = FileType::extension(path.to_str()?);
        let mut highlighter = Self::for_extension(&extension)?;
        let stem = path.file_stem()?.to_str()?;
        highlighter.file_class = match extension.as_str() {
            "kt" => Some(format!("{stem}Kt")),
            "java" => Some(stem.to_string()),
            _ => None,
        };
        Some(highlighter)
    }

    fn for_language(language: &str) -> Option<Self> {
        let language = language.to_ascii_lowercase();
        let extension = match language.as_str() {
            "kotlin" => "kt",
            "rust" => "rs",
            "javascript" => "js",
            "typescript" => "ts",
            "python" => "py",
            "golang" => "go",
            "shell" | "shellscript" => "sh",
            other => other,
        };
        Self::for_extension(extension)
    }

    fn for_extension(extension: &str) -> Option<Self> {
        let grammar = grammar_for(extension)?;
        let mut parser = Parser::new();
        parser.set_language(&grammar.language).ok()?;
        Some(Self {
            grammar,
            parser,
            tree: None,
            embeds: grammar.language.id_for_node_kind("script_element", true) != 0,
            injections: Vec::new(),
            text: String::new(),
            line_starts: Vec::new(),
            file_class: None,
            found: None,
        })
    }

    pub fn update(&mut self, buffer: &mut Buffer) {
        let changes = buffer.take_changes();
        if self.tree.is_some() && changes.is_empty() {
            return;
        }
        if let Some(tree) = &mut self.tree {
            for change in &changes {
                tree.edit(change);
            }
        }
        let lines = buffer.lines();
        self.text = lines.join("\n");
        self.line_starts = lines
            .iter()
            .scan(0, |start, line| {
                Some(std::mem::replace(start, *start + line.len() + 1))
            })
            .collect();
        self.tree = if self.text.len() > MAX_SIZE {
            None
        } else {
            self.parser.parse(&self.text, self.tree.as_ref())
        };
        self.injections = match &self.tree {
            Some(tree) if self.embeds => injections(tree, &self.text),
            _ => Vec::new(),
        };
        self.found = None;
    }

    pub fn spans_of(path: &Path, lines: &[String]) -> Vec<Spans> {
        Self::spans_with(Self::for_path(path), lines)
    }

    fn spans_with(highlighter: Option<Self>, lines: &[String]) -> Vec<Spans> {
        let Some(mut highlighter) = highlighter else {
            return vec![Vec::new(); lines.len()];
        };
        highlighter.update(&mut Buffer::new(&lines.join("\n")));
        highlighter.find(0..lines.len())
    }

    pub fn spans_in(language: &str, path: &Path, lines: &[String]) -> Vec<Spans> {
        let highlighter = if language.is_empty() {
            Self::for_path(path)
        } else {
            Self::for_language(language)
        };
        Self::spans_with(highlighter, lines)
    }

    pub fn spans(&mut self, lines: Range<usize>) -> &[Spans] {
        if self
            .found
            .as_ref()
            .is_none_or(|(found_for, _)| *found_for != lines)
        {
            self.found = Some((lines.clone(), self.find(lines)));
        }
        &self.found.as_ref().unwrap().1
    }

    fn offset_of(&self, pos: Pos) -> Option<usize> {
        let start = *self.line_starts.get(pos.line)?;
        let end = self
            .line_starts
            .get(pos.line + 1)
            .map_or(self.text.len(), |next| next - 1);
        let line = &self.text[start..end];
        let at = line
            .char_indices()
            .nth(pos.col)
            .map_or(line.len(), |(at, _)| at);
        Some(start + at)
    }

    fn pos_of(&self, offset: usize) -> Pos {
        let line = self
            .line_starts
            .partition_point(|start| *start <= offset)
            .saturating_sub(1);
        let start = self.line_starts.get(line).copied().unwrap_or_default();
        Pos::new(line, self.text[start..offset.max(start)].chars().count())
    }

    fn innermost<'a>(node: tree_sitter::Node<'a>, from: usize, to: usize) -> tree_sitter::Node<'a> {
        let mut node = node;
        loop {
            let mut children = node.walk();
            let found = node
                .children(&mut children)
                .find(|child| child.start_byte() <= from && to <= child.end_byte());
            match found {
                Some(child) => node = child,
                None => return node,
            }
        }
    }

    pub fn enclosing(&self, start: Pos, end: Pos) -> Option<(Pos, Pos)> {
        let tree = self.tree.as_ref()?;
        let (from, to) = (self.offset_of(start)?, self.offset_of(end)?);
        let mut node = Self::innermost(tree.root_node(), from, to);
        while node.start_byte() == from && node.end_byte() == to {
            node = node.parent()?;
        }
        Some((self.pos_of(node.start_byte()), self.pos_of(node.end_byte())))
    }

    pub fn indent_at(&self, pos: Pos, unit: &str) -> Option<String> {
        let tree = self.tree.as_ref()?;
        let at = self.offset_of(pos)?;
        let line_start = *self.line_starts.get(pos.line)?;
        let before = &self.text[line_start.min(at)..at];
        if before.trim_end().ends_with('}') {
            return Some(
                before
                    .chars()
                    .take_while(|c| *c == ' ' || *c == '\t')
                    .collect(),
            );
        }
        let mut node = Self::innermost(tree.root_node(), at, at);
        let mut inner = node;
        while node.end_byte() == at {
            inner = node;
            node = node.parent()?;
        }
        if node.parent().is_none() {
            if self.pos_of(inner.start_byte()).line == pos.line {
                return None;
            }
            node = inner;
        }
        node.parent()?;
        let indent = self.indent_of_line(pos.line);
        while let Some(parent) = node.parent()
            && self.pos_of(node.start_byte()).line == pos.line
            && self.pos_of(node.start_byte()).col == indent
            && parent.parent().is_some()
        {
            node = parent;
        }
        let start = self.pos_of(node.start_byte()).line;
        let base: String = self.text[*self.line_starts.get(start)?..]
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        Some(format!("{base}{unit}"))
    }

    fn indent_of_line(&self, line: usize) -> usize {
        self.line_starts.get(line).map_or(0, |start| {
            self.text[*start..]
                .chars()
                .take_while(|c| *c == ' ' || *c == '\t')
                .count()
        })
    }

    pub fn symbols(&self) -> Vec<Symbol> {
        let Some(tree) = self.tree.as_ref() else {
            return Vec::new();
        };
        let mut found = Vec::new();
        self.walk(tree.root_node(), 0, false, &mut found);
        found
    }

    pub fn run_target(&self, line: usize) -> Option<RunTarget> {
        let tree = self.tree.as_ref()?;
        self.file_class.as_ref()?;
        let package = self.package(tree.root_node());
        let mut class = None;
        let mut method = None;
        let mut method_is_test = false;
        self.find_run_target(
            tree.root_node(),
            line,
            &mut class,
            &mut method,
            &mut method_is_test,
        );
        let class = class.or_else(|| self.file_class.clone())?;
        let class = match package {
            Some(package) if !package.is_empty() => format!("{package}.{class}"),
            _ => class,
        };
        Some(RunTarget {
            class,
            method,
            method_is_test,
        })
    }

    fn find_run_target(
        &self,
        node: tree_sitter::Node<'_>,
        line: usize,
        class: &mut Option<String>,
        method: &mut Option<String>,
        method_is_test: &mut bool,
    ) {
        let start = self.pos_of(node.start_byte()).line;
        let end = self.pos_of(node.end_byte()).line;
        if line < start || line > end {
            return;
        }
        match node.kind() {
            "class_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "record_declaration"
            | "object_declaration" => {
                if let Some(name) = self.name_of(node) {
                    *class = Some(name);
                }
            }
            "function_declaration" | "method_declaration" => {
                if let Some(name) = self.name_of(node) {
                    *method = Some(name);
                }
                *method_is_test = self.has_test_annotation(node);
            }
            _ => {}
        }
        let mut cursor = node.walk();
        let children: Vec<tree_sitter::Node<'_>> = node.children(&mut cursor).collect();
        for child in children {
            self.find_run_target(child, line, class, method, method_is_test);
        }
    }

    fn name_of(&self, node: tree_sitter::Node<'_>) -> Option<String> {
        let named = node.child_by_field_name("name").or_else(|| {
            let mut cursor = node.walk();
            node.children(&mut cursor).find(|child| {
                matches!(
                    child.kind(),
                    "type_identifier" | "simple_identifier" | "identifier"
                )
            })
        })?;
        named
            .utf8_text(self.text.as_bytes())
            .ok()
            .map(str::to_string)
    }

    fn package(&self, root: tree_sitter::Node<'_>) -> Option<String> {
        let mut cursor = root.walk();
        root.children(&mut cursor).find_map(|child| {
            if !matches!(child.kind(), "package_header" | "package_declaration") {
                return None;
            }
            let text = self.text.get(child.byte_range())?.trim();
            let text = text.strip_prefix("package").unwrap_or(text).trim();
            let text = text.trim_end_matches(';').trim();
            Some(text.split_whitespace().collect::<String>())
        })
    }

    fn has_test_annotation(&self, node: tree_sitter::Node<'_>) -> bool {
        let mut cursor = node.walk();
        node.children(&mut cursor)
            .filter(|child| child.kind() == "modifiers")
            .filter_map(|modifiers| self.text.get(modifiers.byte_range()))
            .any(|modifiers| {
                modifiers.contains("@Test")
                    || modifiers.contains("@ParameterizedTest")
                    || modifiers.contains("@TestFactory")
            })
    }

    pub fn folds(&self) -> Vec<Fold> {
        let Some(tree) = self.tree.as_ref() else {
            return Vec::new();
        };
        let mut folds: std::collections::BTreeMap<usize, Fold> = std::collections::BTreeMap::new();
        self.walk_folds(tree.root_node(), &mut folds);
        self.fold_imports(tree.root_node(), &mut folds);
        folds.into_values().collect()
    }

    fn add_fold(
        folds: &mut std::collections::BTreeMap<usize, Fold>,
        start: usize,
        end: usize,
        imports: bool,
    ) {
        let fold = folds.entry(start).or_insert_with(|| Fold {
            start,
            hidden: start + 1..end,
            imports,
        });
        if fold.hidden.end < end {
            fold.hidden = start + 1..end;
        }
        fold.imports |= imports;
    }

    fn fold_imports(
        &self,
        root: tree_sitter::Node<'_>,
        folds: &mut std::collections::BTreeMap<usize, Fold>,
    ) {
        let mut walker = root.walk();
        let children: Vec<tree_sitter::Node<'_>> = root
            .children(&mut walker)
            .filter(|child| child.is_named())
            .collect();
        let mut run: Option<(usize, usize)> = None;
        for child in children {
            if is_import(child.kind()) {
                let start = self.pos_of(child.start_byte()).line;
                let end = self.pos_of(child.end_byte()).line;
                run = Some(match run {
                    Some((first, _)) => (first, end),
                    None => (start, end),
                });
            } else if let Some((first, last)) = run.take() {
                self.add_import_fold(folds, first, last);
            }
        }
        if let Some((first, last)) = run {
            self.add_import_fold(folds, first, last);
        }
    }

    fn add_import_fold(
        &self,
        folds: &mut std::collections::BTreeMap<usize, Fold>,
        first: usize,
        last: usize,
    ) {
        if last > first {
            Self::add_fold(folds, first, last + 1, true);
        }
    }

    fn walk_folds(
        &self,
        node: tree_sitter::Node<'_>,
        folds: &mut std::collections::BTreeMap<usize, Fold>,
    ) {
        let mut walker = node.walk();
        for child in node.children(&mut walker) {
            if child.is_named() && is_foldable(child.kind()) {
                let start = self.pos_of(child.start_byte()).line;
                let mut end = self.pos_of(child.end_byte()).line;
                if child.kind().contains("comment") || !self.ends_with_a_closing_bracket(end) {
                    end += 1;
                }
                if end > start + 1 {
                    Self::add_fold(folds, start, end, false);
                }
            }
            self.walk_folds(child, folds);
        }
    }

    fn walk(
        &self,
        node: tree_sitter::Node<'_>,
        depth: usize,
        in_function: bool,
        found: &mut Vec<Symbol>,
    ) {
        let mut walker = node.walk();
        for child in node.children(&mut walker) {
            if !child.is_named() {
                continue;
            }
            let kind = child.kind();
            let symbol = is_symbol(kind);
            if symbol && !in_function {
                found.push(Symbol {
                    at: self.pos_of(child.start_byte()),
                    depth,
                    label: self.label_at(child.start_byte()),
                });
            }
            self.walk(
                child,
                depth + usize::from(symbol),
                in_function || is_function(kind),
                found,
            );
        }
    }

    fn ends_with_a_closing_bracket(&self, line: usize) -> bool {
        let Some(start) = self.line_starts.get(line).copied() else {
            return false;
        };
        let end = self
            .line_starts
            .get(line + 1)
            .map_or(self.text.len(), |next| next - 1);
        matches!(
            self.text[start..end].trim_start().chars().next(),
            Some('}' | ']' | ')')
        )
    }

    fn label_at(&self, offset: usize) -> String {
        let line = self.text[offset..].split('\n').next().unwrap_or_default();
        let line = line.split('{').next().unwrap_or_default().trim();
        let mut label: String = line.chars().take(90).collect();
        if line.chars().count() > 90 {
            label.push('…');
        }
        label
    }

    fn find(&self, lines: Range<usize>) -> Vec<Spans> {
        let Some(tree) = &self.tree else {
            return vec![Vec::new(); lines.len()];
        };
        let line_end = |line: usize| {
            self.line_starts
                .get(line + 1)
                .map_or(self.text.len(), |next| next - 1)
        };
        let start = self
            .line_starts
            .get(lines.start)
            .copied()
            .unwrap_or(self.text.len());
        let end = lines.end.checked_sub(1).map_or(start, line_end).max(start);

        let mut byte_names: Vec<Option<&'static str>> = vec![None; end - start];
        paint(self.grammar, tree, &self.text, start..end, &mut byte_names);
        for injection in &self.injections {
            let range = injection.tree.root_node().byte_range();
            if range.start < end && start < range.end {
                paint(
                    injection.grammar,
                    &injection.tree,
                    &self.text,
                    start..end,
                    &mut byte_names,
                );
            }
        }

        lines
            .map(|line| {
                let (line_start, line_end) = (self.line_starts[line], line_end(line));
                let mut spans: Spans = Vec::new();
                for (offset, name) in byte_names[line_start - start..line_end - start]
                    .iter()
                    .enumerate()
                {
                    let Some(name) = name else { continue };
                    match spans.last_mut() {
                        Some((range, last)) if range.end == offset && last == name => {
                            range.end += 1
                        }
                        _ => spans.push((offset..offset + 1, name)),
                    }
                }
                spans
            })
            .collect()
    }
}

pub fn layout_job(
    line: &str,
    spans: &[(Range<usize>, &str)],
    marked: &[Range<usize>],
    mark: Color32,
    font: &FontId,
    text_color: Color32,
    dark: bool,
) -> LayoutJob {
    let mut cuts: Vec<usize> = spans
        .iter()
        .map(|(range, _)| range)
        .chain(marked)
        .flat_map(|range| [range.start, range.end])
        .chain([0, line.len()])
        .collect();
    cuts.sort_unstable();
    cuts.dedup();
    let mut job = LayoutJob::default();
    for cut in cuts.windows(2) {
        let range = cut[0]..cut[1];
        let color = spans
            .iter()
            .find(|(span, _)| span.contains(&range.start))
            .and_then(|(_, name)| color(name, dark));
        let background = if marked.iter().any(|marked| marked.contains(&range.start)) {
            mark
        } else {
            Color32::TRANSPARENT
        };
        job.append(
            &line[range],
            0.0,
            TextFormat {
                background,
                ..TextFormat::simple(font.clone(), color.unwrap_or(text_color))
            },
        );
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::buffer::Pos;

    #[test]
    fn every_query_fits_its_grammar() {
        for definition in &DEFINITIONS {
            definition.grammar();
        }
    }

    fn names(
        highlighter: &mut Highlighter,
        lines: &[String],
        line: usize,
    ) -> Vec<(String, &'static str)> {
        let spans = highlighter.spans(line..line + 1)[0].clone();
        spans
            .into_iter()
            .map(|(range, name)| (lines[line][range].to_string(), name))
            .collect()
    }

    fn highlighted(path: &str, text: &str) -> (Highlighter, Vec<String>) {
        let mut highlighter = Highlighter::for_path(Path::new(path)).unwrap();
        let mut buffer = Buffer::new(text);
        highlighter.update(&mut buffer);
        (highlighter, buffer.lines().to_vec())
    }

    #[test]
    fn highlights_kotlin() {
        let (mut highlighter, lines) = highlighted(
            "Main.kt",
            "@Suppress(\"x\")\nfun main(args: Array<String>) {\n    val s = \"hi ${args.size}\\n\" // done\n    println(null)\n}",
        );
        let line = |highlighter: &mut Highlighter, line| {
            names(highlighter, &lines, line)
                .into_iter()
                .map(|(text, name)| format!("{text}={name}"))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            line(&mut highlighter, 0),
            ["@Suppress=attribute", "\"x\"=string"]
        );
        assert_eq!(
            line(&mut highlighter, 1),
            [
                "fun=keyword",
                "main=function",
                "args=variable.parameter",
                "Array=type",
                "String=type"
            ]
        );
        assert_eq!(
            line(&mut highlighter, 2),
            [
                "val=keyword",
                "\"hi =string",
                "${=punctuation.special",
                "args.=embedded",
                "size=property",
                "}=punctuation.special",
                "\\n\"=string",
                "// done=comment"
            ]
        );
        assert_eq!(
            line(&mut highlighter, 3),
            ["println=function.call", "null=constant.builtin"]
        );
    }

    #[test]
    fn highlights_other_languages() {
        let (mut highlighter, lines) = highlighted("main.rs", "fn main() { let x = 1; }");
        assert!(names(&mut highlighter, &lines, 0).contains(&("fn".to_string(), "keyword")));
        let (mut highlighter, lines) = highlighted("a.ts", "const a: number = 1;");
        assert!(names(&mut highlighter, &lines, 0).contains(&("const".to_string(), "keyword")));
        assert!(Highlighter::for_path(Path::new("notes.txt")).is_none());
        assert!(Highlighter::for_path(Path::new("Makefile")).is_none());
    }

    #[test]
    fn highlights_docker_sql_xml_and_svelte_files() {
        for (path, text, expected) in [
            (
                "Dockerfile",
                "FROM rust:1 AS build # base",
                ("FROM", "keyword"),
            ),
            (
                "docker/Dockerfile.dev",
                "RUN cargo build",
                ("RUN", "keyword"),
            ),
            (
                "db/init.sql",
                "SELECT id FROM users;",
                ("SELECT", "keyword"),
            ),
            ("logo.svg", "<svg width=\"1\"/>", ("svg", "tag")),
            (
                "App.svelte",
                "{#if ok}<p>hi</p>{/if}",
                ("if", "keyword.conditional"),
            ),
        ] {
            let (mut highlighter, lines) = highlighted(path, text);
            let found = names(&mut highlighter, &lines, 0);
            assert!(
                found.contains(&(expected.0.to_string(), expected.1)),
                "{path}: {found:?}"
            );
        }
    }

    #[test]
    fn highlights_the_code_inside_svelte_and_html_files() {
        let text = "<script lang=\"ts\">\n  let count: number = 1\n</script>\n<p>{count.toFixed(2)}</p>\n<style>\n  p { color: red; }\n</style>";
        let (mut highlighter, lines) = highlighted("App.svelte", text);
        let found = |highlighter: &mut Highlighter, line| names(highlighter, &lines, line);
        assert!(found(&mut highlighter, 1).contains(&("let".to_string(), "keyword")));
        assert!(found(&mut highlighter, 1).contains(&("number".to_string(), "type.builtin")));
        assert!(found(&mut highlighter, 3).contains(&("p".to_string(), "tag")));
        assert!(found(&mut highlighter, 3).contains(&("2".to_string(), "number")));
        assert!(found(&mut highlighter, 5).contains(&("color".to_string(), "property")));

        let (mut highlighter, lines) = highlighted(
            "index.html",
            "<script>\nconst a = 1\n</script>\n<style>\np { color: red; }\n</style>",
        );
        assert!(names(&mut highlighter, &lines, 1).contains(&("const".to_string(), "keyword")));
        assert!(names(&mut highlighter, &lines, 4).contains(&("color".to_string(), "property")));
    }

    #[test]
    fn highlights_lines_inside_a_comment_that_started_above_them() {
        let (mut highlighter, lines) = highlighted("a.kt", "/*\none\ntwo\n*/\nval x = 1");
        assert_eq!(
            highlighter.spans(2..5).to_vec(),
            [
                vec![(0..3, "comment")],
                vec![(0..2, "comment")],
                vec![(0..3, "keyword"), (8..9, "number")]
            ]
        );
        assert_eq!(lines.len(), 5);
    }

    fn folding(start: usize, end: usize) -> Fold {
        Fold {
            start,
            hidden: start + 1..end,
            imports: false,
        }
    }

    fn imports_folded(start: usize, end: usize) -> Fold {
        Fold {
            start,
            hidden: start + 1..end,
            imports: true,
        }
    }

    #[test]
    fn folds_the_bodies_and_comments_that_span_lines() {
        let (highlighter, _) = highlighted(
            "a.kt",
            "class A {\n    fun f() {\n        if (true) {\n            go()\n        }\n    }\n}\n",
        );
        assert_eq!(
            highlighter.folds(),
            [folding(0, 6), folding(1, 5), folding(2, 4)]
        );

        let (highlighter, _) = highlighted("a.json", "{\n  \"a\": [\n    1,\n    2\n  ]\n}\n");
        assert_eq!(highlighter.folds(), [folding(0, 5), folding(1, 4)]);

        let (highlighter, _) = highlighted("a.kt", "/* one\ntwo\nthree */\nfun main() {}\n");
        assert_eq!(highlighter.folds(), [folding(0, 3)]);
        let (highlighter, _) = highlighted("a.kt", "fun main() {}\n");
        assert!(highlighter.folds().is_empty());
    }

    #[test]
    fn folds_the_imports_of_a_file_as_one() {
        let (highlighter, _) = highlighted(
            "a.kt",
            "package a\n\nimport x.y\nimport z\nimport q\n\nfun main() {}\n",
        );
        assert_eq!(highlighter.folds(), [imports_folded(2, 5)]);

        let (highlighter, _) = highlighted(
            "a.rs",
            "use std::io;\nuse std::fmt;\n\nstruct S {\n    a: u8,\n}\n",
        );
        assert_eq!(highlighter.folds(), [imports_folded(0, 2), folding(3, 5)]);

        let (highlighter, _) = highlighted(
            "a.ts",
            "import a from 'a';\nimport b from 'b';\nimport c from 'c';\n",
        );
        assert_eq!(highlighter.folds(), [imports_folded(0, 3)]);
        let (highlighter, _) = highlighted("a.kt", "import x.y\n");
        assert!(highlighter.folds().is_empty());
    }

    #[test]
    fn folds_the_body_of_a_function_that_has_no_braces() {
        let (highlighter, _) = highlighted("a.py", "def f():\n    a = 1\n    b = 2\n");
        assert_eq!(highlighter.folds(), [folding(0, 3), folding(1, 3)]);

        let (highlighter, _) =
            highlighted("a.kt", "class A {\n    fun f() {\n        go()\n    }\n}\n");
        assert_eq!(highlighter.folds(), [folding(0, 4), folding(1, 3)]);
    }

    #[test]
    fn lists_the_symbols_of_a_file_without_the_locals_of_functions() {
        let (highlighter, _) = highlighted(
            "a.kt",
            "class A {\n    fun f() {\n        val x = 1\n    }\n}\nfun main() {}\n",
        );
        let found: Vec<(usize, String, Pos)> = highlighter
            .symbols()
            .into_iter()
            .map(|symbol| (symbol.depth, symbol.label, symbol.at))
            .collect();
        assert_eq!(
            found,
            [
                (0, "class A".to_string(), Pos::new(0, 0)),
                (1, "fun f()".to_string(), Pos::new(1, 4)),
                (0, "fun main()".to_string(), Pos::new(5, 0)),
            ]
        );

        let (highlighter, _) = highlighted(
            "a.rs",
            "struct S;\nimpl S {\n    fn f(&self) { let x = 1; }\n}\nfn main() {}\n",
        );
        let labels: Vec<String> = highlighter
            .symbols()
            .into_iter()
            .map(|symbol| symbol.label)
            .collect();
        assert_eq!(labels, ["struct S;", "impl S", "fn f(&self)", "fn main()"]);

        let (highlighter, _) = highlighted("a.json", "{\n  \"a\": 1\n}\n");
        let labels: Vec<String> = highlighter
            .symbols()
            .into_iter()
            .map(|symbol| symbol.label)
            .collect();
        assert_eq!(labels, ["\"a\": 1"]);
    }

    #[test]
    fn widens_the_selection_to_the_nodes_that_hold_it() {
        fn between(lines: &[String], start: Pos, end: Pos) -> String {
            if start.line == end.line {
                return lines[start.line]
                    .chars()
                    .skip(start.col)
                    .take(end.col - start.col)
                    .collect();
            }
            let mut text: String = lines[start.line].chars().skip(start.col).collect();
            for line in &lines[start.line + 1..end.line] {
                text.push('\n');
                text.push_str(line);
            }
            text.push('\n');
            text.extend(lines[end.line].chars().take(end.col));
            text
        }

        let (highlighter, lines) = highlighted("a.kt", "fun main() {\n    println(name)\n}\n");
        let mut buffer = Buffer::new(&lines.join("\n"));
        buffer.set_cursor(Pos::new(1, 14), false);
        let mut found = Vec::new();
        for _ in 0..6 {
            let selection = buffer
                .selection()
                .unwrap_or((buffer.cursor(), buffer.cursor()));
            let Some((start, end)) = highlighter.enclosing(selection.0, selection.1) else {
                break;
            };
            buffer.select(start, end);
            found.push(between(&lines, start, end));
        }
        assert_eq!(found[0], "name");
        assert!(found.contains(&"println(name)".to_string()));
        assert!(found.iter().any(|text| text.starts_with("fun main()")));
        for pair in found.windows(2) {
            assert!(pair[0].chars().count() < pair[1].chars().count());
            assert!(pair[1].contains(&pair[0]));
        }
    }

    #[test]
    fn indents_a_new_line_by_the_node_that_holds_the_cursor() {
        let (highlighter, lines) = highlighted(
            "a.kt",
            "fun main() {\n    val x = 1\n    if (x > 0) {\n        println(x)\n    }\n}\n",
        );
        let at_end = |line: usize| Pos::new(line, lines[line].chars().count());
        for (line, expected) in [
            (0, "    "),
            (1, "    "),
            (2, "        "),
            (4, "    "),
            (5, ""),
        ] {
            assert_eq!(
                highlighter.indent_at(at_end(line), "    ").as_deref(),
                Some(expected),
                "line {line}"
            );
        }
        let fresh = Highlighter::for_path(Path::new("a.kt")).unwrap();
        assert_eq!(
            fresh.indent_at(Pos::new(0, 0), "    "),
            None,
            "no parse yet"
        );

        let (highlighter, _) = highlighted("a.py", "def f():\n    a = 1\n");
        assert_eq!(
            highlighter.indent_at(Pos::new(0, 8), "    ").as_deref(),
            Some("    ")
        );
        assert_eq!(
            highlighter.indent_at(Pos::new(1, 9), "    ").as_deref(),
            Some("    ")
        );
    }

    #[test]
    fn follows_changes_of_the_text_like_parsing_it_anew() {
        let mut buffer = Buffer::new("fun main() {\n    println(\"hõla\")\n}\n");
        let mut highlighter = Highlighter::for_path(Path::new("a.kt")).unwrap();
        highlighter.update(&mut buffer);
        buffer.set_cursor(Pos::new(1, 13), false);
        buffer.type_text("ä\"); val s = \"");
        buffer.newline_with(None);
        buffer.insert("/* multi\nline */");
        buffer.select(Pos::new(0, 4), Pos::new(0, 8));
        buffer.type_text("start");
        buffer.undo();
        buffer.redo();
        buffer.set_text("// replaced\nfun other() = 1\n");
        buffer.undo();
        highlighter.update(&mut buffer);

        let (mut fresh, lines) = highlighted("a.kt", &buffer.text());
        let all = 0..lines.len();
        assert_eq!(
            highlighter.tree.as_ref().unwrap().root_node().to_sexp(),
            fresh.tree.as_ref().unwrap().root_node().to_sexp()
        );
        assert_eq!(
            highlighter.spans(all.clone()).to_vec(),
            fresh.spans(all).to_vec()
        );
    }

    #[test]
    fn parses_multi_dollar_strings_and_the_code_after_them() {
        let (mut highlighter, lines) = highlighted(
            "a.kt",
            "val version = Config.optional(\"VERSION\") ?: $$\"$VERSION\"\nval env = Config.optional(\"ENV\", \"dev\")\nfun main() {}\n",
        );
        assert!(!highlighter.tree.as_ref().unwrap().root_node().has_error());
        let found = |highlighter: &mut Highlighter, line: usize| {
            names(highlighter, &lines, line)
                .into_iter()
                .map(|(text, name)| format!("{text}={name}"))
                .collect::<Vec<_>>()
        };
        assert!(found(&mut highlighter, 0).contains(&"$$\"$VERSION\"=string".to_string()));
        assert!(found(&mut highlighter, 1).contains(&"val=keyword".to_string()));
        assert!(found(&mut highlighter, 2).contains(&"fun=keyword".to_string()));
        assert!(found(&mut highlighter, 2).contains(&"main=function".to_string()));
    }

    #[test]
    fn colors_names_by_their_most_specific_known_part() {
        assert_eq!(
            color("function.call.generic", true),
            color("function.call", true)
        );
        assert_eq!(color("function.method", false), color("function", false));
        assert_eq!(color("variable", true), None);
    }

    #[test]
    fn lays_out_spans_in_their_colors() {
        let font = FontId::monospace(12.0);
        let job = layout_job(
            "val x = 1",
            &[(0..3, "keyword"), (8..9, "number")],
            &[],
            Color32::RED,
            &font,
            Color32::WHITE,
            true,
        );
        let colors: Vec<(String, Color32)> = job
            .sections
            .iter()
            .map(|section| {
                (
                    job.text[section.byte_range.start.0..section.byte_range.end.0].to_string(),
                    section.format.color,
                )
            })
            .collect();
        assert_eq!(
            colors,
            [
                ("val".to_string(), color("keyword", true).unwrap()),
                (" x = ".to_string(), Color32::WHITE),
                ("1".to_string(), color("number", true).unwrap())
            ]
        );
    }

    #[test]
    fn lays_out_marked_parts_on_their_background() {
        let font = FontId::monospace(12.0);
        let job = layout_job(
            "val x = 1",
            &[(0..3, "keyword")],
            &[2..5, 7..8],
            Color32::RED,
            &font,
            Color32::WHITE,
            true,
        );
        let sections: Vec<(String, Color32, Color32)> = job
            .sections
            .iter()
            .map(|section| {
                (
                    job.text[section.byte_range.start.0..section.byte_range.end.0].to_string(),
                    section.format.color,
                    section.format.background,
                )
            })
            .collect();
        let keyword = color("keyword", true).unwrap();
        let transparent = Color32::TRANSPARENT;
        assert_eq!(
            sections,
            [
                ("va".to_string(), keyword, transparent),
                ("l".to_string(), keyword, Color32::RED),
                (" x".to_string(), Color32::WHITE, Color32::RED),
                (" =".to_string(), Color32::WHITE, transparent),
                (" ".to_string(), Color32::WHITE, Color32::RED),
                ("1".to_string(), Color32::WHITE, transparent)
            ]
        );
    }

    #[test]
    fn highlights_a_text_as_a_whole() {
        let lines = ["/* a".to_string(), "b */ val x = 1".to_string()];
        assert_eq!(
            Highlighter::spans_of(Path::new("a.kt"), &lines),
            [
                vec![(0..4, "comment")],
                vec![(0..4, "comment"), (5..8, "keyword"), (13..14, "number")]
            ]
        );
        assert_eq!(
            Highlighter::spans_of(Path::new("a.txt"), &lines),
            [vec![], vec![]]
        );
    }

    #[test]
    fn finds_the_class_and_the_test_around_the_cursor() {
        let (highlighter, _) = highlighted(
            "src/test/kotlin/shop/MyTest.kt",
            "package shop\n\nclass MyTest {\n    @Test\n    fun works() {\n        check(true)\n    }\n\n    fun helper() {}\n}\n",
        );
        assert_eq!(
            highlighter.run_target(4),
            Some(RunTarget {
                class: "shop.MyTest".to_string(),
                method: Some("works".to_string()),
                method_is_test: true,
            })
        );
        assert_eq!(
            highlighter.run_target(8),
            Some(RunTarget {
                class: "shop.MyTest".to_string(),
                method: Some("helper".to_string()),
                method_is_test: false,
            })
        );
        assert_eq!(
            highlighter.run_target(2),
            Some(RunTarget {
                class: "shop.MyTest".to_string(),
                method: None,
                method_is_test: false,
            })
        );
    }

    #[test]
    fn names_the_top_level_code_of_a_kotlin_file_after_the_file() {
        let (highlighter, _) =
            highlighted("sample/Launcher.kt", "package sample\n\nfun main() {\n}\n");
        assert_eq!(
            highlighter.run_target(2),
            Some(RunTarget {
                class: "sample.LauncherKt".to_string(),
                method: Some("main".to_string()),
                method_is_test: false,
            })
        );
    }

    #[test]
    fn finds_a_java_test_too() {
        let (highlighter, _) = highlighted(
            "src/test/java/shop/MyTest.java",
            "package shop;\n\npublic class MyTest {\n    @Test\n    public void works() {}\n}\n",
        );
        assert_eq!(
            highlighter.run_target(4),
            Some(RunTarget {
                class: "shop.MyTest".to_string(),
                method: Some("works".to_string()),
                method_is_test: true,
            })
        );
    }

    #[test]
    fn does_not_offer_to_run_code_of_other_languages() {
        let (highlighter, _) = highlighted("src/main.rs", "fn main() {}\n");
        assert_eq!(highlighter.run_target(0), None);
    }
}
