//! Shared helpers: building the provider libraries and a server binary with
//! every provider built in. Uses its own target dir (`target/e2e`) so it
//! never contends with the outer `cargo test` for the build lock.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

pub fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

pub struct Artifacts {
    /// Directory containing libecho.so, libticker.so,
    /// libdesktopapplications.so, librunner.so and hello_c.so.
    pub providers: PathBuf,
    /// Server binary built with `--features builtin-all`.
    pub builtin_server: PathBuf,
}

fn run(cmd: &mut Command) {
    let out = cmd.output().unwrap_or_else(|e| panic!("{cmd:?}: {e}"));
    assert!(
        out.status.success(),
        "{cmd:?} failed:\n{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

pub fn artifacts() -> &'static Artifacts {
    static A: OnceLock<Artifacts> = OnceLock::new();
    A.get_or_init(|| {
        let ws = workspace();
        let target = ws.join("target/e2e");
        let cargo = env!("CARGO");

        run(Command::new(cargo)
            .current_dir(&ws)
            .args([
                "build",
                "-q",
                "-p",
                "echo",
                "-p",
                "ticker",
                "-p",
                "desktopapplications",
                "-p",
                "runner",
                "--target-dir",
            ])
            .arg(&target));
        run(Command::new(cargo)
            .current_dir(&ws)
            .args([
                "build",
                "-q",
                "-p",
                "relephant",
                "--features",
                "builtin-all",
                "--target-dir",
            ])
            .arg(&target));

        let providers = target.join("providers");
        std::fs::create_dir_all(&providers).unwrap();
        for lib in [
            "libecho.so",
            "libticker.so",
            "libdesktopapplications.so",
            "librunner.so",
        ] {
            std::fs::copy(target.join("debug").join(lib), providers.join(lib)).unwrap();
        }
        // The C provider, built from the header alone.
        run(
            Command::new(std::env::var("CC").unwrap_or_else(|_| "cc".into()))
                .args([
                    "-std=c11",
                    "-Wall",
                    "-Wextra",
                    "-Werror",
                    "-shared",
                    "-fPIC",
                    "-fvisibility=hidden",
                    "-I",
                ])
                .arg(ws.join("include"))
                .arg(ws.join("providers/hello-c/hello.c"))
                .arg("-o")
                .arg(providers.join("hello_c.so")),
        );

        Artifacts {
            providers,
            builtin_server: target.join("debug/relephant"),
        }
    })
}

/// A fresh temp dir (unix socket paths must stay short, so not under target/).
pub fn tempdir(tag: &str) -> PathBuf {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("el-{tag}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}
