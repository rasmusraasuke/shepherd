pub mod actions;
pub mod buffer;
pub mod code;
pub mod completion;
pub mod file_view;
pub mod highlight;
pub mod image_view;
pub mod markdown;
pub mod outline;
pub mod rename;

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use eframe::egui::text::CCursor;
use eframe::egui::{
    self, Color32, Event, EventFilter, Galley, ImeEvent, Key, Modifiers, Sense, Vec2,
};

use actions::Actions;
use buffer::{Buffer, Move, Pos};
use code::CodeStyle;
use completion::{Choice, Completions};
use highlight::{Fold, Highlighter, RunTarget};
use markdown::Block;
use outline::{Outcome, Outline};
use rename::Rename;

use crate::git::{Commit, Hunk, LineKind, commit_times};
use crate::lsp::{Action, Diagnostic, Severity};
use crate::ui::theme;

const HOVER_DELAY: f64 = 0.5;

const HOVER_LINES: usize = 30;

#[derive(Default)]
pub struct Editor {
    focus: bool,
    scroll_to_cursor: bool,
    center_cursor: bool,
    longest_line: Option<(u64, usize)>,
    cursor_moved: Option<((Pos, u64), f64)>,
    active: bool,
    read_only: bool,
    find: Option<Find>,
    open_change: Option<OpenChange>,
    change_id: u64,
    navigable: bool,
    assisted: bool,
    diagnostics: Arc<Vec<Diagnostic>>,
    expanded: Option<(u64, Vec<(Pos, Pos)>)>,
    hover: Option<Hover>,
    definition: Option<Pos>,
    usages: Option<Pos>,
    completions: Option<Completions>,
    completion_request: Option<Pos>,
    rename: Option<Rename>,
    rename_request: Option<(Pos, String)>,
    actions: Option<Actions>,
    outline: Option<Outline>,
    folded: HashSet<usize>,
    folds_for: Option<((u64, usize), Vec<Fold>)>,
    asks: Vec<Ask>,
    run_request: Option<RunTarget>,
    save_request: Option<RunTarget>,
}

pub enum Ask {
    Format,
    Actions(Pos, Pos),
    OrganizeImports,
    Run(serde_json::Value),
}

struct Hover {
    pos: Pos,
    revision: u64,
    since: f64,
    ready: bool,
    asked: bool,
    text: Option<Vec<Block>>,
    anchor: Option<egui::Pos2>,
    rect: Option<egui::Rect>,
}

struct OpenChange {
    hunk: Hunk,
    anchor: egui::Pos2,
    id: u64,
}

pub struct Rows {
    pub of_line: Vec<Option<usize>>,
    pub lines: Vec<Option<usize>>,
    pub marks: HashMap<usize, (Vec<Range<usize>>, Color32)>,
}

fn folded_rows(foldable: &[Fold], folded: &HashSet<usize>, line_count: usize) -> Rows {
    let hidden: HashSet<usize> = foldable
        .iter()
        .filter(|fold| folded.contains(&fold.start))
        .flat_map(|fold| fold.hidden.clone())
        .collect();
    let mut rows = Rows {
        of_line: vec![None; line_count],
        lines: Vec::new(),
        marks: HashMap::new(),
    };
    for line in 0..line_count {
        if hidden.contains(&line) {
            continue;
        }
        rows.of_line[line] = Some(rows.lines.len());
        rows.lines.push(Some(line));
    }
    rows
}

#[derive(Default)]
struct Find {
    query: String,
    replacement: String,
    found: Vec<(Pos, Pos)>,
    found_for: Option<(String, u64)>,
    focus: bool,
    has_focus: bool,
}

impl Find {
    fn update(&mut self, buffer: &Buffer) {
        if self
            .found_for
            .as_ref()
            .is_none_or(|(query, revision)| *query != self.query || *revision != buffer.revision())
        {
            self.found = buffer.find(&self.query);
            self.found_for = Some((self.query.clone(), buffer.revision()));
        }
    }

    fn go(&mut self, buffer: &mut Buffer, forward: bool) {
        self.update(buffer);
        let (start, end) = buffer
            .selection()
            .unwrap_or((buffer.cursor(), buffer.cursor()));
        let next = if forward {
            self.found
                .iter()
                .find(|found| found.0 >= end)
                .or(self.found.first())
        } else {
            self.found
                .iter()
                .rfind(|found| found.1 <= start)
                .or(self.found.last())
        };
        if let Some((start, end)) = next {
            buffer.select(*start, *end);
        }
    }

    fn ui(
        &mut self,
        ui: &mut egui::Ui,
        buffer: &mut Buffer,
        editor_active: bool,
        read_only: bool,
    ) -> bool {
        self.update(buffer);
        let before = buffer.selection();
        let enter = ui.input(|i| i.key_pressed(Key::Enter));
        let entered = |response: &egui::Response| response.lost_focus() && enter;
        let mut open =
            !((self.has_focus || editor_active) && ui.input(|i| i.key_pressed(Key::Escape)));
        let mut has_focus = false;
        ui.horizontal_wrapped(|ui| {
            let query = ui.add(
                egui::TextEdit::singleline(&mut self.query)
                    .hint_text("Find")
                    .desired_width(180.0),
            );
            if std::mem::take(&mut self.focus) {
                query.request_focus();
            }
            has_focus = query.has_focus();
            if query.changed() {
                let start = before.map_or(buffer.cursor(), |(start, _)| start);
                buffer.set_cursor(start, false);
                self.go(buffer, true);
            }
            if entered(&query) {
                self.go(buffer, !ui.input(|i| i.modifiers.shift));
                query.request_focus();
            }
            let current = self
                .found
                .iter()
                .position(|found| Some(*found) == buffer.selection())
                .map_or(0, |index| index + 1);
            ui.label(format!("{current}/{}", self.found.len()));
            let mut refocus = false;
            let mut clicked = |ui: &mut egui::Ui, label: &str, hint: &str| {
                let clicked = ui.button(label).on_hover_text(hint).clicked();
                refocus |= clicked;
                clicked
            };
            if clicked(ui, "Previous", "Shift+Enter") {
                self.go(buffer, false);
            }
            if clicked(ui, "Next", "Enter") {
                self.go(buffer, true);
            }
            if !read_only {
                let replacement = ui.add(
                    egui::TextEdit::singleline(&mut self.replacement)
                        .hint_text("Replace")
                        .desired_width(180.0),
                );
                has_focus |= replacement.has_focus();
                let replace = entered(&replacement);
                if replace {
                    replacement.request_focus();
                }
                if clicked(ui, "Replace", "Enter") || replace {
                    if self
                        .found
                        .iter()
                        .any(|found| Some(*found) == buffer.selection())
                    {
                        buffer.insert(&self.replacement);
                    }
                    self.go(buffer, true);
                }
                if clicked(ui, "All", "Replace all") {
                    buffer.replace_all(&self.query, &self.replacement);
                }
            }
            self.focus |= refocus;
            open &= !ui.button("×").on_hover_text("Close (Esc)").clicked();
        });
        self.has_focus = has_focus;
        self.update(buffer);
        open
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Marker {
    New,
    Changed,
    Deleted,
}

fn markers(changes: &[Hunk], lines: usize) -> HashMap<usize, (Marker, usize)> {
    let mut markers = HashMap::new();
    for (index, hunk) in changes.iter().enumerate() {
        let removed = hunk
            .lines
            .iter()
            .filter(|line| line.kind == LineKind::Removed)
            .count();
        let added: Vec<usize> = hunk
            .lines
            .iter()
            .filter(|line| line.kind == LineKind::Added)
            .filter_map(|line| line.new_no.map(|number| number as usize - 1))
            .collect();
        if !added.is_empty() {
            let marker = if removed > 0 {
                Marker::Changed
            } else {
                Marker::New
            };
            for line in added {
                markers.insert(line, (marker, index));
            }
        } else if removed > 0 && lines > 0 {
            let at = (hunk.ranges().1.start as usize)
                .saturating_sub(1)
                .min(lines - 1);
            markers.insert(at, (Marker::Deleted, index));
        }
    }
    markers
}

fn hunk_start(hunk: &Hunk, lines: usize) -> usize {
    hunk.lines
        .iter()
        .filter(|line| line.kind == LineKind::Added)
        .filter_map(|line| line.new_no)
        .min()
        .map_or_else(
            || (hunk.ranges().1.start as usize).saturating_sub(1),
            |number| number as usize - 1,
        )
        .min(lines.saturating_sub(1))
}

fn changed_in_hunk(hunk: &Hunk) -> Vec<Vec<Range<usize>>> {
    let lines = &hunk.lines;
    let mut changed = vec![Vec::new(); lines.len()];
    let mut at = 0;
    while at < lines.len() {
        let removed = lines[at..]
            .iter()
            .take_while(|line| line.kind == LineKind::Removed)
            .count();
        let added = lines[at + removed..]
            .iter()
            .take_while(|line| line.kind == LineKind::Added)
            .count();
        for index in 0..removed.min(added) {
            let (removed_at, added_at) = (at + index, at + removed + index);
            if let Some((old, new)) =
                crate::review::changed_ranges(&lines[removed_at].text, &lines[added_at].text)
            {
                changed[removed_at] = old;
                changed[added_at] = new;
            }
        }
        at += (removed + added).max(1);
    }
    changed
}

struct DiffLayout {
    width: f32,
    number_width: f32,
    code_x: f32,
}

fn change_layout(ui: &egui::Ui, hunk: &Hunk, max_width: f32) -> DiffLayout {
    let style = CodeStyle::new(ui);
    let digits = hunk
        .lines
        .iter()
        .filter_map(|line| line.old_no.or(line.new_no))
        .max()
        .unwrap_or(1)
        .to_string()
        .len()
        .max(3);
    let number_width = style.digit_width * (digits + 1) as f32;
    let code_x = number_width * 2.0 + style.digit_width * 1.5;
    let code_width = hunk
        .lines
        .iter()
        .map(|line| {
            ui.fonts_mut(|fonts| {
                fonts
                    .layout_no_wrap(line.text.clone(), style.font.clone(), style.text_color)
                    .size()
                    .x
            })
        })
        .fold(0.0, f32::max);
    DiffLayout {
        width: (code_x + code_width + 12.0).clamp(280.0, max_width),
        number_width,
        code_x,
    }
}

fn hover_blocks(ui: &mut egui::Ui, blocks: &[Block], lines: usize) {
    let mut left = lines;
    for block in blocks {
        if left == 0 {
            ui.weak("…");
            return;
        }
        match block {
            Block::Rule => {
                ui.separator();
            }
            Block::Text(runs) => {
                left -= 1;
                text_ui(ui, runs);
            }
            Block::Code(lines) => {
                let shown = lines.len().min(left);
                left -= shown;
                ui.label(code_job(ui, &lines[..shown]));
                if shown < lines.len() {
                    ui.weak("…");
                    return;
                }
            }
        }
    }
}

fn text_ui(ui: &mut egui::Ui, runs: &[(String, markdown::Style)]) {
    let job = text_job(ui, runs);
    let (pos, galley, response) = egui::Label::new(job).selectable(true).layout_in_ui(ui);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, galley.text()));
    let pointer = ui.input(|i| i.pointer.latest_pos());
    let link = pointer
        .filter(|_| response.contains_pointer())
        .and_then(|pointer| {
            let local = pointer - pos;
            let cursor = galley.cursor_from_pos(local);
            let before = galley.pos_from_cursor(cursor).min.x > local.x;
            let at = if before {
                cursor.index.0.saturating_sub(1)
            } else {
                cursor.index.0
            };
            markdown::link_at(runs, at)
        });
    egui::text_selection::LabelSelectionState::label_text_selection(
        ui,
        &response,
        pos,
        galley,
        ui.visuals().text_color(),
        egui::Stroke::NONE,
    );
    if let Some(url) = link {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        if response.clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
        }
    }
}

fn text_job(ui: &egui::Ui, runs: &[(String, markdown::Style)]) -> egui::text::LayoutJob {
    let visuals = ui.visuals();
    let body = egui::TextStyle::Body.resolve(ui.style());
    let code = egui::TextStyle::Monospace.resolve(ui.style());
    let mut job = egui::text::LayoutJob::default();
    for (text, style) in runs {
        let mut font = if style.code {
            code.clone()
        } else {
            body.clone()
        };
        if style.heading {
            font.size *= 1.15;
        }
        let color = if style.link.is_some() {
            visuals.hyperlink_color
        } else if style.strong || style.heading {
            visuals.strong_text_color()
        } else {
            visuals.text_color()
        };
        job.append(
            text,
            0.0,
            egui::TextFormat {
                italics: style.emphasis,
                background: if style.code {
                    visuals.code_bg_color
                } else {
                    Color32::TRANSPARENT
                },
                ..egui::TextFormat::simple(font, color)
            },
        );
    }
    job
}

fn code_job(ui: &egui::Ui, lines: &[(String, highlight::Spans)]) -> egui::text::LayoutJob {
    let style = CodeStyle::new(ui);
    let dark = ui.visuals().dark_mode;
    let mut job = egui::text::LayoutJob::default();
    for (at, (line, spans)) in lines.iter().enumerate() {
        if at > 0 {
            job.append(
                "\n",
                0.0,
                egui::TextFormat::simple(style.font.clone(), style.text_color),
            );
        }
        let line_job = highlight::layout_job(
            line,
            spans,
            &[],
            Color32::TRANSPARENT,
            &style.font,
            style.text_color,
            dark,
        );
        for section in line_job.sections {
            let range = section.byte_range.start.0..section.byte_range.end.0;
            job.append(&line_job.text[range], 0.0, section.format);
        }
    }
    job
}

fn change_tooltip(
    ui: &mut egui::Ui,
    path: &str,
    hunk: &Hunk,
    layout: &DiffLayout,
    limit: Option<usize>,
) {
    let style = CodeStyle::new(ui);
    let dark = ui.visuals().dark_mode;
    let total = hunk.lines.len();
    let shown = limit.map_or(total, |limit| limit.min(total));
    let truncated = shown < total;
    let height = style.row_height * (shown + truncated as usize) as f32;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(layout.width, height), Sense::hover());
    let label = format!("Diff of {total} line{}", if total == 1 { "" } else { "s" });
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), &label));
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let texts: Vec<String> = hunk
        .lines
        .iter()
        .take(shown)
        .map(|line| line.text.clone())
        .collect();
    let spans = Highlighter::spans_of(Path::new(path), &texts);
    let changed = changed_in_hunk(hunk);
    for (at, line) in hunk.lines.iter().take(shown).enumerate() {
        let y = rect.top() + style.row_height * at as f32;
        let row = egui::Rect::from_min_size(
            egui::pos2(rect.left(), y),
            Vec2::new(rect.width(), style.row_height),
        );
        let (background, mark) = crate::review::diff_colors(line.kind, dark)
            .unwrap_or((Color32::TRANSPARENT, Color32::TRANSPARENT));
        painter.rect_filled(row, 0.0, background);
        let old_x = rect.left() + layout.number_width;
        let new_x = rect.left() + layout.number_width * 2.0;
        style.number(&painter, old_x, y + 1.0, line.old_no);
        style.number(&painter, new_x, y + 1.0, line.new_no);
        let sign = match line.kind {
            LineKind::Added => "+",
            LineKind::Removed => "-",
            LineKind::Context => " ",
        };
        style.text(
            &painter,
            new_x + style.digit_width * 0.4,
            y + 1.0,
            sign,
            style.weak_color,
        );
        let line_spans = spans.get(at).map(Vec::as_slice).unwrap_or(&[]);
        let galley = ui.fonts_mut(|fonts| {
            fonts.layout_job(highlight::layout_job(
                &line.text,
                line_spans,
                &changed[at],
                mark,
                &style.font,
                style.text_color,
                dark,
            ))
        });
        painter.galley(
            egui::pos2(rect.left() + layout.code_x, y + 1.0),
            galley,
            style.text_color,
        );
    }
    if truncated {
        let y = rect.top() + style.row_height * shown as f32;
        style.text(
            &painter,
            rect.left() + style.digit_width,
            y + 1.0,
            format!("… {} more lines", total - shown),
            style.weak_color,
        );
    }
}

impl Editor {
    pub fn focus(&mut self) {
        self.focus = true;
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn reveal(&mut self, focus: bool) {
        self.focus |= focus;
        self.center_cursor = true;
    }

    fn longest_line(&mut self, buffer: &Buffer) -> usize {
        match self.longest_line {
            Some((revision, length)) if revision == buffer.revision() => length,
            _ => {
                let length = buffer
                    .lines()
                    .iter()
                    .map(|line| line.chars().count())
                    .max()
                    .unwrap_or(0);
                self.longest_line = Some((buffer.revision(), length));
                length
            }
        }
    }

    pub fn find_ui(&mut self, ui: &mut egui::Ui, buffer: &mut Buffer) {
        if self.active && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)) {
            let selected = buffer.selected_text().filter(|text| !text.contains('\n'));
            let query = selected
                .or(self.find.take().map(|find| find.query))
                .unwrap_or_default();
            self.find = Some(Find {
                query,
                focus: true,
                ..Default::default()
            });
        }
        if let Some(find) = &mut self.find {
            let selection = buffer.selection();
            if !find.ui(ui, buffer, self.active, self.read_only) {
                self.find = None;
                self.focus = true;
            }
            self.scroll_to_cursor |= selection != buffer.selection();
        }
    }

    pub fn set_read_only(&mut self, read_only: bool) {
        self.read_only = read_only;
    }

    pub fn set_language_server(&mut self, navigable: bool, diagnostics: Arc<Vec<Diagnostic>>) {
        self.navigable = navigable;
        self.assisted = navigable;
        self.diagnostics = diagnostics;
    }

    pub fn set_navigation(&mut self, navigable: bool, diagnostics: Arc<Vec<Diagnostic>>) {
        self.navigable = navigable;
        self.assisted = false;
        self.diagnostics = diagnostics;
    }

    fn expand_selection(
        &mut self,
        buffer: &Buffer,
        highlighter: Option<&Highlighter>,
    ) -> Option<(Pos, Pos)> {
        let (start, end) = buffer
            .selection()
            .unwrap_or((buffer.cursor(), buffer.cursor()));
        let range = highlighter?.enclosing(start, end)?;
        if self
            .expanded
            .as_ref()
            .is_none_or(|(revision, _)| *revision != buffer.revision())
        {
            self.expanded = Some((buffer.revision(), Vec::new()));
        }
        self.expanded.as_mut()?.1.push((start, end));
        Some(range)
    }

    fn shrink_selection(&mut self, buffer: &mut Buffer) {
        let Some((_, stack)) = self
            .expanded
            .as_mut()
            .filter(|(revision, _)| *revision == buffer.revision())
        else {
            return;
        };
        if let Some((start, end)) = stack.pop() {
            buffer.select(start, end);
        }
    }

    pub fn take_hover_request(&mut self) -> Option<Pos> {
        let hover = self
            .hover
            .as_mut()
            .filter(|hover| hover.ready && !hover.asked)?;
        hover.asked = true;
        Some(hover.pos)
    }

    pub fn set_hover_text(&mut self, pos: Pos, path: &Path, text: &str) {
        if let Some(hover) = self.hover.as_mut().filter(|hover| hover.pos == pos) {
            hover.text = Some(markdown::parse(path, text));
        }
    }

    pub fn take_definition_request(&mut self) -> Option<Pos> {
        self.definition.take()
    }

    pub fn take_usages_request(&mut self) -> Option<Pos> {
        self.usages.take()
    }

    pub fn take_rename_request(&mut self) -> Option<(Pos, String)> {
        self.rename_request.take()
    }

    pub fn renamed(&mut self, error: Option<String>) {
        match (error, &mut self.rename) {
            (Some(error), Some(rename)) => rename.failed(error),
            (Some(_), None) => {}
            (None, _) => {
                self.rename = None;
                self.focus = true;
            }
        }
    }

    pub fn take_asks(&mut self) -> Vec<Ask> {
        std::mem::take(&mut self.asks)
    }

    pub fn take_run_request(&mut self) -> Option<RunTarget> {
        self.run_request.take()
    }

    pub fn take_save_request(&mut self) -> Option<RunTarget> {
        self.save_request.take()
    }

    pub fn set_actions(&mut self, pos: Pos, items: Vec<Action>) {
        if let Some(actions) = &mut self.actions {
            actions.set(pos, items);
        }
    }

    pub fn failed(&mut self, message: String) {
        self.actions = Some(Actions::note(message));
    }

    fn ask_language_server(&mut self, ui: &egui::Ui, buffer: &Buffer) -> bool {
        if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::ALT, Key::L)) {
            self.asks.push(Ask::Format);
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::CTRL | Modifiers::ALT, Key::O)) {
            self.asks.push(Ask::OrganizeImports);
        }
        if ui.input_mut(|i| i.consume_key(Modifiers::ALT, Key::Enter)) {
            let cursor = buffer.cursor();
            let (start, end) = buffer.selection().unwrap_or((cursor, cursor));
            self.completions = None;
            self.actions = Some(Actions::asked(start, cursor, buffer.revision()));
            self.asks.push(Ask::Actions(start, end));
        }
        match self
            .actions
            .as_mut()
            .map_or(actions::Choice::None, |actions| actions.keys(ui))
        {
            actions::Choice::Run(item) => {
                self.actions = None;
                self.asks.push(Ask::Run(item));
                true
            }
            actions::Choice::Close => {
                self.actions = None;
                true
            }
            actions::Choice::None => false,
        }
    }

    pub fn take_completion_request(&mut self) -> Option<Pos> {
        self.completion_request.take()
    }

    pub fn set_completions(
        &mut self,
        pos: Pos,
        path: &Path,
        items: Vec<crate::lsp::completion::Completion>,
        incomplete: bool,
    ) {
        if let Some(completions) = &mut self.completions {
            completions.set_items(pos, path, items, incomplete);
        }
    }

    pub fn take_resolve_request(&mut self) -> Option<(Pos, usize, serde_json::Value)> {
        self.completions.as_mut()?.take_resolve()
    }

    pub fn set_resolved(&mut self, pos: Pos, index: usize, item: &serde_json::Value) {
        if let Some(completions) = &mut self.completions {
            completions.resolved(pos, index, item);
        }
    }

    fn complete(&mut self, buffer: &Buffer) {
        self.completions = Some(Completions::new(buffer));
        self.completion_request = Some(buffer.cursor());
    }

    fn complete_while_typing(&mut self, ui: &egui::Ui, buffer: &mut Buffer) -> bool {
        if ui.input_mut(|i| i.consume_key(Modifiers::CTRL, Key::Space)) {
            self.complete(buffer);
        }
        let choice = self
            .completions
            .as_mut()
            .map_or(Choice::None, |completions| completions.keys(ui));
        match choice {
            Choice::Accept(index) => {
                if let Some(completions) = self.completions.take() {
                    completions.accept(index, buffer);
                }
                true
            }
            Choice::Close => {
                self.completions = None;
                true
            }
            Choice::None => false,
        }
    }

    fn complete_typed(&mut self, buffer: &Buffer) {
        if !completion::triggers(buffer) {
            return;
        }
        match &mut self.completions {
            Some(completions) if completions.starts_at(buffer) => {
                if completions.wants_more() {
                    completions.asked(buffer.cursor());
                    self.completion_request = Some(buffer.cursor());
                }
            }
            _ => self.complete(buffer),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        id_salt: &str,
        buffer: &mut Buffer,
        mut highlighter: Option<&mut Highlighter>,
        blame: Option<&[Commit]>,
        changes: &[Hunk],
        blame_on: bool,
        toggle_blame: &mut bool,
        open_commit: &mut Option<String>,
    ) {
        self.find_ui(ui, buffer);
        let style = CodeStyle::new(ui);
        let number_width =
            style.digit_width * (buffer.lines().len().to_string().len().max(3) + 1) as f32;
        let blame_chars = blame.map_or(0, |lines| {
            lines
                .iter()
                .filter(|commit| !commit.short.is_empty())
                .map(|commit| commit.author.chars().count())
                .max()
                .unwrap_or(0)
                .clamp(8, 24)
        });
        let blame_width = style.digit_width * (blame_chars + 2) as f32;
        let code_x = blame_width + number_width + style.digit_width * 2.0;
        let width = code_x + style.digit_width * (self.longest_line(buffer) + 2) as f32;
        let line_count = buffer.lines().len();
        let mut opening = false;
        if highlighter.is_some() {
            let key = (buffer.revision(), line_count);
            if self
                .folds_for
                .as_ref()
                .is_none_or(|(cached, _)| *cached != key)
            {
                opening = self.folds_for.is_none();
                let highlighter = highlighter.as_deref_mut().expect("a highlighter");
                highlighter.update(buffer);
                self.folds_for = Some((key, highlighter.folds()));
            }
        }
        let foldable = self
            .folds_for
            .as_ref()
            .map(|(_, folds)| folds.clone())
            .unwrap_or_default();
        self.folded
            .retain(|start| foldable.iter().any(|fold| fold.start == *start));
        if opening {
            self.folded.extend(
                foldable
                    .iter()
                    .filter(|fold| fold.imports)
                    .map(|fold| fold.start),
            );
        }
        let cursor_line = buffer.cursor().line;
        self.folded.retain(|start| {
            !foldable
                .iter()
                .any(|fold| fold.start == *start && fold.hidden.contains(&cursor_line))
        });
        let rows = folded_rows(&foldable, &self.folded, line_count);
        let folded = rows.lines.len() != line_count;
        let markers = markers(changes, line_count);
        let palette = theme::palette(ui.visuals().dark_mode);
        let view = ui.max_rect().shrink(4.0);
        let preview_lines =
            (((view.height() / style.row_height) as usize).saturating_sub(3)).clamp(4, 16);
        let max_width = (view.width() - 32.0).clamp(280.0, 900.0);
        let mut clicked_change = None;
        let mut hovered_change = None;
        let mut toggled = None;
        let mut run_request = None;
        let mut save_request = None;
        let mut change_id = self.change_id;
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::both()
            .id_salt(id_salt)
            .auto_shrink(false)
            .show_viewport(ui, |ui, viewport| {
                let size = Vec2::new(width, style.row_height * rows.lines.len() as f32)
                    .max(ui.available_size());
                let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                let visible = viewport.translate(rect.min.to_vec2());
                let response = self.text_ui(
                    ui,
                    id_salt,
                    buffer,
                    highlighter.as_deref_mut(),
                    rect,
                    visible,
                    code_x,
                    folded.then_some(&rows),
                );
                response.context_menu(|ui| {
                    let run = highlighter
                        .as_ref()
                        .and_then(|highlighter| highlighter.run_target(buffer.cursor().line));
                    if let Some(target) = &run {
                        let class = target.class.rsplit('.').next().unwrap_or(&target.class);
                        let label = match (target.method_is_test, &target.method) {
                            (true, Some(method)) => format!("Run {class}.{method}"),
                            _ => format!("Run {class}"),
                        };
                        if ui.button(label).clicked() {
                            run_request = Some(target.clone());
                            ui.close();
                        }
                        if ui.button("Save as a run configuration").clicked() {
                            save_request = Some(target.clone());
                            ui.close();
                        }
                        ui.separator();
                    }
                    let label = if blame_on {
                        "Hide Git Blame"
                    } else {
                        "Annotate with Git Blame"
                    };
                    if ui.button(label).clicked() {
                        *toggle_blame = true;
                        ui.close();
                    }
                });

                let painter = ui.painter();
                let gutter = egui::Rect::from_min_max(
                    visible.min,
                    egui::pos2(
                        visible.left() + code_x - style.digit_width,
                        visible.bottom(),
                    ),
                );
                painter.rect_filled(gutter, 0.0, ui.visuals().panel_fill);
                if blame.is_some() {
                    let x = visible.left() + blame_width - style.digit_width * 0.5;
                    painter.line_segment(
                        [
                            egui::pos2(x, visible.top()),
                            egui::pos2(x, visible.bottom()),
                        ],
                        egui::Stroke::new(1.0, ui.visuals().weak_text_color().gamma_multiply(0.2)),
                    );
                }
                let first = (viewport.top() / style.row_height) as usize;
                let last =
                    ((viewport.bottom() / style.row_height) as usize + 1).min(rows.lines.len());
                let blame_font =
                    egui::FontId::new((style.font.size * 0.82).max(9.0), style.font.family.clone());
                let accent = palette.accent;
                let times = blame.map(commit_times).unwrap_or_default();
                for row in first.min(last)..last {
                    let Some(line) = rows.lines[row] else {
                        continue;
                    };
                    let y = rect.top() + style.row_height * row as f32;
                    if foldable.iter().any(|fold| fold.start == line) {
                        let mark = egui::Rect::from_min_size(
                            egui::pos2(visible.left() + blame_width + style.digit_width * 0.05, y),
                            Vec2::new(style.digit_width * 0.9, style.row_height),
                        );
                        if fold_mark_ui(
                            ui,
                            mark,
                            self.folded.contains(&line),
                            line,
                            response.id.with(("fold", line)),
                        ) {
                            toggled = Some(line);
                        }
                    }
                    if let Some(commit) = blame
                        .and_then(|lines| lines.get(line))
                        .filter(|commit| !commit.short.is_empty())
                    {
                        let cell = egui::Rect::from_min_size(
                            egui::pos2(visible.left(), y),
                            Vec2::new(blame_width, style.row_height),
                        );
                        let alpha = (8.0 + 100.0 * commit.recency(&times)).round() as u8;
                        painter.rect_filled(
                            cell,
                            0.0,
                            Color32::from_rgba_unmultiplied(
                                accent.r(),
                                accent.g(),
                                accent.b(),
                                alpha,
                            ),
                        );
                        let name: String = commit.author.chars().take(blame_chars).collect();
                        painter.text(
                            egui::pos2(visible.left() + style.digit_width, y + 2.0),
                            egui::Align2::LEFT_TOP,
                            name,
                            blame_font.clone(),
                            ui.visuals().text_color(),
                        );
                        let response =
                            ui.interact(cell, response.id.with(("blame", line)), Sense::click());
                        if response.clicked() {
                            *open_commit = Some(commit.hash.clone());
                        }
                        response.on_hover_ui(|ui| {
                            ui.label(egui::RichText::new(&commit.subject).strong());
                            ui.weak(format!("{} · {}", commit.author, commit.time));
                            ui.monospace(&commit.hash);
                        });
                    }
                    style.number(
                        painter,
                        visible.left() + blame_width + number_width,
                        y + 1.0,
                        Some(line as u32 + 1),
                    );
                    if let Some((marker, index)) = markers.get(&line) {
                        let hunk = &changes[*index];
                        let color = match marker {
                            Marker::New => palette.added,
                            Marker::Changed => palette.weak,
                            Marker::Deleted => palette.removed,
                        };
                        let left = visible.left() + blame_width + number_width;
                        let bar = egui::Rect::from_min_size(
                            egui::pos2(left + style.digit_width * 0.6, y),
                            Vec2::new(2.5, style.row_height),
                        );
                        painter.rect_filled(bar, 0.0, color);
                        let hit = egui::Rect::from_min_size(
                            egui::pos2(left, y),
                            Vec2::new(style.digit_width * 1.2, style.row_height),
                        );
                        let marker_response =
                            ui.interact(hit, response.id.with(("change", line)), Sense::click());
                        let label = match marker {
                            Marker::New => format!("New line {}", line + 1),
                            Marker::Changed => format!("Changed line {}", line + 1),
                            Marker::Deleted => format!("Deleted line {}", line + 1),
                        };
                        marker_response.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &label)
                        });
                        let start = hunk_start(hunk, line_count);
                        let anchor = egui::pos2(
                            hit.left(),
                            rect.top()
                                + style.row_height
                                    * rows.of_line.get(start).copied().flatten().unwrap_or(row)
                                        as f32,
                        );
                        if marker_response.clicked() {
                            change_id += 1;
                            clicked_change = Some(OpenChange {
                                hunk: hunk.clone(),
                                anchor,
                                id: change_id,
                            });
                        }
                        if marker_response.hovered() {
                            hovered_change = Some((*index, anchor));
                        }
                    }
                }
            });
        if let Some(target) = run_request {
            self.run_request = Some(target);
        }
        if let Some(target) = save_request {
            self.save_request = Some(target);
        }
        let opened = clicked_change.is_some();
        self.change_id = change_id;
        if let Some(start) = toggled
            && !self.folded.remove(&start)
        {
            self.folded.insert(start);
            let hidden = foldable
                .iter()
                .find(|fold| fold.start == start)
                .is_some_and(|fold| fold.hidden.contains(&buffer.cursor().line));
            if hidden {
                buffer.set_cursor(Pos::new(start, 0), false);
            }
        }
        if let Some(change) = clicked_change {
            self.open_change = Some(change);
        }
        let mut close = false;
        if let Some(open) = &self.open_change {
            let below = (view.bottom() - open.anchor.y - 8.0).max(200.0);
            let max_height = below.min(view.height() * 0.85).max(200.0);
            let area = egui::Area::new(ui.scope_id().with(("change-overlay", id_salt)))
                .order(egui::Order::Foreground)
                .fixed_pos(open.anchor + egui::vec2(24.0, 0.0))
                .constrain_to(view)
                .show(ui.ctx(), |ui| {
                    let layout = change_layout(ui, &open.hunk, max_width);
                    egui::Frame::popup(ui.style())
                        .inner_margin(egui::Margin::ZERO)
                        .show(ui, |ui| {
                            ui.set_width(layout.width);
                            egui::ScrollArea::vertical()
                                .id_salt(("change-scroll", id_salt, open.id))
                                .max_height(max_height)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    change_tooltip(ui, id_salt, &open.hunk, &layout, None);
                                });
                        });
                });
            if !opened {
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    close = true;
                }
                let pointer = ui.input(|i| i.pointer.interact_pos());
                let inside = pointer.is_some_and(|pointer| area.response.rect.contains(pointer));
                if ui.input(|i| i.pointer.any_click()) && !inside {
                    close = true;
                }
            }
        } else if let Some((index, anchor)) = hovered_change {
            let hunk = &changes[index];
            let _ = egui::Area::new(ui.scope_id().with(("change-preview", id_salt)))
                .order(egui::Order::Tooltip)
                .interactable(false)
                .fixed_pos(anchor + egui::vec2(24.0, 0.0))
                .constrain_to(view)
                .show(ui.ctx(), |ui| {
                    let layout = change_layout(ui, hunk, max_width);
                    egui::Frame::popup(ui.style())
                        .inner_margin(egui::Margin::ZERO)
                        .show(ui, |ui| {
                            ui.set_width(layout.width);
                            change_tooltip(ui, id_salt, hunk, &layout, Some(preview_lines));
                        });
                });
        }
        if close {
            self.open_change = None;
        }
    }

    fn track_hover(&mut self, ui: &egui::Ui, hovered: Option<Pos>, revision: u64) {
        let (now, pointer, direction, selecting_from) = ui.input(|i| {
            (
                i.time,
                i.pointer.hover_pos(),
                i.pointer.direction(),
                i.pointer
                    .press_origin()
                    .filter(|_| i.pointer.primary_down()),
            )
        });
        let popup = self.hover.as_ref().and_then(|hover| hover.rect);
        let towards_popup = popup.is_some_and(|rect| {
            selecting_from.is_some_and(|origin| rect.contains(origin))
                || pointer.is_some_and(|pointer| {
                    rect.contains(pointer)
                        || (direction != Vec2::ZERO
                            && rect.intersects_ray(pointer, direction.normalized()))
                })
        });
        if towards_popup {
            return;
        }
        match hovered {
            Some(pos)
                if self
                    .hover
                    .as_ref()
                    .is_some_and(|hover| hover.pos == pos && hover.revision == revision) => {}
            Some(pos) => {
                self.hover = Some(Hover {
                    pos,
                    revision,
                    since: now,
                    ready: false,
                    asked: false,
                    text: None,
                    anchor: None,
                    rect: None,
                })
            }
            None => self.hover = None,
        }
        if let Some(hover) = self.hover.as_mut().filter(|hover| !hover.ready) {
            let left = HOVER_DELAY - (now - hover.since);
            if left <= 0.0 {
                hover.ready = true;
            } else {
                ui.ctx().request_repaint_after_secs(left as f32);
            }
        }
        if self.navigable && hovered.is_some() && ui.input(|i| i.modifiers.command) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }

    fn hover_ui(&mut self, response: &egui::Response, diagnostics: &[Diagnostic]) {
        let Some(hover) = self.hover.as_mut().filter(|hover| hover.ready) else {
            return;
        };
        let found: Vec<&Diagnostic> = diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.covers(hover.pos))
            .collect();
        if found.is_empty() && hover.text.is_none() {
            return;
        }
        let ctx = &response.ctx;
        let Some(anchor) = hover
            .anchor
            .or_else(|| ctx.input(|i| i.pointer.hover_pos()))
        else {
            return;
        };
        hover.anchor = Some(anchor);
        let shown = egui::Area::new(response.id.with("hover"))
            .order(egui::Order::Tooltip)
            .sense(Sense::hover())
            .fixed_pos(anchor + egui::vec2(0.0, 16.0))
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_max_width(560.0);
                    for diagnostic in &found {
                        ui.colored_label(
                            severity_color(ui, diagnostic.severity),
                            &diagnostic.message,
                        );
                    }
                    if let Some(text) = &hover.text {
                        if !found.is_empty() {
                            ui.separator();
                        }
                        hover_blocks(ui, text, HOVER_LINES);
                    }
                });
            });
        hover.rect = Some(shown.response.rect);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn text_ui(
        &mut self,
        ui: &mut egui::Ui,
        id_salt: &str,
        buffer: &mut Buffer,
        highlighter: Option<&mut Highlighter>,
        rect: egui::Rect,
        visible: egui::Rect,
        code_x: f32,
        rows: Option<&Rows>,
    ) -> egui::Response {
        let style = CodeStyle::new(ui);
        let dark = ui.visuals().dark_mode;
        let line_count = buffer.lines().len();
        let row_of =
            |line: usize| rows.map_or(Some(line), |rows| rows.of_line.get(line).copied().flatten());
        let line_at = |row: usize| match rows {
            None => row.min(line_count - 1),
            Some(rows) => rows
                .lines
                .get(row..)
                .and_then(|after| after.iter().flatten().next().copied())
                .unwrap_or(line_count - 1),
        };
        let diagnostics = self.diagnostics.clone();
        let find_has_focus = self.find.as_ref().is_some_and(|find| find.has_focus);
        let layout = |ui: &egui::Ui, line: &str| {
            ui.painter()
                .layout_no_wrap(line.to_string(), style.font.clone(), style.text_color)
        };
        let page_rows = (visible.height() / style.row_height) as isize - 1;
        let code_left = rect.left() + code_x;
        let interactive = if rows.is_some() {
            rect.intersect(egui::Rect::everything_right_of(
                visible.left() + code_x - style.digit_width,
            ))
        } else {
            rect
        };
        let response = ui.interact(
            interactive,
            egui::Id::unique(("editor", id_salt)),
            Sense::click_and_drag(),
        );
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::MultilineTextInput, ui.is_enabled(), "Editor")
        });

        let place = |ui: &egui::Ui, buffer: &Buffer, pointer: egui::Pos2| {
            let line = line_at(((pointer.y - rect.top()) / style.row_height).max(0.0) as usize);
            let galley = layout(ui, &buffer.lines()[line]);
            let x = pointer.x.max(visible.left() + code_x) - code_left;
            let col = galley.cursor_from_pos(Vec2::new(x, 0.0)).index.0;
            let under = if col > 0 && galley.pos_from_cursor(CCursor::new(col)).left() > x {
                col - 1
            } else {
                col
            };
            (
                Pos::new(line, col),
                Pos::new(line, under),
                x < galley.size().x,
            )
        };
        if let Some(pointer) = response.interact_pointer_pos() {
            let (pos, _, _) = place(ui, buffer, pointer);
            if response.triple_clicked() {
                buffer.select_line(pos.line);
            } else if response.double_clicked() {
                buffer.select_word(pos);
            } else if response.is_pointer_button_down_on()
                && ui.input(|i| i.pointer.primary_pressed())
            {
                response.request_focus();
                buffer.set_cursor(pos, ui.input(|i| i.modifiers.shift));
                if self.navigable && ui.input(|i| i.modifiers.command) {
                    self.definition = Some(pos);
                }
            } else if response.dragged() {
                buffer.set_cursor(pos, true);
                self.scroll_to_cursor = true;
            }
        }
        let took_focus = std::mem::take(&mut self.focus);
        if took_focus {
            response.request_focus();
        }
        let popups = [
            self.completions
                .as_ref()
                .and_then(|completions| completions.rect),
            self.actions.as_ref().and_then(|actions| actions.rect),
            self.outline.as_ref().and_then(|outline| outline.rect),
        ];
        let on_popup = popups.iter().flatten().any(|popup| {
            ui.input(|i| i.pointer.interact_pos())
                .is_some_and(|pointer| popup.contains(pointer))
        });
        if response.clicked_elsewhere() && !on_popup {
            response.surrender_focus();
            self.outline = None;
        }
        self.active = response.has_focus() || find_has_focus;
        if response.has_focus() && !took_focus && !self.read_only {
            let filter = EventFilter {
                tab: true,
                horizontal_arrows: true,
                vertical_arrows: true,
                escape: popups.iter().any(Option::is_some) || self.outline.is_some(),
            };
            ui.memory_mut(|m| m.set_focus_lock_filter(response.id, filter));
            let before = (buffer.cursor(), buffer.revision());
            if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F12)) {
                self.outline = match self.outline.take() {
                    Some(_) => None,
                    None => {
                        self.completions = None;
                        self.actions = None;
                        highlighter
                            .as_deref()
                            .map(Highlighter::symbols)
                            .filter(|symbols| !symbols.is_empty())
                            .map(Outline::new)
                    }
                };
            }
            if let Some(outline) = &mut self.outline {
                for event in ui.input(|i| i.events.clone()) {
                    match outline.key(&event) {
                        Outcome::None => {}
                        Outcome::Jump(at) => {
                            buffer.select(at, at);
                            self.outline = None;
                            break;
                        }
                        Outcome::Closed => {
                            self.outline = None;
                            break;
                        }
                    }
                }
            } else {
                if self.navigable {
                    if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::B)) {
                        self.definition = Some(buffer.cursor());
                    }
                    if ui.input_mut(|i| i.consume_key(Modifiers::ALT, Key::F7)) {
                        self.usages = Some(buffer.cursor());
                    }
                    if self.assisted {
                        if ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::F6)) {
                            self.rename = Rename::at(buffer);
                        }
                        self.scroll_to_cursor |= self.ask_language_server(ui, buffer);
                        self.scroll_to_cursor |= self.complete_while_typing(ui, buffer);
                    }
                }
                let typed = ui.input(|i| {
                    i.events.iter().any(|event| {
                        matches!(event, Event::Text(_) | Event::Ime(ImeEvent::Commit(_)))
                    })
                });
                if ui.input_mut(|i| i.consume_key(Modifiers::ALT, Key::ArrowUp))
                    && let Some((start, end)) =
                        self.expand_selection(buffer, highlighter.as_deref())
                {
                    buffer.select(start, end);
                }
                if ui.input_mut(|i| i.consume_key(Modifiers::ALT, Key::ArrowDown)) {
                    self.shrink_selection(buffer);
                }
                let newline = ui.input(|i| {
                    i.events.iter().any(|event| {
                        matches!(
                            event,
                            Event::Key {
                                key: Key::Enter,
                                pressed: true,
                                ..
                            }
                        )
                    })
                });
                let indent = if newline {
                    let pos = buffer
                        .selection()
                        .map_or(buffer.cursor(), |(start, _)| start);
                    highlighter
                        .as_deref()
                        .and_then(|highlighter| highlighter.indent_at(pos, buffer.indent_unit()))
                } else {
                    None
                };
                for event in ui.input(|i| i.events.clone()) {
                    handle_event(ui.ctx(), buffer, event, page_rows, indent.as_deref());
                }
                if self.assisted && typed {
                    self.complete_typed(buffer);
                }
            }
            self.scroll_to_cursor |= before != (buffer.cursor(), buffer.revision());
        }
        if self.completions.as_mut().is_some_and(|completions| {
            !(response.has_focus() || on_popup) || !completions.still_fits(buffer)
        }) {
            self.completions = None;
        }
        if self.actions.as_mut().is_some_and(|actions| {
            !(response.has_focus() || on_popup)
                || !actions.still_fits(buffer.cursor(), buffer.revision())
        }) {
            self.actions = None;
        }
        let hovered = response
            .hover_pos()
            .filter(|_| !response.dragged())
            .map(|pointer| place(ui, buffer, pointer))
            .filter(|(_, _, inside)| *inside)
            .map(|(_, under, _)| under);
        self.track_hover(ui, hovered, buffer.revision());
        let found = self.find.as_ref().map_or(&[][..], |find| &find.found);

        let row_count = rows.map_or(buffer.lines().len(), |rows| rows.lines.len());
        let first_row =
            (((visible.top() - rect.top()) / style.row_height).max(0.0) as usize).min(row_count);
        let last_row = (((visible.bottom() - rect.top()) / style.row_height).max(0.0) as usize + 1)
            .min(row_count);
        let shown: Vec<usize> = match rows {
            None => (first_row..last_row).collect(),
            Some(rows) => rows.lines[first_row..last_row]
                .iter()
                .flatten()
                .copied()
                .collect(),
        };
        let row_top = |row: usize| rect.top() + style.row_height * row as f32;
        let x_at = |galley: &Arc<Galley>, col: usize| {
            code_left + galley.pos_from_cursor(CCursor::new(col)).left()
        };
        let painter = ui.painter();
        let first = shown.first().copied().unwrap_or(0);
        let spans = match highlighter {
            Some(highlighter) => {
                highlighter.update(buffer);
                Some(
                    highlighter
                        .spans(first..shown.last().map_or(first, |last| last + 1))
                        .to_vec(),
                )
            }
            None => {
                buffer.take_changes();
                None
            }
        };
        for &line in &shown {
            let Some(row) = row_of(line) else { continue };
            let text = &buffer.lines()[line];
            let (marked, mark) = rows
                .and_then(|rows| rows.marks.get(&line))
                .map_or((&[][..], Color32::TRANSPARENT), |(marked, mark)| {
                    (marked.as_slice(), *mark)
                });
            let line_spans = spans
                .as_ref()
                .and_then(|spans| spans.get(line - first))
                .map_or(&[][..], Vec::as_slice);
            let galley = ui.fonts_mut(|fonts| {
                fonts.layout_job(highlight::layout_job(
                    text,
                    line_spans,
                    marked,
                    mark,
                    &style.font,
                    style.text_color,
                    dark,
                ))
            });
            if let Some((start, end)) = buffer
                .selection()
                .filter(|(start, end)| (start.line..=end.line).contains(&line))
            {
                let left = if line == start.line {
                    x_at(&galley, start.col)
                } else {
                    code_left
                };
                let right = if line == end.line {
                    x_at(&galley, end.col)
                } else {
                    code_left + galley.size().x + style.digit_width
                };
                let selected = egui::Rect::from_min_max(
                    egui::pos2(left, row_top(row)),
                    egui::pos2(right, row_top(row + 1)),
                );
                painter.rect_filled(selected, 0.0, ui.visuals().selection.bg_fill);
            }
            for (start, end) in &found[found.partition_point(|(start, _)| start.line < line)..] {
                if start.line != line {
                    break;
                }
                let place = egui::Rect::from_min_max(
                    egui::pos2(x_at(&galley, start.col), row_top(row)),
                    egui::pos2(x_at(&galley, end.col), row_top(row + 1)),
                );
                painter.rect_filled(place, 2.0, ui.visuals().warn_fg_color.gamma_multiply(0.35));
            }
            let line_chars = text.chars().count();
            for diagnostic in diagnostics
                .iter()
                .filter(|diagnostic| (diagnostic.start.line..=diagnostic.end.line).contains(&line))
            {
                let from = if diagnostic.start.line == line {
                    diagnostic.start.col.min(line_chars)
                } else {
                    0
                };
                let to = if diagnostic.end.line == line {
                    diagnostic.end.col.min(line_chars)
                } else {
                    line_chars
                };
                let left = x_at(&galley, from);
                let right = if to > from {
                    x_at(&galley, to)
                } else {
                    left + style.digit_width
                };
                squiggle(
                    painter,
                    left,
                    right,
                    row_top(row + 1) - 1.5,
                    severity_color(ui, diagnostic.severity),
                );
            }
            painter.galley(
                egui::pos2(code_left, row_top(row) + 1.0),
                galley,
                style.text_color,
            );
        }
        self.hover_ui(&response, &diagnostics);

        let cursor = buffer.cursor();
        let Some(cursor_row) = row_of(cursor.line) else {
            return response;
        };
        let x = x_at(&layout(ui, &buffer.lines()[cursor.line]), cursor.col);
        let cursor_rect = egui::Rect::from_min_max(
            egui::pos2(x, row_top(cursor_row)),
            egui::pos2(x + 1.5, row_top(cursor_row + 1)),
        );
        if response.has_focus() && ui.input(|i| i.focused) {
            let now = ui.input(|i| i.time);
            if self
                .cursor_moved
                .is_none_or(|(at, _)| at != (cursor, buffer.revision()))
            {
                self.cursor_moved = Some(((cursor, buffer.revision()), now));
            }
            let since = self.cursor_moved.map_or(0.0, |(_, time)| now - time);
            egui::text_selection::visuals::paint_text_cursor(ui, painter, cursor_rect, since);
            ui.output_mut(|o| {
                o.ime = Some(egui::output::IMEOutput {
                    rect,
                    cursor_rect,
                    purpose: Default::default(),
                    should_interrupt_composition: false,
                })
            });
        }
        if let Some(outline) = &mut self.outline
            && let Some(at) = outline.ui(ui, cursor_rect.left_bottom() + Vec2::new(0.0, 6.0))
        {
            buffer.select(at, at);
            self.outline = None;
            self.scroll_to_cursor = true;
        }
        let picked = self.completions.as_mut().and_then(|completions| {
            let line = layout(ui, &buffer.lines()[cursor.line]);
            let word = egui::Rect::from_min_max(
                egui::pos2(x_at(&line, completions.start().col), row_top(cursor_row)),
                egui::pos2(x, row_top(cursor_row + 1)),
            );
            completions.ui(ui, response.id, word)
        });
        if let Some(index) = picked
            && let Some(completions) = self.completions.take()
        {
            completions.accept(index, buffer);
            response.request_focus();
            self.scroll_to_cursor = true;
        }
        if let Some(item) = self
            .actions
            .as_mut()
            .and_then(|actions| actions.ui(ui, response.id, cursor_rect))
        {
            self.actions = None;
            self.asks.push(Ask::Run(item));
            response.request_focus();
        }
        if let Some(rename) = &mut self.rename
            && let Some(row) = row_of(rename.start.line)
        {
            let line = layout(ui, &buffer.lines()[rename.start.line]);
            let word = egui::Rect::from_min_max(
                egui::pos2(x_at(&line, rename.start.col), row_top(row)),
                egui::pos2(x_at(&line, rename.end.col), row_top(row + 1)),
            );
            match rename.ui(ui, response.id, word) {
                rename::Outcome::None => {}
                rename::Outcome::Rename(pos, name) => self.rename_request = Some((pos, name)),
                rename::Outcome::Cancel => {
                    self.rename = None;
                    response.request_focus();
                }
            }
        }
        if std::mem::take(&mut self.center_cursor) {
            self.scroll_to_cursor = false;
            ui.scroll_to_rect(cursor_rect, Some(egui::Align::Center));
        }
        if std::mem::take(&mut self.scroll_to_cursor) {
            let around = egui::Rect::from_min_max(
                cursor_rect.min - Vec2::new(code_x + style.digit_width * 4.0, style.row_height),
                cursor_rect.max + Vec2::new(style.digit_width * 4.0, style.row_height),
            );
            ui.scroll_to_rect(around, None);
        }
        response
    }
}

fn severity_color(ui: &egui::Ui, severity: Severity) -> Color32 {
    match severity {
        Severity::Error => ui.visuals().error_fg_color,
        Severity::Warning => ui.visuals().warn_fg_color,
        Severity::Information => theme::palette(ui.visuals().dark_mode).accent,
    }
}

fn fold_mark_ui(ui: &egui::Ui, rect: egui::Rect, folded: bool, line: usize, id: egui::Id) -> bool {
    let response = ui.interact(rect, id, Sense::click());
    let label = if folded {
        format!("Unfold line {}", line + 1)
    } else {
        format!("Fold line {}", line + 1)
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &label));
    let color = if response.hovered() {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color().gamma_multiply(0.7)
    };
    let center = rect.center();
    let radius = rect.height() * 0.22;
    let points = if folded {
        vec![
            center + Vec2::new(-radius * 0.5, -radius),
            center + Vec2::new(radius * 0.6, 0.0),
            center + Vec2::new(-radius * 0.5, radius),
        ]
    } else {
        vec![
            center + Vec2::new(-radius, -radius * 0.5),
            center + Vec2::new(radius, -radius * 0.5),
            center + Vec2::new(0.0, radius * 0.6),
        ]
    };
    ui.painter().add(egui::Shape::convex_polygon(
        points,
        color,
        egui::Stroke::NONE,
    ));
    response.on_hover_text(&label).clicked()
}

fn squiggle(painter: &egui::Painter, left: f32, right: f32, y: f32, color: Color32) {
    let mut points = Vec::new();
    let mut x = left;
    while x < right {
        let up = points.len() % 2 == 1;
        points.push(egui::pos2(x, if up { y - 2.0 } else { y }));
        x += 2.0;
    }
    points.push(egui::pos2(right, y - 1.0));
    painter.add(egui::Shape::line(points, egui::Stroke::new(1.0, color)));
}

fn handle_event(
    ctx: &egui::Context,
    buffer: &mut Buffer,
    event: Event,
    page_rows: isize,
    indent: Option<&str>,
) {
    match event {
        Event::Text(text) | Event::Ime(ImeEvent::Commit(text)) => buffer.type_text(&text),
        Event::Paste(text) => buffer.insert(&text),
        Event::Copy | Event::Cut => {
            if let Some(text) = buffer.selected_text() {
                ctx.copy_text(text);
                if event == Event::Cut {
                    buffer.insert("");
                }
            }
        }
        Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } => handle_key(buffer, key, modifiers, page_rows, indent),
        _ => {}
    }
}

fn handle_key(
    buffer: &mut Buffer,
    key: Key,
    modifiers: Modifiers,
    page_rows: isize,
    indent: Option<&str>,
) {
    let by_word = if cfg!(target_os = "macos") {
        modifiers.alt
    } else {
        modifiers.ctrl
    };
    let to_end = modifiers.mac_cmd;
    let sideways = |word, end, step| {
        if to_end {
            end
        } else if by_word {
            word
        } else {
            step
        }
    };
    let to = match key {
        Key::ArrowLeft | Key::Backspace => sideways(Move::WordLeft, Move::LineStart, Move::Left),
        Key::ArrowRight | Key::Delete => sideways(Move::WordRight, Move::LineEnd, Move::Right),
        Key::ArrowUp if to_end => Move::Start,
        Key::ArrowDown if to_end => Move::End,
        Key::ArrowUp => Move::Rows(-1),
        Key::ArrowDown => Move::Rows(1),
        Key::PageUp => Move::Rows(-page_rows),
        Key::PageDown => Move::Rows(page_rows),
        Key::Home if modifiers.command => Move::Start,
        Key::End if modifiers.command => Move::End,
        Key::Home => Move::LineStart,
        Key::End => Move::LineEnd,
        Key::Enter => return buffer.newline_with(indent),
        Key::Tab if modifiers.shift => return buffer.outdent(),
        Key::Tab => return buffer.indent(),
        Key::A if modifiers.command => return buffer.select_all(),
        Key::Z if modifiers.command && modifiers.shift => return buffer.redo(),
        Key::Z if modifiers.command => return buffer.undo(),
        Key::Y if modifiers.command => return buffer.redo(),
        _ => return,
    };
    match key {
        Key::Backspace | Key::Delete => buffer.delete(to),
        _ => buffer.move_cursor(to, modifiers.shift),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::line_diff;
    use egui_kittest::kittest::Queryable as _;

    #[test]
    fn marks_new_changed_and_deleted_lines() {
        let changes = line_diff::diff(&["a", "b", "c"], &["a", "B", "c", "new"]);
        let marks = markers(&changes, 4);
        assert_eq!(
            marks.get(&1).map(|(marker, _)| *marker),
            Some(Marker::Changed)
        );
        assert_eq!(marks.get(&3).map(|(marker, _)| *marker), Some(Marker::New));
        assert_eq!(marks.get(&0), None);

        let mixed = line_diff::diff(&["a", "b", "c"], &["a", "B", "new", "c"]);
        let marks = markers(&mixed, 4);
        assert_eq!(
            marks.get(&1).map(|(marker, _)| *marker),
            Some(Marker::Changed)
        );
        assert_eq!(
            marks.get(&2).map(|(marker, _)| *marker),
            Some(Marker::Changed)
        );

        let deleted = line_diff::diff(&["a", "b", "c"], &["a", "c"]);
        let marks = markers(&deleted, 2);
        assert_eq!(
            marks.get(&1).map(|(marker, _)| *marker),
            Some(Marker::Deleted)
        );

        let added = line_diff::diff::<&str, &str>(&[], &["x", "y"]);
        let marks = markers(&added, 2);
        assert_eq!(marks.get(&0).map(|(marker, _)| *marker), Some(Marker::New));
        assert_eq!(marks.get(&1).map(|(marker, _)| *marker), Some(Marker::New));
    }

    fn harness_with_hover() -> (egui_kittest::Harness<'static, (Editor, Buffer)>, egui::Rect) {
        let mut harness = egui_kittest::Harness::builder()
            .with_context_setup(|ctx| ctx.add_plugin(crate::ui::cursor::Pointer))
            .build_ui_state(
                |ui, (editor, buffer): &mut (Editor, Buffer)| {
                    editor.ui(
                        ui,
                        "a.kt",
                        buffer,
                        None,
                        None,
                        &[],
                        false,
                        &mut false,
                        &mut None,
                    );
                },
                (Editor::default(), Buffer::new("val x = 1\n")),
            );
        harness.set_size(Vec2::new(800.0, 400.0));
        harness.run_ok();
        let mut asked = None;
        for x in (0..400).step_by(10) {
            harness.hover_at(egui::pos2(x as f32, 10.0));
            harness.run_steps(4);
            asked = harness.state_mut().0.take_hover_request();
            if asked.is_some() {
                break;
            }
        }
        let pos = asked.expect("a hover request");
        harness.state_mut().0.set_hover_text(
            pos,
            Path::new("a.kt"),
            "```kotlin\nval x: Int\n```\n\nSee the [documentation](https://example.com/docs)",
        );
        harness.run_steps(2);
        let text = harness
            .get_by_label_contains("See the documentation")
            .rect();
        (harness, text)
    }

    fn press(
        harness: &mut egui_kittest::Harness<'static, (Editor, Buffer)>,
        pos: egui::Pos2,
        pressed: bool,
    ) {
        harness.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        harness.step();
    }

    #[test]
    fn opens_a_link_in_the_hover_after_moving_onto_it() {
        let (mut harness, text) = harness_with_hover();
        harness.hover_at(egui::pos2(text.left() + 4.0, text.center().y));
        harness.run_steps(2);
        assert_eq!(
            harness.output().platform_output.cursor_icon,
            egui::CursorIcon::Text
        );
        let link = egui::pos2(text.right() - 8.0, text.center().y);
        harness.hover_at(link);
        harness.run_steps(2);
        assert!(
            harness
                .query_by_label_contains("See the documentation")
                .is_some()
        );
        assert_eq!(
            harness.output().platform_output.cursor_icon,
            egui::CursorIcon::PointingHand
        );
        press(&mut harness, link, true);
        press(&mut harness, link, false);
        let opened: Vec<&str> = harness
            .output()
            .platform_output
            .commands
            .iter()
            .filter_map(|command| match command {
                egui::OutputCommand::OpenUrl(open) => Some(open.url.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(opened, ["https://example.com/docs"]);
    }

    fn syntax_harness(
        text: &str,
    ) -> egui_kittest::Harness<'static, (Editor, Buffer, Option<Highlighter>)> {
        let mut highlighter = Highlighter::for_path(Path::new("a.kt")).unwrap();
        let mut buffer = Buffer::new(text);
        highlighter.update(&mut buffer);
        let mut harness = egui_kittest::Harness::builder().build_ui_state(
            |ui, (editor, buffer, highlighter): &mut (Editor, Buffer, Option<Highlighter>)| {
                editor.ui(
                    ui,
                    "a.kt",
                    buffer,
                    highlighter.as_mut(),
                    None,
                    &[],
                    false,
                    &mut false,
                    &mut None,
                );
            },
            (Editor::default(), buffer, Some(highlighter)),
        );
        harness.set_size(Vec2::new(800.0, 400.0));
        harness.run();
        harness.state_mut().0.focus();
        harness.run();
        harness
    }

    #[test]
    fn selects_the_syntax_node_around_the_cursor_and_steps_back_with_alt_down() {
        let mut harness = syntax_harness("fun main() {\n    println(name)\n}\n");
        harness.state_mut().1.set_cursor(Pos::new(1, 14), false);
        harness.run();

        harness.key_press_modifiers(Modifiers::ALT, Key::ArrowUp);
        harness.run();
        assert_eq!(harness.state().1.selected_text().as_deref(), Some("name"));

        harness.key_press_modifiers(Modifiers::ALT, Key::ArrowUp);
        harness.run();
        let wider = harness.state().1.selected_text().unwrap();
        assert!(wider.contains("name") && wider.chars().count() > 4);

        harness.key_press_modifiers(Modifiers::ALT, Key::ArrowDown);
        harness.run();
        assert_eq!(harness.state().1.selected_text().as_deref(), Some("name"));

        harness.key_press_modifiers(Modifiers::ALT, Key::ArrowDown);
        harness.run();
        assert_eq!(harness.state().1.selection(), None);
        assert_eq!(harness.state().1.cursor(), Pos::new(1, 14));
    }

    #[test]
    fn lists_the_symbols_of_the_file_and_jumps_to_the_chosen_one() {
        let mut harness = syntax_harness(
            "class A {\n    fun f() {\n        val x = 1\n    }\n}\nfun main() {\n    go()\n}\n",
        );
        harness.key_press_modifiers(Modifiers::COMMAND, Key::F12);
        harness.run();
        assert!(harness.query_by_label("class A").is_some());
        assert!(harness.query_by_label("fun f()").is_some());
        assert!(harness.query_by_label("fun main()").is_some());
        assert!(harness.query_by_label("val x = 1").is_none());

        harness.event(egui::Event::Text("main".to_string()));
        harness.run();
        assert!(harness.query_by_label("class A").is_none());
        harness.key_press(Key::Enter);
        harness.run();
        assert_eq!(harness.state().1.cursor(), Pos::new(5, 0));
        assert!(harness.query_by_label("fun main()").is_none());
    }

    #[test]
    fn closes_the_outline_with_escape_or_a_second_command_f12() {
        let mut harness = syntax_harness("fun main() {}\n");
        harness.key_press_modifiers(Modifiers::COMMAND, Key::F12);
        harness.run();
        assert!(harness.query_by_label("fun main()").is_some());
        harness.key_press(Key::Escape);
        harness.run();
        assert!(harness.query_by_label("fun main()").is_none());

        harness.key_press_modifiers(Modifiers::COMMAND, Key::F12);
        harness.run();
        assert!(harness.query_by_label("fun main()").is_some());
        harness.key_press_modifiers(Modifiers::COMMAND, Key::F12);
        harness.run();
        assert!(harness.query_by_label("fun main()").is_none());
        assert_eq!(harness.state().1.cursor(), Pos::default());
    }

    #[test]
    fn starts_with_the_imports_folded_and_leaves_them_alone_after_an_edit() {
        let mut harness = syntax_harness("import a\nimport b\nimport c\n\nfun main() {}\n");
        harness.get_by_label("Unfold line 1").click();
        harness.run();
        harness.get_by_label("Fold line 1");

        harness.state_mut().1.set_cursor(Pos::new(4, 0), false);
        harness.run();
        harness.key_press(Key::Enter);
        harness.run();
        harness.get_by_label("Fold line 1");
        assert!(harness.query_by_label("Unfold line 1").is_none());
    }

    #[test]
    fn folds_and_unfolds_the_block_with_the_marker_beside_its_line_number() {
        let mut harness = syntax_harness("fun main() {\n    go()\n}\n");
        harness.get_by_label("Fold line 1").click();
        harness.run();
        harness.get_by_label("Unfold line 1");
        assert_eq!(harness.state().1.cursor(), Pos::default());

        harness.state_mut().1.set_cursor(Pos::new(1, 0), false);
        harness.run();
        harness.get_by_label("Fold line 1");
    }

    #[test]
    fn hides_the_lines_of_the_folds_that_are_closed() {
        let folds = [
            Fold {
                start: 0,
                hidden: 1..3,
                imports: false,
            },
            Fold {
                start: 3,
                hidden: 4..5,
                imports: false,
            },
        ];
        let rows = folded_rows(&folds, &HashSet::from([0]), 6);
        assert_eq!(rows.lines, [Some(0), Some(3), Some(4), Some(5)]);
        assert_eq!(
            rows.of_line,
            [Some(0), None, None, Some(1), Some(2), Some(3)]
        );

        let rows = folded_rows(&folds, &HashSet::from([0, 3]), 6);
        assert_eq!(rows.lines, [Some(0), Some(3), Some(5)]);
        assert_eq!(rows.of_line, [Some(0), None, None, Some(1), None, Some(2)]);

        let rows = folded_rows(&folds, &HashSet::new(), 6);
        assert_eq!(rows.lines.len(), 6);
        assert!(rows.of_line.iter().all(Option::is_some));
    }

    #[test]
    fn indents_a_new_line_by_the_syntax_tree() {
        let mut harness = syntax_harness("fun main() {\n    go()\n}\n");
        harness.state_mut().1.set_cursor(Pos::new(0, 12), false);
        harness.run();
        harness.key_press(Key::Enter);
        harness.run();
        assert_eq!(harness.state().1.lines()[1], "    ");
        assert_eq!(harness.state().1.cursor(), Pos::new(1, 4));

        let mut harness = syntax_harness("fun main() {\n    go()\n}\n");
        harness.state_mut().1.set_cursor(Pos::new(2, 1), false);
        harness.run();
        harness.key_press(Key::Enter);
        harness.run();
        assert_eq!(harness.state().1.lines()[3], "");
        assert_eq!(harness.state().1.cursor(), Pos::new(3, 0));
    }

    #[test]
    fn selects_and_copies_text_in_the_hover() {
        let (mut harness, text) = harness_with_hover();
        let start = egui::pos2(text.left() + 1.0, text.center().y);
        let end = egui::pos2(text.left() + 40.0, text.center().y);
        harness.hover_at(start);
        harness.run_steps(2);
        press(&mut harness, start, true);
        for x in [10.0, 25.0, 40.0] {
            harness.hover_at(egui::pos2(text.left() + x, text.center().y));
            harness.step();
        }
        press(&mut harness, end, false);
        harness.event(egui::Event::Copy);
        harness.step();
        assert!(
            harness
                .query_by_label_contains("See the documentation")
                .is_some()
        );
        let copied: Vec<&str> = harness
            .output()
            .platform_output
            .commands
            .iter()
            .filter_map(|command| match command {
                egui::OutputCommand::CopyText(text) => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(copied.len(), 1);
        assert!("See the documentation".starts_with(copied[0]) && copied[0].len() > 3);
        assert!(
            harness
                .output()
                .platform_output
                .commands
                .iter()
                .all(|command| !matches!(command, egui::OutputCommand::OpenUrl(_)))
        );
    }

    fn item(label: &str, text: &str, snippet: bool) -> crate::lsp::completion::Completion {
        crate::lsp::completion::Completion {
            label: label.to_string(),
            detail: String::new(),
            kind: 3,
            filter: label.to_string(),
            range: None,
            text: text.to_string(),
            snippet,
            extra: Vec::new(),
            signature: String::new(),
            documentation: None,
            item: serde_json::json!({"label": label}),
            resolved: false,
        }
    }

    fn completion_harness(
        text: &str,
        cursor: Pos,
    ) -> egui_kittest::Harness<'static, (Editor, Buffer)> {
        let mut harness = egui_kittest::Harness::builder().build_ui_state(
            |ui, (editor, buffer): &mut (Editor, Buffer)| {
                editor.set_language_server(true, Arc::default());
                editor.ui(
                    ui,
                    "a.kt",
                    buffer,
                    None,
                    None,
                    &[],
                    false,
                    &mut false,
                    &mut None,
                );
            },
            (Editor::default(), Buffer::new(text)),
        );
        harness.set_size(Vec2::new(800.0, 400.0));
        harness.state_mut().1.set_cursor(cursor, false);
        harness.state_mut().0.focus();
        harness.run_ok();
        harness
    }

    fn documented(label: &str, docs: &str) -> crate::lsp::completion::Completion {
        crate::lsp::completion::Completion {
            documentation: Some(docs.to_string()),
            resolved: true,
            ..item(label, label, false)
        }
    }

    fn open_completions(
        harness: &mut egui_kittest::Harness<'static, (Editor, Buffer)>,
    ) -> egui::Rect {
        harness.key_press_modifiers(Modifiers::CTRL, Key::Space);
        harness.run_ok();
        let pos = harness.state_mut().0.take_completion_request().unwrap();
        harness.state_mut().0.set_completions(
            pos,
            Path::new("a.kt"),
            vec![
                documented(
                    "lines",
                    &"All the lines of the text, split where it breaks. ".repeat(8),
                ),
                documented("length", "How long it is"),
            ],
            false,
        );
        harness.run_steps(4);
        harness.get_by_label("lines").rect()
    }

    #[test]
    fn grows_the_completions_and_their_docs_as_they_arrive() {
        let mut harness = completion_harness(&"\n".repeat(30), Pos::new(1, 0));
        harness.key_press_modifiers(Modifiers::CTRL, Key::Space);
        harness.run_ok();
        let pos = harness.state_mut().0.take_completion_request().unwrap();
        let first = || item("Copy0", "Copy0", false);
        let path = Path::new("a.rs");
        harness
            .state_mut()
            .0
            .set_completions(pos, path, vec![first()], true);
        harness.run_steps(4);
        let mut items: Vec<_> = (0..15)
            .map(|i| item(&format!("Copy{i}"), "c", false))
            .collect();
        items[0] = crate::lsp::completion::Completion {
            signature: "trait Copy".to_string(),
            ..first()
        };
        harness
            .state_mut()
            .0
            .set_completions(pos, path, items, false);
        harness.run_steps(4);
        let docs = "Types whose values can be duplicated.\n\n".repeat(30);
        harness.state_mut().0.set_resolved(
            pos,
            0,
            &serde_json::json!({"label": "Copy0", "detail": "trait Copy", "documentation": docs}),
        );
        harness.run_steps(4);
        let row = harness.get_by_label("Copy0").rect();
        let tenth = harness.get_by_label("Copy9").rect();
        assert!(tenth.top() > row.top() + row.height() * 8.5, "{tenth:?}");
        let screen = harness.ctx.content_rect();
        assert!(screen.contains_rect(tenth), "{tenth:?}");
        let popups: Vec<egui::Rect> = harness.ctx.memory(|memory| {
            memory
                .areas()
                .visible_layer_ids()
                .into_iter()
                .filter(|layer| layer.order == egui::Order::Foreground)
                .filter_map(|layer| memory.area_rect(layer.id))
                .collect()
        });
        let list = popups.iter().find(|popup| popup.contains(row.center()));
        assert!(
            list.is_some_and(|list| list.height() > row.height() * 9.5),
            "{list:?}"
        );
        let docs = popups.iter().find(|popup| popup.left() > row.right());
        assert!(docs.is_some_and(|docs| docs.height() > 300.0), "{docs:?}");
    }

    #[test]
    fn fits_the_completions_to_their_names_and_gives_the_docs_room() {
        let text = "\n".repeat(30);
        let mut harness = completion_harness(&text, Pos::new(1, 0));
        let row = open_completions(&mut harness);
        let docs = harness
            .get_by_label_contains("All the lines of the text")
            .rect();
        assert!(row.width() < 300.0, "{row:?}");
        assert!(docs.left() > row.right(), "{docs:?} {row:?}");
        assert!(docs.width() >= 300.0, "{docs:?}");
        assert!(row.top() > 30.0 && row.top() < 60.0, "{row:?}");

        let mut harness = completion_harness(&text, Pos::new(19, 0));
        let low = open_completions(&mut harness);
        let editor = harness.get_by_label("Editor").rect();
        let line_height = (row.top() - 4.0 - editor.top()) / 2.0;
        let cursor_top = editor.top() + 19.0 * line_height;
        assert!(
            low.bottom() < cursor_top && low.bottom() > cursor_top - 40.0,
            "{low:?} {cursor_top}"
        );
        assert_eq!(low.left(), row.left());
    }

    #[test]
    fn completes_what_is_typed_from_the_items_of_the_server() {
        let mut harness = completion_harness("val x = \n", Pos::new(0, 8));
        harness.event(egui::Event::Text("l".to_string()));
        harness.run_ok();
        assert_eq!(
            harness.state_mut().0.take_completion_request(),
            Some(Pos::new(0, 9))
        );
        harness.event(egui::Event::Text("i".to_string()));
        harness.run_ok();
        assert_eq!(harness.state_mut().0.take_completion_request(), None);
        harness.state_mut().0.set_completions(
            Pos::new(0, 9),
            Path::new("a.kt"),
            vec![
                item("lines", "lines", false),
                item("print", "print", false),
                item("listOf", "listOf($0)", true),
            ],
            false,
        );
        harness.run_ok();
        assert!(harness.query_by_label("print").is_none());
        assert!(harness.query_by_label("lines").is_some());
        assert_eq!(
            harness.state_mut().0.take_resolve_request(),
            Some((Pos::new(0, 9), 0, serde_json::json!({"label": "lines"})))
        );
        harness.state_mut().0.set_resolved(
            Pos::new(0, 9),
            0,
            &serde_json::json!({"label": "lines", "detail": "val lines: List<String>",
                "documentation": {"kind": "markdown", "value": "All the **lines** of the text"}}),
        );
        harness.run_ok();
        assert!(
            harness
                .query_by_label_contains("val lines: List<String>")
                .is_some()
        );
        assert!(
            harness
                .query_by_label_contains("All the lines of the text")
                .is_some()
        );
        assert_eq!(harness.state_mut().0.take_resolve_request(), None);
        harness.key_press(Key::ArrowDown);
        harness.run_ok();
        assert!(
            harness
                .query_by_label_contains("All the lines of the text")
                .is_none()
        );
        assert_eq!(
            harness.state_mut().0.take_resolve_request(),
            Some((Pos::new(0, 9), 2, serde_json::json!({"label": "listOf"})))
        );
        harness.key_press(Key::Enter);
        harness.run_ok();
        assert_eq!(harness.state().1.text(), "val x = listOf()\n");
        assert_eq!(harness.state().1.cursor(), Pos::new(0, 15));
        assert!(harness.query_by_label("lines").is_none());
        harness.state_mut().1.undo();
        assert_eq!(harness.state().1.text(), "val x = li\n");

        harness.key_press_modifiers(Modifiers::CTRL, Key::Space);
        harness.run_ok();
        assert_eq!(
            harness.state_mut().0.take_completion_request(),
            Some(Pos::new(0, 10))
        );
        harness.state_mut().0.set_completions(
            Pos::new(0, 10),
            Path::new("a.kt"),
            vec![item("lines", "lines", false)],
            false,
        );
        harness.run_ok();
        harness.key_press(Key::Escape);
        harness.run_ok();
        assert!(harness.query_by_label("lines").is_none());
        assert!(harness.state().0.is_active());
        harness.event(egui::Event::Text("n".to_string()));
        harness.run_ok();
        assert_eq!(harness.state().1.text(), "val x = lin\n");
    }
}
