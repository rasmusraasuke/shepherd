use super::{Command, Model, OPENCODE, Start, Tuning, random};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

pub(super) const OPENCODE_PLUGIN: &str = include_str!("../../assets/opencode-plugin.js");

pub(super) fn opencode_models(env: &HashMap<String, String>) -> Vec<Model> {
    settle(|| {
        let output = std::process::Command::new(OPENCODE.program)
            .args(["api", "GET", "/api/model"])
            .envs(env)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()?;
        parse_opencode_models(&String::from_utf8_lossy(&output.stdout))
    })
}

pub(super) fn settle(mut fetch: impl FnMut() -> Option<Vec<Model>>) -> Vec<Model> {
    let mut best = Vec::new();
    let mut unchanged = 0;
    for attempt in 0..10 {
        if attempt > 0 && !cfg!(test) {
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        let Some(models) = fetch() else {
            continue;
        };
        if models.len() > best.len() {
            best = models;
            unchanged = 0;
        } else if !best.is_empty() && models.len() == best.len() {
            unchanged += 1;
            if unchanged >= 4 {
                break;
            }
        }
    }
    best
}

pub(super) fn parse_opencode_models(output: &str) -> Option<Vec<Model>> {
    let response = serde_json::from_str::<serde_json::Value>(output).ok()?;
    let mut models: Vec<Model> = response["data"]
        .as_array()?
        .iter()
        .filter(|model| model["enabled"] != false)
        .filter_map(|model| {
            let provider = model["providerID"].as_str()?;
            let name = model["name"].as_str()?;
            Some(Model {
                name: format!("{name} ({provider})"),
                value: format!("{provider}/{}", model["id"].as_str()?),
                efforts: model["variants"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|variant| variant["id"].as_str().map(str::to_string))
                    .collect(),
            })
        })
        .collect();
    models.sort_by(|a, b| a.value.cmp(&b.value));
    Some(models)
}

pub(super) fn opencode_session() -> String {
    let (a, b) = (random(), random());
    format!("ses_{a:016x}{:010x}", b & 0xff_ffff_ffff)
}

pub(super) fn opencode_command(
    session: &str,
    start: Start,
    guide: Option<&Path>,
    tuning: &Tuning,
) -> Command {
    let text = |text: &str| text.to_string();
    let mut args = vec![text("--session"), text(session)];
    if let Start::New(Some(message)) = start {
        args.extend([text("--prompt"), message]);
    }
    let mut env = opencode_env(guide, tuning);
    if let Some(guide) = guide {
        let user = fs::read_to_string(opencode_cli_config()).ok();
        env.push((
            "OPENCODE_CLI_CONFIG_CONTENT".to_string(),
            opencode_plugins(&opencode_plugin(guide), user.as_deref()),
        ));
    }
    Command {
        program: OPENCODE.program,
        args,
        env,
    }
}

pub(super) fn opencode_plugin(guide: &Path) -> PathBuf {
    guide.with_file_name("shepherd-opencode")
}

fn opencode_config() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .unwrap_or_default()
        .join("opencode")
}

fn opencode_cli_config() -> PathBuf {
    opencode_config().join("cli.json")
}

pub struct Private {
    root: PathBuf,
    pub env: Vec<(String, String)>,
}

impl Private {
    pub fn create(root: PathBuf) -> Option<Self> {
        let shared = crate::dirs::state()?.join("opencode");
        Self::in_dir(root, &opencode_config(), &shared)
    }

    pub(super) fn in_dir(root: PathBuf, user: &Path, shared: &Path) -> Option<Self> {
        let _ = fs::remove_dir_all(&root);
        let state = root.join("opencode");
        fs::create_dir_all(&state).ok()?;
        share_preferences(&state, shared);
        let config = root.join("config");
        fs::create_dir_all(&config).ok()?;
        write_service_config(&config, user)?;
        Some(Self {
            env: vec![
                ("XDG_STATE_HOME".to_string(), root.display().to_string()),
                (
                    "OPENCODE_CONFIG_DIR".to_string(),
                    config.display().to_string(),
                ),
            ],
            root,
        })
    }

    pub fn remove(self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn share_preferences(state: &Path, shared: &Path) {
    for name in [
        "prompt-history.jsonl",
        "frecency.jsonl",
        "model.json",
        "kv.json",
    ] {
        let source = shared.join(name);
        if source.exists() {
            let _ = std::os::unix::fs::symlink(source, state.join(name));
        }
    }
}

fn write_service_config(config: &Path, user: &Path) -> Option<()> {
    if let Ok(entries) = fs::read_dir(user) {
        for entry in entries.flatten() {
            if entry.file_name() == "service.json" {
                continue;
            }
            let _ = std::os::unix::fs::symlink(entry.path(), config.join(entry.file_name()));
        }
    }
    let mut service = fs::read_to_string(user.join("service.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}));
    service["port"] = serde_json::json!(free_port());
    fs::write(config.join("service.json"), service.to_string()).ok()?;
    Some(())
}

fn free_port() -> u16 {
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .and_then(|listener| listener.local_addr())
        .map_or(49374, |address| address.port())
}

pub(super) fn opencode_plugins(plugin: &Path, user: Option<&str>) -> String {
    let mut plugins = user
        .and_then(|user| serde_json::from_str::<serde_json::Value>(user).ok())
        .and_then(|user| user["plugins"].as_array().cloned())
        .unwrap_or_default();
    plugins.push(serde_json::json!(plugin));
    serde_json::json!({ "plugins": plugins }).to_string()
}

pub(super) fn opencode_background(message: &str, guide: Option<&Path>, tuning: &Tuning) -> Command {
    let text = |text: &str| text.to_string();
    let mut args = vec![text("run"), text("--auto")];
    if let Some(model) = tuning.opencode_model() {
        args.extend([text("--model"), model]);
    }
    args.push(text(message));
    Command {
        program: OPENCODE.program,
        args,
        env: opencode_env(guide, tuning),
    }
}

fn opencode_env(guide: Option<&Path>, tuning: &Tuning) -> Vec<(String, String)> {
    let mut config = serde_json::Map::new();
    if let Some(guide) = guide {
        config.insert("instructions".to_string(), serde_json::json!([guide]));
    }
    if let Some(model) = tuning.opencode_model() {
        config.insert("model".to_string(), serde_json::json!(model));
    }
    if config.is_empty() {
        Vec::new()
    } else {
        vec![(
            "OPENCODE_CONFIG_CONTENT".to_string(),
            serde_json::Value::Object(config).to_string(),
        )]
    }
}
