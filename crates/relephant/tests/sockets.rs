//! The server listens on its own socket and on Go elephant's, leaving the
//! latter alone when another process holds it.

mod common;

use relephant::client::Client;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(10);

struct Server {
    child: Child,
    root: PathBuf,
}

impl Server {
    fn own(&self) -> PathBuf {
        self.root.join("run/relephant/relephant.sock")
    }

    fn elephant(&self) -> PathBuf {
        self.root.join("run/elephant/elephant.sock")
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.root.join("log")).unwrap()
    }

    /// SIGTERM, which removes the sockets the server made.
    fn stop(&mut self) {
        // SAFETY: plain kill(2) on our own child.
        unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
        let status = self.child.wait().unwrap();
        assert!(status.success(), "{status}\n{}", self.log());
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
}

fn root(tag: &str) -> PathBuf {
    let root = common::tempdir(tag);
    std::fs::create_dir_all(root.join("run")).unwrap();
    std::fs::create_dir_all(root.join("providers")).unwrap();
    root
}

/// Start the server in `root` and wait until `ready` accepts connections.
fn start(root: PathBuf, socket: Option<&Path>, ready: &Path) -> Server {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_relephant"));
    cmd.env("HOME", root.join("home"))
        .env("XDG_RUNTIME_DIR", root.join("run"))
        .env("XDG_CONFIG_HOME", root.join("cfg"))
        .env("XDG_CONFIG_DIRS", root.join("nonexistent"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_DATA_DIRS", root.join("nonexistent"))
        .env("RELEPHANT_PROVIDER_DIR", root.join("providers"))
        .env_remove("RELEPHANT_SOCKET")
        .env("RUST_LOG", "info");
    if let Some(s) = socket {
        cmd.arg("--socket").arg(s);
    }
    let child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(root.join("log")).unwrap())
        .spawn()
        .unwrap();
    let mut s = Server { child, root };
    let deadline = Instant::now() + TIMEOUT;
    while UnixStream::connect(ready).is_err() {
        if let Some(status) = s.child.try_wait().unwrap() {
            panic!("server exited with {status}:\n{}", s.log());
        }
        assert!(Instant::now() < deadline, "server did not come up");
        std::thread::sleep(Duration::from_millis(20));
    }
    s
}

/// A request the server answers even without providers.
fn answers(socket: &Path) {
    let mut c = Client::connect(socket).unwrap();
    c.set_read_timeout(Some(TIMEOUT));
    c.state("nothing").unwrap();
}

#[test]
fn serves_both_sockets() {
    let root = root("both");
    let own = root.join("run/relephant/relephant.sock");
    let mut s = start(root, None, &own);
    assert!(s.elephant().exists(), "{}", s.log());
    answers(&s.own());
    answers(&s.elephant());
    s.stop();
    assert!(!s.own().exists() && !s.elephant().exists());
}

#[test]
fn replaces_a_stale_elephant_socket() {
    let root = root("stale");
    let stale = root.join("run/elephant/elephant.sock");
    std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
    drop(UnixListener::bind(&stale).unwrap());
    let own = root.join("run/relephant/relephant.sock");
    let s = start(root, None, &own);
    answers(&s.elephant());
    assert!(!s.log().contains("WARN"), "{}", s.log());
}

#[test]
fn leaves_a_busy_elephant_socket_alone() {
    let root = root("busy");
    let theirs = root.join("run/elephant/elephant.sock");
    std::fs::create_dir_all(theirs.parent().unwrap()).unwrap();
    let elephant = UnixListener::bind(&theirs).unwrap();
    let own = root.join("run/relephant/relephant.sock");
    let mut s = start(root, None, &own);
    answers(&s.own());

    let log = s.log();
    let warning = log
        .lines()
        .find(|l| l.contains("WARN"))
        .unwrap_or_else(|| panic!("no warning:\n{log}"));
    assert!(warning.contains("not serving elephant's socket"), "{warning}");
    assert!(
        warning.contains(&format!("(pid {})", std::process::id())),
        "{warning}"
    );

    // Connections to it still reach the other process, and stopping the
    // server doesn't remove its socket.
    let _c = UnixStream::connect(&theirs).unwrap();
    elephant.accept().unwrap();
    s.stop();
    assert!(theirs.exists());
}

#[test]
fn explicit_socket_is_the_only_one() {
    let root = root("explicit");
    let mine = root.join("mine.sock");
    let s = start(root, Some(&mine), &mine);
    answers(&mine);
    assert!(!s.elephant().exists() && !s.own().exists());
}

#[test]
fn own_socket_in_use_is_an_error() {
    let root = root("own-busy");
    let own = root.join("run/relephant/relephant.sock");
    std::fs::create_dir_all(own.parent().unwrap()).unwrap();
    let _held = UnixListener::bind(&own).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_relephant"))
        .env("HOME", root.join("home"))
        .env("XDG_RUNTIME_DIR", root.join("run"))
        .env("XDG_CONFIG_HOME", root.join("cfg"))
        .env("XDG_CONFIG_DIRS", root.join("nonexistent"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("RELEPHANT_PROVIDER_DIR", root.join("providers"))
        .env_remove("RELEPHANT_SOCKET")
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("is in use by"), "{err}");
    assert!(!root.join("run/elephant/elephant.sock").exists(), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}
