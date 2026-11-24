//! The systemd user unit, and `relephant service install|uninstall` for
//! installs without a package (a package ships
//! `packaging/systemd/relephant.service` in `/usr/lib/systemd/user`).

use std::path::{Path, PathBuf};

pub const UNIT_NAME: &str = "relephant.service";

/// The unit text, starting `exec` with no arguments (that serves).
pub fn unit(exec: &Path) -> String {
    format!(
        "[Unit]
Description=relephant, data provider service for launchers
PartOf=graphical-session.target
After=graphical-session.target

[Service]
Type=simple
ExecStart={}
Restart=on-failure

[Install]
WantedBy=graphical-session.target
",
        quote_exec(&exec.to_string_lossy())
    )
}

/// Quote a path for `ExecStart=`: `%` and `$` would be specifiers and
/// variables; whitespace, quotes and backslashes need a quoted word.
fn quote_exec(s: &str) -> String {
    let s = s.replace('%', "%%").replace('$', "$$");
    if s.chars().any(|c| c.is_whitespace() || c == '"' || c == '\'' || c == '\\') {
        format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        s
    }
}

/// `$XDG_CONFIG_HOME/systemd/user/relephant.service` (`~/.config` by default).
pub fn unit_path() -> Result<PathBuf, String> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .ok_or("cannot determine the config dir (neither XDG_CONFIG_HOME nor HOME is set)")?;
    Ok(base.join("systemd/user").join(UNIT_NAME))
}

/// Runs `systemctl --user <args>`.
pub type Systemctl<'a> = &'a mut dyn FnMut(&[&str]) -> Result<(), String>;

/// Write the unit for `exec` to `file`, reload systemd and enable + start it.
pub fn install(file: &Path, exec: &Path, systemctl: Systemctl) -> Result<(), String> {
    let dir = file.parent().ok_or("bad unit path")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    std::fs::write(file, unit(exec)).map_err(|e| format!("{}: {e}", file.display()))?;
    println!("wrote {}", file.display());
    systemctl(&["daemon-reload"])?;
    systemctl(&["enable", "--now", UNIT_NAME])
}

/// Disable + stop the unit, remove `file` if it exists, reload systemd.
pub fn uninstall(file: &Path, systemctl: Systemctl) -> Result<(), String> {
    let disabled = systemctl(&["disable", "--now", UNIT_NAME]);
    match std::fs::remove_file(file) {
        Ok(()) => println!("removed {}", file.display()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            println!("{} does not exist", file.display())
        }
        Err(e) => return Err(format!("{}: {e}", file.display())),
    }
    systemctl(&["daemon-reload"])?;
    disabled
}

/// The real `systemctl --user`, failing on a non-zero exit.
pub fn systemctl(args: &[&str]) -> Result<(), String> {
    let status = std::process::Command::new("systemctl")
        .arg("--user")
        .args(args)
        .status()
        .map_err(|e| format!("systemctl: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("systemctl --user {}: {status}", args.join(" ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shipped_unit_matches() {
        let shipped = include_str!("../../../packaging/systemd/relephant.service");
        assert_eq!(shipped, unit(Path::new("/usr/bin/relephant")));
    }

    #[test]
    fn exec_quoting() {
        assert_eq!(quote_exec("/usr/bin/relephant"), "/usr/bin/relephant");
        assert_eq!(quote_exec("/opt/a b/relephant"), "\"/opt/a b/relephant\"");
        assert_eq!(quote_exec("/x/100%/$y"), "/x/100%%/$$y");
        assert_eq!(quote_exec("/a \"b\"\\c"), "\"/a \\\"b\\\"\\\\c\"");
    }

    #[test]
    fn install_then_uninstall() {
        let dir = std::env::temp_dir().join(format!("relephant-unit-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("systemd/user").join(UNIT_NAME);
        let mut calls: Vec<String> = Vec::new();
        let mut fake = |args: &[&str]| {
            calls.push(args.join(" "));
            Ok(())
        };
        install(&file, Path::new("/opt/bin/relephant"), &mut fake).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("\nExecStart=/opt/bin/relephant\n"), "{text}");
        uninstall(&file, &mut fake).unwrap();
        assert!(!file.exists());
        // Uninstalling again is fine.
        uninstall(&file, &mut fake).unwrap();
        assert_eq!(
            calls,
            [
                "daemon-reload",
                "enable --now relephant.service",
                "disable --now relephant.service",
                "daemon-reload",
                "disable --now relephant.service",
                "daemon-reload",
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
