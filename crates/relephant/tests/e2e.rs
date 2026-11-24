//! End-to-end: start the server, talk to it over its socket. The same
//! scenario runs twice: with providers loaded from shared objects, and with
//! all providers linked into the binary.

mod common;

use relephant::client::{Client, Event};
use relephant::proto::{self, Item};
use relephant::protocol::*;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const TIMEOUT: Duration = Duration::from_secs(10);

struct Server {
    child: Child,
    root: PathBuf,
    socket: PathBuf,
    binary: PathBuf,
    provider_dir: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.root);
        } else {
            eprintln!("server log kept in {}", self.root.join("log").display());
        }
    }
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn configure(cmd: &mut Command, root: &Path, provider_dir: &Path) {
    cmd.env("HOME", root.join("home"))
        .env("XDG_CONFIG_HOME", root.join("cfg"))
        .env("XDG_CONFIG_DIRS", root.join("nonexistent"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_DATA_DIRS", root.join("sysdata"))
        .env("XDG_CURRENT_DESKTOP", "TestDE")
        .env("PATH", test_path(root))
        .env("RELEPHANT_PROVIDER_DIR", provider_dir)
        .env("RELEPHANT_SOCKET", root.join("s.sock"))
        .env("LANG", "de_DE.UTF-8")
        .env_remove("LC_ALL")
        .env_remove("LC_MESSAGES")
        .env("RUST_LOG", "debug");
}

/// `$PATH` with the runner fixtures in front.
fn test_path(root: &Path) -> std::ffi::OsString {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs = std::iter::once(root.join("bin")).chain(std::env::split_paths(&path));
    std::env::join_paths(dirs).unwrap()
}

fn executable(path: &Path, text: &str, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    write(path, text);
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn fixtures(root: &Path) {
    let r = root.display();
    write(
        &root.join("cfg/relephant/relephant.toml"),
        "auto_detect_launch_prefix = false\n",
    );
    write(&root.join("cfg/relephant/echo.toml"), "prefix = \"say: \"\n");
    write(
        &root.join("cfg/relephant/desktopapplications.toml"),
        "show_actions = true\n[aliases]\nmk = \"marker.desktop\"\n",
    );
    std::fs::create_dir_all(root.join("work")).unwrap();

    let bin = root.join("bin");
    executable(
        &bin.join("zzrunnertest"),
        &format!("#!/bin/sh\necho \"$@\" > {r}/runner-ran\n"),
        0o755,
    );
    executable(&bin.join("zzrunnerdata"), "not a program\n", 0o644);
    std::fs::create_dir_all(bin.join("zzrunnerdir")).unwrap();
    std::os::unix::fs::symlink(bin.join("zzrunnertest"), bin.join("zzrunnerlink")).unwrap();

    let apps = root.join("data/applications");
    let sys = root.join("sysdata/applications");
    write(
        &apps.join("marker.desktop"),
        &format!(
            "[Desktop Entry]\nType=Application\nName=Marker App\nGenericName=Test\nKeywords=zebra;\n\
             Exec=touch {r}/marker-started %U\nPath={r}/work\nActions=second;\n\n\
             [Desktop Action second]\nName=Second Marker\nExec=sh -c \"pwd > marker-second\"\n"
        ),
    );
    // A user-level Hidden entry masks the system one with the same id.
    write(
        &apps.join("shadowed.desktop"),
        "[Desktop Entry]\nHidden=true\n",
    );
    write(
        &sys.join("shadowed.desktop"),
        "[Desktop Entry]\nName=Shadowed System\nExec=true\n",
    );
    write(
        &sys.join("nodisplay.desktop"),
        "[Desktop Entry]\nName=Invisible App\nExec=true\nNoDisplay=true\n",
    );
    write(
        &sys.join("onlyother.desktop"),
        "[Desktop Entry]\nName=Other DE App\nExec=true\nOnlyShowIn=OtherDE;\n",
    );
    write(
        &sys.join("link.desktop"),
        "[Desktop Entry]\nType=Link\nName=A Link\nURL=https://example.com\n",
    );
    write(
        &sys.join("sub/nested.desktop"),
        "[Desktop Entry]\nName=Nested App\nName[de]=Verschachtelt\nExec=true\n",
    );
}

fn start(binary: &Path, provider_dir: &Path, tag: &str) -> Server {
    let root = common::tempdir(tag);
    fixtures(&root);
    let socket = root.join("s.sock");
    let log = std::fs::File::create(root.join("log")).unwrap();
    let mut cmd = Command::new(binary);
    configure(&mut cmd, &root, provider_dir);
    let child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()
        .unwrap();
    let mut s = Server {
        child,
        root,
        socket,
        binary: binary.to_path_buf(),
        provider_dir: provider_dir.to_path_buf(),
    };

    let deadline = Instant::now() + TIMEOUT;
    while UnixStream::connect(&s.socket).is_err() {
        if let Some(status) = s.child.try_wait().unwrap() {
            panic!(
                "server exited with {status}:\n{}",
                std::fs::read_to_string(s.root.join("log")).unwrap()
            );
        }
        assert!(Instant::now() < deadline, "server did not come up");
        std::thread::sleep(Duration::from_millis(20));
    }
    s
}

impl Server {
    fn client(&self) -> Client {
        let c = Client::connect(&self.socket).unwrap();
        c.set_read_timeout(Some(TIMEOUT));
        c
    }

    fn query(&self, providers: &[&str], query: &str) -> Vec<Item> {
        self.client()
            .query(&proto::QueryRequest {
                providers: providers.iter().map(|s| s.to_string()).collect(),
                query: query.into(),
                maxresults: 100,
                exactsearch: false,
            })
            .unwrap()
    }

    fn activate(
        &self,
        provider: &str,
        identifier: &str,
        action: &str,
        query: &str,
        arguments: &str,
    ) {
        self.client()
            .activate(&proto::ActivateRequest {
                provider: provider.into(),
                identifier: identifier.into(),
                action: action.into(),
                query: query.into(),
                arguments: arguments.into(),
                single: true,
            })
            .unwrap();
    }

    /// A realtime (or polling, with `interval`) subscription connection.
    fn subscribe(&self, provider: &str, interval: i32) -> Client {
        let mut c = self.client();
        c.send(
            REQ_SUBSCRIBE,
            &proto::SubscribeRequest {
                interval,
                provider: provider.into(),
                query: String::new(),
            },
        )
        .unwrap();
        // Requests are handled asynchronously; let it register.
        std::thread::sleep(Duration::from_millis(100));
        c
    }

    fn cli(&self, args: &[&str]) -> String {
        let mut cmd = Command::new(&self.binary);
        configure(&mut cmd, &self.root, &self.provider_dir);
        let out = cmd.args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }
}

fn changed(sub: &mut Client) -> String {
    match sub.next(true).unwrap() {
        Some(Event::Changed(r)) => r.value,
        other => panic!("expected a change notification, got {other:?}"),
    }
}

fn find<'a>(items: &'a [Item], id: &str) -> Option<&'a Item> {
    items.iter().find(|i| i.identifier == id)
}

fn wait_for(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !cond() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

// ---------------------------------------------------------------------------

fn echo(s: &Server) {
    let items = s.query(&["echo"], "hi");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].text, "say: hi", "config file is read");
    assert_eq!(items[0].subtext, "2 chars, exact=false, single=true");
    assert_eq!(items[0].provider, "echo");

    let items = s.query(&["echo", "hello_c"], "hi");
    assert!(
        find(&items, "hi")
            .unwrap()
            .subtext
            .ends_with("single=false")
    );

    // notify_updated reaches realtime subscribers.
    let mut sub = s.subscribe("echo", 0);
    s.activate("echo", "hi", "remember", "hi", "");
    assert_eq!(changed(&mut sub), "echo");

    // Host fuzzy matching, with highlight positions.
    let items = s.query(&["echo"], "h");
    let r = find(&items, "remembered:hi").expect("remembered item");
    let f = r.fuzzyinfo.as_ref().unwrap();
    assert_eq!(
        (f.field.as_str(), f.positions.as_slice()),
        ("text", &[0][..])
    );
    assert!(r.score >= 100);

    let st = s.client().state("echo:sub").unwrap().unwrap();
    assert_eq!(st.provider, "echo:sub");
    assert_eq!(st.states, vec!["remembered:1", "asked-as:echo:sub"]);
    assert_eq!(st.actions, vec!["forget"]);

    // Failing, panicking, unknown: each still completes, server survives.
    for action in ["fail", "panic", "bogus"] {
        s.activate("echo", "x", action, "", "");
    }
    s.activate("no-such-provider", "x", "y", "", "");

    s.activate("echo", "remembered:hi", "forget", "", "");
    assert_eq!(changed(&mut sub), "echo:forgot");
    assert!(find(&s.query(&["echo"], "h"), "remembered:hi").is_none());

    // Empty result set: NoResults, then QueryDone.
    let mut c = s.client();
    c.send(
        REQ_QUERY,
        &proto::QueryRequest {
            providers: vec!["echo".into()],
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(c.next(false).unwrap(), Some(Event::NoResults));
    assert_eq!(c.next(false).unwrap(), Some(Event::QueryDone));
}

fn ticker(s: &Server) {
    // Async items follow on the querying connection after QueryDone.
    let mut c = s.client();
    c.send(
        REQ_QUERY,
        &proto::QueryRequest {
            providers: vec!["ticker".into()],
            query: "t".into(),
            maxresults: 10,
            exactsearch: false,
        },
    )
    .unwrap();
    let mut done = false;
    let mut asyncs = Vec::new();
    while asyncs.len() < 3 {
        match c.next(false).unwrap().expect("connection open") {
            Event::Item(r) => assert!(r.item.unwrap().text.starts_with("tick ")),
            Event::QueryDone => done = true,
            Event::AsyncItem(r) => {
                assert_eq!(r.query, "t");
                let item = r.item.unwrap();
                assert_eq!(item.provider, "ticker");
                asyncs.push(item.text);
            }
            e => panic!("unexpected {e:?}"),
        }
    }
    assert!(done);
    assert_eq!(asyncs, vec!["async 1", "async 2", "async 3"]);

    // Polling subscription notices the tick counter changing.
    let mut sub = s.subscribe("ticker", 60);
    assert_eq!(changed(&mut sub), "");

    // Host spawn with wait returns the exit status.
    s.activate("ticker", "tick", "spawn", "", "exit 7");
    assert_eq!(s.query(&["ticker"], "")[0].subtext, "last exit status 7");

    let st = s.client().state("ticker").unwrap().unwrap();
    assert!(st.states[0].starts_with("ticks:"));
}

fn hello_c(s: &Server) {
    let items = s.query(&["hello_c"], "an");
    assert!(items.iter().all(|i| i.provider == "hello_c"));
    let banana = find(&items, "banana").expect("banana");
    let f = banana.fuzzyinfo.as_ref().unwrap();
    assert_eq!(f.field, "text");
    assert_eq!(f.positions.len(), 2);
    assert!(find(&items, "fig").is_none());

    assert_eq!(s.query(&["hello_c"], "").len(), 7);

    s.activate("hello_c", "banana", "log", "", "");
    let st = s.client().state("hello_c").unwrap().unwrap();
    assert_eq!(st.states, vec!["activations:1"]);
    assert_eq!(st.actions, vec!["log", "notify"]);

    let mut sub = s.subscribe("hello_c", 0);
    s.activate("hello_c", "banana", "notify", "", "");
    assert_eq!(changed(&mut sub), "hello_c");

    // Unknown item: error status, still completes.
    s.activate("hello_c", "kiwi", "log", "", "");
    assert_eq!(
        s.query(&["hello_c"], "banana")[0].subtext,
        "activated 2 times"
    );
}

fn desktop(s: &Server) {
    const P: &[&str] = &["desktopapplications"];
    let ids = |items: &[Item]| {
        items
            .iter()
            .map(|i| i.identifier.clone())
            .collect::<Vec<_>>()
    };

    let all = s.query(P, "");
    let all_ids = ids(&all);
    assert!(all_ids.contains(&"marker.desktop".into()), "{all_ids:?}");
    assert!(
        all_ids.contains(&"nested.desktop".into()),
        "recursive scan: {all_ids:?}"
    );
    for hidden in [
        "shadowed.desktop",
        "nodisplay.desktop",
        "onlyother.desktop",
        "link.desktop",
        "marker.desktop:second",
    ] {
        assert!(
            !all_ids.contains(&hidden.to_string()),
            "{hidden} should be hidden: {all_ids:?}"
        );
    }
    // Localised name (LANG=de_DE).
    assert_eq!(find(&all, "nested.desktop").unwrap().text, "Verschachtelt");

    let items = s.query(P, "marker");
    let m = find(&items, "marker.desktop").expect("marker app");
    assert_eq!(m.text, "Marker App");
    assert_eq!(m.fuzzyinfo.as_ref().unwrap().field, "text");
    assert!(m.actions.contains(&"start".into()) && m.actions.contains(&"pin".into()));
    let action = find(&items, "marker.desktop:second").expect("desktop action");
    assert_eq!(
        (action.text.as_str(), action.subtext.as_str()),
        ("Second Marker", "Marker App")
    );

    // Keyword match shows the keyword as subtext.
    let items = s.query(P, "zebra");
    let m = find(&items, "marker.desktop").unwrap();
    assert_eq!(
        (
            m.subtext.as_str(),
            m.fuzzyinfo.as_ref().unwrap().field.as_str()
        ),
        ("zebra", "subtext")
    );

    // Alias.
    assert_eq!(s.query(P, "mk")[0].identifier, "marker.desktop");
    assert_eq!(s.query(P, "mk")[0].score, 1_000_000);

    // Launch (field codes dropped), and an action honouring Path=.
    s.activate(
        "desktopapplications",
        "marker.desktop",
        "start",
        "marker",
        "",
    );
    wait_for("app launch", || s.root.join("marker-started").exists());
    s.activate(
        "desktopapplications",
        "marker.desktop:second",
        "start",
        "marker",
        "",
    );
    let out = s.root.join("work/marker-second");
    wait_for("action launch", || {
        std::fs::read_to_string(&out).is_ok_and(|c| !c.is_empty())
    });
    assert_eq!(
        std::fs::read_to_string(&out).unwrap().trim(),
        s.root.join("work").to_str().unwrap()
    );

    // History boosts it; the server adds erase_history.
    let items = s.query(P, "marker");
    let m = find(&items, "marker.desktop").unwrap();
    assert!(m.state.contains(&"history".into()), "{m:?}");
    assert!(m.actions.contains(&"erase_history".into()));
    s.activate(
        "desktopapplications",
        "marker.desktop",
        "erase_history",
        "",
        "",
    );
    let m = s
        .query(P, "marker")
        .into_iter()
        .find(|i| i.identifier == "marker.desktop")
        .unwrap();
    assert!(!m.state.contains(&"history".into()));

    // Pinning, persisted.
    s.activate("desktopapplications", "nested.desktop", "pin", "", "");
    let first = &s.query(P, "")[0];
    assert_eq!(
        (first.identifier.as_str(), first.score),
        ("nested.desktop", 1_000_000)
    );
    assert!(first.state.contains(&"pinned".into()) && first.actions.contains(&"unpin".into()));
    assert!(
        s.root
            .join("cache/relephant/desktopapplications_pinned.json")
            .exists()
    );

    // New desktop file: subscribers are notified, the entry is queryable.
    let mut sub = s.subscribe("desktopapplications", 0);
    write(
        &s.root.join("data/applications/fresh.desktop"),
        "[Desktop Entry]\nName=Brand New Thing\nExec=true\n",
    );
    assert_eq!(changed(&mut sub), "desktopapplications");
    assert!(find(&s.query(P, "brand new"), "fresh.desktop").is_some());
}

fn runner(s: &Server) {
    const P: &[&str] = &["runner"];
    let items = s.query(P, "zzrunner");
    let texts: Vec<&str> = items.iter().map(|i| i.text.as_str()).collect();
    assert_eq!(texts, vec!["zzrunnerlink", "zzrunnertest"], "{items:?}");
    let t = &items[1];
    assert_eq!(t.actions, vec!["run", "runterminal"]);
    assert_eq!(t.icon, "utilities-terminal");
    assert_eq!(t.fuzzyinfo.as_ref().unwrap().positions.len(), 8);

    // Arguments are appended to the binary.
    s.activate("runner", &t.identifier, "run", "zzrunner", "hello  world");
    let out = s.root.join("runner-ran");
    wait_for("runner launch", || {
        std::fs::read_to_string(&out).is_ok_and(|c| !c.is_empty())
    });
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "hello world\n");

    // History puts it first and the server adds erase_history.
    let items = s.query(P, "zzrunner");
    assert_eq!(items[0].identifier, t.identifier);
    assert!(items[0].state.contains(&"history".into()), "{items:?}");
    assert!(items[0].actions.contains(&"erase_history".into()));
    s.activate("runner", &t.identifier, "erase_history", "", "");
    assert!(s.query(P, "zzrunner")[1].state.is_empty());

    // Nothing matches: the query itself can be run.
    let marker = s.root.join("generic-ran");
    let cmd = format!("touch {}", marker.display());
    let items = s.query(P, &cmd);
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(
        (items[0].identifier.as_str(), items[0].text.clone()),
        ("generic", format!("run: {cmd}"))
    );
    s.activate("runner", "generic", "run", &cmd, "");
    wait_for("generic launch", || marker.exists());

    // ... but not when several providers are queried.
    assert!(s.query(&["runner", "hello_c"], &cmd).is_empty());
}

fn protobuf(s: &Server) {
    use prost::Message;
    let mut sock = UnixStream::connect(&s.socket).unwrap();
    sock.set_read_timeout(Some(TIMEOUT)).unwrap();
    let req = proto::QueryRequest {
        providers: vec!["hello_c".into()],
        query: "".into(),
        maxresults: 3,
        exactsearch: false,
    };
    write_all(
        &mut sock,
        &request_frame(REQ_QUERY, FORMAT_PROTOBUF, &req.encode_to_vec()),
    )
    .unwrap();
    let mut items = Vec::new();
    loop {
        let (code, payload) = read_response(&mut sock).unwrap().unwrap();
        match code {
            RESP_QUERY_ITEM => {
                let r = proto::QueryResponse::decode(payload.as_slice()).unwrap();
                assert!(r.qid > 0);
                items.push(r.item.unwrap().identifier);
            }
            RESP_QUERY_DONE => break,
            c => panic!("unexpected code {c}"),
        }
    }
    // Truncated to maxresults, sorted by text on equal score.
    assert_eq!(items, vec!["apple", "banana", "cherry"]);
}

fn scenario(s: &Server, builtin: bool) {
    let list = s.cli(&["listproviders"]);
    for name in ["echo", "ticker", "hello_c", "desktopapplications", "runner"] {
        let line = list
            .lines()
            .find(|l| l.starts_with(&format!("{name}\t")))
            .unwrap_or_else(|| panic!("{list}"));
        assert_eq!(line.ends_with("\tbuilt-in"), builtin, "{line}");
    }
    echo(s);
    ticker(s);
    hello_c(s);
    desktop(s);
    runner(s);
    protobuf(s);

    // CLI client against the running server.
    let out = s.cli(&["query", "hello_c;fig;5", "--json"]);
    let item: Item = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(item.identifier, "fig");
}

#[test]
fn shared_object_providers() {
    let a = common::artifacts();
    let s = start(
        Path::new(env!("CARGO_BIN_EXE_relephant")),
        &a.providers,
        "so",
    );
    scenario(&s, cfg!(feature = "builtin-all"));
}

#[test]
fn builtin_providers() {
    let a = common::artifacts();
    let empty = common::tempdir("noproviders");
    let s = start(&a.builtin_server, &empty, "builtin");
    scenario(&s, true);
}
