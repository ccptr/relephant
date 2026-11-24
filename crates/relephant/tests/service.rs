//! `relephant service install|uninstall` with a fake `systemctl` that only
//! logs its arguments: `$PATH` holds nothing else, so the real one (and the
//! user's session) is never touched.

mod common;

use std::path::Path;
use std::process::Command;

fn run(root: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_relephant"))
        .args(args)
        .env_clear()
        .env("HOME", root.join("home"))
        .env("XDG_CONFIG_HOME", root.join("cfg"))
        .env("PATH", root.join("bin"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn install_and_uninstall() {
    use std::os::unix::fs::PermissionsExt;
    let root = common::tempdir("service");
    let log = root.join("systemctl.log");
    let fake = root.join("bin/systemctl");
    std::fs::create_dir_all(fake.parent().unwrap()).unwrap();
    std::fs::write(
        &fake,
        format!("#!/bin/sh\necho \"$@\" >> '{}'\n", log.display()),
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();

    let unit = root.join("cfg/systemd/user/relephant.service");
    run(&root, &["service", "install"]);
    let text = std::fs::read_to_string(&unit).unwrap();
    let exe = std::fs::canonicalize(env!("CARGO_BIN_EXE_relephant")).unwrap();
    assert!(
        text.contains(&format!("\nExecStart={}\n", exe.display())),
        "{text}"
    );
    assert!(text.contains("WantedBy=graphical-session.target"), "{text}");

    run(&root, &["service", "uninstall"]);
    assert!(!unit.exists());

    assert_eq!(
        std::fs::read_to_string(&log).unwrap(),
        "--user daemon-reload\n\
         --user enable --now relephant.service\n\
         --user disable --now relephant.service\n\
         --user daemon-reload\n"
    );
    let _ = std::fs::remove_dir_all(&root);
}
