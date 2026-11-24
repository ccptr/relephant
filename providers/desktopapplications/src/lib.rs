//! Desktop applications provider: launches `.desktop` entries.
//!
//! Features: localisation, application actions, usage history, pinning,
//! aliases, blacklist, terminal apps, launch prefixes (via the host) and
//! live reloading when desktop files change.

pub mod parser;

use relephant_sdk::history::{self, History};
use relephant_sdk::{
    ActivateError, Activation, FuzzyInfo, Host, Item, ItemSink, Provider, Query, Spawn,
};
use notify::Watcher;
use parser::{DesktopFile, Entry, Locale};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

pub const NAME: &str = "desktopapplications";

const ACTION_START: &str = "start";
const ACTION_NEW_INSTANCE: &str = "new_instance";
const ACTION_EDIT: &str = "edit";
const ACTION_PIN: &str = "pin";
const ACTION_UNPIN: &str = "unpin";
const ACTION_PIN_UP: &str = "pinup";
const ACTION_PIN_DOWN: &str = "pindown";

/// Score given to alias matches and the base for pinned items.
const TOP_SCORE: i32 = 1_000_000;

#[derive(Deserialize, Debug, Clone)]
#[serde(default)]
pub struct Config {
    /// Icon for the provider.
    pub icon: String,
    /// Minimum score for items to be shown.
    pub min_score: i32,
    pub hide_from_providerlist: bool,
    /// Override the system locale (e.g. `de_DE`).
    pub locale: String,
    /// Minimum score for application actions to be shown.
    pub action_min_score: i32,
    /// Include application actions, e.g. "New Private Window".
    pub show_actions: bool,
    /// Keep showing the application itself when `show_actions` is set.
    pub show_generic: bool,
    /// Show application actions for an empty query.
    pub show_actions_without_query: bool,
    /// Use launch history for sorting.
    pub history: bool,
    /// Use history for an empty query too.
    pub history_when_empty: bool,
    /// Only match the title, not keywords/comment/exec.
    pub only_search_title: bool,
    /// Icon for applications without one.
    pub icon_placeholder: String,
    /// `alias => identifier`; a query equal to the alias puts that item on top.
    pub aliases: HashMap<String, String>,
    /// Regexps matched against desktop file ids (without `.desktop`).
    pub blacklist: Vec<String>,
    // Options of the Go implementation that aren't ported yet.
    pub window_integration: bool,
    pub wm_integration: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            icon: "applications-other".into(),
            min_score: 30,
            hide_from_providerlist: false,
            locale: String::new(),
            action_min_score: 20,
            show_actions: false,
            show_generic: true,
            show_actions_without_query: false,
            history: true,
            history_when_empty: false,
            only_search_title: false,
            icon_placeholder: "applications-other".into(),
            aliases: HashMap::new(),
            blacklist: Vec::new(),
            window_integration: false,
            wm_integration: false,
        }
    }
}

type Files = HashMap<String, Arc<DesktopFile>>;

/// Settings needed to (re)scan, shared with the watcher thread.
struct Scanner {
    dirs: Vec<PathBuf>,
    locale: Locale,
    blacklist: Vec<regex::Regex>,
    icon_placeholder: String,
}

pub struct DesktopApplications {
    host: Host,
    config: Config,
    scanner: Arc<Scanner>,
    files: Arc<RwLock<Files>>,
    desktops: Vec<String>,
    history: History,
    pins: Mutex<Vec<String>>,
    pins_file: PathBuf,
    _watcher: Option<notify::RecommendedWatcher>,
}

/// `$XDG_DATA_HOME/applications`, then each `$XDG_DATA_DIRS/applications`.
pub fn application_dirs() -> Vec<PathBuf> {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let home = env("HOME").unwrap_or_else(|| "/".into());
    let data_home = env("XDG_DATA_HOME").unwrap_or_else(|| format!("{home}/.local/share"));
    let data_dirs = env("XDG_DATA_DIRS").unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let mut dirs = vec![PathBuf::from(data_home).join("applications")];
    for d in data_dirs.split(':').filter(|d| !d.is_empty()) {
        let p = Path::new(d).join("applications");
        if !dirs.contains(&p) {
            dirs.push(p);
        }
    }
    dirs
}

fn walk(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    if depth > 8 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    paths.sort();
    for p in paths {
        let Ok(md) = std::fs::metadata(&p) else {
            continue;
        };
        if md.is_dir() {
            walk(&p, depth + 1, out);
        } else if p.extension().is_some_and(|e| e == "desktop") {
            out.push(p);
        }
    }
}

impl Scanner {
    /// Parse every desktop file. Ids are file names; the first directory
    /// providing an id wins, so user entries shadow (or hide) system ones.
    fn scan(&self) -> Files {
        let mut files = Files::new();
        for dir in &self.dirs {
            let mut paths = Vec::new();
            walk(dir, 0, &mut paths);
            for path in paths {
                let Some(id) = path
                    .file_name()
                    .and_then(|f| f.to_str())
                    .map(str::to_string)
                else {
                    continue;
                };
                if files.contains_key(&id) {
                    continue;
                }
                let stem = id.trim_end_matches(".desktop");
                if self.blacklist.iter().any(|r| r.is_match(stem)) {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                if let Some(f) = parser::parse(&text, &path, &self.locale, &self.icon_placeholder) {
                    files.insert(id, Arc::new(f));
                }
            }
        }
        files
    }
}

/// Watch the application dirs; rescan (debounced) on changes.
fn start_watcher(
    host: Host,
    scanner: Arc<Scanner>,
    files: Arc<RwLock<Files>>,
) -> notify::Result<notify::RecommendedWatcher> {
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        let Ok(ev) = res else { return };
        if matches!(ev.kind, notify::EventKind::Access(_)) {
            return;
        }
        let relevant = ev
            .paths
            .iter()
            .any(|p| p.extension().is_some_and(|e| e == "desktop") || p.is_dir());
        if relevant {
            let _ = tx.send(());
        }
    })?;
    for dir in &scanner.dirs {
        if dir.is_dir()
            && let Err(e) = watcher.watch(dir, notify::RecursiveMode::Recursive)
        {
            host.warn(format!("watch {}: {e}", dir.display()));
        }
    }
    std::thread::spawn(move || {
        // Exits when the watcher (and with it `tx`) is dropped.
        while rx.recv().is_ok() {
            // Package managers touch many files at once; coalesce.
            while rx.recv_timeout(Duration::from_millis(250)).is_ok() {}
            let new = scanner.scan();
            host.info(format!("reloaded {} desktop files", new.len()));
            *files.write().unwrap() = new;
            host.notify_updated(None);
        }
    });
    Ok(watcher)
}

fn load_pins(path: &Path) -> Vec<String> {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn contains_any(haystack: &[String], needles: &[String]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

impl DesktopApplications {
    fn visible(&self, e: &Entry) -> bool {
        !(e.hidden
            || e.no_display
            || (!e.not_show_in.is_empty() && contains_any(&e.not_show_in, &self.desktops))
            || (!e.only_show_in.is_empty() && !contains_any(&e.only_show_in, &self.desktops)))
    }

    /// Best fuzzy match over the entry's searchable fields:
    /// (matched field text, score, match).
    fn score(
        &self,
        query: &str,
        e: &Entry,
        exact: bool,
    ) -> Option<(String, i32, relephant_sdk::Match)> {
        let keywords;
        let fields: Vec<&str> = if self.config.only_search_title {
            vec![&e.name]
        } else {
            keywords = e.keywords.join(",");
            vec![
                &e.name,
                &e.exec,
                &e.parent,
                &e.generic_name,
                &keywords,
                &e.comment,
            ]
        };
        let mut best: Option<(usize, relephant_sdk::Match)> = None;
        for (i, f) in fields.iter().enumerate() {
            if let Some(m) = self.host.fuzzy_match(query, f, exact)
                && m.score > best.as_ref().map_or(0, |(_, b)| b.score)
            {
                best = Some((i, m));
            }
        }
        let (i, m) = best?;
        // Later fields (exec, keywords, ...) count a bit less than the name.
        let modifier = (i as i32 * 5).min(50);
        let score = (m.score - modifier - m.start).max(10);
        Some((fields[i].to_string(), score, m))
    }

    fn pin_actions(&self, id: &str, pins: &[String], actions: &mut Vec<String>) -> bool {
        match pins.iter().position(|p| p == id) {
            Some(i) => {
                actions.push(ACTION_UNPIN.into());
                if i != 0 {
                    actions.push(ACTION_PIN_UP.into());
                }
                if i != pins.len() - 1 {
                    actions.push(ACTION_PIN_DOWN.into());
                }
                true
            }
            None => {
                actions.push(ACTION_PIN.into());
                false
            }
        }
    }

    fn flags(e: &Entry, state: &mut Vec<String>) {
        if !e.flatpak.is_empty() {
            state.push("flatpak".into());
        }
        if !e.snap.is_empty() {
            state.push("snap".into());
        }
    }

    fn alias_item(&self, id: &str, e: &Entry, subtext: &str) -> Item {
        let mut it = Item::new(id, &e.name);
        it.subtext = subtext.to_string();
        it.icon = e.icon.clone();
        it.actions = vec![ACTION_START.into(), ACTION_EDIT.into()];
        it.score = TOP_SCORE;
        it
    }

    fn save_pins(&self, pins: &[String]) {
        if let Some(dir) = self.pins_file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let json = serde_json::to_vec(pins).unwrap_or_default();
        if let Err(e) = std::fs::write(&self.pins_file, json) {
            self.host.error(format!("saving pins: {e}"));
        }
    }

    fn lookup(&self, identifier: &str) -> Result<(Arc<DesktopFile>, Option<usize>), ActivateError> {
        let (id, action) = match identifier.split_once(':') {
            Some((id, a)) => (id, Some(a)),
            None => (identifier, None),
        };
        let f = self
            .files
            .read()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or(ActivateError::UnknownItem)?;
        let idx = match action {
            Some(a) => Some(
                f.actions
                    .iter()
                    .position(|x| x.action == a)
                    .ok_or(ActivateError::UnknownItem)?,
            ),
            None => None,
        };
        Ok((f, idx))
    }

    fn start(&self, a: &Activation) -> Result<(), ActivateError> {
        let (f, idx) = self.lookup(a.identifier)?;
        let e = idx.map_or(&f.entry, |i| &f.actions[i]);
        let command = if a.arguments.is_empty() {
            e.exec.clone()
        } else {
            format!("{} {}", e.exec, a.arguments)
        };
        self.host
            .spawn(&Spawn {
                command: &command,
                cwd: (!e.path.is_empty()).then_some(e.path.as_str()),
                terminal: e.terminal,
                ..Default::default()
            })
            .map_err(|errno| ActivateError::Failed(format!("spawn {command:?}: errno {errno}")))?;
        if self.config.history {
            self.history.save(a.query, a.identifier);
        }
        Ok(())
    }

    /// Open the desktop file in the user's editor. System files are edited
    /// as a copy, saved to `~/.local/share/applications` only if changed.
    fn edit(&self, identifier: &str) -> Result<(), ActivateError> {
        let (f, _) = self.lookup(identifier)?;
        let source = f.source.clone();
        let id = source
            .file_name()
            .map(|n| n.to_owned())
            .ok_or(ActivateError::UnknownItem)?;
        let host = self.host;
        let user_dir = self.scanner.dirs[0].clone();
        let files = self.files.clone();

        std::thread::spawn(move || {
            let is_user = source.starts_with(&user_dir);
            let (target, original) = if is_user {
                (source.clone(), None)
            } else {
                let Ok(original) = std::fs::read(&source) else {
                    host.error(format!("edit: cannot read {}", source.display()));
                    return;
                };
                let tmp =
                    std::env::temp_dir().join(format!("relephant-edit-{}", id.to_string_lossy()));
                if std::fs::write(&tmp, &original).is_err() {
                    host.error("edit: cannot write temp file");
                    return;
                }
                (tmp, Some(original))
            };

            let terminal = editor_is_terminal_app(&target, &files);
            let cmd = format!(
                "xdg-open {}",
                parser::shell_quote(&target.to_string_lossy())
            );
            let _ = host.spawn(&Spawn {
                command: &cmd,
                terminal,
                no_prefix: true,
                wait: true,
                ..Default::default()
            });

            if let Some(original) = original {
                match std::fs::read(&target) {
                    Ok(data) if data != original => {
                        let dest = user_dir.join(&id);
                        let _ = std::fs::create_dir_all(&user_dir);
                        match std::fs::write(&dest, data) {
                            Ok(()) => host.info(format!("saved {}", dest.display())),
                            Err(e) => host.error(format!("edit: writing {}: {e}", dest.display())),
                        }
                    }
                    _ => {}
                }
                let _ = std::fs::remove_file(&target);
            }
        });
        Ok(())
    }

    fn toggle_pin(&self, id: &str) {
        let mut pins = self.pins.lock().unwrap();
        match pins.iter().position(|p| p == id) {
            Some(i) => {
                pins.remove(i);
            }
            None => pins.push(id.to_string()),
        }
        self.save_pins(&pins);
    }

    fn move_pin(&self, id: &str, down: bool) {
        let mut pins = self.pins.lock().unwrap();
        let Some(i) = pins.iter().position(|p| p == id) else {
            return;
        };
        let j = if down { i + 1 } else { i.wrapping_sub(1) };
        if j < pins.len() {
            pins.swap(i, j);
            self.save_pins(&pins);
        }
    }
}

/// Whether the default application for `file` is a terminal app (so
/// `xdg-open` must be run inside a terminal).
fn editor_is_terminal_app(file: &Path, files: &RwLock<Files>) -> bool {
    let run = |args: &[&str]| {
        std::process::Command::new("xdg-mime")
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    let Some(mime) = run(&["query", "filetype", &file.to_string_lossy()]) else {
        return false;
    };
    let Some(app) = run(&["query", "default", &mime]) else {
        return false;
    };
    files
        .read()
        .unwrap()
        .get(&app)
        .is_some_and(|f| f.entry.terminal)
}

impl Provider for DesktopApplications {
    fn new(host: Host) -> Result<Self, String> {
        let config: Config = host.load_config();
        if config.window_integration || config.wm_integration {
            host.warn("window_integration / wm_integration are not supported yet; ignoring");
        }
        let blacklist = config
            .blacklist
            .iter()
            .map(|r| regex::Regex::new(r).map_err(|e| format!("blacklist {r:?}: {e}")))
            .collect::<Result<Vec<_>, _>>()?;
        let locale = if config.locale.is_empty() {
            Locale::from_env()
        } else {
            Locale::parse(&config.locale)
        };
        let scanner = Arc::new(Scanner {
            dirs: application_dirs(),
            locale,
            blacklist,
            icon_placeholder: config.icon_placeholder.clone(),
        });

        let start = std::time::Instant::now();
        let files = Arc::new(RwLock::new(scanner.scan()));
        host.info(format!(
            "{} desktop files in {:?}",
            files.read().unwrap().len(),
            start.elapsed()
        ));

        let watcher = match start_watcher(host, scanner.clone(), files.clone()) {
            Ok(w) => Some(w),
            Err(e) => {
                host.warn(format!("file watching disabled: {e}"));
                None
            }
        };

        let desktops = std::env::var("XDG_CURRENT_DESKTOP")
            .unwrap_or_default()
            .split(':')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        let pins_file = host.cache_file(&format!("{NAME}_pinned.json"));

        Ok(DesktopApplications {
            history: History::load(host.cache_file(&format!("{NAME}_history.json"))),
            pins: Mutex::new(load_pins(&pins_file)),
            pins_file,
            host,
            config,
            scanner,
            files,
            desktops,
            _watcher: watcher,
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
        let query = q.text;
        let empty = query.is_empty();
        let alias = cfg.aliases.get(query).map(String::as_str);
        let files = self.files.read().unwrap().clone();
        let pins = self.pins.lock().unwrap().clone();

        for (id, f) in files.iter() {
            if out.cancelled() {
                return;
            }
            let e = &f.entry;
            if !self.visible(e) {
                continue;
            }

            if alias == Some(id.as_str()) {
                out.push(&self.alias_item(id, e, &e.generic_name));
            } else {
                let mut score = 0;
                let mut subtext = e.generic_name.clone();
                let mut fuzzy = None;
                if !empty && let Some((matched, s, m)) = self.score(query, e, q.exact) {
                    let field = if matched != e.name {
                        subtext = matched;
                        "subtext"
                    } else {
                        "text"
                    };
                    score = s;
                    fuzzy = Some(FuzzyInfo {
                        start: m.start,
                        field: field.into(),
                        positions: m.positions,
                    });
                }

                let mut usage = 0;
                if (cfg.history && score > cfg.min_score) || (empty && cfg.history_when_empty) {
                    usage = self.history.usage_score(query, id);
                    score += usage;
                }

                let pin_index = if empty {
                    pins.iter().position(|p| p == id)
                } else {
                    None
                };
                if let Some(i) = pin_index {
                    score = TOP_SCORE - i as i32;
                }

                // With actions shown and generic entries disabled, apps only
                // appear when they themselves matched.
                let wanted = score != 0
                    || usage != 0
                    || !cfg.show_actions
                    || cfg.show_generic
                    || f.actions.is_empty()
                    || empty;
                if wanted && (score >= cfg.min_score || empty) {
                    let mut state = Vec::new();
                    let mut actions = vec![ACTION_START.to_string(), ACTION_EDIT.to_string()];
                    if usage != 0 {
                        state.push(history::STATE_HISTORY.to_string());
                    }
                    let pinned = self.pin_actions(id, &pins, &mut actions);
                    state.push(if pinned { "pinned" } else { "unpinned" }.into());
                    Self::flags(e, &mut state);

                    out.push(&Item {
                        identifier: id.clone(),
                        text: e.name.clone(),
                        subtext,
                        icon: e.icon.clone(),
                        score,
                        state,
                        actions,
                        fuzzy,
                        ..Default::default()
                    });
                }
            }

            if !cfg.show_actions {
                continue;
            }
            for a in &f.actions {
                let ident = format!("{id}:{}", a.action);
                if alias == Some(ident.as_str()) {
                    out.push(&self.alias_item(&ident, a, &e.name));
                    continue;
                }

                let mut score = 0;
                let mut subtext = e.name.clone();
                let mut fuzzy = None;
                if !empty {
                    let Some((matched, s, m)) = self.score(query, a, q.exact) else {
                        continue;
                    };
                    if s < cfg.action_min_score {
                        continue;
                    }
                    let field = if matched != a.name {
                        subtext = matched;
                        "subtext"
                    } else {
                        "text"
                    };
                    score = s;
                    fuzzy = Some(FuzzyInfo {
                        start: m.start,
                        field: field.into(),
                        positions: m.positions,
                    });
                }

                let mut usage = 0;
                if cfg.history && (score > cfg.min_score || (empty && cfg.history_when_empty)) {
                    usage = self.history.usage_score(query, &ident);
                    score += usage;
                }
                let pin_index = if empty {
                    pins.iter().position(|p| *p == ident)
                } else {
                    None
                };
                if let Some(i) = pin_index {
                    score = TOP_SCORE - i as i32;
                }

                let wanted = (empty && cfg.show_actions_without_query)
                    || !empty
                    || usage != 0
                    || pin_index.is_some();
                if wanted && (score >= cfg.min_score || empty) {
                    let mut state = Vec::new();
                    let mut actions = vec![ACTION_START.to_string(), ACTION_EDIT.to_string()];
                    if usage != 0 {
                        state.push(history::STATE_HISTORY.to_string());
                    }
                    Self::flags(e, &mut state);
                    let pinned = self.pin_actions(&ident, &pins, &mut actions);
                    state.push(if pinned { "pinned" } else { "unpinned" }.into());

                    out.push(&Item {
                        identifier: ident,
                        text: a.name.clone(),
                        subtext,
                        icon: a.icon.clone(),
                        score,
                        state,
                        actions,
                        fuzzy,
                        ..Default::default()
                    });
                }
            }
        }
    }

    fn activate(&self, a: &Activation) -> Result<(), ActivateError> {
        match a.action {
            ACTION_START | ACTION_NEW_INSTANCE | "" => self.start(a),
            ACTION_EDIT => self.edit(a.identifier),
            ACTION_PIN | ACTION_UNPIN => {
                self.lookup(a.identifier)?;
                self.toggle_pin(a.identifier);
                Ok(())
            }
            ACTION_PIN_UP => {
                self.move_pin(a.identifier, false);
                Ok(())
            }
            ACTION_PIN_DOWN => {
                self.move_pin(a.identifier, true);
                Ok(())
            }
            history::ACTION_DELETE => {
                self.history.remove(a.identifier);
                Ok(())
            }
            _ => Err(ActivateError::UnknownAction),
        }
    }
}

relephant_sdk::export_provider!(DesktopApplications, name: "desktopapplications", pretty: "Desktop Applications");
