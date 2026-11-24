//! In-process ABI tests: header/Rust layout agreement, descriptor
//! validation, and the full create → call → destroy cycle.

mod common;

use relephant::proto;
use relephant::provider::{self, HostEvents, Origin};
use relephant_abi as abi;
use std::mem::{offset_of, size_of};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

/// Compile a C program printing `name size` / `name.field offset` for every
/// ABI type and compare with the Rust definitions.
#[test]
fn header_layout_matches_rust() {
    macro_rules! layout {
        ($( $c:ident / $r:ty { $($cf:ident / $rf:ident),* } )*) => {{
            let mut c = String::from("#include <relephant/provider.h>\n#include <stdio.h>\nint main(void){\n");
            let mut rust = Vec::new();
            $(
                c.push_str(&format!("printf(\"{0} %zu\\n\", sizeof({0}));\n", stringify!($c)));
                rust.push(format!("{} {}", stringify!($c), size_of::<$r>()));
                $(
                    c.push_str(&format!(
                        "printf(\"{0}.{1} %zu\\n\", offsetof({0}, {1}));\n",
                        stringify!($c), stringify!($cf)
                    ));
                    rust.push(format!("{}.{} {}", stringify!($c), stringify!($cf), offset_of!($r, $rf)));
                )*
            )*
            c.push_str("return 0;}\n");
            (c, rust)
        }};
    }
    let (c, rust) = layout! {
        el_str / abi::el_str { ptr/ptr, len/len }
        el_str_list / abi::el_str_list { ptr/ptr, len/len }
        el_fuzzy_info / abi::el_fuzzy_info { start/start, field/field, positions/positions, positions_len/positions_len }
        el_item / abi::el_item {
            identifier/identifier, text/text, subtext/subtext, icon/icon, provider/provider,
            score/score, type/type_, mimetype/mimetype, preview/preview, preview_type/preview_type,
            state/state, actions/actions, fuzzy/fuzzy
        }
        el_match / abi::el_match { score/score, start/start, positions_len/positions_len }
        el_spawn / abi::el_spawn { command/command, cwd/cwd, flags/flags }
        el_host / abi::el_host {
            abi_version/abi_version, struct_size/struct_size, data/data, config_path/config_path,
            cache_dir/cache_dir, log/log, notify_updated/notify_updated, push_async_item/push_async_item,
            fuzzy_match/fuzzy_match, spawn/spawn
        }
        el_query / abi::el_query { query/query, exact/exact, single/single, conn_id/conn_id }
        el_item_sink / abi::el_item_sink { ctx/ctx, push/push, cancelled/cancelled }
        el_activate / abi::el_activate {
            identifier/identifier, action/action, query/query, arguments/arguments, single/single, conn_id/conn_id
        }
        el_state_sink / abi::el_state_sink { ctx/ctx, push_state/push_state, push_action/push_action }
        el_provider / abi::el_provider {
            abi_version/abi_version, struct_size/struct_size, name/name, name_pretty/name_pretty,
            available/available, create/create, destroy/destroy, icon/icon, hidden/hidden,
            query/query, activate/activate, state/state
        }
    };

    let dir = common::tempdir("layout");
    std::fs::write(dir.join("layout.c"), c).unwrap();
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let status = Command::new(cc)
        .args(["-std=c11", "-Wall", "-Werror", "-I"])
        .arg(common::workspace().join("include"))
        .arg(dir.join("layout.c"))
        .arg("-o")
        .arg(dir.join("layout"))
        .status()
        .unwrap();
    assert!(status.success());
    let out = Command::new(dir.join("layout")).output().unwrap();
    let c_lines: Vec<String> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(c_lines, rust);

    // Constants.
    let consts = "#include <relephant/provider.h>\n#include <stdio.h>\nint main(void){printf(\"%u %u %u %u %u %s\\n\", \
        RELEPHANT_ABI_VERSION, EL_SPAWN_TERMINAL, EL_SPAWN_NO_PREFIX, EL_SPAWN_WAIT, EL_ERR_PANIC, RELEPHANT_PROVIDER_ENTRY);}\n";
    std::fs::write(dir.join("c.c"), consts).unwrap();
    assert!(
        Command::new("cc")
            .args(["-std=c11", "-I"])
            .arg(common::workspace().join("include"))
            .arg(dir.join("c.c"))
            .arg("-o")
            .arg(dir.join("c"))
            .status()
            .unwrap()
            .success()
    );
    let out = String::from_utf8(Command::new(dir.join("c")).output().unwrap().stdout).unwrap();
    let entry = std::str::from_utf8(
        &abi::RELEPHANT_PROVIDER_ENTRY[..abi::RELEPHANT_PROVIDER_ENTRY.len() - 1],
    )
    .unwrap();
    assert_eq!(
        out.trim(),
        format!(
            "{} {} {} {} {} {entry}",
            abi::RELEPHANT_ABI_VERSION,
            abi::EL_SPAWN_TERMINAL,
            abi::EL_SPAWN_NO_PREFIX,
            abi::EL_SPAWN_WAIT,
            abi::EL_ERR_PANIC
        )
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[derive(Default)]
struct Recorder {
    notified: Mutex<Vec<(String, String)>>,
    pushed: Mutex<Vec<(u64, String, proto::Item)>>,
}

impl HostEvents for Recorder {
    fn notify_updated(&self, provider: &str, value: &str) {
        self.notified
            .lock()
            .unwrap()
            .push((provider.into(), value.into()));
    }
    fn push_async_item(&self, conn_id: u64, query: &str, item: proto::Item) -> bool {
        self.pushed
            .lock()
            .unwrap()
            .push((conn_id, query.into(), item));
        true
    }
}

/// Captures log records so we can observe provider logging and destroy().
struct Logs(Mutex<Vec<(String, String)>>);
impl log::Log for Logs {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, r: &log::Record) {
        self.0
            .lock()
            .unwrap()
            .push((r.target().to_string(), r.args().to_string()));
    }
    fn flush(&self) {}
}
static LOGS: Logs = Logs(Mutex::new(Vec::new()));

fn logged(target: &str, msg: &str) -> bool {
    LOGS.0
        .lock()
        .unwrap()
        .iter()
        .any(|(t, m)| t == target && m.contains(msg))
}

#[test]
fn lifecycle_through_the_abi() {
    let _ = log::set_logger(&LOGS);
    log::set_max_level(log::LevelFilter::Trace);
    let dir = &common::artifacts().providers;
    let rec = Arc::new(Recorder::default());
    let never = AtomicBool::new(false);

    // Rust provider: async push from a background thread, then destroy.
    let c = provider::open_library(&dir.join("libticker.so")).unwrap();
    assert_eq!(
        (c.name.as_str(), c.name_pretty.as_str()),
        ("ticker", "Ticker")
    );
    let p = provider::instantiate(c, rec.clone()).unwrap();
    assert!(p.hidden);
    assert_eq!(p.host().abi_version, abi::RELEPHANT_ABI_VERSION);
    let items = p.query("q", false, true, 42, &never);
    assert_eq!(items[0].identifier, "tick");
    assert_eq!(items[0].provider, "ticker");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while rec.pushed.lock().unwrap().len() < 3 {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let (conn, query, item) = rec.pushed.lock().unwrap()[0].clone();
    assert_eq!(
        (conn, query.as_str(), item.text.as_str()),
        (42, "q", "async 1")
    );
    drop(p);
    assert!(logged("ticker", "ticker stopped"), "destroy ran Drop");

    // C provider: icon, logging, state, status codes.
    let c = provider::open_library(&dir.join("hello_c.so")).unwrap();
    let p = provider::instantiate(c, rec.clone()).unwrap();
    assert_eq!(p.icon, "face-smile");
    assert!(logged("hello_c", "hello from C"));
    let act = |id: &str, action: &str| {
        p.activate(&provider::ActivateArgs {
            identifier: id,
            action,
            query: "",
            arguments: "",
            single: true,
            conn_id: 1,
        })
    };
    assert_eq!(act("fig", "log"), abi::EL_OK);
    assert_eq!(act("kiwi", "log"), abi::EL_ERR_UNKNOWN_ITEM);
    assert_eq!(act("fig", "dance"), abi::EL_ERR_UNKNOWN_ACTION);
    assert_eq!(act("fig", "notify"), abi::EL_OK);
    assert_eq!(
        rec.notified.lock().unwrap().last().unwrap(),
        &("hello_c".to_string(), "hello_c".to_string())
    );
    assert_eq!(p.state("hello_c").0, vec!["activations:2"]);
    // A cancelled query stops early.
    assert!(
        p.query("", false, true, 1, &AtomicBool::new(true))
            .is_empty()
    );
    drop(p);

    // Panics are contained by the SDK and reported as EL_ERR_PANIC.
    let p = provider::instantiate(
        provider::open_library(&dir.join("libecho.so")).unwrap(),
        rec.clone(),
    )
    .unwrap();
    let status = p.activate(&provider::ActivateArgs {
        identifier: "x",
        action: "panic",
        query: "",
        arguments: "",
        single: true,
        conn_id: 1,
    });
    assert_eq!(status, abi::EL_ERR_PANIC);
    assert!(logged("echo", "panic in activate: asked to panic"));
}

#[test]
fn rejects_bad_descriptors() {
    let origin = || Origin::Builtin;
    assert!(unsafe { provider::validate(std::ptr::null(), origin()) }.is_err());

    unsafe extern "C" fn create(_: *const abi::el_host) -> *mut std::ffi::c_void {
        std::ptr::null_mut()
    }
    unsafe extern "C" fn destroy(_: *mut std::ffi::c_void) {}
    unsafe extern "C" fn query(
        _: *mut std::ffi::c_void,
        _: *const abi::el_query,
        _: *mut abi::el_item_sink,
    ) {
    }
    unsafe extern "C" fn activate(_: *mut std::ffi::c_void, _: *const abi::el_activate) -> u32 {
        0
    }
    let good = || abi::el_provider {
        abi_version: abi::RELEPHANT_ABI_VERSION,
        struct_size: size_of::<abi::el_provider>() as u32,
        name: c"good".as_ptr(),
        name_pretty: std::ptr::null(),
        available: None,
        create: Some(create),
        destroy: Some(destroy),
        icon: None,
        hidden: None,
        query: Some(query),
        activate: Some(activate),
        state: None,
    };
    let leak = |d: abi::el_provider| Box::leak(Box::new(d)) as *const _;

    let c = unsafe { provider::validate(leak(good()), origin()) }.unwrap();
    assert_eq!(c.name_pretty, "good", "falls back to name");
    // create() returning NULL means the provider is skipped.
    assert!(provider::instantiate(c, Arc::new(Recorder::default())).is_none());

    let bad = [
        abi::el_provider {
            abi_version: 2,
            ..good()
        },
        abi::el_provider {
            struct_size: 8,
            ..good()
        },
        abi::el_provider {
            name: std::ptr::null(),
            ..good()
        },
        abi::el_provider {
            name: c"has space".as_ptr(),
            ..good()
        },
        abi::el_provider {
            name: c"a:b".as_ptr(),
            ..good()
        },
        abi::el_provider {
            query: None,
            ..good()
        },
        abi::el_provider {
            create: None,
            ..good()
        },
    ];
    for d in bad {
        assert!(unsafe { provider::validate(leak(d), origin()) }.is_err());
    }
}

/// A `.so` without the entry point is rejected without being dlopened, so
/// its initialisers never run inside the server.
#[test]
fn foreign_libraries_are_not_loaded() {
    let dir = common::tempdir("foreign");
    let marker = dir.join("constructor-ran");
    let src = format!(
        "#include <stdio.h>\n\
         __attribute__((constructor)) static void init(void) {{\n\
             FILE *f = fopen(\"{}\", \"w\"); if (f) fclose(f);\n\
         }}\n\
         int some_other_symbol(void) {{ return 1; }}\n",
        marker.display()
    );
    std::fs::write(dir.join("foreign.c"), src).unwrap();
    let lib = dir.join("foreign.so");
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    assert!(
        Command::new(cc)
            .args(["-shared", "-fPIC", "-o"])
            .arg(&lib)
            .arg(dir.join("foreign.c"))
            .status()
            .unwrap()
            .success()
    );

    assert_eq!(provider::exports_entry(&lib), Ok(false));
    let err = provider::open_library(&lib).err().unwrap();
    assert!(err.contains("not a relephant provider"), "{err}");
    assert!(!marker.exists(), "constructor of a foreign library ran");

    // Not an ELF file at all.
    std::fs::write(dir.join("junk.so"), b"not elf").unwrap();
    assert!(provider::exports_entry(&dir.join("junk.so")).is_err());

    // Real providers, C and Rust, do export it.
    let providers = &common::artifacts().providers;
    assert_eq!(provider::exports_entry(&providers.join("hello_c.so")), Ok(true));
    assert_eq!(provider::exports_entry(&providers.join("libecho.so")), Ok(true));
    let _ = std::fs::remove_dir_all(dir);
}
