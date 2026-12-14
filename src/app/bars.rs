use eframe::egui::containers::menu::{MenuButton, MenuConfig};
use eframe::egui::{self, PopupCloseBehavior, RichText, Sense, ViewportCommand};

use super::workspace::{Sidebar, Tab};
use super::{Action, App};
use crate::panels::file_tree::FileLook;
use crate::panels::flow;
use crate::review;
use crate::run;
use crate::ui::icons::{self, Icon};
use crate::ui::status;
use crate::ui::theme;
use crate::update;

const TITLE_HEIGHT: f32 = 31.0;

pub(super) const TITLE_INSET: i8 = if cfg!(target_os = "macos") { 76 } else { 8 };

const ACTIVITY_ROW: f32 = 40.0;

const STATUS_WIDTH: f32 = 480.0;

const STATUS_GAP: f32 = 8.0;

const STATUS_BAR_HEIGHT: f32 = 24.0;

const RUN_GAP: f32 = 8.0;

impl App {
    pub(super) fn title_bar(&mut self, ui: &mut egui::Ui) {
        let selected = self.selected_run();
        if let Some(name) = &selected {
            self.workspace.run = Some(name.clone());
        }
        let running = selected
            .as_deref()
            .is_some_and(|name| self.run_running(name));
        let mut run_action = None;
        egui::Panel::top("title")
            .resizable(false)
            .exact_size(TITLE_HEIGHT)
            .frame(
                egui::Frame::new()
                    .fill(ui.visuals().panel_fill)
                    .inner_margin(egui::Margin {
                        left: TITLE_INSET,
                        ..Default::default()
                    }),
            )
            .show(ui, |ui| {
                let drag = ui.interact(
                    ui.max_rect(),
                    egui::Id::unique("title drag"),
                    egui::Sense::click_and_drag(),
                );
                if drag.drag_started_by(egui::PointerButton::Primary) {
                    ui.send_viewport_cmd(ViewportCommand::StartDrag);
                }
                if drag.double_clicked() {
                    let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
                    ui.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
                }
                let bar = ui.max_rect();
                let (project, op, left) = ui
                    .horizontal_centered(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        let project = self.projects.ui(ui);
                        let op = self.content.flow.branch_ui(ui);
                        (project, op, ui.min_rect().right())
                    })
                    .inner;
                let mut right = bar.right() - RUN_GAP;
                if !self.content.runs.is_empty() {
                    let area = egui::Rect::from_min_max(
                        egui::pos2(bar.left(), bar.top()),
                        egui::pos2(right, bar.bottom()),
                    );
                    let response = ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(area)
                            .layout(egui::Layout::right_to_left(egui::Align::Center)),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            run_action =
                                run_bar(ui, &self.content.runs, &mut self.workspace.run, running);
                        },
                    );
                    right = response.response.rect.left() - RUN_GAP;
                }
                let middle =
                    egui::Rect::from_x_y_ranges((left + STATUS_GAP)..=right, bar.y_range());
                if let Some(checks) = self.checks.ui(ui, middle) {
                    right = checks.left();
                }
                self.git_activity_ui(ui, bar, left, right);
                if let Some(op) = op {
                    self.content.run(op, ui.ctx());
                }
                if let Some(project) = project
                    && let Err(error) = update::launch(&project)
                {
                    self.projects.fail(error);
                }
            });
        if let Some(action) = run_action {
            self.action = Some(match action {
                RunAction::Run(name) => Action::Run(name),
                RunAction::Stop(name) => Action::StopRun(name),
            });
        }
    }

    fn git_activity_ui(&mut self, ui: &mut egui::Ui, bar: egui::Rect, left: f32, right: f32) {
        let items: Vec<status::Item> = self.content.flow.activity(ui.ctx()).into_iter().collect();
        let start = left + STATUS_GAP;
        let end = (start + STATUS_WIDTH).min(right - STATUS_GAP);
        if end <= start {
            return;
        }
        let area = egui::Rect::from_x_y_ranges(start..=end, bar.y_range());
        if status::ui(ui, &items, area, egui::Align::Min).is_some() {
            self.content.flow.dismiss();
        }
    }

    pub(super) fn status_bar(&mut self, ui: &mut egui::Ui) {
        let mut items = Vec::new();
        if let update::Phase::Downloading(release) = self.updates.phase() {
            items.push(status::Item::busy(format!(
                "Downloading Shepherd {}…",
                release.version()
            )));
        }
        items.extend(self.content.open_files.statuses());
        egui::Panel::bottom("status")
            .resizable(false)
            .exact_size(STATUS_BAR_HEIGHT)
            .frame(
                egui::Frame::new()
                    .fill(ui.visuals().panel_fill)
                    .inner_margin(egui::Margin::symmetric(8, 0)),
            )
            .show(ui, |ui| {
                let area = ui.max_rect();
                status::ui(ui, &items, area, egui::Align::Max);
            });
    }

    pub(super) fn update_bar(&mut self, ui: &mut egui::Ui) {
        let phase = self.updates.phase();
        let build = self.build.changed();
        if !build {
            ui.ctx().request_repaint_after(update::CHECK);
        }
        if matches!(
            phase,
            update::Phase::Idle | update::Phase::Checking | update::Phase::Downloading(_)
        ) && !build
        {
            return;
        }
        egui::Panel::bottom("update")
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(ui.visuals().panel_fill)
                    .inner_margin(egui::Margin::symmetric(12, 6)),
            )
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| match &phase {
                    update::Phase::Ready(release) => {
                        let install = update::bundled().is_some();
                        ui.label(if install {
                            format!("Shepherd {} is ready to install.", release.version())
                        } else {
                            format!("Shepherd {} has been downloaded.", release.version())
                        });
                        if install {
                            if ui.add(theme::primary(ui, "Restart and update")).clicked() {
                                match self.updates.install() {
                                    Ok(()) => self.restart_now(ui.ctx()),
                                    Err(e) => self.updates.fail(e),
                                }
                            }
                        } else if ui.add(theme::primary(ui, "Show the download")).clicked()
                            && let Err(e) = self.updates.reveal()
                        {
                            self.updates.fail(e);
                        }
                        if ui.add(theme::quiet("Later")).clicked() {
                            self.updates.dismiss();
                        }
                    }
                    update::Phase::Failed(error) => {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                        if ui.add(theme::quiet("Dismiss")).clicked() {
                            self.updates.dismiss();
                        }
                    }
                    update::Phase::Idle
                    | update::Phase::Checking
                    | update::Phase::Downloading(_) => {
                        if build {
                            ui.label("A new build of Shepherd is on disk.");
                            if ui
                                .add(theme::primary(ui, "Restart"))
                                .on_hover_text(
                                    "Files and the layout are saved. Terminals and running agents close.",
                                )
                                .clicked()
                            {
                                self.restart_now(ui.ctx());
                            }
                            if ui.add(theme::quiet("Later")).clicked() {
                                self.build.dismiss();
                            }
                        }
                    }
                });
            });
    }

    fn restart_now(&mut self, ctx: &egui::Context) {
        self.content.open_files.save_all();
        self.save_layout();
        match update::launch(&self.content.root) {
            Ok(()) => ctx.send_viewport_cmd(ViewportCommand::Close),
            Err(e) => self.updates.fail(e),
        }
    }

    pub(super) fn activity_bar(&mut self, ui: &mut egui::Ui) {
        let width = ui.available_width();
        let button = |ui: &mut egui::Ui, icon: Icon, label: &str, chosen: bool| {
            let (rect, response) =
                ui.allocate_exact_size(egui::vec2(width, ACTIVITY_ROW), egui::Sense::click());
            response.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::Button, true, chosen, label)
            });
            let visuals = ui.visuals();
            let color = if chosen || response.hovered() {
                visuals.strong_text_color()
            } else {
                visuals.weak_text_color()
            };
            if chosen {
                let bar = egui::Rect::from_min_size(
                    rect.left_top() + egui::vec2(0.0, 8.0),
                    egui::vec2(2.0, rect.height() - 16.0),
                );
                ui.painter()
                    .rect_filled(bar, 1.0, theme::palette(visuals.dark_mode).accent);
            }
            icons::paint(ui.painter(), rect.center(), icons::BAR_SIZE, icon, color);
            response.on_hover_text(label).clicked()
        };
        ui.add_space(6.0);
        for (sidebar, icon, label) in [
            (Sidebar::Files, Icon::Files, "Files"),
            (Sidebar::Changes, Icon::Review, "Changes"),
            (Sidebar::History, Icon::History, "History"),
        ] {
            let chosen = self.workspace.sidebar_open && self.workspace.sidebar == sidebar;
            if button(ui, icon, label, chosen) {
                self.workspace.toggle_sidebar(sidebar);
            }
        }
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
            ui.add_space(6.0);
            if button(ui, Icon::Keys, "Keyboard shortcuts", self.show_keys) {
                self.show_keys = true;
            }
        });
    }

    pub(super) fn sidebar(&mut self, ui: &mut egui::Ui) {
        ui.set_min_width(ui.available_width());
        ui.add_space(8.0);
        if let Some(error) = &self.content.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        match self.workspace.sidebar {
            Sidebar::Files => {
                let dark_mode = ui.visuals().dark_mode;
                let review = &self.content.review;
                let look = |path: &str| FileLook {
                    color: review
                        .status(path)
                        .map(|status| review::status_color(status, dark_mode)),
                    ..Default::default()
                };
                let mut history = None;
                let mut menu = |ui: &mut egui::Ui, path: &str| {
                    if ui.button("History").clicked() {
                        history = Some(path.to_string());
                        ui.close();
                    }
                };
                if let Some(path) = self.content.file_tree.ui(
                    ui,
                    &mut self.workspace.expanded_dirs,
                    None,
                    look,
                    Some(&mut menu),
                    None,
                ) {
                    self.action = Some(Action::Open(Tab::File(path), 0));
                }
                if let Some(path) = history {
                    self.action = Some(Action::FileHistory(path));
                }
            }
            Sidebar::Changes => {
                let agents = self.draft_agents();
                let choice = &mut self.workspace.draft_agent;
                let content = &mut self.content;
                match content.flow.ui(
                    ui,
                    content.review.progress(),
                    &agents,
                    &self.agents,
                    &self.models,
                    choice,
                ) {
                    Some(flow::Outcome::Run(op)) => content.run(op, ui.ctx()),
                    Some(flow::Outcome::Draft { text }) => {
                        self.action = Some(Action::Draft { text })
                    }
                    Some(flow::Outcome::Mark(reviewed)) => {
                        content.review.set_reviewed("", reviewed, ui.ctx())
                    }
                    None => {}
                }
                let selected = self
                    .workspace
                    .last_review
                    .as_ref()
                    .and_then(Tab::working_path);
                if let Some(path) = self.content.review.tree_ui(
                    ui,
                    &mut self.workspace.collapsed_changes,
                    selected,
                    true,
                ) {
                    let new_tab = ui.input(|i| i.modifiers.command);
                    self.action = Some(Action::Review { path, new_tab });
                }
            }
            Sidebar::History => self.history_sidebar(ui),
        }
    }

    fn history_sidebar(&mut self, ui: &mut egui::Ui) {
        use crate::panels::history::Outcome;
        if let Some(outcome) = self.content.history.ui(ui) {
            let Outcome::Open {
                range,
                label,
                file,
                new_tab,
            } = outcome;
            self.action = Some(Action::OpenCommit {
                range,
                label,
                file,
                new_tab,
            });
        }
        let selected = self.content.history.selected();
        let Some((range, label)) =
            selected.map(|(range, label)| (range.clone(), label.to_string()))
        else {
            return;
        };
        ui.add_space(6.0);
        ui.separator();
        ui.add_space(4.0);
        self.content.history.details_ui(ui);
        let Some(review) = self.content.commits.get_mut(&range) else {
            return;
        };
        ui.add_space(6.0);
        ui.separator();
        ui.add_space(4.0);
        let current = match &self.workspace.last_review {
            Some(Tab::CommitReview {
                path, range: shown, ..
            }) if *shown == range => path.as_deref(),
            _ => None,
        };
        if let Some(path) =
            review.tree_ui(ui, &mut self.workspace.collapsed_changes, current, false)
        {
            let new_tab = ui.input(|i| i.modifiers.command);
            self.action = Some(Action::OpenCommit {
                range,
                label,
                file: Some(path),
                new_tab,
            });
        }
    }
}

pub(super) enum RunAction {
    Run(String),
    Stop(String),
}

fn run_bar(
    ui: &mut egui::Ui,
    configurations: &[run::Configuration],
    selected: &mut Option<String>,
    running: bool,
) -> Option<RunAction> {
    if configurations.is_empty() {
        return None;
    }
    let name = selected
        .clone()
        .filter(|name| {
            configurations
                .iter()
                .any(|configuration| configuration.name == *name)
        })
        .unwrap_or_else(|| configurations[0].name.clone());
    *selected = Some(name.clone());
    let stop = icon_button(ui, Icon::Stop, "Stop", running).then(|| RunAction::Stop(name.clone()));
    let run = icon_button(ui, Icon::Play, "Run", true).then(|| RunAction::Run(name.clone()));
    let button = theme::dropdown(RichText::new(name.as_str()).strong()).truncate();
    let config = MenuConfig::new().close_behavior(PopupCloseBehavior::CloseOnClickOutside);
    let (response, _) = MenuButton::from_button(button).config(config).ui(ui, |ui| {
        for configuration in configurations {
            if ui
                .selectable_label(configuration.name == name, &configuration.name)
                .clicked()
            {
                *selected = Some(configuration.name.clone());
                ui.close();
            }
        }
    });
    theme::caret(ui, &response);
    response.on_hover_text("Run configurations");
    run.or(stop)
}

fn icon_button(ui: &mut egui::Ui, icon: Icon, label: &str, enabled: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(24.0, 20.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    let color = if enabled {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    if enabled && response.hovered() {
        ui.painter()
            .rect_filled(rect, 3.0, ui.visuals().widgets.hovered.bg_fill);
    }
    icons::paint(ui.painter(), rect.center(), 14.0, icon, color);
    response.on_hover_text(label).clicked() && enabled
}
