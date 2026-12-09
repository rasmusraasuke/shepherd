use eframe::egui::{self, Key, RichText};

use crate::editor::buffer::Pos;

#[derive(Clone, Debug, PartialEq)]
pub struct Symbol {
    pub at: Pos,
    pub depth: usize,
    pub label: String,
}

pub struct Outline {
    items: Vec<Symbol>,
    query: String,
    chosen: usize,
    pub rect: Option<egui::Rect>,
}

pub enum Outcome {
    None,
    Jump(Pos),
    Closed,
}

impl Outline {
    pub fn new(items: Vec<Symbol>) -> Self {
        Self {
            items,
            query: String::new(),
            chosen: 0,
            rect: None,
        }
    }

    fn shown(&self) -> Vec<&Symbol> {
        let query = self.query.to_lowercase();
        self.items
            .iter()
            .filter(|symbol| query.is_empty() || symbol.label.to_lowercase().contains(&query))
            .collect()
    }

    fn choose(&mut self, step: isize) {
        let last = self.shown().len().saturating_sub(1);
        let chosen = self.chosen as isize + step;
        self.chosen = chosen.clamp(0, last as isize) as usize;
    }

    pub fn key(&mut self, event: &egui::Event) -> Outcome {
        match event {
            egui::Event::Key {
                key, pressed: true, ..
            } => match key {
                Key::Escape => Outcome::Closed,
                Key::Enter => self
                    .shown()
                    .get(self.chosen)
                    .map_or(Outcome::None, |symbol| Outcome::Jump(symbol.at)),
                Key::ArrowDown => {
                    self.choose(1);
                    Outcome::None
                }
                Key::ArrowUp => {
                    self.choose(-1);
                    Outcome::None
                }
                Key::Backspace => {
                    self.query.pop();
                    self.chosen = 0;
                    Outcome::None
                }
                _ => Outcome::None,
            },
            egui::Event::Text(text) => {
                self.query.push_str(text);
                self.chosen = 0;
                Outcome::None
            }
            _ => Outcome::None,
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, at: egui::Pos2) -> Option<Pos> {
        let shown: Vec<Symbol> = self.shown().into_iter().cloned().collect();
        let mut clicked = None;
        let room = ui.ctx().content_rect();
        let shown = egui::Area::new(ui.scope_id().with("outline"))
            .order(egui::Order::Foreground)
            .fixed_pos(at)
            .constrain_to(room)
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_width(420.0);
                    egui::ScrollArea::vertical()
                        .max_height(300.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            let hint = if self.query.is_empty() {
                                RichText::new("Outline").weak()
                            } else {
                                RichText::new(self.query.as_str()).strong()
                            };
                            ui.label(hint);
                            ui.separator();
                            for (index, symbol) in shown.iter().enumerate() {
                                ui.horizontal(|ui| {
                                    ui.add_space(symbol.depth as f32 * 14.0);
                                    let label = RichText::new(symbol.label.as_str()).monospace();
                                    if ui.selectable_label(index == self.chosen, label).clicked() {
                                        clicked = Some(symbol.at);
                                    }
                                });
                            }
                        });
                })
            });
        self.rect = Some(shown.response.rect);
        clicked
    }
}
