//! Runner provider: runs executables found in `$PATH`, or an explicit list
//! of commands from the config.
//!
//! When a single-provider query matches nothing, a "generic" item offers to
//! run the query itself as a shell command.

use relephant_sdk::history::{self, History};
use relephant_sdk::{
    ActivateError, Activation, FuzzyInfo, Host, Item, ItemSink, Provider, Query, Spawn,
};
use md5::{Digest, Md5};
use serde::Deserialize;
use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;

pub const NAME: &str = "runner";

const ACTION_RUN: &str = "run";
const ACTION_RUN_TERMINAL: &str = "runterminal";

/// Identifier of the run-anything item; its command is the query.
const GENERIC: &str = "generic";
const GENERIC_SCORE: i32 = 100_000;

#[derive(Deserialize, Debug, Clone, Default, PartialEq, Eq)]
#[serde(default)]
pub struct Explicit {
    /// Command line to run (passed to `sh -c` as is).
    pub exec: String,
    /// Alternative name to match and display.
    pub alias: String,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(default)]
pub struct Config {
    /// Icon for the provider and its items.
    pub icon: String,
    /// Items must score above this to be shown.
    pub min_score: i32,
    pub hide_from_providerlist: bool,
    /// Use run history for sorting.
    pub history: bool,
    /// Use history for an empty query too.
    pub history_when_empty: bool,
    /// Text prefix for the generic run-anything item.
    pub generic_text: String,
    /// Use this list instead of searching `$PATH`.
    pub explicits: Vec<Explicit>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            icon: "utilities-terminal".into(),
            min_score: 50,
            hide_from_providerlist: false,
            history: true,
            history_when_empty: false,
            generic_text: "run: ".into(),
            explicits: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// md5 of the binary name (or explicit `exec`), as in the Go provider.
    pub identifier: String,
    /// Displayed and matched.
    pub bin: String,
    /// Also matched; displayed instead of `bin` when it matches better.
    pub alias: String,
    /// What gets run (before arguments).
    pub command: String,
}

impl Entry {
    fn new(bin: String, alias: String, command: String) -> Entry {
        let digest = Md5::digest(bin.as_bytes());
        let identifier = digest.iter().map(|b| format!("{b:02x}")).collect();
        Entry {
            identifier,
            bin,
            alias,
            command,
        }
    }
}

/// Names of the executable files directly inside the directories of
/// `path` (a `$PATH`-style list). Symlinks are followed; the result is
/// sorted and free of duplicates.
pub fn scan_path(path: &OsStr) -> Vec<String> {
    let mut bins = Vec::new();
    for dir in std::env::split_paths(path) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let Ok(md) = std::fs::metadata(entry.path()) else {
                continue;
            };
            if !md.is_file() || md.permissions().mode() & 0o111 == 0 {
                continue;
            }
            // Non-UTF-8 names can't go over the protocol anyway.
            if let Ok(name) = entry.file_name().into_string() {
                bins.push(name);
            }
        }
    }
    bins.sort_unstable();
    bins.dedup();
    bins
}

/// Quote `s` for `sh` unless it consists of harmless characters only.
pub fn shell_quote(s: &str) -> String {
    let safe = !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.+,:@%/=".contains(c));
    if safe {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

pub fn entries(config: &Config, path: &OsStr) -> Vec<Entry> {
    if config.explicits.is_empty() {
        scan_path(path)
            .into_iter()
            .map(|bin| {
                let command = shell_quote(&bin);
                Entry::new(bin, String::new(), command)
            })
            .collect()
    } else {
        config
            .explicits
            .iter()
            .filter(|e| !e.exec.trim().is_empty())
            .map(|e| Entry::new(e.exec.clone(), e.alias.clone(), e.exec.clone()))
            .collect()
    }
}

pub struct Runner {
    host: Host,
    config: Config,
    entries: Vec<Entry>,
    history: History,
}

impl Runner {
    fn item(&self, identifier: &str, text: String, score: i32) -> Item {
        Item {
            identifier: identifier.to_string(),
            text,
            icon: self.config.icon.clone(),
            score,
            actions: vec![ACTION_RUN.into(), ACTION_RUN_TERMINAL.into()],
            ..Default::default()
        }
    }

    fn run(&self, a: &Activation, terminal: bool) -> Result<(), ActivateError> {
        let command = if a.identifier == GENERIC {
            a.query.trim()
        } else {
            self.entries
                .iter()
                .find(|e| e.identifier == a.identifier)
                .map(|e| e.command.as_str())
                .ok_or(ActivateError::UnknownItem)?
        };
        if command.is_empty() {
            return Err(ActivateError::Failed("nothing to run".into()));
        }
        let command = match a.arguments.trim() {
            "" => command.to_string(),
            args => format!("{command} {args}"),
        };
        self.host
            .spawn(&Spawn {
                command: &command,
                terminal,
                ..Default::default()
            })
            .map_err(|errno| ActivateError::Failed(format!("spawn {command:?}: errno {errno}")))?;
        // The generic item is rebuilt from the query each time; there's
        // nothing to boost.
        if self.config.history && a.identifier != GENERIC {
            self.history.save(a.query, a.identifier);
        }
        Ok(())
    }
}

impl Provider for Runner {
    fn new(host: Host) -> Result<Self, String> {
        let config: Config = host.load_config();
        let start = std::time::Instant::now();
        let path = std::env::var_os("PATH").unwrap_or_default();
        let entries = entries(&config, &path);
        host.info(format!(
            "{} executables in {:?}",
            entries.len(),
            start.elapsed()
        ));
        Ok(Runner {
            history: History::load(host.cache_file(&format!("{NAME}_history.json"))),
            host,
            config,
            entries,
        })
    }

    fn icon(&self) -> &str {
        &self.config.icon
    }

    fn hidden(&self) -> bool {
        self.config.hide_from_providerlist
    }

    fn query(&self, q: &Query, out: &mut ItemSink) {
        let cfg = &self.config;
        let empty = q.text.is_empty();
        let mut found = false;

        for e in &self.entries {
            if out.cancelled() {
                return;
            }
            let mut text = &e.bin;
            let mut score = 0;
            let mut fuzzy = None;
            if !empty {
                let bin = self.host.fuzzy_match(q.text, &e.bin, q.exact);
                let alias = (!e.alias.is_empty())
                    .then(|| self.host.fuzzy_match(q.text, &e.alias, q.exact))
                    .flatten();
                let best = match (bin, alias) {
                    (Some(b), Some(a)) if a.score > b.score => Some((&e.alias, a)),
                    (Some(b), _) => Some((&e.bin, b)),
                    (None, a) => a.map(|a| (&e.alias, a)),
                };
                if let Some((t, m)) = best {
                    text = t;
                    score = m.score;
                    fuzzy = Some(FuzzyInfo {
                        start: m.start,
                        field: "text".into(),
                        positions: m.positions,
                    });
                }
            }

            let mut usage = 0;
            if cfg.history && (score > cfg.min_score || (empty && cfg.history_when_empty)) {
                usage = self.history.usage_score(q.text, &e.identifier);
                score += usage;
            }

            if score > cfg.min_score || empty {
                let mut item = self.item(&e.identifier, text.clone(), score);
                item.fuzzy = fuzzy;
                if usage != 0 {
                    item.state.push(history::STATE_HISTORY.into());
                }
                out.push(&item);
                found = true;
            }
        }

        if !found && q.single && !empty {
            let text = format!("{}{}", cfg.generic_text, q.text);
            out.push(&self.item(GENERIC, text, GENERIC_SCORE));
        }
    }

    fn activate(&self, a: &Activation) -> Result<(), ActivateError> {
        match a.action {
            ACTION_RUN | "" => self.run(a, false),
            ACTION_RUN_TERMINAL => self.run(a, true),
            history::ACTION_DELETE => {
                self.history.remove(a.identifier);
                Ok(())
            }
            _ => Err(ActivateError::UnknownAction),
        }
    }
}

relephant_sdk::export_provider!(Runner, name: "runner", pretty: "Runner");

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn tempdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("el-runner-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn file(path: &Path, mode: u32) {
        std::fs::write(path, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn scans_executables() {
        let root = tempdir("scan");
        let (a, b) = (root.join("a"), root.join("b"));
        std::fs::create_dir_all(a.join("subdir")).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        file(&a.join("tool"), 0o755);
        file(&a.join("[ odd"), 0o700);
        file(&a.join("data"), 0o644);
        file(&a.join("subdir/nested"), 0o755);
        file(&b.join("tool"), 0o755);
        std::os::unix::fs::symlink(a.join("tool"), b.join("link")).unwrap();
        std::os::unix::fs::symlink(a.join("missing"), b.join("dangling")).unwrap();
        std::os::unix::fs::symlink(a.join("subdir"), b.join("dirlink")).unwrap();

        let path = std::env::join_paths([&a, &root.join("nope"), &b]).unwrap();
        assert_eq!(scan_path(&path), vec!["[ odd", "link", "tool"]);

        let es = entries(&Config::default(), &path);
        assert_eq!(es[0].command, r"'[ odd'");
        assert_eq!(es[2].command, "tool");
        // md5("tool"), matching the Go provider's identifiers.
        assert_eq!(es[2].identifier, "39ab32c5aeb56c9f5ae17f073ce31023");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn explicits_replace_path() {
        let config: Config = toml::from_str(
            "min_score = 10\n[[explicits]]\nexec = \"firefox --private-window\"\nalias = \"private\"\n\
             [[explicits]]\nexec = \"htop\"\n[[explicits]]\nalias = \"no exec\"\n",
        )
        .unwrap();
        assert_eq!(config.min_score, 10);
        assert_eq!(config.generic_text, "run: ");
        let es = entries(&config, OsStr::new("/usr/bin"));
        assert_eq!(es.len(), 2);
        assert_eq!(
            (
                es[0].bin.as_str(),
                es[0].alias.as_str(),
                es[0].command.as_str()
            ),
            (
                "firefox --private-window",
                "private",
                "firefox --private-window"
            )
        );
        assert_eq!(es[1].alias, "");
    }

    #[test]
    fn quoting() {
        assert_eq!(shell_quote("python3.12"), "python3.12");
        assert_eq!(shell_quote("["), "'['");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
    }
}
