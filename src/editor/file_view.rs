use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{self, Key, Modifiers};

use crate::editor::buffer::{Buffer, Pos};
use crate::editor::highlight::{Highlighter, RunTarget};
use crate::editor::image_view::{ImageView, Source};
use crate::editor::{Ask, Editor};
use crate::git::{Commit, Hunk, Repo};
use crate::lsp::completion::TextEdit;
use crate::lsp::install::Installer;
use crate::lsp::{Change, Diagnostic, Event, Lsp, OnDisk};
use crate::panels::search::{FileFound, Reveal};
use crate::panels::usages::Usages;
use crate::review::line_diff;
use crate::ui::icons::FileType;

const MAX_SIZE: u64 = 20 * 1024 * 1024;

const SAVE_DELAY: Duration = Duration::from_millis(500);

pub struct OpenFiles {
    root: PathBuf,
    repo: Option<Repo>,
    head: String,
    files: HashMap<String, OpenFile>,
    last_active: Option<String>,
    commit_to_open: Option<String>,
    lsp: Lsp,
    reveal: Option<Reveal>,
    usages: Option<(String, Usages)>,
    run_request: Option<(String, RunTarget)>,
    save_request: Option<(String, RunTarget)>,
    moved: Vec<(String, String)>,
    deleted: Vec<String>,
}

pub struct Selection {
    pub path: String,
    pub start: Pos,
    pub end: Pos,
    pub text: String,
}

struct OpenFile {
    path: PathBuf,
    kind: FileType,
    preview: Option<ImageView>,
    modified: Option<SystemTime>,
    buffer: Result<Buffer, String>,
    highlighter: Option<Highlighter>,
    editor: Editor,
    edited: (u64, Instant),
    save_error: Option<String>,
    blame: Option<Result<Vec<Commit>, String>>,
    committed: Option<Vec<String>>,
    changes: Vec<Hunk>,
    changes_for: Option<u64>,
}

impl OpenFiles {
    pub fn new(root: PathBuf) -> Self {
        let repo = Repo::open(&root).ok();
        let head = repo.as_ref().map(Repo::head).unwrap_or_default();
        Self {
            lsp: Lsp::new(root.clone()),
            root,
            repo,
            head,
            files: HashMap::new(),
            last_active: None,
            commit_to_open: None,
            reveal: None,
            usages: None,
            run_request: None,
            save_request: None,
            moved: Vec::new(),
            deleted: Vec::new(),
        }
    }

    pub fn start_language_servers(
        &mut self,
        ctx: egui::Context,
        installer: Installer,
        env: Vec<(String, String)>,
    ) {
        self.lsp.enable(ctx, installer, env);
    }

    #[cfg(test)]
    pub fn connect_language_server(&mut self, language: &'static str, server: crate::lsp::Server) {
        self.lsp.connect(language, server);
    }

    pub fn stop_language_servers(&mut self) {
        self.lsp.shutdown();
    }

    pub fn diagnostics(&self, path: Option<&str>) -> String {
        self.lsp.report(path)
    }

    pub fn has_server(&self, path: &str) -> bool {
        self.lsp.has_server(path)
    }

    pub fn problems(&self, path: &str) -> Arc<Vec<Diagnostic>> {
        self.lsp.diagnostics(path)
    }

    pub fn go_to_definition(&mut self, path: &str, pos: Pos) {
        self.lsp.definition(path, pos);
    }

    pub fn find_usages(&mut self, path: &str, pos: Pos) {
        self.lsp.usages(path, pos);
    }

    pub fn statuses(&self) -> Vec<crate::ui::status::Item> {
        self.lsp.statuses()
    }

    pub fn problem_count(&self) -> usize {
        self.lsp.problem_count()
    }

    pub fn take_reveal(&mut self) -> Option<Reveal> {
        self.reveal.take()
    }

    pub fn take_usages(&mut self, path: &str) -> Option<Usages> {
        self.usages
            .take_if(|(asked_in, _)| asked_in == path)
            .map(|(_, usages)| usages)
    }

    fn found_usages(&mut self, path: String, name: String, found: Vec<FileFound>) {
        match found.as_slice() {
            [file] if file.found.len() == 1 => {
                let found = &file.found[0];
                self.reveal = Some(Reveal {
                    path: file.path.clone(),
                    start: Pos::new(found.line, found.cols.start),
                    end: Pos::new(found.line, found.cols.start),
                    focus: true,
                });
            }
            _ => self.usages = Some((path, Usages::new(name, found))),
        }
    }

    pub fn take_moved(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.moved)
    }

    pub fn take_deleted(&mut self) -> Vec<String> {
        std::mem::take(&mut self.deleted)
    }

    fn forget_deleted(&mut self, deleted: &str) {
        let open: Vec<String> = self
            .files
            .keys()
            .filter(|path| is_within(path, deleted))
            .cloned()
            .collect();
        for path in open {
            self.files.remove(&path);
            self.lsp.close(&path);
        }
        if self
            .last_active
            .as_deref()
            .is_some_and(|path| is_within(path, deleted))
        {
            self.last_active = None;
        }
        self.deleted.push(deleted.to_string());
    }

    pub fn files_on_disk(&mut self, stamps: &[(String, SystemTime)]) {
        self.lsp.files_on_disk(stamps);
    }

    fn apply_changes(&mut self, changes: Vec<Change>) -> Result<(), String> {
        let mut failed = Vec::new();
        let mut on_disk = Vec::new();
        for change in changes {
            let (path, done) = match change {
                Change::Edit { path, edits } => {
                    let done = self.apply_edits(&path, edits);
                    if done == Ok(true) {
                        on_disk.push((path.clone(), OnDisk::Changed));
                    }
                    (path, done.map(|_| ()))
                }
                Change::Create { path, overwrite } => {
                    let file = self.root.join(&path);
                    let done = if file.exists() && !overwrite {
                        Ok(())
                    } else {
                        on_disk.push((path.clone(), OnDisk::Created));
                        create_parent(&file).and_then(|()| fs::write(&file, ""))
                    };
                    (path, done.map_err(|e| e.to_string()))
                }
                Change::Rename {
                    from,
                    to,
                    overwrite,
                } => {
                    let done = self.move_file(&from, &to, overwrite);
                    if done.is_ok() {
                        on_disk.push((from.clone(), OnDisk::Deleted));
                        on_disk.push((to, OnDisk::Created));
                    }
                    (from, done)
                }
                Change::Delete { path } => {
                    let file = self.root.join(&path);
                    let done = match fs::metadata(&file) {
                        Err(_) => Ok(()),
                        Ok(meta) if meta.is_dir() => fs::remove_dir_all(&file),
                        Ok(_) => fs::remove_file(&file),
                    };
                    if done.is_ok() {
                        self.forget_deleted(&path);
                    }
                    on_disk.push((path.clone(), OnDisk::Deleted));
                    (path, done.map_err(|e| e.to_string()))
                }
            };
            if done.is_err() {
                failed.push(path);
            }
        }
        self.lsp.changed_on_disk(&on_disk);
        match failed.as_slice() {
            [] => Ok(()),
            _ => Err(format!("Cannot change {}", failed.join(", "))),
        }
    }

    fn apply_edits(&mut self, path: &str, edits: Vec<TextEdit>) -> Result<bool, String> {
        let edits: Vec<(Pos, Pos, String)> = edits
            .into_iter()
            .map(|edit| (edit.start, edit.end, edit.text))
            .collect();
        if let Some(Ok(buffer)) = self.files.get_mut(path).map(|file| &mut file.buffer) {
            buffer.apply_keeping_cursor(&edits);
            return Ok(false);
        }
        let file = self.root.join(path);
        let mut buffer = Buffer::new(&read(&file)?);
        buffer.apply(&edits, usize::MAX, 0..0);
        fs::write(&file, buffer.text()).map_err(|e| e.to_string())?;
        Ok(true)
    }

    fn move_file(&mut self, from: &str, to: &str, overwrite: bool) -> Result<(), String> {
        let target = self.root.join(to);
        if target.exists() && !overwrite {
            return Err(format!("{to} already exists"));
        }
        if let Some(file) = self.files.get_mut(from) {
            file.save(self.repo.as_ref());
        }
        create_parent(&target)
            .and_then(|()| fs::rename(self.root.join(from), &target))
            .map_err(|e| e.to_string())?;
        if let Some(mut file) = self.files.remove(from) {
            self.lsp.close(from);
            file.modified = modified(&target);
            file.path = target;
            self.files.insert(to.to_string(), file);
            if self.last_active.as_deref() == Some(from) {
                self.last_active = Some(to.to_string());
            }
        }
        self.moved.push((from.to_string(), to.to_string()));
        Ok(())
    }

    pub fn poll_language_servers(&mut self) {
        for (path, file) in &self.files {
            if let Ok(buffer) = &file.buffer {
                self.lsp.sync(path, buffer);
            }
        }
        for event in self.lsp.poll() {
            match event {
                Event::Hover { path, pos, text } => {
                    if let Some(file) = self.files.get_mut(&path) {
                        file.editor.set_hover_text(pos, Path::new(&path), &text);
                    }
                }
                Event::Completion {
                    path,
                    pos,
                    items,
                    incomplete,
                } => {
                    if let Some(file) = self.files.get_mut(&path) {
                        file.editor
                            .set_completions(pos, Path::new(&path), items, incomplete);
                    }
                }
                Event::Resolved {
                    path,
                    pos,
                    index,
                    item,
                } => {
                    if let Some(file) = self.files.get_mut(&path) {
                        file.editor.set_resolved(pos, index, &item);
                    }
                }
                Event::Usages { path, name, found } => self.found_usages(path, name, found),
                Event::Renamed { path, changes } => {
                    let moved = self.moved.len();
                    let error = changes
                        .and_then(|changes| self.apply_changes(changes))
                        .err();
                    let path = self.moved[moved..].iter().fold(path, |path, (from, to)| {
                        if path == *from { to.clone() } else { path }
                    });
                    if let Some(file) = self.files.get_mut(&path) {
                        file.editor.renamed(error);
                    }
                }
                Event::Actions { path, pos, actions } => {
                    if let Some(file) = self.files.get_mut(&path) {
                        file.editor.set_actions(pos, actions);
                    }
                }
                Event::Apply { path, changes } => {
                    if let Err(error) = self.apply_changes(changes)
                        && let Some(file) = path
                            .or_else(|| self.last_active.clone())
                            .and_then(|path| self.files.get_mut(&path))
                    {
                        file.editor.failed(error);
                    }
                }
                Event::Failed { path, message } => {
                    if let Some(file) = self.files.get_mut(&path) {
                        file.editor.failed(message);
                    }
                }
                Event::Definition { path, start, .. } => {
                    self.reveal = Some(Reveal {
                        path,
                        start,
                        end: start,
                        focus: true,
                    });
                }
            }
        }
        for (path, file) in &mut self.files {
            file.editor
                .set_language_server(self.lsp.has_server(path), self.lsp.diagnostics(path));
            if let Some(target) = file.editor.take_run_request() {
                self.run_request = Some((path.clone(), target));
            }
            if let Some(target) = file.editor.take_save_request() {
                self.save_request = Some((path.clone(), target));
            }
            if let Some(pos) = file.editor.take_hover_request() {
                self.lsp.hover(path, pos);
            }
            if let Some(pos) = file.editor.take_definition_request() {
                self.lsp.definition(path, pos);
            }
            if let Some(pos) = file.editor.take_usages_request() {
                self.lsp.usages(path, pos);
            }
            if let Some((pos, name)) = file.editor.take_rename_request() {
                self.lsp.rename(path, pos, &name);
            }
            for ask in file.editor.take_asks() {
                match (ask, &file.buffer) {
                    (Ask::Format, Ok(buffer)) => {
                        self.lsp
                            .format(path, buffer.selection(), buffer.indent_unit())
                    }
                    (Ask::Actions(start, end), _) => self.lsp.code_actions(path, start, end),
                    (Ask::OrganizeImports, _) => self.lsp.organize_imports(path),
                    (Ask::Run(action), _) => self.lsp.run_action(path, action),
                    (Ask::Format, Err(_)) => {}
                }
            }
            if let Some(pos) = file.editor.take_completion_request() {
                self.lsp.complete(path, pos);
            }
            if let Some((pos, index, item)) = file.editor.take_resolve_request() {
                self.lsp.resolve(path, pos, index, item);
            }
        }
    }

    fn file(&mut self, path: &str) -> &mut OpenFile {
        let (root, repo) = (&self.root, self.repo.as_ref());
        self.files.entry(path.to_string()).or_insert_with(|| {
            let outside = Path::new(path).is_absolute();
            let committed = repo
                .filter(|repo| !outside && !repo.is_ignored(path))
                .map(|repo| repo.content_at("HEAD", path).unwrap_or_default());
            let mut file = OpenFile::open(root.join(path), committed);
            file.editor.set_read_only(outside);
            file
        })
    }

    pub fn text(
        &mut self,
        path: &str,
        missing_is_empty: bool,
    ) -> Result<(&mut Buffer, Option<&mut Highlighter>), &str> {
        let file = self.file(path);
        if missing_is_empty && file.buffer.is_err() && !file.path.exists() {
            file.buffer = Ok(Buffer::new(""));
        }
        match &mut file.buffer {
            Ok(buffer) => Ok((buffer, file.highlighter.as_mut())),
            Err(message) => Err(message),
        }
    }

    pub fn focus(&mut self, path: &str) {
        self.file(path).editor.focus();
    }

    pub fn selected_text(&self) -> Option<String> {
        let file = self.files.values().find(|file| file.editor.is_active())?;
        file.buffer
            .as_ref()
            .ok()?
            .selected_text()
            .filter(|text| !text.contains('\n'))
    }

    pub fn selection(&self) -> Option<Selection> {
        let path = self.last_active.as_ref()?;
        let buffer = self.files.get(path)?.buffer.as_ref().ok()?;
        let (start, end) = buffer
            .selection()
            .unwrap_or((buffer.cursor(), buffer.cursor()));
        Some(Selection {
            path: path.clone(),
            start,
            end,
            text: buffer.selected_text().unwrap_or_default(),
        })
    }

    pub fn reveal(&mut self, path: &str, start: Pos, end: Pos, focus: bool) {
        let file = self.file(path);
        if let Ok(buffer) = &mut file.buffer {
            buffer.select(start, end);
            file.editor.reveal(focus);
        }
    }

    pub fn reload_changed(&mut self) {
        let repo = self.repo.as_ref();
        for file in self.files.values_mut() {
            file.reload_if_changed(repo);
        }
    }

    pub fn set_head(&mut self, head: &str) {
        if self.head == head {
            return;
        }
        self.head = head.to_string();
        let (root, repo) = (&self.root, self.repo.as_ref());
        for file in self
            .files
            .values_mut()
            .filter(|file| file.committed.is_some())
        {
            file.committed = repo.map(|repo| {
                let path = file
                    .path
                    .strip_prefix(root)
                    .unwrap_or(&file.path)
                    .to_string_lossy();
                repo.content_at("HEAD", &path)
                    .unwrap_or_default()
                    .lines()
                    .map(str::to_string)
                    .collect()
            });
            file.changes_for = None;
            file.update_changes();
            if file.blame.is_some() {
                file.refresh_blame(repo);
            }
        }
    }

    pub fn reload(&mut self, path: &str) {
        let Some(file) = self.files.get_mut(path) else {
            return;
        };
        file.buffer = read(&file.path).map(|text| Buffer::new(&text));
        file.modified = modified(&file.path);
        file.save_error = None;
        file.refresh_blame(self.repo.as_ref());
    }

    pub fn take_commit_to_open(&mut self) -> Option<String> {
        self.commit_to_open.take()
    }

    pub fn take_run_request(&mut self) -> Option<(String, RunTarget)> {
        self.run_request.take()
    }

    pub fn take_save_request(&mut self) -> Option<(String, RunTarget)> {
        self.save_request.take()
    }

    pub fn blame_on(&self, path: &str) -> bool {
        self.files
            .get(path)
            .is_some_and(|file| file.blame.is_some())
    }

    pub fn toggle_blame(&mut self, path: &str) {
        let on = self.blame_on(path);
        let blame = if on {
            None
        } else {
            Some(match &self.repo {
                Some(repo) => repo.blame_lines(path),
                None => Err("No git repository".to_string()),
            })
        };
        self.file(path).blame = blame;
    }

    pub fn save_edited(&mut self, ctx: &egui::Context) {
        let repo = self.repo.as_ref();
        for (path, file) in &mut self.files {
            let Ok(buffer) = &file.buffer else { continue };
            if !buffer.is_dirty() {
                continue;
            }
            if file.edited.0 != buffer.revision() {
                file.edited = (buffer.revision(), Instant::now());
            }
            match SAVE_DELAY.checked_sub(file.edited.1.elapsed()) {
                Some(left) => ctx.request_repaint_after(left),
                None => {
                    if file.save(repo) {
                        self.lsp.saved(path);
                    }
                }
            }
        }
    }

    pub fn save_all(&mut self) {
        let repo = self.repo.as_ref();
        for (path, file) in &mut self.files {
            if file.save(repo) {
                self.lsp.saved(path);
            }
        }
    }

    pub fn close(&mut self, path: &str) {
        if let Some(mut file) = self.files.remove(path) {
            if file.save(self.repo.as_ref()) {
                self.lsp.saved(path);
            }
            self.lsp.close(path);
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, path: &str) -> Option<usize> {
        let active = self
            .files
            .get(path)
            .is_some_and(|file| file.editor.is_active());
        if active && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::B))
        {
            self.toggle_blame(path);
        }
        let view = ui.max_rect();
        let file = self.file(path);
        file.update_changes();
        if let Some(error) = &file.save_error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        if let Some(Err(error)) = &file.blame {
            ui.colored_label(ui.visuals().error_fg_color, error.as_str());
        }
        let annotations = file
            .blame
            .as_ref()
            .and_then(|blame| blame.as_ref().ok())
            .map(Vec::as_slice);
        let blame_on = file.blame.is_some();
        let mut toggle = false;
        let mut open_commit = None;
        let mut label = None;
        let (code, picture) = ui
            .available_rect_before_wrap()
            .split_left_right_at_fraction(0.5);
        let line = match &mut file.buffer {
            Ok(buffer) => {
                let review = file.editor.is_active()
                    && ui.input_mut(|i| {
                        i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::R)
                    });
                let mut show = |ui: &mut egui::Ui| {
                    file.editor.ui(
                        ui,
                        path,
                        buffer,
                        file.highlighter.as_mut(),
                        annotations,
                        &file.changes,
                        blame_on,
                        &mut toggle,
                        &mut open_commit,
                    )
                };
                match &mut file.preview {
                    Some(preview) => {
                        ui.scope_builder(egui::UiBuilder::new().max_rect(code), show);
                        ui.painter().vline(
                            picture.left(),
                            picture.y_range(),
                            ui.visuals().widgets.noninteractive.bg_stroke,
                        );
                        let dir = file.path.parent().map(Path::to_path_buf);
                        label = ui
                            .scope_builder(egui::UiBuilder::new().max_rect(picture), |ui| {
                                preview.ui(ui, buffer.revision(), || Source::Svg {
                                    text: buffer.text(),
                                    dir,
                                })
                            })
                            .inner;
                    }
                    None => show(ui),
                }
                let line = review.then(|| buffer.cursor().line);
                if review {
                    ui.memory_mut(|m| m.focused().map(|id| m.surrender_focus(id)));
                }
                if file.editor.is_active() {
                    self.last_active = Some(path.to_string());
                }
                line
            }
            Err(_) if file.kind == FileType::Image => {
                let key = file
                    .modified
                    .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
                    .map_or(0, |time| time.as_nanos() as u64);
                let path = file.path.clone();
                label = file
                    .preview
                    .as_mut()
                    .and_then(|preview| preview.ui(ui, key, || Source::File(path)));
                None
            }
            Err(message) => {
                ui.centered_and_justified(|ui| ui.weak(message.as_str()));
                None
            }
        };
        self.commit_to_open = open_commit;
        if toggle {
            self.toggle_blame(path);
        }
        if let Some(label) = label {
            label_ui(ui, view, &label);
        }
        line
    }
}

fn label_ui(ui: &egui::Ui, view: egui::Rect, label: &str) {
    let margin = egui::vec2(10.0, 8.0);
    let galley = ui.painter().layout(
        label.to_string(),
        egui::TextStyle::Small.resolve(ui.style()),
        ui.visuals().weak_text_color(),
        (view.width() * 0.8).min(520.0),
    );
    let size = galley.size() + margin * 2.0;
    let rect = egui::Rect::from_min_size(view.max - size - egui::vec2(12.0, 12.0), size);
    let painter = ui.painter().with_clip_rect(view);
    painter.rect(
        rect,
        6.0,
        ui.visuals().panel_fill,
        egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color),
        egui::StrokeKind::Inside,
    );
    painter.galley(rect.min + margin, galley, ui.visuals().weak_text_color());
    ui.interact(
        rect,
        ui.scope_id().with("corner-label"),
        egui::Sense::hover(),
    )
    .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, label));
}

impl OpenFile {
    fn open(path: PathBuf, committed: Option<String>) -> Self {
        let kind = FileType::of(&path.to_string_lossy());
        let buffer = match kind {
            FileType::Image => Err("An image has no text".to_string()),
            _ => read(&path).map(|text| Buffer::new(&text)),
        };
        let highlighter = Highlighter::for_path(&path);
        Self {
            kind,
            preview: matches!(kind, FileType::Svg | FileType::Image).then(ImageView::default),
            modified: modified(&path),
            buffer,
            highlighter,
            editor: Editor::default(),
            edited: (0, Instant::now()),
            save_error: None,
            blame: None,
            committed: committed.map(|text| text.lines().map(str::to_string).collect()),
            changes: Vec::new(),
            changes_for: None,
            path,
        }
    }

    fn update_changes(&mut self) {
        let (Some(committed), Ok(buffer)) = (&self.committed, &self.buffer) else {
            self.changes.clear();
            self.changes_for = None;
            return;
        };
        let revision = buffer.revision();
        if self.changes_for == Some(revision) {
            return;
        }
        let lines = buffer.lines();
        let work = &lines[..lines.len() - lines.last().is_some_and(String::is_empty) as usize];
        self.changes = line_diff::diff(committed, work);
        self.changes_for = Some(revision);
    }

    fn save(&mut self, repo: Option<&Repo>) -> bool {
        let Ok(buffer) = &mut self.buffer else {
            return false;
        };
        if !buffer.is_dirty() {
            return false;
        }
        self.edited = (buffer.revision(), Instant::now());
        match fs::write(&self.path, buffer.text()) {
            Ok(()) => {
                buffer.mark_saved();
                self.save_error = None;
                self.modified = modified(&self.path);
                self.refresh_blame(repo);
                true
            }
            Err(e) => {
                self.save_error = Some(format!("Cannot save file: {e}"));
                false
            }
        }
    }

    fn reload_if_changed(&mut self, repo: Option<&Repo>) {
        let on_disk = modified(&self.path);
        if on_disk == self.modified {
            return;
        }
        self.modified = on_disk;
        if self.kind == FileType::Image {
            return;
        }
        let mut reloaded = false;
        match (&mut self.buffer, read(&self.path)) {
            (Ok(buffer), Ok(text)) if buffer.text() == text => {}
            (Ok(buffer), _) if buffer.is_dirty() => {}
            (Ok(buffer), Ok(text)) => {
                buffer.set_text(&text);
                buffer.mark_saved();
                reloaded = true;
            }
            (_, read) => {
                self.buffer = read.map(|text| Buffer::new(&text));
                reloaded = true;
            }
        }
        if reloaded {
            self.refresh_blame(repo);
        }
    }

    fn refresh_blame(&mut self, repo: Option<&Repo>) {
        if self.blame.is_none() {
            return;
        }
        self.blame = Some(match repo {
            Some(repo) => {
                let path = self
                    .path
                    .strip_prefix(&repo.root)
                    .unwrap_or(&self.path)
                    .to_string_lossy()
                    .into_owned();
                repo.blame_lines(&path)
            }
            None => Err("No git repository".to_string()),
        });
    }
}

pub fn read(path: &Path) -> Result<String, String> {
    let size = fs::metadata(path)
        .map_err(|e| format!("Cannot open file: {e}"))?
        .len();
    if size > MAX_SIZE {
        return Err("File is too large to show".to_string());
    }
    let bytes = fs::read(path).map_err(|e| format!("Cannot open file: {e}"))?;
    if bytes.contains(&0) {
        return Err("Binary file".to_string());
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

pub fn is_within(path: &str, dir: &str) -> bool {
    path.strip_prefix(dir)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn create_parent(file: &Path) -> std::io::Result<()> {
    match file.parent() {
        Some(parent) => fs::create_dir_all(parent),
        None => Ok(()),
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).and_then(|m| m.modified()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    fn open(dir: &TempDir, name: &str, content: &str) -> OpenFiles {
        dir.write(name, content);
        let mut files = OpenFiles::new(dir.path().to_path_buf());
        files.file(name);
        files
    }

    fn buffer<'a>(files: &'a mut OpenFiles, name: &str) -> &'a mut Buffer {
        files.file(name).buffer.as_mut().unwrap()
    }

    fn write_later(dir: &TempDir, name: &str, content: &str) {
        let path = dir.write(name, content);
        let later = SystemTime::now() + Duration::from_secs(5);
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(later)
            .unwrap();
    }

    #[test]
    fn finds_the_lines_that_changed_since_the_commit() {
        use crate::git::LineKind;

        let (repo, dir) = crate::git::tests::temp_repo("file-changes", &[("a.txt", "one\ntwo\n")]);
        crate::git::tests::commit_all(&repo);
        let mut files = OpenFiles::new(dir.path().to_path_buf());
        let file = files.file("a.txt");
        file.update_changes();
        assert!(file.changes.is_empty());

        file.buffer.as_mut().unwrap().set_text("one\nTWO\nnew\n");
        file.update_changes();
        let kinds: Vec<LineKind> = file
            .changes
            .iter()
            .flat_map(|hunk| &hunk.lines)
            .map(|line| line.kind)
            .collect();
        assert_eq!(kinds, [LineKind::Removed, LineKind::Added, LineKind::Added]);
    }

    #[test]
    fn takes_a_commit_as_the_new_baseline_for_open_files() {
        let (repo, dir) = crate::git::tests::temp_repo("file-commit", &[("a.txt", "one\ntwo\n")]);
        crate::git::tests::commit_all(&repo);
        let mut files = OpenFiles::new(dir.path().to_path_buf());
        let file = files.file("a.txt");
        file.update_changes();
        assert!(file.changes.is_empty());

        file.buffer.as_mut().unwrap().set_text("one\nTWO\nnew\n");
        file.update_changes();
        assert!(!file.changes.is_empty());

        dir.write("a.txt", "one\nTWO\nnew\n");
        repo.stage_file("a.txt", true).unwrap();
        repo.commit("change").unwrap();
        files.set_head(&repo.head());
        assert!(files.file("a.txt").changes.is_empty());
    }

    #[test]
    fn turns_git_blame_on_and_off_for_a_file() {
        let (repo, dir) = crate::git::tests::temp_repo("blame-toggle", &[("a.txt", "one\n")]);
        crate::git::tests::commit_all(&repo);
        let mut files = OpenFiles::new(dir.path().to_path_buf());
        assert!(!files.blame_on("a.txt"));
        files.toggle_blame("a.txt");
        assert!(files.blame_on("a.txt"));
        files.toggle_blame("a.txt");
        assert!(!files.blame_on("a.txt"));
    }

    #[test]
    fn keeps_ignored_files_unmarked_also_after_a_commit() {
        let (repo, dir) = crate::git::tests::temp_repo(
            "ignored",
            &[
                (".gitignore", "node_modules\n"),
                ("node_modules/lib.ts", "x\n"),
            ],
        );
        crate::git::tests::commit_all(&repo);
        let outside = TempDir::new("ignored-outside");
        let library = outside.write("Lib.kt", "class Lib\n");
        let library = library.to_string_lossy();
        let mut files = OpenFiles::new(dir.path().to_path_buf());
        files.file("node_modules/lib.ts").update_changes();
        files.file(&library);
        files.set_head("other");
        for path in ["node_modules/lib.ts", &library] {
            let file = files.file(path);
            assert!(file.committed.is_none());
            assert!(file.changes.is_empty());
        }
    }

    #[test]
    fn keeps_files_outside_the_project_unmarked() {
        let (repo, dir) = crate::git::tests::temp_repo("outside", &[("a.txt", "one\n")]);
        crate::git::tests::commit_all(&repo);
        let outside = TempDir::new("outside-file");
        let path = outside.write("Lib.kt", "class Lib\n");
        let mut files = OpenFiles::new(dir.path().to_path_buf());
        let file = files.file(&path.to_string_lossy());
        file.update_changes();
        assert!(file.committed.is_none());
        assert!(file.changes.is_empty());
        assert_eq!(file.buffer.as_ref().unwrap().text(), "class Lib\n");
    }

    #[test]
    fn refuses_binary_and_missing_files() {
        let dir = TempDir::new("binary");
        assert_eq!(
            read(&dir.write("image.png", [0x89, b'P', b'N', b'G', 0, 1])).unwrap_err(),
            "Binary file"
        );
        assert!(
            read(&dir.path().join("missing"))
                .unwrap_err()
                .starts_with("Cannot open file")
        );
    }

    #[test]
    fn saves_edits_as_they_are_in_the_editor() {
        let dir = TempDir::new("save");
        let mut files = open(&dir, "a.txt", "one\r\n\ttwo\r\n");
        buffer(&mut files, "a.txt").type_text("zero ");
        files.save_all();
        assert_eq!(
            fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "zero one\r\n\ttwo\r\n"
        );
        assert!(!buffer(&mut files, "a.txt").is_dirty());
    }

    #[test]
    fn saves_edits_a_while_after_the_last_one_and_when_the_file_is_closed() {
        let dir = TempDir::new("save-later");
        let mut files = open(&dir, "a.txt", "one");
        let on_disk = || fs::read_to_string(dir.path().join("a.txt")).unwrap();
        let ctx = egui::Context::default();
        buffer(&mut files, "a.txt").type_text("1");
        files.save_edited(&ctx);
        assert_eq!(on_disk(), "one");
        files.file("a.txt").edited.1 -= SAVE_DELAY;
        files.save_edited(&ctx);
        assert_eq!(on_disk(), "1one");

        buffer(&mut files, "a.txt").type_text("2");
        files.close("a.txt");
        assert_eq!(on_disk(), "12one");
    }

    #[test]
    fn takes_over_a_file_changed_on_disk() {
        let dir = TempDir::new("changed");
        let mut files = open(&dir, "a.txt", "one\ntwo");
        files.reload_changed();
        assert_eq!(buffer(&mut files, "a.txt").text(), "one\ntwo");

        write_later(&dir, "a.txt", "one\n2");
        files.reload_changed();
        assert_eq!(buffer(&mut files, "a.txt").text(), "one\n2");
        assert!(!buffer(&mut files, "a.txt").is_dirty());

        fs::remove_file(dir.path().join("a.txt")).unwrap();
        files.reload_changed();
        assert!(
            files
                .file("a.txt")
                .buffer
                .as_ref()
                .is_err_and(|message| message.starts_with("Cannot open file"))
        );
    }

    #[test]
    fn reload_takes_the_file_from_disk_even_over_unsaved_edits() {
        let dir = TempDir::new("reload");
        let mut files = open(&dir, "a.txt", "one");
        buffer(&mut files, "a.txt").type_text("my ");
        write_later(&dir, "a.txt", "theirs");
        files.reload("a.txt");
        assert_eq!(buffer(&mut files, "a.txt").text(), "theirs");
        assert!(!buffer(&mut files, "a.txt").is_dirty());
        files.save_all();
        assert_eq!(
            fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "theirs"
        );
    }

    #[test]
    fn unsaved_edits_win_over_a_change_on_disk() {
        let dir = TempDir::new("conflict");
        let mut files = open(&dir, "a.txt", "one");
        buffer(&mut files, "a.txt").type_text("my ");
        write_later(&dir, "a.txt", "theirs");
        files.reload_changed();
        files.save_all();
        assert_eq!(
            fs::read_to_string(dir.path().join("a.txt")).unwrap(),
            "my one"
        );
    }
}
