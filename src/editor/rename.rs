use eframe::egui::text::{CCursor, CCursorRange};
use eframe::egui::{self, Key};

use super::buffer::{Buffer, Pos, name_at, name_cols_at};
use super::code::CodeStyle;

const MIN_WIDTH: f32 = 240.0;

pub struct Rename {
    pub start: Pos,
    pub end: Pos,
    name: String,
    focus: bool,
    waiting: bool,
    error: Option<String>,
}

pub enum Outcome {
    None,
    Rename(Pos, String),
    Cancel,
}

impl Rename {
    pub fn at(buffer: &Buffer) -> Option<Self> {
        let cursor = buffer.cursor();
        let line = &buffer.lines()[cursor.line];
        let cols = name_cols_at(line, cursor.col)?;
        Some(Self {
            start: Pos::new(cursor.line, cols.start),
            end: Pos::new(cursor.line, cols.end),
            name: name_at(line, cursor.col),
            focus: true,
            waiting: false,
            error: None,
        })
    }

    pub fn failed(&mut self, error: String) {
        self.waiting = false;
        self.error = Some(error);
        self.focus = true;
    }

    pub fn ui(&mut self, ui: &egui::Ui, id: egui::Id, word: egui::Rect) -> Outcome {
        let style = CodeStyle::new(ui);
        let screen = ui.ctx().content_rect().shrink(4.0);
        let width = (word.width() + style.digit_width * 12.0)
            .max(MIN_WIDTH)
            .min(screen.width());
        let left = word.left().min(screen.right() - width).max(screen.left());
        let mut outcome = Outcome::None;
        egui::Area::new(id.with("rename"))
            .order(egui::Order::Foreground)
            .fixed_pos(egui::pos2(left, word.bottom() + 2.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_width(width);
                    let output = egui::TextEdit::singleline(&mut self.name)
                        .hint_text("New name")
                        .font(style.font.clone())
                        .desired_width(f32::INFINITY)
                        .interactive(!self.waiting)
                        .show(ui);
                    let response = output.response;
                    if std::mem::take(&mut self.focus) {
                        response.request_focus();
                        let mut state = output.state;
                        let all = CCursorRange::two(
                            CCursor::new(0),
                            CCursor::new(self.name.chars().count()),
                        );
                        state.cursor.set_char_range(Some(all));
                        state.store(ui.ctx(), response.id);
                    }
                    if response.changed() {
                        self.error = None;
                    }
                    if response.lost_focus() && !self.waiting {
                        outcome = if ui.input(|i| i.key_pressed(Key::Enter))
                            && !self.name.trim().is_empty()
                        {
                            self.waiting = true;
                            Outcome::Rename(self.start, self.name.trim().to_string())
                        } else {
                            Outcome::Cancel
                        };
                    }
                    match &self.error {
                        Some(error) => {
                            ui.colored_label(ui.visuals().error_fg_color, error);
                        }
                        None if self.waiting => {
                            ui.weak("Renaming…");
                        }
                        None => {
                            ui.weak("Enter to rename, Esc to cancel");
                        }
                    }
                });
            });
        outcome
    }
}
