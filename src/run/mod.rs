mod idea;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use self::idea::Parsed;

const DIRECTORY: &str = ".shepherd/run";

const IDEA_DIRECTORY: &str = ".idea/runConfigurations";

const IDEA_RUN_DIRECTORY: &str = ".run";

const MARKER: &str = "$PROJECT_DIR$";

pub const INIT_SCRIPT: &str = r#"def daemonFile = System.getenv('SHEPHERD_DAEMON_FILE')
if (daemonFile) {
    new File(daemonFile).text = ProcessHandle.current().pid().toString()
}
def run = System.getenv('SHEPHERD_RUN')
if (run) {
    def configuration = new groovy.json.JsonSlurper().parseText(run)
    gradle.allprojects {
        plugins.withId('java') {
            tasks.register('shepherdRun', JavaExec) {
                classpath = sourceSets.main.runtimeClasspath
                mainClass = configuration.main
                args = configuration.args
                if (configuration.vm) {
                    jvmArgs = configuration.vm
                }
            }
        }
    }
}
"#;

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Configuration {
    #[serde(default)]
    pub name: String,
    #[serde(flatten)]
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Kind {
    Gradle {
        #[serde(default)]
        tasks: Vec<String>,
        #[serde(default)]
        arguments: Vec<String>,
    },
    Application {
        main_class: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        module: Option<String>,
        #[serde(default)]
        arguments: Vec<String>,
        #[serde(default)]
        vm_options: Vec<String>,
    },
    Test {
        class: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        method: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        module: Option<String>,
    },
    Command {
        program: String,
        #[serde(default)]
        arguments: Vec<String>,
    },
}

#[derive(Clone, PartialEq, Debug)]
pub struct Launch {
    pub program: String,
    pub arguments: Vec<String>,
    pub directory: PathBuf,
    pub env: BTreeMap<String, String>,
}

impl Configuration {
    pub fn directory(root: &Path) -> PathBuf {
        root.join(DIRECTORY)
    }

    pub fn load(root: &Path) -> Vec<Configuration> {
        let mut found = Vec::new();
        let mut names = BTreeSet::new();
        for path in files(&Self::directory(root), "json") {
            if let Some(configuration) = Self::read(&path) {
                names.insert(configuration.name.clone());
                found.push(configuration);
            }
        }
        for directory in idea_directories(root) {
            for path in files(&directory, "xml") {
                if let Some(Parsed {
                    name,
                    kind,
                    working_directory,
                    env,
                }) = idea::read(&path, root)
                    && !names.contains(&name)
                {
                    names.insert(name.clone());
                    found.push(Configuration {
                        name,
                        kind,
                        working_directory,
                        env,
                    });
                }
            }
        }
        found.sort_by_key(|configuration| configuration.name.to_lowercase());
        found
    }

    fn read(path: &Path) -> Option<Self> {
        let name = path.file_stem()?.to_str()?.to_string();
        let text = fs::read_to_string(path).ok()?;
        let mut configuration: Configuration = serde_json::from_str(&text).ok()?;
        configuration.name = name;
        Some(configuration)
    }

    pub fn save(&self, root: &Path) -> Result<PathBuf, String> {
        let directory = Self::directory(root);
        fs::create_dir_all(&directory)
            .map_err(|e| format!("Cannot create {}: {e}", directory.display()))?;
        let path = directory.join(format!("{}.json", self.file_name()?));
        let mut value = serde_json::to_value(self)
            .map_err(|e| format!("Cannot write the run configuration: {e}"))?;
        if let Some(object) = value.as_object_mut() {
            object.remove("name");
        }
        let json = serde_json::to_string_pretty(&value)
            .map_err(|e| format!("Cannot write the run configuration: {e}"))?;
        fs::write(&path, json + "\n")
            .map_err(|e| format!("Cannot write {}: {e}", path.display()))?;
        Ok(path)
    }

    fn file_name(&self) -> Result<String, String> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err("A run configuration needs a name".to_string());
        }
        Ok(name.replace(['/', ':', '\\'], "-"))
    }

    pub fn launch(&self, root: &Path) -> Result<Launch, String> {
        let mut env = self.env.clone();
        let mut arguments = Vec::new();
        let program = match &self.kind {
            Kind::Gradle {
                tasks,
                arguments: script,
            } => {
                init_arguments(&mut arguments)?;
                arguments.extend(script.iter().cloned());
                arguments.extend(tasks.iter().cloned());
                gradle(root)
            }
            Kind::Test {
                class,
                method,
                module,
            } => {
                init_arguments(&mut arguments)?;
                arguments.push(task(module.as_deref(), "test"));
                arguments.push("--tests".to_string());
                arguments.push(match method {
                    Some(method) => format!("{class}.{method}"),
                    None => class.clone(),
                });
                gradle(root)
            }
            Kind::Application {
                main_class,
                module,
                arguments: program_arguments,
                vm_options,
            } => {
                init_arguments(&mut arguments)?;
                arguments.push(task(module.as_deref(), "shepherdRun"));
                let run = serde_json::json!({
                    "main": main_class,
                    "args": program_arguments,
                    "vm": vm_options,
                });
                env.insert("SHEPHERD_RUN".to_string(), run.to_string());
                gradle(root)
            }
            Kind::Command {
                program,
                arguments: program_arguments,
            } => {
                arguments.extend(program_arguments.iter().cloned());
                program.clone()
            }
        };
        Ok(Launch {
            program,
            arguments,
            directory: self.working_directory(root),
            env,
        })
    }

    fn working_directory(&self, root: &Path) -> PathBuf {
        let Some(directory) = &self.working_directory else {
            return root.to_path_buf();
        };
        let directory = directory.strip_prefix(MARKER).unwrap_or(directory);
        root.join(directory.trim_start_matches('/'))
    }
}

pub fn write_init_script() -> Result<PathBuf, String> {
    let path = std::env::temp_dir().join("shepherd-run-init.gradle");
    if fs::read_to_string(&path).ok().as_deref() != Some(INIT_SCRIPT) {
        fs::write(&path, INIT_SCRIPT)
            .map_err(|e| format!("Cannot write {}: {e}", path.display()))?;
    }
    Ok(path)
}

fn idea_directories(root: &Path) -> Vec<PathBuf> {
    [root.join(IDEA_DIRECTORY), root.join(IDEA_RUN_DIRECTORY)]
        .into_iter()
        .filter(|directory| directory.is_dir())
        .collect()
}

fn files(directory: &Path, extension: &str) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && path.extension().is_some_and(|e| e == extension))
        .collect();
    files.sort();
    files
}

fn gradle(root: &Path) -> String {
    let wrapper = root.join("gradlew");
    if wrapper.is_file() {
        wrapper.display().to_string()
    } else {
        "gradle".to_string()
    }
}

fn init_arguments(arguments: &mut Vec<String>) -> Result<(), String> {
    let init = write_init_script()?;
    arguments.push("--init-script".to_string());
    arguments.push(init.display().to_string());
    Ok(())
}

fn task(module: Option<&str>, name: &str) -> String {
    match module.map(|module| module.trim_matches(':')) {
        Some(module) if !module.is_empty() => format!(":{module}:{name}"),
        _ => name.to_string(),
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Failure {
    pub path: String,
    pub line: usize,
    pub label: String,
}

pub fn failures(screen: &str, files: &[String]) -> Vec<Failure> {
    let mut failures = Vec::new();
    let mut seen = BTreeSet::new();
    for line in screen.lines() {
        let Some((file, line_number)) = location(line) else {
            continue;
        };
        let Some(path) = resolve(&file, files) else {
            continue;
        };
        if !seen.insert((path.clone(), line_number)) {
            continue;
        }
        failures.push(Failure {
            path,
            line: line_number,
            label: line
                .trim()
                .trim_start_matches("at ")
                .chars()
                .take(90)
                .collect(),
        });
    }
    failures
}

fn location(line: &str) -> Option<(String, usize)> {
    let mut found = None;
    for (index, _) in line.match_indices(':') {
        let digits: String = line[index + 1..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        let Ok(number) = digits.parse() else {
            continue;
        };
        let file: String = line[..index]
            .chars()
            .rev()
            .take_while(|c| !c.is_whitespace() && !matches!(c, '(' | '[' | '\'' | '"' | '`'))
            .collect::<Vec<char>>()
            .into_iter()
            .rev()
            .collect();
        if file.ends_with(".kt") || file.ends_with(".java") {
            found = Some((file, number));
        }
    }
    found
}

fn resolve(file: &str, files: &[String]) -> Option<String> {
    let file = file.replace('\\', "/");
    let file = file.strip_prefix("./").unwrap_or(&file);
    let suffix = format!("/{file}");
    files
        .iter()
        .find(|candidate| candidate.as_str() == file || candidate.ends_with(&suffix))
        .cloned()
}

#[cfg(test)]
mod tests;
