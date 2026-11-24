//! Global configuration (`relephant.toml`) and XDG directory lookup.

use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
#[derive(Default)]
pub struct BeforeLoad {
    pub must_succeed: bool,
    pub command: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct RelephantConfig {
    /// Providers will only be loaded on the listed hosts. Empty = all.
    pub provider_hosts: HashMap<String, Vec<String>>,
    /// Detect uwsm, app2unit, niri or systemd-run as launch prefix.
    pub auto_detect_launch_prefix: bool,
    /// Overrides the detected launch prefix.
    pub launch_prefix: String,
    /// Command used to run things in a terminal; default `<terminal> -e`.
    pub terminal_cmd: String,
    /// `.env` values override the environment instead of only filling gaps.
    pub overload_local_env: bool,
    /// Provider names not to load.
    pub ignored_providers: Vec<String>,
    /// Commands run before loading providers.
    pub before_load: Vec<BeforeLoad>,
}

impl Default for RelephantConfig {
    fn default() -> Self {
        RelephantConfig {
            provider_hosts: HashMap::new(),
            auto_detect_launch_prefix: true,
            launch_prefix: String::new(),
            terminal_cmd: String::new(),
            overload_local_env: false,
            ignored_providers: Vec::new(),
            before_load: Vec::new(),
        }
    }
}

static EXPLICIT_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Use only `dir` for configuration (the `--config` flag).
pub fn set_explicit_dir(dir: PathBuf) {
    let _ = EXPLICIT_DIR.set(dir);
}

fn env_path(var: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn home() -> PathBuf {
    env_path("HOME").unwrap_or_else(|| PathBuf::from("/"))
}

/// Existing relephant config dirs, most specific first.
pub fn config_dirs() -> Vec<PathBuf> {
    if let Some(d) = EXPLICIT_DIR.get() {
        return vec![d.clone()];
    }
    let mut out = Vec::new();
    let user = env_path("XDG_CONFIG_HOME").unwrap_or_else(|| home().join(".config"));
    out.push(user.join("relephant"));
    let sys = std::env::var("XDG_CONFIG_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/etc/xdg".into());
    for d in sys.split(':').filter(|d| !d.is_empty()) {
        out.push(Path::new(d).join("relephant"));
    }
    out.retain(|d| d.is_dir());
    out
}

pub fn cache_dir() -> PathBuf {
    env_path("XDG_CACHE_HOME")
        .unwrap_or_else(|| home().join(".cache"))
        .join("relephant")
}

/// First `<dir>/<name>.toml` across [`config_dirs`].
pub fn provider_config(name: &str) -> Option<PathBuf> {
    config_dirs()
        .into_iter()
        .map(|d| d.join(format!("{name}.toml")))
        .find(|p| p.is_file())
}

pub fn load() -> RelephantConfig {
    let Some(path) = provider_config("relephant") else {
        return RelephantConfig::default();
    };
    match std::fs::read_to_string(&path)
        .map_err(|e| e.to_string())
        .and_then(|s| toml::from_str::<RelephantConfig>(&s).map_err(|e| e.to_string()))
    {
        Ok(c) => c,
        Err(e) => {
            log::error!("config {}: {e}", path.display());
            RelephantConfig::default()
        }
    }
}

/// Load `<config dir>/.env` files into the process environment.
///
/// Must run before any other thread is started (it calls `set_var`).
pub fn load_env_files(overload: bool) {
    for dir in config_dirs() {
        let file = dir.join(".env");
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        for (k, v) in parse_env(&text) {
            if overload || std::env::var_os(&k).is_none() {
                // SAFETY: called during single-threaded startup.
                unsafe { std::env::set_var(&k, &v) };
            }
        }
        log::info!("loaded {}", file.display());
    }
}

fn parse_env(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let k = k.trim();
        let v = v.trim();
        let v = if v.len() >= 2
            && ((v.starts_with('"') && v.ends_with('"'))
                || (v.starts_with('\'') && v.ends_with('\'')))
        {
            &v[1..v.len() - 1]
        } else {
            // Strip trailing comments on unquoted values.
            v.split(" #").next().unwrap_or(v).trim_end()
        };
        if !k.is_empty() {
            out.push((k.to_string(), v.to_string()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn env_parsing() {
        let v = super::parse_env("# c\nA=1\nexport B=\"two words\"\nC='x' \nD=y # note\nbad\n");
        assert_eq!(
            v,
            vec![
                ("A".into(), "1".into()),
                ("B".into(), "two words".into()),
                ("C".into(), "x".into()),
                ("D".into(), "y".into()),
            ]
        );
    }
}
