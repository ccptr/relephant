//! Desktop Entry parsing per the freedesktop.org Desktop Entry spec.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub generic_name: String,
    pub comment: String,
    pub icon: String,
    /// Shell-ready command line (field codes expanded, args quoted).
    pub exec: String,
    pub path: String,
    pub startup_wm_class: String,
    pub keywords: Vec<String>,
    pub categories: Vec<String>,
    pub only_show_in: Vec<String>,
    pub not_show_in: Vec<String>,
    pub no_display: bool,
    pub hidden: bool,
    pub terminal: bool,
    /// Action id, for `[Desktop Action <id>]` entries.
    pub action: String,
    /// Name of the application, for actions.
    pub parent: String,
    pub flatpak: String,
    pub snap: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DesktopFile {
    pub entry: Entry,
    pub actions: Vec<Entry>,
    pub source: PathBuf,
}

/// The user's locale, split per the spec's matching rules.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Locale {
    lang: String,
    country: String,
    modifier: String,
}

impl Locale {
    /// Parse `lang_COUNTRY.ENCODING@MODIFIER`; every part but `lang` optional.
    pub fn parse(s: &str) -> Locale {
        let (rest, modifier) = s.split_once('@').unwrap_or((s, ""));
        let rest = rest.split('.').next().unwrap_or("");
        let (lang, country) = rest.split_once('_').unwrap_or((rest, ""));
        if lang == "C" || lang == "POSIX" {
            return Locale::default();
        }
        Locale {
            lang: lang.into(),
            country: country.into(),
            modifier: modifier.into(),
        }
    }

    /// From the environment: LC_ALL, then LC_MESSAGES, then LANG.
    pub fn from_env() -> Locale {
        ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty()))
            .map(|s| Locale::parse(&s))
            .unwrap_or_default()
    }

    /// Locale suffixes to try, best first. Empty when no locale is set.
    fn candidates(&self) -> Vec<String> {
        if self.lang.is_empty() {
            return Vec::new();
        }
        let (l, c, m) = (&self.lang, &self.country, &self.modifier);
        let mut v = Vec::new();
        if !c.is_empty() && !m.is_empty() {
            v.push(format!("{l}_{c}@{m}"));
        }
        if !c.is_empty() {
            v.push(format!("{l}_{c}"));
        }
        if !m.is_empty() {
            v.push(format!("{l}@{m}"));
        }
        v.push(l.clone());
        v
    }
}

/// Raw key/values of one group: key -> (locale -> value), "" = unlocalised.
type Group = HashMap<String, HashMap<String, String>>;

struct Groups {
    main: Option<Group>,
    /// In file order.
    actions: Vec<(String, Group)>,
}

fn split_groups(text: &str) -> Groups {
    let mut main = None;
    let mut actions = Vec::new();
    // Which group the following lines belong to.
    enum Cur {
        Skip,
        Main,
        Action,
    }
    let mut cur = Cur::Skip;

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(header) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            cur = if header == "Desktop Entry" && main.is_none() {
                main = Some(Group::new());
                Cur::Main
            } else if let Some(id) = header.strip_prefix("Desktop Action ") {
                actions.push((id.to_string(), Group::new()));
                Cur::Action
            } else {
                Cur::Skip
            };
            continue;
        }
        let group = match cur {
            Cur::Skip => continue,
            Cur::Main => main.as_mut().unwrap(),
            Cur::Action => &mut actions.last_mut().unwrap().1,
        };
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim_end();
        let (key, locale) = match key.split_once('[') {
            Some((k, rest)) => (k, rest.trim_end_matches(']')),
            None => (key, ""),
        };
        group
            .entry(key.to_string())
            .or_default()
            .entry(locale.to_string())
            // First occurrence wins on duplicates.
            .or_insert_with(|| value.trim_start().to_string());
    }
    Groups { main, actions }
}

/// Decode `\s \n \t \r \\` escapes of `string`-typed values.
fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(o) => {
                out.push('\\');
                out.push(o);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// Split a `;`-separated list (honouring `\;`) and unescape the parts.
fn split_list(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&';') => {
                cur.push(';');
                chars.next();
            }
            ';' => out.push(unescape(&std::mem::take(&mut cur))),
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(unescape(&cur));
    }
    out.retain(|s| !s.is_empty());
    out
}

struct Reader<'a> {
    group: &'a Group,
    locales: &'a [String],
}

impl Reader<'_> {
    fn raw(&self, key: &str) -> Option<&str> {
        self.group
            .get(key)
            .and_then(|m| m.get(""))
            .map(String::as_str)
    }

    fn localized_raw(&self, key: &str) -> Option<&str> {
        let m = self.group.get(key)?;
        self.locales
            .iter()
            .find_map(|l| m.get(l))
            .or_else(|| m.get(""))
            .map(String::as_str)
    }

    fn string(&self, key: &str) -> String {
        self.raw(key).map(unescape).unwrap_or_default()
    }

    fn localized(&self, key: &str) -> String {
        self.localized_raw(key).map(unescape).unwrap_or_default()
    }

    fn list(&self, key: &str) -> Vec<String> {
        self.raw(key).map(split_list).unwrap_or_default()
    }

    fn localized_list(&self, key: &str) -> Vec<String> {
        self.localized_raw(key).map(split_list).unwrap_or_default()
    }

    fn bool(&self, key: &str) -> bool {
        self.raw(key)
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"))
    }

    fn entry(&self, source: &Path, file_icon: &str) -> Entry {
        let name = self.localized("Name");
        let icon = self.localized("Icon");
        let exec = self
            .raw("Exec")
            .map(|e| {
                expand_exec(
                    &unescape(e),
                    if icon.is_empty() { file_icon } else { &icon },
                    &name,
                    source,
                )
            })
            .unwrap_or_default();
        Entry {
            name,
            generic_name: self.localized("GenericName"),
            comment: self.localized("Comment"),
            icon,
            exec,
            path: self.string("Path"),
            startup_wm_class: self.string("StartupWMClass"),
            keywords: self.localized_list("Keywords"),
            categories: self.list("Categories"),
            only_show_in: self.list("OnlyShowIn"),
            not_show_in: self.list("NotShowIn"),
            no_display: self.bool("NoDisplay"),
            hidden: self.bool("Hidden"),
            terminal: self.bool("Terminal"),
            action: String::new(),
            parent: String::new(),
            flatpak: self.string("X-Flatpak"),
            snap: self.string("X-SnapInstanceName"),
        }
    }
}

/// Parse a desktop file's contents. Returns `None` for files that aren't
/// launchable applications (no `[Desktop Entry]`, other `Type`, no `Exec`,
/// or no `Name`), except hidden entries, which are kept so they can mask
/// lower-priority files with the same id.
pub fn parse(
    text: &str,
    source: &Path,
    locale: &Locale,
    icon_placeholder: &str,
) -> Option<DesktopFile> {
    let groups = split_groups(text);
    let main = groups.main?;
    let locales = locale.candidates();
    let r = Reader {
        group: &main,
        locales: &locales,
    };

    let kind = r.string("Type");
    let mut entry = r.entry(source, "");
    let masks = entry.hidden;
    if !masks
        && ((!kind.is_empty() && kind != "Application")
            || entry.name.is_empty()
            || entry.exec.is_empty())
    {
        return None;
    }
    if entry.icon.is_empty() {
        entry.icon = icon_placeholder.to_string();
    }

    // Only actions listed in `Actions=` are valid, in that order. Fall back
    // to all action groups when the key is missing.
    let listed = r.list("Actions");
    let mut actions = Vec::new();
    let mut push_action = |id: &str, g: &Group| {
        let ar = Reader {
            group: g,
            locales: &locales,
        };
        let mut a = ar.entry(source, &entry.icon);
        if a.name.is_empty() || a.exec.is_empty() {
            return;
        }
        a.action = id.to_string();
        a.parent = entry.name.clone();
        if a.categories.is_empty() {
            a.categories = entry.categories.clone();
        }
        if a.comment.is_empty() {
            a.comment = entry.comment.clone();
        }
        if a.generic_name.is_empty() {
            a.generic_name = entry.generic_name.clone();
        }
        if a.keywords.is_empty() {
            a.keywords = entry.keywords.clone();
        }
        if a.icon.is_empty() {
            a.icon = entry.icon.clone();
        }
        a.hidden = entry.hidden;
        a.no_display = entry.no_display;
        a.only_show_in = entry.only_show_in.clone();
        a.not_show_in = entry.not_show_in.clone();
        a.path = entry.path.clone();
        a.terminal = entry.terminal;
        a.startup_wm_class = entry.startup_wm_class.clone();
        a.flatpak = entry.flatpak.clone();
        a.snap = entry.snap.clone();
        actions.push(a);
    };
    if listed.is_empty() {
        for (id, g) in &groups.actions {
            push_action(id, g);
        }
    } else {
        for id in &listed {
            if let Some((_, g)) = groups.actions.iter().find(|(gid, _)| gid == id) {
                push_action(id, g);
            }
        }
    }

    Some(DesktopFile {
        entry,
        actions,
        source: source.to_path_buf(),
    })
}

/// Quote `arg` for `sh -c` if needed.
pub fn shell_quote(arg: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "@%+=:,./_-".contains(c);
    if !arg.is_empty() && arg.chars().all(safe) {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', r"'\''"))
    }
}

/// Split an Exec value into arguments per the spec's quoting rules.
fn split_exec(exec: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_arg = false;
    let mut quoted = false;
    let mut chars = exec.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                in_arg = true;
            }
            '\\' if quoted => match chars.peek() {
                Some(&n @ ('"' | '`' | '$' | '\\')) => {
                    cur.push(n);
                    chars.next();
                }
                _ => cur.push('\\'),
            },
            c if c.is_whitespace() && !quoted => {
                if in_arg {
                    args.push(std::mem::take(&mut cur));
                    in_arg = false;
                }
            }
            c => {
                cur.push(c);
                in_arg = true;
            }
        }
    }
    if in_arg {
        args.push(cur);
    }
    args
}

/// Turn an Exec value into a shell command line: drop file/URL field codes
/// (relephant launches apps without arguments), expand `%i %c %k`, and quote
/// each argument so `sh -c` sees exactly the arguments the spec intends.
pub fn expand_exec(exec: &str, icon: &str, name: &str, source: &Path) -> String {
    let mut out: Vec<String> = Vec::new();
    for arg in split_exec(exec) {
        match arg.as_str() {
            "%f" | "%F" | "%u" | "%U" | "%d" | "%D" | "%n" | "%N" | "%v" | "%m" => continue,
            "%i" => {
                if !icon.is_empty() {
                    out.push("--icon".into());
                    out.push(icon.into());
                }
                continue;
            }
            "%c" => {
                out.push(name.into());
                continue;
            }
            "%k" => {
                out.push(source.to_string_lossy().into_owned());
                continue;
            }
            _ => {}
        }
        // Field codes embedded in a larger argument.
        let mut s = String::with_capacity(arg.len());
        let mut chars = arg.chars();
        while let Some(c) = chars.next() {
            if c != '%' {
                s.push(c);
                continue;
            }
            match chars.next() {
                Some('%') => s.push('%'),
                Some('c') => s.push_str(name),
                Some('k') => s.push_str(&source.to_string_lossy()),
                _ => {}
            }
        }
        out.push(s);
    }
    out.iter()
        .map(|a| shell_quote(a))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIREFOX: &str = r#"
[Desktop Entry]
Version=1.0
Name=Firefox
Name[de]=Feuerfuchs
GenericName=Web Browser
Comment=Browse the Web
Exec=/usr/lib/firefox/firefox %u
Icon=firefox
Terminal=false
Type=Application
Categories=Network;WebBrowser;
Keywords=Internet;WWW;Browser\;Web;
Actions=new-private-window;new-window;

[Desktop Action new-window]
Name=New Window
Exec=/usr/lib/firefox/firefox --new-window %u

[Desktop Action new-private-window]
Name=New Private Window
Name[de]=Neues privates Fenster
Exec=/usr/lib/firefox/firefox --private-window %u

[Desktop Action unlisted]
Name=Unlisted
Exec=nope

[X-Other Group]
Name=Ignored
"#;

    fn p(text: &str, locale: &str) -> Option<DesktopFile> {
        parse(
            text,
            Path::new("/usr/share/applications/firefox.desktop"),
            &Locale::parse(locale),
            "placeholder",
        )
    }

    #[test]
    fn parses_entry_and_actions() {
        let f = p(FIREFOX, "en_US.UTF-8").unwrap();
        assert_eq!(f.entry.name, "Firefox");
        assert_eq!(f.entry.generic_name, "Web Browser");
        assert_eq!(f.entry.exec, "/usr/lib/firefox/firefox");
        assert_eq!(f.entry.categories, vec!["Network", "WebBrowser"]);
        assert_eq!(f.entry.keywords, vec!["Internet", "WWW", "Browser;Web"]);
        // Order from Actions=, unlisted groups dropped, inherited fields set.
        let names: Vec<_> = f.actions.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, vec!["New Private Window", "New Window"]);
        let a = &f.actions[0];
        assert_eq!(a.action, "new-private-window");
        assert_eq!(a.parent, "Firefox");
        assert_eq!(a.icon, "firefox");
        assert_eq!(a.exec, "/usr/lib/firefox/firefox --private-window");
        assert_eq!(a.comment, "Browse the Web");
    }

    #[test]
    fn localisation() {
        let f = p(FIREFOX, "de_DE.UTF-8").unwrap();
        assert_eq!(f.entry.name, "Feuerfuchs");
        assert_eq!(f.actions[0].name, "Neues privates Fenster");
        assert_eq!(f.actions[0].parent, "Feuerfuchs");
        assert_eq!(f.actions[1].name, "New Window");

        let l = Locale::parse("sr_RS.UTF-8@latin");
        assert_eq!(
            l.candidates(),
            vec!["sr_RS@latin", "sr_RS", "sr@latin", "sr"]
        );
        assert!(Locale::parse("C.UTF-8").candidates().is_empty());
    }

    #[test]
    fn skips_non_applications() {
        assert!(p("[Desktop Entry]\nType=Link\nName=x\nURL=http://x\n", "").is_none());
        assert!(p("[Desktop Entry]\nName=NoExec\n", "").is_none());
        assert!(p("[Desktop Entry]\nExec=noname\n", "").is_none());
        assert!(p("[Other]\nName=x\nExec=y\n", "").is_none());
        // Hidden entries are kept so they mask system files.
        let f = p("[Desktop Entry]\nHidden=true\n", "").unwrap();
        assert!(f.entry.hidden);
        // Missing icon gets the placeholder.
        assert_eq!(
            p("[Desktop Entry]\nName=a\nExec=a\n", "")
                .unwrap()
                .entry
                .icon,
            "placeholder"
        );
    }

    #[test]
    fn exec_quoting_and_field_codes() {
        let src = Path::new("/a/b.desktop");
        let e = |s: &str| expand_exec(&unescape(s), "ico", "App Name", src);
        assert_eq!(e("foo %U"), "foo");
        assert_eq!(e("foo %i %c %k"), "foo --icon ico 'App Name' /a/b.desktop");
        assert_eq!(
            e(r#"sh -c "echo \"hi\" && ls \$HOME""#),
            r#"sh -c 'echo "hi" && ls $HOME'"#
        );
        assert_eq!(
            e(r#""/opt/My App/bin" --x=100%%"#),
            "'/opt/My App/bin' --x=100%"
        );
        assert_eq!(e("it's"), r"'it'\''s'");
        assert_eq!(e(r#"a """#), "a ''");
        // String-level escapes are decoded before argument splitting, so
        // `\s` separates arguments like a literal space.
        assert_eq!(e(r"echo a\sb"), "echo a b");
    }

    #[test]
    fn list_and_unescape() {
        assert_eq!(split_list("a;b\\;c;;d"), vec!["a", "b;c", "d"]);
        assert_eq!(unescape(r"a\sb\nc\\d\x"), "a b\nc\\d\\x");
    }
}
