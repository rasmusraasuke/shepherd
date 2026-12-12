use eframe::egui;

use super::workspace::Tab;
use super::{Action, App};
use crate::editor::buffer::Pos;
use crate::panels::search::Reveal;
use crate::review::comments;
use crate::run;
use crate::terminal::Activity;

const CONTROL_HELP: &str = "\
shepherd ctl: ask the editor what the user sees, or have it show something.

  shepherd ctl context              All of the below in one go
  shepherd ctl selection            The place and the text selected in the file edited last
  shepherd ctl comments             The user's review comments on the uncommitted changes
  shepherd ctl review-state         Which changed lines are reviewed, by file; reviewed means staged
  shepherd ctl hunks                The uncommitted changes of every file, in numbered hunks of numbered lines with unchanged ones around them
  shepherd ctl stage <path>[:<pick>,<pick>...]...
                                  Stage only what is picked and unstage the rest; a pick is <hunk>,
                                  <hunk>.<line> or <hunk>.<first>-<last>, a path alone is the whole file
  shepherd ctl diagnostics [<path>] The problems language servers found, in all files or in one
  shepherd ctl ci                   How the GitHub Actions workflows of the branch went, with what failed
  shepherd ctl terminals            The terminals and what their programs are doing
  shepherd ctl terminal <id>        What a terminal shows
  shepherd ctl runs                 The run configurations and what they are doing
  shepherd ctl run <name>           Start a run configuration
  shepherd ctl run-output <name>    What the terminal of a run configuration shows
  shepherd ctl open <path>[:<line>[-<line>]]
                                  Open a file, selecting the lines
  shepherd ctl review [<path>]      Show the changes of a file for review, or of the next file to review
  shepherd ctl commit-message <message>
                                  Put a commit message into the editor, for the user to commit with";

pub(super) fn parse_place(place: &str) -> (&str, Option<(usize, usize)>) {
    let Some((path, lines)) = place.rsplit_once(':') else {
        return (place, None);
    };
    let (first, last) = lines.split_once('-').unwrap_or((lines, lines));
    match (first.parse(), last.parse()) {
        (Ok(first), Ok(last)) => (path, Some((first, last))),
        _ => (place, None),
    }
}

impl App {
    pub(super) fn answer(
        &mut self,
        args: &[String],
        ctx: &egui::Context,
    ) -> Result<String, String> {
        let arg = |index: usize| args.get(index).map(String::as_str);
        let content = &self.content;
        match (arg(0), arg(1)) {
            (None | Some("help"), _) => Ok(CONTROL_HELP.to_string()),
            (Some("context"), None) => Ok(self.context()),
            (Some("selection"), None) => Ok(self.selection()),
            (Some("comments"), None) => match content.review.comments() {
                [] => Ok("No review comments".to_string()),
                all => Ok(comments::feedback(all)),
            },
            (Some("review-state"), None) => Ok(self.review_state()),
            (Some("hunks"), None) => Ok(content.review.hunks_text()),
            (Some("stage"), Some(_)) => self.content.review.stage_only(&args[1..]),
            (Some("diagnostics"), path) => Ok(content.open_files.diagnostics(path)),
            (Some("ci"), None) => Ok(self.checks.report()),
            (Some("terminals"), None) => Ok(self.terminals()),
            (Some("terminal"), Some(id)) => id
                .parse()
                .ok()
                .and_then(|id| content.terminals.screen(id))
                .ok_or_else(|| format!("No terminal {id}")),
            (Some("runs"), None) => Ok(self.runs()),
            (Some("run"), Some(name)) => {
                self.perform(Action::Run(name.to_string()), ctx);
                let id = self
                    .workspace
                    .run_tab(name)
                    .ok_or_else(|| format!("No run configuration is named {name}"))?;
                Ok(format!("Running {name} in terminal {id}"))
            }
            (Some("run-output"), Some(name)) => {
                let id = self
                    .workspace
                    .run_tab(name)
                    .ok_or_else(|| format!("No run configuration is named {name}"))?;
                content
                    .terminals
                    .screen(id)
                    .ok_or_else(|| format!("{name} has not started yet"))
            }
            (Some("open"), Some(place)) => {
                let (path, lines) = parse_place(place);
                if !content.files.iter().any(|file| file == path) {
                    return Err(format!("No file {path} in the project"));
                }
                let (start, end) = match lines {
                    Some((first, last)) => (
                        Pos::new(first.saturating_sub(1), 0),
                        Pos::new(last.saturating_sub(1), usize::MAX),
                    ),
                    None => (Pos::default(), Pos::default()),
                };
                self.perform(
                    Action::Reveal(Reveal {
                        path: path.to_string(),
                        start,
                        end,
                        focus: false,
                    }),
                    ctx,
                );
                Ok(format!("Opened {place}"))
            }
            (Some("agent-session"), Some(id)) => {
                let session = args
                    .get(2)
                    .and_then(|hook| serde_json::from_str::<serde_json::Value>(hook).ok())
                    .and_then(|hook| hook["session_id"].as_str().map(str::to_string))
                    .ok_or("No session_id in the hook input")?;
                let found = id
                    .parse()
                    .is_ok_and(|id| self.workspace.set_session(id, session.clone()));
                if found {
                    Ok(format!("Agent {id} continues in session {session}"))
                } else {
                    Err(format!("No agent {id}"))
                }
            }
            (Some("commit-message"), Some(_)) => {
                self.content.flow.set_message(args[1..].join(" "));
                Ok("The commit message is in the editor, for the user to commit with".to_string())
            }
            (Some("review"), path) => {
                let Some(path) = path
                    .map(str::to_string)
                    .or_else(|| content.review.first_unreviewed())
                else {
                    return Ok("Everything is reviewed".to_string());
                };
                if !content
                    .review
                    .files_progress()
                    .iter()
                    .any(|(file, _)| *file == path)
                {
                    return Err(format!("No changes in {path}"));
                }
                self.perform(
                    Action::Review {
                        path: path.clone(),
                        new_tab: false,
                    },
                    ctx,
                );
                Ok(format!("Showing the review of {path}"))
            }
            _ => Err(format!(
                "Unknown command: {}\n\n{CONTROL_HELP}",
                args.join(" ")
            )),
        }
    }

    fn context(&self) -> String {
        let tabs: Vec<String> = self
            .workspace
            .windows
            .iter()
            .flat_map(|window| window.tabs())
            .map(|tab| match tab {
                Tab::Review(path) => {
                    format!("- review of {}", path.as_deref().unwrap_or("no file yet"))
                }
                Tab::CommitReview { path, label, .. } => format!(
                    "- review of {} in commit {label}",
                    path.as_deref().unwrap_or("no file yet")
                ),
                Tab::File(path) => format!("- file {path}"),
                Tab::Terminal(id) => format!("- terminal {id}"),
                Tab::Run { configuration, .. } => format!("- run {}", configuration.name),
                Tab::Agent { id, agent, .. } => format!("- agent {id}: {}", agent.name()),
            })
            .collect();
        let comments = self.content.review.comments().len();
        [
            format!(
                "Repository: {} (branch {})",
                self.content.root.display(),
                self.repo.branch()
            ),
            format!("Open tabs:\n{}", tabs.join("\n")),
            format!("Selection: {}", self.selection()),
            self.review_state(),
            format!(
                "Review comments: {comments}{}",
                if comments > 0 {
                    " (`shepherd ctl comments` shows them)"
                } else {
                    ""
                }
            ),
            format!(
                "Problems found by language servers: {}{}",
                self.content.open_files.problem_count(),
                if self.content.open_files.problem_count() > 0 {
                    " (`shepherd ctl diagnostics` shows them)"
                } else {
                    ""
                }
            ),
            format!(
                "Run configurations: {} (`shepherd ctl runs` lists them)",
                self.content.runs.len()
            ),
            format!(
                "{} (`shepherd ctl ci` shows more)",
                self.checks.report().lines().next().unwrap_or_default()
            ),
            self.terminals(),
            self.agents_state(),
        ]
        .join("\n\n")
    }

    fn selection(&self) -> String {
        match self.content.open_files.selection() {
            None => "nothing, no file was edited yet".to_string(),
            Some(selection) => {
                let place = |pos: Pos| format!("{}:{}", pos.line + 1, pos.col + 1);
                let mut out = format!("{}:{}", selection.path, place(selection.start));
                if selection.end != selection.start {
                    out.push_str(&format!(" to {}\n{}", place(selection.end), selection.text));
                }
                out
            }
        }
    }

    fn review_state(&self) -> String {
        let review = &self.content.review;
        let (done, total) = review.progress();
        let files: Vec<String> = review
            .files_progress()
            .into_iter()
            .map(|(path, (done, total))| format!("- {path}: {done}/{total}"))
            .collect();
        let files = if files.is_empty() {
            "No uncommitted changes".to_string()
        } else {
            files.join("\n")
        };
        format!(
            "Review: {done}/{total} changed lines reviewed. Reviewed lines are staged in git, the others are not.\n{files}"
        )
    }

    fn state_of(&self, id: u64, title: String) -> String {
        let activity = match self.content.terminals.activity(id) {
            Some(Activity::Working) => "working",
            Some(Activity::Waiting) => "stopped, waiting",
            Some(Activity::Idle) => "idle",
            Some(Activity::Ended) => "ended",
            None => "not started",
        };
        format!("{title} ({activity})")
    }

    fn tabs_of(&self, agent: bool) -> Vec<(u64, String)> {
        self.workspace
            .windows
            .iter()
            .flat_map(|window| window.tabs())
            .filter_map(|tab| match tab {
                Tab::Agent {
                    id, agent: held, ..
                } if agent => Some((*id, held.name().to_string())),
                Tab::Terminal(id) if !agent => Some((*id, "Terminal".to_string())),
                Tab::Run { id, configuration } if !agent => Some((*id, configuration.name.clone())),
                _ => None,
            })
            .collect()
    }

    fn terminals(&self) -> String {
        let lines: Vec<String> = self
            .tabs_of(false)
            .into_iter()
            .map(|(id, fallback)| {
                let title = self.content.terminals.title(id).unwrap_or(fallback);
                format!("- terminal {id}: {}", self.state_of(id, title))
            })
            .collect();
        if lines.is_empty() {
            "Terminals: none".to_string()
        } else {
            format!(
                "Terminals (`shepherd ctl terminal <id>` shows one):\n{}",
                lines.join("\n")
            )
        }
    }

    fn runs(&self) -> String {
        if self.content.runs.is_empty() {
            return "Run configurations: none".to_string();
        }
        let lines: Vec<String> = self
            .content
            .runs
            .iter()
            .map(|configuration| {
                let state = match self.workspace.run_tab(&configuration.name) {
                    Some(id) => match self.content.terminals.activity(id) {
                        Some(Activity::Working) => "running",
                        Some(Activity::Waiting) => "waiting",
                        Some(Activity::Idle) => "idle",
                        Some(Activity::Ended) => "ended",
                        None => "not started",
                    },
                    None => "not started",
                };
                format!(
                    "- {}: {} ({state})",
                    configuration.name,
                    describe(&configuration.kind)
                )
            })
            .collect();
        format!(
            "Run configurations (`shepherd ctl run <name>` starts one, `shepherd ctl run-output <name>` shows its output):\n{}",
            lines.join("\n")
        )
    }

    fn agents_state(&self) -> String {
        let lines: Vec<String> = self
            .tabs_of(true)
            .into_iter()
            .map(|(id, fallback)| {
                let title = self.content.terminals.title(id).unwrap_or(fallback);
                format!("- agent {id}: {}", self.state_of(id, title))
            })
            .collect();
        if lines.is_empty() {
            "Agents: none".to_string()
        } else {
            format!(
                "Agents (`shepherd ctl terminal <id>` shows one):\n{}",
                lines.join("\n")
            )
        }
    }
}

fn describe(kind: &run::Kind) -> String {
    match kind {
        run::Kind::Gradle { tasks, .. } => format!("gradle {}", tasks.join(" ")),
        run::Kind::Application { main_class, .. } => format!("application {main_class}"),
        run::Kind::Test { class, method, .. } => match method {
            Some(method) => format!("test {class}.{method}"),
            None => format!("test {class}"),
        },
        run::Kind::Command { program, arguments } => {
            format!("command {program} {}", arguments.join(" "))
        }
    }
}
