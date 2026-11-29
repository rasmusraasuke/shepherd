use std::collections::HashMap;
use std::path::{Path, PathBuf};

use eframe::egui::{self, Key, Modifiers, Sense};
use serde_json::Value;

use super::buffer::{Buffer, Pos};
use super::code::CodeStyle;
use super::markdown::{self, Block};
use crate::lsp::completion::Completion;
use crate::ui::theme;

const ROWS: usize = 10;

const GAP: f32 = 4.0;

const MIN_WIDTH: f32 = 240.0;

const MAX_WIDTH: f32 = 560.0;

const MAX_DETAIL: f32 = 240.0;

const MEASURED: usize = 200;

const DOCS_WIDTH: f32 = 520.0;

const MIN_DOCS_WIDTH: f32 = 320.0;

const MAX_DOCS_HEIGHT: f32 = 520.0;

pub struct Completions {
    start: Pos,
    asked_at: Pos,
    waiting: bool,
    items: Vec<Completion>,
    incomplete: bool,
    shown: Vec<usize>,
    selected: usize,
    scroll: bool,
    path: PathBuf,
    docs: HashMap<usize, Option<Vec<Block>>>,
    pub rect: Option<egui::Rect>,
}

pub enum Choice {
    None,
    Accept(usize),
    Close,
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn word_start(buffer: &Buffer) -> Pos {
    let cursor = buffer.cursor();
    let before: Vec<char> = buffer.lines()[cursor.line]
        .chars()
        .take(cursor.col)
        .collect();
    let length = before.iter().rev().take_while(|c| is_word(**c)).count();
    Pos::new(cursor.line, cursor.col - length)
}

pub fn triggers(buffer: &Buffer) -> bool {
    let start = word_start(buffer);
    let line = &buffer.lines()[start.line];
    let mut word = line.chars().skip(start.col);
    match (start.col.checked_sub(1), word.next()) {
        (_, Some(first)) if start != buffer.cursor() => !first.is_ascii_digit(),
        (Some(before), _) => line.chars().nth(before) == Some('.'),
        _ => false,
    }
}

fn rank(filter: &str, prefix: &str) -> Option<u8> {
    if filter.starts_with(prefix) {
        return Some(0);
    }
    let lower = filter.to_lowercase();
    let prefix = prefix.to_lowercase();
    if lower.starts_with(&prefix) {
        return Some(1);
    }
    let mut rest = lower.chars();
    prefix
        .chars()
        .all(|wanted| rest.any(|c| c == wanted))
        .then_some(2)
}

impl Completions {
    pub fn new(buffer: &Buffer) -> Self {
        Self {
            start: word_start(buffer),
            asked_at: buffer.cursor(),
            waiting: true,
            items: Vec::new(),
            incomplete: false,
            shown: Vec::new(),
            selected: 0,
            scroll: false,
            path: PathBuf::new(),
            docs: HashMap::new(),
            rect: None,
        }
    }

    pub fn starts_at(&self, buffer: &Buffer) -> bool {
        word_start(buffer) == self.start
    }

    pub fn asked(&mut self, at: Pos) {
        self.asked_at = at;
        self.waiting = true;
    }

    pub fn wants_more(&self) -> bool {
        self.incomplete && !self.waiting
    }

    pub fn set_items(&mut self, at: Pos, path: &Path, items: Vec<Completion>, incomplete: bool) {
        if at != self.asked_at {
            return;
        }
        self.path = path.to_path_buf();
        self.docs.clear();
        self.items = items;
        self.incomplete = incomplete;
        self.waiting = false;
        self.selected = 0;
    }

    pub fn take_resolve(&mut self) -> Option<(Pos, usize, Value)> {
        let index = *self.shown.get(self.selected)?;
        let item = self.items.get_mut(index).filter(|item| !item.resolved)?;
        item.resolved = true;
        Some((self.asked_at, index, item.item.clone()))
    }

    pub fn resolved(&mut self, at: Pos, index: usize, resolved: &Value) {
        if at != self.asked_at {
            return;
        }
        if let Some(item) = self.items.get_mut(index) {
            item.resolve(resolved);
            self.docs.remove(&index);
        }
    }

    pub fn is_shown(&self) -> bool {
        !self.shown.is_empty()
    }

    pub fn still_fits(&mut self, buffer: &Buffer) -> bool {
        let cursor = buffer.cursor();
        if cursor.line != self.start.line
            || cursor.col < self.start.col
            || buffer.selection().is_some()
        {
            return false;
        }
        let prefix: String = buffer.lines()[cursor.line]
            .chars()
            .skip(self.start.col)
            .take(cursor.col - self.start.col)
            .collect();
        if !prefix.chars().all(is_word) {
            return false;
        }
        let selected = self.shown.get(self.selected).copied();
        let mut ranked: Vec<(u8, usize)> = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(index, item)| Some((rank(&item.filter, &prefix)?, index)))
            .collect();
        ranked.sort();
        self.shown = ranked.into_iter().map(|(_, index)| index).collect();
        self.selected = selected
            .and_then(|held| self.shown.iter().position(|index| *index == held))
            .unwrap_or(0);
        self.waiting || self.incomplete || self.is_shown()
    }

    pub fn keys(&mut self, ui: &egui::Ui) -> Choice {
        if !self.is_shown() {
            return Choice::None;
        }
        let pressed = |key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        let count = self.shown.len();
        if pressed(Key::Escape) {
            return Choice::Close;
        }
        if pressed(Key::Enter) || pressed(Key::Tab) {
            return Choice::Accept(self.shown[self.selected]);
        }
        if pressed(Key::ArrowDown) {
            self.selected = (self.selected + 1) % count;
            self.scroll = true;
        }
        if pressed(Key::ArrowUp) {
            self.selected = (self.selected + count - 1) % count;
            self.scroll = true;
        }
        Choice::None
    }

    pub fn accept(&self, index: usize, buffer: &mut Buffer) {
        let Some(item) = self.items.get(index) else {
            return;
        };
        let cursor = buffer.cursor();
        let (start, end) = match item.range {
            Some((start, end)) if end.line == cursor.line => (start.min(cursor), end.max(cursor)),
            Some(range) => range,
            None => (self.start, cursor),
        };
        let (text, chosen) = item.expanded();
        let mut edits = vec![(start, end, text)];
        edits.extend(
            item.extra
                .iter()
                .map(|edit| (edit.start, edit.end, edit.text.clone())),
        );
        buffer.apply(&edits, 0, chosen);
    }

    pub fn start(&self) -> Pos {
        self.start
    }

    pub fn ui(&mut self, ui: &egui::Ui, id: egui::Id, word: egui::Rect) -> Option<usize> {
        if !self.is_shown() {
            self.rect = None;
            return None;
        }
        let style = CodeStyle::new(ui);
        let palette = theme::palette(ui.visuals().dark_mode);
        let screen = ui.ctx().content_rect().shrink(GAP);
        let row_height = (style.row_height * 1.4).round();
        let label_x = style.digit_width * 2.5;
        let width = (label_x + self.content_width(ui, &style) + style.digit_width)
            .clamp(MIN_WIDTH, MAX_WIDTH.min(screen.width()));
        let height = row_height * self.shown.len().min(ROWS) as f32 + 4.0;
        let below = screen.bottom() - word.bottom();
        let above = word.top() - screen.top();
        let downwards = below >= height + GAP || below >= above;
        let left = (word.left() - label_x - 2.0)
            .min(screen.right() - width)
            .max(screen.left());
        let (pivot, at) = if downwards {
            (
                egui::Align2::LEFT_TOP,
                egui::pos2(left, word.bottom() + 2.0),
            )
        } else {
            (
                egui::Align2::LEFT_BOTTOM,
                egui::pos2(left, word.top() - 2.0),
            )
        };
        let mut chosen = None;
        let scroll = std::mem::take(&mut self.scroll);
        let shown = egui::Area::new(id.with("completion"))
            .order(egui::Order::Foreground)
            .pivot(pivot)
            .fixed_pos(at)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style())
                    .inner_margin(egui::Margin::same(2))
                    .show(ui, |ui| {
                        ui.set_width(width);
                        ui.set_max_height(height);
                        egui::ScrollArea::vertical()
                            .max_height(row_height * ROWS as f32)
                            .min_scrolled_height(0.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                for (row, &index) in self.shown.iter().enumerate() {
                                    let item = &self.items[index];
                                    let selected = row == self.selected;
                                    let size = egui::vec2(width, row_height);
                                    let (rect, response) =
                                        ui.allocate_exact_size(size, Sense::CLICK);
                                    response.widget_info(|| {
                                        egui::WidgetInfo::selected(
                                            egui::Role::ListBoxOption,
                                            true,
                                            selected,
                                            &item.label,
                                        )
                                    });
                                    if selected || response.hovered() {
                                        let fill = if selected {
                                            palette.selection
                                        } else {
                                            palette.hover
                                        };
                                        ui.painter().rect_filled(rect, 3.0, fill);
                                    }
                                    if selected && scroll {
                                        response.scroll_to_me(None);
                                    }
                                    if response.clicked() {
                                        chosen = Some(index);
                                    }
                                    row_ui(ui, &style, palette, rect, label_x, item);
                                }
                            });
                    });
            });
        let list = shown.response.rect;
        let room = if downwards {
            screen.bottom() - list.top()
        } else {
            list.bottom() - screen.top()
        };
        self.rect = Some(match self.docs_ui(ui, id, list, screen, downwards, room) {
            Some(docs) => list.union(docs),
            None => list,
        });
        chosen
    }

    fn content_width(&self, ui: &egui::Ui, style: &CodeStyle) -> f32 {
        let measure = |text: &str| {
            ui.painter()
                .layout_no_wrap(text.to_string(), style.font.clone(), style.text_color)
                .size()
                .x
        };
        self.shown
            .iter()
            .take(MEASURED)
            .map(|&index| {
                let item = &self.items[index];
                let detail = if item.detail.is_empty() {
                    0.0
                } else {
                    style.digit_width * 3.0 + measure(&item.detail).min(MAX_DETAIL)
                };
                measure(&item.label) + detail
            })
            .fold(0.0, f32::max)
    }

    fn docs_ui(
        &mut self,
        ui: &egui::Ui,
        id: egui::Id,
        list: egui::Rect,
        screen: egui::Rect,
        downwards: bool,
        room: f32,
    ) -> Option<egui::Rect> {
        let index = *self.shown.get(self.selected)?;
        let (item, path) = (&self.items[index], &self.path);
        let blocks = self
            .docs
            .entry(index)
            .or_insert_with(|| item.docs().map(|docs| markdown::parse(path, &docs)))
            .as_ref()?;
        let right = screen.right() - list.right() - GAP;
        let left = list.left() - screen.left() - GAP;
        let (pivot, at, width, height) = if right >= MIN_DOCS_WIDTH || right >= left {
            let width = right.min(DOCS_WIDTH);
            let corner = if downwards {
                list.right_top()
            } else {
                list.right_bottom()
            };
            (
                vertical(downwards, false),
                corner + egui::vec2(GAP, 0.0),
                width,
                room,
            )
        } else if left >= MIN_DOCS_WIDTH {
            let width = left.min(DOCS_WIDTH);
            let corner = if downwards {
                list.left_top()
            } else {
                list.left_bottom()
            };
            (
                vertical(downwards, true),
                corner - egui::vec2(GAP, 0.0),
                width,
                room,
            )
        } else {
            let width = screen.width().min(DOCS_WIDTH).max(list.width());
            let left = list.left().min(screen.right() - width);
            let (at, room) = if downwards {
                (
                    egui::pos2(left, list.bottom() + GAP),
                    screen.bottom() - list.bottom() - GAP,
                )
            } else {
                (
                    egui::pos2(left, list.top() - GAP),
                    list.top() - screen.top() - GAP,
                )
            };
            (vertical(downwards, false), at, width, room)
        };
        let margin = 10.0;
        let docs_height = (height - margin * 2.0).clamp(80.0, MAX_DOCS_HEIGHT);
        let shown = egui::Area::new(id.with("completion docs"))
            .order(egui::Order::Foreground)
            .pivot(pivot)
            .fixed_pos(at)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style())
                    .inner_margin(egui::Margin::same(margin as i8))
                    .show(ui, |ui| {
                        ui.set_width(width - margin * 2.0);
                        ui.set_max_height(docs_height);
                        egui::ScrollArea::vertical()
                            .max_height(docs_height)
                            .show(ui, |ui| super::hover_blocks(ui, blocks, usize::MAX));
                    });
            });
        Some(shown.response.rect)
    }
}

fn vertical(downwards: bool, leftwards: bool) -> egui::Align2 {
    match (downwards, leftwards) {
        (true, false) => egui::Align2::LEFT_TOP,
        (false, false) => egui::Align2::LEFT_BOTTOM,
        (true, true) => egui::Align2::RIGHT_TOP,
        (false, true) => egui::Align2::RIGHT_BOTTOM,
    }
}

fn row_ui(
    ui: &egui::Ui,
    style: &CodeStyle,
    palette: &theme::Palette,
    rect: egui::Rect,
    label_x: f32,
    item: &Completion,
) {
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let y = rect.center().y - style.row_height / 2.0 + 1.0;
    let left = rect.left() + style.digit_width * 0.5;
    style.text(&painter, left, y, item.badge().to_string(), palette.accent);
    let label = painter.layout_no_wrap(item.label.clone(), style.font.clone(), palette.strong);
    let label_left = rect.left() + label_x;
    let label_right = label_left + label.size().x;
    painter.galley(egui::pos2(label_left, y), label, palette.strong);
    if item.detail.is_empty() {
        return;
    }
    let detail = painter.layout_no_wrap(item.detail.clone(), style.font.clone(), palette.weak);
    let right = rect.right() - style.digit_width;
    let detail_left = (right - detail.size().x).max(label_right + style.digit_width * 2.0);
    painter.galley(egui::pos2(detail_left, y), detail, palette.weak);
}
