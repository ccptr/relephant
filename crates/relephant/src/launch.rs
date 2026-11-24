//! Process launching shared by all providers (`el_host.spawn`): launch
//! prefix detection, terminal wrapping, detaching.

use crate::config::RelephantConfig;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

#[derive(Debug, Clone, Default)]
pub struct Launcher {
    /// e.g. `uwsm-app --`; empty for none.
    pub prefix: String,
    /// Full terminal invocation prefix, e.g. `kitty -e`; empty if none found.
    pub terminal: String,
}

static LAUNCHER: OnceLock<Launcher> = OnceLock::new();

pub fn init(cfg: &RelephantConfig) {
    let _ = LAUNCHER.set(Launcher {
        prefix: detect_prefix(cfg),
        terminal: detect_terminal(cfg),
    });
}

pub fn get() -> &'static Launcher {
    LAUNCHER.get_or_init(Launcher::default)
}

pub fn which(bin: &str) -> Option<PathBuf> {
    if bin.contains('/') {
        let p = Path::new(bin);
        return p.is_file().then(|| p.to_path_buf());
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(bin)).find(|p| {
        std::fs::metadata(p)
            .map(|m| {
                m.is_file()
                    && std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o111 != 0
            })
            .unwrap_or(false)
    })
}

fn detect_prefix(cfg: &RelephantConfig) -> String {
    if !cfg.launch_prefix.is_empty() {
        return cfg.launch_prefix.clone();
    }
    if !cfg.auto_detect_launch_prefix {
        return String::new();
    }
    let prefix = if which("app2unit").is_some() && which("xdg-terminal-exec").is_some() {
        "app2unit"
    } else if which("uwsm").is_some()
        && Command::new("uwsm")
            .args(["check", "is-active"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    {
        "uwsm-app --"
    } else if std::env::var("XDG_CURRENT_DESKTOP").as_deref() == Ok("niri")
        && which("niri").is_some()
    {
        "niri msg action spawn --"
    } else if std::env::var_os("SYSTEMD_EXEC_PID").is_some() && which("systemd-run").is_some() {
        "systemd-run --user --scope"
    } else {
        ""
    };
    log::info!(
        "launch prefix: {}",
        if prefix.is_empty() { "<none>" } else { prefix }
    );
    prefix.to_string()
}

const TERMINALS: &[&str] = &[
    "xdg-terminal-exec",
    "kitty",
    "foot",
    "ghostty",
    "alacritty",
    "Eterm",
    "aterm",
    "gnome-terminal",
    "guake",
    "hyper",
    "konsole",
    "lilyterm",
    "lxterminal",
    "mate-terminal",
    "qterminal",
    "roxterm",
    "rxvt",
    "st",
    "terminator",
    "terminix",
    "terminology",
    "termit",
    "termite",
    "tilda",
    "tilix",
    "urxvt",
    "uxterm",
    "wezterm",
    "x-terminal-emulator",
    "xfce4-terminal",
    "xterm",
];

fn detect_terminal(cfg: &RelephantConfig) -> String {
    if !cfg.terminal_cmd.is_empty() {
        return cfg.terminal_cmd.clone();
    }
    let from_env = std::env::var("TERMINAL").ok().and_then(|t| which(&t));
    let found = from_env.or_else(|| TERMINALS.iter().find_map(|t| which(t)));
    found
        .map(|p| format!("{} -e", p.display()))
        .unwrap_or_default()
}

impl Launcher {
    /// The shell command line that will actually run.
    pub fn command_line(&self, command: &str, terminal: bool, no_prefix: bool) -> String {
        let mut cmd = command.trim().to_string();
        if terminal && !self.terminal.is_empty() {
            cmd = format!("{} {cmd}", self.terminal);
        }
        if !no_prefix && !self.prefix.is_empty() {
            cmd = format!("{} {cmd}", self.prefix);
        }
        cmd
    }

    /// Run `command` via `sh -c` in a new session. Returns the pid, or the
    /// exit status when `wait` is set. Errors are errno values.
    pub fn spawn(
        &self,
        command: &str,
        cwd: Option<&str>,
        terminal: bool,
        no_prefix: bool,
        wait: bool,
    ) -> Result<i64, i32> {
        let line = self.command_line(command, terminal, no_prefix);
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg(&line)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(dir) = cwd.filter(|d| !d.is_empty()) {
            cmd.current_dir(dir);
        }
        // SAFETY: setsid is async-signal-safe.
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        log::debug!("spawn: {line}");
        let mut child = cmd
            .spawn()
            .map_err(|e| e.raw_os_error().unwrap_or(libc::EIO))?;
        if wait {
            let status = child
                .wait()
                .map_err(|e| e.raw_os_error().unwrap_or(libc::EIO))?;
            return Ok(status.code().unwrap_or(128) as i64);
        }
        let pid = child.id() as i64;
        // Reap it so it doesn't linger as a zombie.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(pid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_line_wrapping() {
        let l = Launcher {
            prefix: "uwsm-app --".into(),
            terminal: "foot -e".into(),
        };
        assert_eq!(
            l.command_line("htop", true, false),
            "uwsm-app -- foot -e htop"
        );
        assert_eq!(l.command_line("htop", true, true), "foot -e htop");
        assert_eq!(l.command_line(" htop ", false, false), "uwsm-app -- htop");
    }

    #[test]
    fn spawn_wait_returns_status() {
        let l = Launcher::default();
        assert_eq!(l.spawn("exit 3", None, false, false, true), Ok(3));
        assert_eq!(
            l.spawn("test \"$PWD\" = /", Some("/"), false, false, true),
            Ok(0)
        );
    }
}
