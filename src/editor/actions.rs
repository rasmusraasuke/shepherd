use eframe::egui::{self, Key, Modifiers, Sense};
use serde_json::Value;

use super::buffer::Pos;
use crate::lsp::Action;
use crate::ui::theme;

const ROWS: usize = 12;

const MIN_WIDTH: f32 = 200.0;

const MAX_WIDTH: f32 = 560.0;

pub struct Actions {
    at: Pos,
    since: Option<(Pos, u64)>,
    items: Option<Vec<Action>>,
    note: Option<String>,
    selected: usize,
    scroll: bool,
    pub rect: Option<egui::Rect>,
}

pub enum Choice {
    None,
    Run(Value),
    Close,
}

impl Actions {
    pub fn asked(at: Pos, cursor: Pos, revision: u64) -> Self {
        Self {
            at,
            since: Some((cursor, revision)),
            items: None,
            note: None,
            selected: 0,
            scroll: false,
            rect: None,
        }
    }

    pub fn note(note: String) -> Self {
        Self {
            since: None,
            note: Some(note),
            ..Self::asked(Pos::default(), Pos::default(), 0)
        }
    }

    pub fn set(&mut self, at: Pos, items: Vec<Action>) {
        if at != self.at || self.items.is_some() || self.note.is_some() {
            return;
        }
        if items.is_empty() {
            self.note = Some("No quick fixes here".to_string());
        }
        self.items = Some(items);
    }

    pub fn still_fits(&mut self, cursor: Pos, revision: u64) -> bool {
        *self.since.get_or_insert((cursor, revision)) == (cursor, revision)
    }

    pub fn is_shown(&self) -> bool {
        self.note.is_some() || !self.items().is_empty()
    }

    fn items(&self) -> &[Action] {
        self.items.as_deref().unwrap_or_default()
    }

    pub fn keys(&mut self, ui: &egui::Ui) -> Choice {
        if !self.is_shown() {
            return Choice::None;
        }
        let pressed = |key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        if pressed(Key::Escape) {
            return Choice::Close;
        }
        let count = self.items().len();
        if self.note.is_some() {
            return Choice::None;
        }
        if pressed(Key::Enter) {
            return Choice::Run(self.items()[self.selected].item.clone());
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

    pub fn ui(&mut self, ui: &egui::Ui, id: egui::Id, cursor: egui::Rect) -> Option<Value> {
        if !self.is_shown() {
            self.rect = None;
            return None;
        }
        let palette = theme::palette(ui.visuals().dark_mode);
        let screen = ui.ctx().content_rect().shrink(4.0);
        let font = egui::TextStyle::Body.resolve(ui.style());
        let row_height = ui.spacing().interact_size.y + 4.0;
        let padding = 8.0;
        let measure = |text: &str| {
            ui.painter()
                .layout_no_wrap(text.to_string(), font.clone(), palette.text)
                .size()
                .x
        };
        let content = match &self.note {
            Some(note) => measure(note),
            None => self
                .items()
                .iter()
                .map(|action| measure(&action.title))
                .fold(0.0, f32::max),
        };
        let width = (content + padding * 2.0 + 4.0).clamp(MIN_WIDTH, MAX_WIDTH.min(screen.width()));
        let rows = if self.note.is_some() {
            1
        } else {
            self.items().len().min(ROWS)
        };
        let height = row_height * rows as f32 + 4.0;
        let below =
            screen.bottom() - cursor.bottom() >= height || cursor.top() - screen.top() < height;
        let left = cursor.left().min(screen.right() - width).max(screen.left());
        let (pivot, at) = if below {
            (
                egui::Align2::LEFT_TOP,
                egui::pos2(left, cursor.bottom() + 2.0),
            )
        } else {
            (
                egui::Align2::LEFT_BOTTOM,
                egui::pos2(left, cursor.top() - 2.0),
            )
        };
        let mut chosen = None;
        let scroll = std::mem::take(&mut self.scroll);
        let shown = egui::Area::new(id.with("actions"))
            .order(egui::Order::Foreground)
            .pivot(pivot)
            .fixed_pos(at)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style())
                    .inner_margin(egui::Margin::same(2))
                    .show(ui, |ui| {
                        ui.set_width(width);
                        if let Some(note) = &self.note {
                            egui::Frame::NONE
                                .inner_margin(egui::Margin::symmetric(padding as i8, 4))
                                .show(ui, |ui| ui.weak(note));
                            return;
                        }
                        egui::ScrollArea::vertical()
                            .max_height(row_height * ROWS as f32)
                            .min_scrolled_height(0.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                for (row, action) in self.items().iter().enumerate() {
                                    let selected = row == self.selected;
                                    let size = egui::vec2(width, row_height);
                                    let (rect, response) =
                                        ui.allocate_exact_size(size, Sense::CLICK);
                                    response.widget_info(|| {
                                        egui::WidgetInfo::selected(
                                            egui::Role::ListBoxOption,
                                            true,
                                            selected,
                                            &action.title,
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
                                        chosen = Some(action.item.clone());
                                    }
                                    let painter =
                                        ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
                                    let text = painter.layout_no_wrap(
                                        action.title.clone(),
                                        font.clone(),
                                        palette.strong,
                                    );
                                    let y = rect.center().y - text.size().y / 2.0;
                                    painter.galley(
                                        egui::pos2(rect.left() + padding, y),
                                        text,
                                        palette.strong,
                                    );
                                }
                            });
                    });
            });
        self.rect = Some(shown.response.rect);
        chosen
    }
}
