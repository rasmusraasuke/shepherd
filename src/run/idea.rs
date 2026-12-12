use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use roxmltree::Node;

use super::Kind;

pub(super) struct Parsed {
    pub name: String,
    pub kind: Kind,
    pub working_directory: Option<String>,
    pub env: BTreeMap<String, String>,
}

pub(super) fn read(path: &Path, root: &Path) -> Option<Parsed> {
    let text = fs::read_to_string(path).ok()?;
    let document = roxmltree::Document::parse(&text).ok()?;
    let node = document
        .descendants()
        .find(|node| node.has_tag_name("configuration"))?;
    let name = attribute(node, "name")?;
    let kind = match attribute(node, "type")?.as_str() {
        "GradleRunConfiguration" => gradle(node)?,
        "JetRunConfigurationType" | "Application" => application(node, root)?,
        "JUnit" => test(node, root)?,
        "js.build_tools.npm" => npm(node)?,
        _ => return None,
    };
    Some(Parsed {
        name,
        kind,
        working_directory: working_directory(node),
        env: envs(node),
    })
}

fn attribute(node: Node, name: &str) -> Option<String> {
    Some(node.attribute(name)?.to_string())
}

fn option(node: Node, name: &str) -> Option<String> {
    node.children()
        .find(|child| child.has_tag_name("option") && child.attribute("name") == Some(name))
        .and_then(|option| attribute(option, "value"))
}

fn gradle(node: Node) -> Option<Kind> {
    let settings = node
        .children()
        .find(|child| child.has_tag_name("ExternalSystemSettings"))?;
    let tasks = settings
        .descendants()
        .find(|child| child.has_tag_name("option") && child.attribute("name") == Some("taskNames"))
        .map(|names| {
            names
                .descendants()
                .filter(|child| child.has_tag_name("option"))
                .filter_map(|task| attribute(task, "value"))
                .collect()
        })
        .unwrap_or_default();
    let arguments = option(settings, "scriptParameters")
        .map(|arguments| words(&arguments))
        .unwrap_or_default();
    Some(Kind::Gradle { tasks, arguments })
}

fn application(node: Node, root: &Path) -> Option<Kind> {
    Some(Kind::Application {
        main_class: option(node, "MAIN_CLASS_NAME")?,
        module: module(node, root),
        arguments: option(node, "PROGRAM_PARAMETERS")
            .map(|arguments| words(&arguments))
            .unwrap_or_default(),
        vm_options: option(node, "VM_PARAMETERS")
            .map(|options| words(&options))
            .unwrap_or_default(),
    })
}

fn test(node: Node, root: &Path) -> Option<Kind> {
    let method = option(node, "TEST_OBJECT")
        .is_some_and(|object| object == "METHOD")
        .then(|| option(node, "METHOD_NAME"))
        .flatten();
    Some(Kind::Test {
        class: option(node, "MAIN_CLASS_NAME")?,
        method,
        module: module(node, root),
    })
}

fn npm(node: Node) -> Option<Kind> {
    let command = node
        .children()
        .find(|child| child.has_tag_name("command"))
        .and_then(|command| attribute(command, "value"))?;
    let mut arguments = vec![command];
    if let Some(script) = node
        .children()
        .find(|child| child.has_tag_name("scripts"))
        .and_then(|scripts| {
            scripts
                .children()
                .find(|child| child.has_tag_name("script"))
        })
        .and_then(|script| attribute(script, "value"))
    {
        arguments.push(script);
    }
    Some(Kind::Command {
        program: "npm".to_string(),
        arguments,
    })
}

fn module(node: Node, root: &Path) -> Option<String> {
    let name = node
        .children()
        .find(|child| child.has_tag_name("module"))
        .and_then(|module| attribute(module, "name"))?;
    gradle_module(&name, root)
}

fn gradle_module(name: &str, root: &Path) -> Option<String> {
    let project = root_project(root);
    let rest = if name == project {
        ""
    } else {
        name.strip_prefix(&format!("{project}."))?
    };
    let rest = if rest == "main" {
        ""
    } else {
        rest.strip_suffix(".main").unwrap_or(rest)
    };
    (!rest.is_empty()).then(|| format!(":{}", rest.replace('.', ":")))
}

fn root_project(root: &Path) -> String {
    for file in ["settings.gradle.kts", "settings.gradle"] {
        let Ok(text) = fs::read_to_string(root.join(file)) else {
            continue;
        };
        for line in text.lines() {
            let line = line.trim();
            let Some(value) = line.strip_prefix("rootProject.name") else {
                continue;
            };
            let value = value.trim_start_matches([' ', '=', '\t']);
            let value = value.trim_matches(['"', '\'']);
            if !value.is_empty() {
                return value.to_string();
            }
        }
    }
    root.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_string()
}

fn working_directory(node: Node) -> Option<String> {
    if let Some(directory) = option(node, "WORKING_DIRECTORY") {
        return Some(directory);
    }
    if let Some(directory) = node
        .descendants()
        .find(|child| {
            child.has_tag_name("option") && child.attribute("name") == Some("externalProjectPath")
        })
        .and_then(|option| attribute(option, "value"))
    {
        return Some(directory);
    }
    let package = node
        .children()
        .find(|child| child.has_tag_name("package-json"))
        .and_then(|package| attribute(package, "value"))?;
    Some(
        package
            .strip_suffix("/package.json")
            .unwrap_or(&package)
            .to_string(),
    )
}

fn envs(node: Node) -> BTreeMap<String, String> {
    node.children()
        .filter(|child| child.has_tag_name("envs"))
        .flat_map(|envs| envs.children())
        .filter(|env| env.has_tag_name("env"))
        .filter_map(|env| Some((attribute(env, "name")?, attribute(env, "value")?)))
        .collect()
}

fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_string).collect()
}
