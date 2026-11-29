use eframe::egui::{self, RichText};

use crate::panels::search::{self, FileFound, FoundList, Reveal};

pub struct Usages {
    name: String,
    list: FoundList,
}

impl Usages {
    pub fn new(name: String, found: Vec<FileFound>) -> Self {
        Self {
            name,
            list: FoundList::new(found),
        }
    }

    pub fn title(&self) -> String {
        match self.name.as_str() {
            "" => "Usages".to_string(),
            name => format!("Usages of {name}"),
        }
    }

    pub fn status(&self) -> String {
        match self.list.count() {
            0 => "No usages found".to_string(),
            1 => self.list.status("usage"),
            _ => self.list.status("usages"),
        }
    }

    pub fn show(&mut self, ctx: &egui::Context) -> (Option<Reveal>, bool) {
        search::modal(ctx, "usages", |ui, max_height| {
            let keyed = self.list.keys(ui);
            ui.label(RichText::new(self.title()).strong());
            ui.weak(self.status());
            self.list.ui(ui, max_height).or(keyed)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panels::search::Found;

    fn found(path: &str, lines: &[usize]) -> FileFound {
        FileFound {
            path: path.to_string(),
            found: lines
                .iter()
                .map(|line| Found {
                    line: *line,
                    cols: 0..1,
                    text: "x".to_string(),
                    spans: Vec::new(),
                })
                .collect(),
        }
    }

    #[test]
    fn tells_how_many_usages_were_found() {
        let usages = Usages::new("run".to_string(), Vec::new());
        assert_eq!(
            (usages.title(), usages.status()),
            ("Usages of run".to_string(), "No usages found".to_string())
        );
        let usages = Usages::new(String::new(), vec![found("a.kt", &[1])]);
        assert_eq!(
            (usages.title(), usages.status()),
            ("Usages".to_string(), "1 usage in 1 file".to_string())
        );
        let usages = Usages::new(
            "run".to_string(),
            vec![found("a.kt", &[1, 4]), found("b.kt", &[2])],
        );
        assert_eq!(usages.status(), "3 usages in 2 files");
    }
}
