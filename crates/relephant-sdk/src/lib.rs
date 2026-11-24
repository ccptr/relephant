//! Safe Rust bindings for writing relephant providers.
//!
//! Implement [`Provider`] and invoke [`export_provider!`] in a `cdylib`
//! crate. The macro emits the `relephant_provider_v1` C entry point; the
//! resulting `.so` is indistinguishable from a provider written in C.
//!
//! ```ignore
//! struct Hello;
//!
//! impl relephant_sdk::Provider for Hello {
//!     fn new(_host: relephant_sdk::Host) -> Result<Self, String> { Ok(Hello) }
//!     fn query(&self, q: &relephant_sdk::Query, out: &mut relephant_sdk::ItemSink) {
//!         out.push(&relephant_sdk::Item::new("hello", "Hello"));
//!     }
//! }
//!
//! relephant_sdk::export_provider!(Hello, name: "hello", pretty: "Hello");
//! ```

pub mod history;

#[doc(hidden)]
pub mod ffi;

pub use relephant_abi as abi;

use abi::{el_fuzzy_info, el_item, el_str, el_str_list};
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// Host
// ---------------------------------------------------------------------------

/// Handle to the host's services. Cheap to clone, usable from any thread
/// until the provider is destroyed.
#[derive(Clone, Copy)]
pub struct Host {
    raw: *const abi::el_host,
}

// The ABI guarantees every host function is thread-safe.
unsafe impl Send for Host {}
unsafe impl Sync for Host {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Error = 1,
    Warn = 2,
    Info = 3,
    Debug = 4,
    Trace = 5,
}

/// Result of [`Host::fuzzy_match`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Match {
    pub score: i32,
    pub start: i32,
    /// Matched char (not byte) indices, ascending.
    pub positions: Vec<i32>,
}

/// Options for [`Host::spawn`].
#[derive(Clone, Debug, Default)]
pub struct Spawn<'a> {
    pub command: &'a str,
    pub cwd: Option<&'a str>,
    /// Wrap with the configured terminal emulator.
    pub terminal: bool,
    /// Skip the launch prefix (uwsm-app, app2unit, ...).
    pub no_prefix: bool,
    /// Block until the command exits; returns its exit status.
    pub wait: bool,
}

impl Host {
    /// # Safety
    /// `raw` must be the pointer passed to `create`, and the returned handle
    /// must not be used after `destroy`.
    pub unsafe fn from_raw(raw: *const abi::el_host) -> Host {
        Host { raw }
    }

    fn raw(&self) -> &abi::el_host {
        unsafe { &*self.raw }
    }

    /// The user's config file for this provider, if one exists.
    pub fn config_path(&self) -> Option<PathBuf> {
        let s = unsafe { self.raw().config_path.as_str() };
        (!s.is_empty()).then(|| PathBuf::from(s.into_owned()))
    }

    /// Directory for persisted provider state (history, pins, ...).
    pub fn cache_dir(&self) -> PathBuf {
        PathBuf::from(unsafe { self.raw().cache_dir.as_str() }.into_owned())
    }

    /// Path of `file` inside [`Host::cache_dir`].
    pub fn cache_file(&self, file: &str) -> PathBuf {
        self.cache_dir().join(file)
    }

    pub fn log(&self, level: Level, msg: &str) {
        let h = self.raw();
        unsafe { (h.log)(h.data, level as u32, el_str::new(msg)) }
    }

    pub fn error(&self, msg: impl AsRef<str>) {
        self.log(Level::Error, msg.as_ref())
    }
    pub fn warn(&self, msg: impl AsRef<str>) {
        self.log(Level::Warn, msg.as_ref())
    }
    pub fn info(&self, msg: impl AsRef<str>) {
        self.log(Level::Info, msg.as_ref())
    }
    pub fn debug(&self, msg: impl AsRef<str>) {
        self.log(Level::Debug, msg.as_ref())
    }

    /// Notify subscribers that this provider's data changed. `None` sends the
    /// provider's own name as the value.
    pub fn notify_updated(&self, value: Option<&str>) {
        let h = self.raw();
        let v = value.map(el_str::new).unwrap_or(el_str::EMPTY);
        unsafe { (h.notify_updated)(h.data, v) }
    }

    /// Push an item update to the connection that issued a query. Returns
    /// false if the connection is gone.
    pub fn push_async_item(&self, conn_id: u64, query: &str, item: &Item) -> bool {
        let h = self.raw();
        item.with_raw(|raw| unsafe {
            (h.push_async_item)(h.data, conn_id, el_str::new(query), raw)
        })
    }

    /// Score `target` against `query` using the host's matcher.
    pub fn fuzzy_match(&self, query: &str, target: &str, exact: bool) -> Option<Match> {
        let h = self.raw();
        let mut out = abi::el_match::default();
        // Positions can't exceed the number of chars in the target.
        let mut buf = vec![0i32; target.chars().count().min(4096)];
        let ok = unsafe {
            (h.fuzzy_match)(
                h.data,
                el_str::new(query),
                el_str::new(target),
                exact,
                &mut out,
                buf.as_mut_ptr(),
                buf.len(),
            )
        };
        if !ok {
            return None;
        }
        buf.truncate(out.positions_len.min(buf.len()));
        Some(Match {
            score: out.score,
            start: out.start,
            positions: buf,
        })
    }

    /// Launch a command. Returns the pid (or the exit status with `wait`).
    pub fn spawn(&self, spawn: &Spawn) -> Result<i64, i32> {
        let h = self.raw();
        let mut flags = 0;
        if spawn.terminal {
            flags |= abi::EL_SPAWN_TERMINAL;
        }
        if spawn.no_prefix {
            flags |= abi::EL_SPAWN_NO_PREFIX;
        }
        if spawn.wait {
            flags |= abi::EL_SPAWN_WAIT;
        }
        let raw = abi::el_spawn {
            command: el_str::new(spawn.command),
            cwd: spawn.cwd.map(el_str::new).unwrap_or(el_str::EMPTY),
            flags,
        };
        let r = unsafe { (h.spawn)(h.data, &raw) };
        if r < 0 { Err((-r) as i32) } else { Ok(r) }
    }

    /// Load this provider's TOML config on top of `T::default()`. Missing
    /// file → default. Parse errors are logged and the default is used.
    pub fn load_config<T>(&self) -> T
    where
        T: serde::de::DeserializeOwned + Default,
    {
        let Some(path) = self.config_path() else {
            return T::default();
        };
        match load_toml(&path) {
            Ok(v) => v,
            Err(e) => {
                self.error(format!("config {}: {e}", path.display()));
                T::default()
            }
        }
    }
}

fn load_toml<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    toml::from_str(&text).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Items
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ItemKind {
    #[default]
    Regular,
    File,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FuzzyInfo {
    pub start: i32,
    /// `"text"` or `"subtext"`.
    pub field: String,
    pub positions: Vec<i32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Item {
    pub identifier: String,
    pub text: String,
    pub subtext: String,
    pub icon: String,
    /// Leave empty to report the provider's own name.
    pub provider: String,
    pub score: i32,
    pub kind: ItemKind,
    pub mimetype: String,
    pub preview: String,
    pub preview_type: String,
    pub state: Vec<String>,
    pub actions: Vec<String>,
    pub fuzzy: Option<FuzzyInfo>,
}

impl Item {
    pub fn new(identifier: impl Into<String>, text: impl Into<String>) -> Item {
        Item {
            identifier: identifier.into(),
            text: text.into(),
            ..Default::default()
        }
    }

    /// Borrow this item as an `el_item` for the duration of `f`.
    pub(crate) fn with_raw<R>(&self, f: impl FnOnce(*const el_item) -> R) -> R {
        let state: Vec<el_str> = self.state.iter().map(|s| el_str::new(s)).collect();
        let actions: Vec<el_str> = self.actions.iter().map(|s| el_str::new(s)).collect();
        let fuzzy = self.fuzzy.as_ref().map(|f| el_fuzzy_info {
            start: f.start,
            field: el_str::new(&f.field),
            positions: f.positions.as_ptr(),
            positions_len: f.positions.len(),
        });
        let list = |v: &Vec<el_str>| el_str_list {
            ptr: v.as_ptr(),
            len: v.len(),
        };
        let raw = el_item {
            identifier: el_str::new(&self.identifier),
            text: el_str::new(&self.text),
            subtext: el_str::new(&self.subtext),
            icon: el_str::new(&self.icon),
            provider: el_str::new(&self.provider),
            score: self.score,
            type_: match self.kind {
                ItemKind::Regular => abi::EL_ITEM_REGULAR,
                ItemKind::File => abi::EL_ITEM_FILE,
            },
            mimetype: el_str::new(&self.mimetype),
            preview: el_str::new(&self.preview),
            preview_type: el_str::new(&self.preview_type),
            state: list(&state),
            actions: list(&actions),
            fuzzy: fuzzy.as_ref().map_or(std::ptr::null(), |f| f as *const _),
        };
        f(&raw)
    }
}

// ---------------------------------------------------------------------------
// Calls
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Query<'a> {
    pub text: &'a str,
    pub exact: bool,
    pub single: bool,
    pub conn_id: u64,
}

/// Where query results go. Only valid during [`Provider::query`].
pub struct ItemSink<'a> {
    raw: &'a mut abi::el_item_sink,
}

impl ItemSink<'_> {
    pub fn push(&mut self, item: &Item) {
        let raw = &mut *self.raw;
        item.with_raw(|it| unsafe { (raw.push)(raw.ctx, it) })
    }

    /// The client superseded this query; results will be discarded.
    pub fn cancelled(&self) -> bool {
        unsafe { (self.raw.cancelled)(self.raw.ctx) }
    }
}

#[derive(Clone, Debug)]
pub struct Activation<'a> {
    pub identifier: &'a str,
    pub action: &'a str,
    pub query: &'a str,
    pub arguments: &'a str,
    pub single: bool,
    pub conn_id: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub states: Vec<String>,
    pub actions: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActivateError {
    UnknownAction,
    UnknownItem,
    Failed(String),
}

impl ActivateError {
    pub(crate) fn status(&self) -> u32 {
        match self {
            ActivateError::UnknownAction => abi::EL_ERR_UNKNOWN_ACTION,
            ActivateError::UnknownItem => abi::EL_ERR_UNKNOWN_ITEM,
            ActivateError::Failed(_) => abi::EL_ERR_FAILED,
        }
    }
}

/// A provider implementation. All methods may be called concurrently.
pub trait Provider: Send + Sync + Sized + 'static {
    /// Construct the provider. `Err` is logged and the provider is skipped.
    fn new(host: Host) -> Result<Self, String>;

    /// Checked before `new`; return false to skip loading (e.g. a required
    /// binary is missing).
    fn available() -> bool {
        true
    }

    /// Icon for the provider itself. Read once after `new`.
    fn icon(&self) -> &str {
        ""
    }

    /// Hide from provider lists. Read once after `new`.
    fn hidden(&self) -> bool {
        false
    }

    fn query(&self, query: &Query, out: &mut ItemSink);

    fn activate(&self, activation: &Activation) -> Result<(), ActivateError>;

    fn state(&self, _provider: &str) -> State {
        State::default()
    }
}

/// Export a [`Provider`] implementation.
///
/// Always defines `pub fn descriptor() -> &'static el_provider` in the
/// calling module, which the server uses to link the provider in statically.
///
/// Unless the calling crate's `builtin` feature is enabled, it also defines
/// the `relephant_provider_v1` C symbol for loading as a shared object. The
/// crate must therefore declare a `builtin = []` feature; the server enables
/// it when building the provider in, so that several built-in providers don't
/// all define the same C symbol.
#[macro_export]
macro_rules! export_provider {
    ($ty:ty, name: $name:literal, pretty: $pretty:literal $(,)?) => {
        #[cfg(not(feature = "builtin"))]
        #[unsafe(no_mangle)]
        pub extern "C" fn relephant_provider_v1() -> *const $crate::abi::el_provider {
            descriptor()
        }

        /// This provider's ABI descriptor.
        pub fn descriptor() -> &'static $crate::abi::el_provider {
            static DESCRIPTOR: $crate::abi::el_provider = $crate::abi::el_provider {
                abi_version: $crate::abi::RELEPHANT_ABI_VERSION,
                struct_size: ::std::mem::size_of::<$crate::abi::el_provider>() as u32,
                name: concat!($name, "\0").as_ptr().cast(),
                name_pretty: concat!($pretty, "\0").as_ptr().cast(),
                available: Some($crate::ffi::available::<$ty>),
                create: Some($crate::ffi::create::<$ty>),
                destroy: Some($crate::ffi::destroy::<$ty>),
                icon: Some($crate::ffi::icon::<$ty>),
                hidden: Some($crate::ffi::hidden::<$ty>),
                query: Some($crate::ffi::query::<$ty>),
                activate: Some($crate::ffi::activate::<$ty>),
                state: Some($crate::ffi::state::<$ty>),
            };
            &DESCRIPTOR
        }
    };
}
