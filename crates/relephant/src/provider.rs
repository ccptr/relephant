//! Loading providers (shared objects and built-ins) and calling them through
//! the C ABI. Both kinds go through the same `el_provider` descriptor.

use crate::config::{self, RelephantConfig};
use crate::proto;
use crate::{fuzzy, launch};
use relephant_abi::{self as abi, el_str};
use std::collections::HashSet;
use std::ffi::{CStr, c_void};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Callbacks from providers that need server state.
pub trait HostEvents: Send + Sync {
    /// Subscribers of `provider` should be told `value` changed.
    fn notify_updated(&self, provider: &str, value: &str);
    /// Deliver an async item to a connection. False if it's gone.
    fn push_async_item(&self, conn_id: u64, query: &str, item: proto::Item) -> bool;
}

/// Where a provider came from.
#[derive(Clone, Debug)]
pub enum Origin {
    Builtin,
    Library(PathBuf),
}

impl std::fmt::Display for Origin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Origin::Builtin => write!(f, "built-in"),
            Origin::Library(p) => write!(f, "{}", p.display()),
        }
    }
}

/// A validated descriptor, not yet instantiated.
#[derive(Clone)]
pub struct Candidate {
    pub desc: &'static abi::el_provider,
    pub name: String,
    pub name_pretty: String,
    pub origin: Origin,
}

/// Per-provider host state; `el_host.data` points here.
struct HostCtx {
    name: String,
    events: Arc<dyn HostEvents>,
    // Backing storage for el_host.config_path / cache_dir.
    _config_path: String,
    _cache_dir: String,
}

/// An instantiated provider.
pub struct Provider {
    pub name: String,
    pub name_pretty: String,
    pub icon: String,
    pub hidden: bool,
    pub origin: Origin,
    desc: &'static abi::el_provider,
    instance: *mut c_void,
    // Boxed so their addresses stay stable; the provider holds pointers.
    host: Box<abi::el_host>,
    _ctx: Box<HostCtx>,
}

// The ABI requires providers to be thread-safe.
unsafe impl Send for Provider {}
unsafe impl Sync for Provider {}

impl Drop for Provider {
    fn drop(&mut self) {
        if let Some(destroy) = self.desc.destroy {
            unsafe { destroy(self.instance) };
        }
    }
}

// ---------------------------------------------------------------------------
// el_host implementation
// ---------------------------------------------------------------------------

unsafe fn ctx<'a>(data: *mut c_void) -> &'a HostCtx {
    unsafe { &*(data as *const HostCtx) }
}

unsafe extern "C" fn host_log(data: *mut c_void, level: abi::el_log_level, msg: el_str) {
    let ctx = unsafe { ctx(data) };
    let msg = unsafe { msg.as_str() };
    let level = match level {
        abi::EL_LOG_ERROR => log::Level::Error,
        abi::EL_LOG_WARN => log::Level::Warn,
        abi::EL_LOG_INFO => log::Level::Info,
        abi::EL_LOG_DEBUG => log::Level::Debug,
        _ => log::Level::Trace,
    };
    log::log!(target: &ctx.name, level, "{msg}");
}

unsafe extern "C" fn host_notify_updated(data: *mut c_void, value: el_str) {
    let ctx = unsafe { ctx(data) };
    let value = unsafe { value.as_str() };
    let value = if value.is_empty() {
        ctx.name.as_str()
    } else {
        &value
    };
    ctx.events.notify_updated(&ctx.name, value);
}

unsafe extern "C" fn host_push_async_item(
    data: *mut c_void,
    conn_id: u64,
    query: el_str,
    item: *const abi::el_item,
) -> bool {
    if item.is_null() {
        return false;
    }
    let ctx = unsafe { ctx(data) };
    let item = unsafe { item_from_raw(&*item, &ctx.name) };
    let query = unsafe { query.as_str() };
    ctx.events.push_async_item(conn_id, &query, item)
}

unsafe extern "C" fn host_fuzzy_match(
    _data: *mut c_void,
    query: el_str,
    target: el_str,
    exact: bool,
    out: *mut abi::el_match,
    positions: *mut i32,
    positions_cap: usize,
) -> bool {
    let (query, target) = unsafe { (query.as_str(), target.as_str()) };
    let Some(m) = fuzzy::fuzzy_match(&query, &target, exact) else {
        return false;
    };
    if !positions.is_null() {
        let n = m.positions.len().min(positions_cap);
        let dst = unsafe { std::slice::from_raw_parts_mut(positions, n) };
        for (d, s) in dst.iter_mut().zip(&m.positions) {
            *d = *s as i32;
        }
    }
    if !out.is_null() {
        unsafe {
            *out = abi::el_match {
                score: m.score,
                start: m.start,
                positions_len: m.positions.len(),
            };
        }
    }
    true
}

unsafe extern "C" fn host_spawn(_data: *mut c_void, spawn: *const abi::el_spawn) -> i64 {
    if spawn.is_null() {
        return -(libc::EINVAL as i64);
    }
    let s = unsafe { &*spawn };
    let (command, cwd) = unsafe { (s.command.as_str(), s.cwd.as_str()) };
    let r = launch::get().spawn(
        &command,
        Some(&*cwd),
        s.flags & abi::EL_SPAWN_TERMINAL != 0,
        s.flags & abi::EL_SPAWN_NO_PREFIX != 0,
        s.flags & abi::EL_SPAWN_WAIT != 0,
    );
    match r {
        Ok(v) => v,
        Err(errno) => -(errno as i64),
    }
}

/// Copy an `el_item` into an owned wire item.
///
/// # Safety
/// All pointers in `raw` must be valid per the ABI.
pub unsafe fn item_from_raw(raw: &abi::el_item, provider: &str) -> proto::Item {
    let s = |v: &el_str| unsafe { v.as_str() }.into_owned();
    let own_provider = s(&raw.provider);
    let fuzzyinfo = (!raw.fuzzy.is_null()).then(|| {
        let f = unsafe { &*raw.fuzzy };
        let positions = if f.positions.is_null() || f.positions_len == 0 {
            Vec::new()
        } else {
            unsafe { std::slice::from_raw_parts(f.positions, f.positions_len) }.to_vec()
        };
        proto::FuzzyInfo {
            start: f.start,
            field: s(&f.field),
            positions,
        }
    });
    proto::Item {
        identifier: s(&raw.identifier),
        text: s(&raw.text),
        subtext: s(&raw.subtext),
        icon: s(&raw.icon),
        provider: if own_provider.is_empty() {
            provider.to_string()
        } else {
            own_provider
        },
        score: raw.score,
        fuzzyinfo,
        r#type: raw.type_ as i32,
        mimetype: s(&raw.mimetype),
        preview: s(&raw.preview),
        preview_type: s(&raw.preview_type),
        state: unsafe { raw.state.to_vec() },
        actions: unsafe { raw.actions.to_vec() },
    }
}

// ---------------------------------------------------------------------------
// Calling providers
// ---------------------------------------------------------------------------

struct QueryCtx<'a> {
    provider: &'a str,
    items: Vec<proto::Item>,
    cancelled: &'a AtomicBool,
}

unsafe extern "C" fn sink_push(ctx: *mut c_void, item: *const abi::el_item) {
    if item.is_null() {
        return;
    }
    let ctx = unsafe { &mut *(ctx as *mut QueryCtx) };
    if ctx.cancelled.load(Ordering::Relaxed) {
        return;
    }
    let item = unsafe { item_from_raw(&*item, ctx.provider) };
    ctx.items.push(item);
}

unsafe extern "C" fn sink_cancelled(ctx: *mut c_void) -> bool {
    let ctx = unsafe { &*(ctx as *const QueryCtx) };
    ctx.cancelled.load(Ordering::Relaxed)
}

#[derive(Default)]
struct StateCtx {
    states: Vec<String>,
    actions: Vec<String>,
}

unsafe extern "C" fn state_push_state(ctx: *mut c_void, s: el_str) {
    let ctx = unsafe { &mut *(ctx as *mut StateCtx) };
    ctx.states.push(unsafe { s.as_str() }.into_owned());
}

unsafe extern "C" fn state_push_action(ctx: *mut c_void, s: el_str) {
    let ctx = unsafe { &mut *(ctx as *mut StateCtx) };
    ctx.actions.push(unsafe { s.as_str() }.into_owned());
}

pub struct ActivateArgs<'a> {
    pub identifier: &'a str,
    pub action: &'a str,
    pub query: &'a str,
    pub arguments: &'a str,
    pub single: bool,
    pub conn_id: u64,
}

impl Provider {
    pub fn query(
        &self,
        query: &str,
        exact: bool,
        single: bool,
        conn_id: u64,
        cancelled: &AtomicBool,
    ) -> Vec<proto::Item> {
        let q = abi::el_query {
            query: el_str::new(query),
            exact,
            single,
            conn_id,
        };
        let mut ctx = QueryCtx {
            provider: &self.name,
            items: Vec::new(),
            cancelled,
        };
        let mut sink = abi::el_item_sink {
            ctx: (&mut ctx as *mut QueryCtx).cast(),
            push: sink_push,
            cancelled: sink_cancelled,
        };
        // Validated non-null at load time.
        let f = self.desc.query.unwrap();
        unsafe { f(self.instance, &q, &mut sink) };
        ctx.items
    }

    /// Returns the provider's `el_status`.
    pub fn activate(&self, a: &ActivateArgs) -> u32 {
        let raw = abi::el_activate {
            identifier: el_str::new(a.identifier),
            action: el_str::new(a.action),
            query: el_str::new(a.query),
            arguments: el_str::new(a.arguments),
            single: a.single,
            conn_id: a.conn_id,
        };
        let f = self.desc.activate.unwrap();
        unsafe { f(self.instance, &raw) }
    }

    pub fn state(&self, provider: &str) -> (Vec<String>, Vec<String>) {
        let Some(f) = self.desc.state else {
            return Default::default();
        };
        let mut ctx = StateCtx::default();
        let mut sink = abi::el_state_sink {
            ctx: (&mut ctx as *mut StateCtx).cast(),
            push_state: state_push_state,
            push_action: state_push_action,
        };
        unsafe { f(self.instance, el_str::new(provider), &mut sink) };
        (ctx.states, ctx.actions)
    }
}

// ---------------------------------------------------------------------------
// Discovery & instantiation
// ---------------------------------------------------------------------------

/// Validate a descriptor returned by an entry point.
///
/// # Safety
/// `ptr` must be null or point to a descriptor valid for the process
/// lifetime.
pub unsafe fn validate(ptr: *const abi::el_provider, origin: Origin) -> Result<Candidate, String> {
    if ptr.is_null() {
        return Err("entry point returned NULL".into());
    }
    let desc: &'static abi::el_provider = unsafe { &*ptr };
    if desc.abi_version != abi::RELEPHANT_ABI_VERSION {
        return Err(format!(
            "ABI version {} (host supports {})",
            desc.abi_version,
            abi::RELEPHANT_ABI_VERSION
        ));
    }
    if (desc.struct_size as usize) < std::mem::size_of::<abi::el_provider>() {
        return Err(format!("descriptor too small ({} bytes)", desc.struct_size));
    }
    if desc.name.is_null() {
        return Err("descriptor has no name".into());
    }
    if desc.create.is_none()
        || desc.destroy.is_none()
        || desc.query.is_none()
        || desc.activate.is_none()
    {
        return Err("descriptor lacks a required function".into());
    }
    let name = unsafe { CStr::from_ptr(desc.name) }
        .to_string_lossy()
        .into_owned();
    if name.is_empty() || name.contains(':') || name.contains(char::is_whitespace) {
        return Err(format!("invalid provider name {name:?}"));
    }
    let name_pretty = if desc.name_pretty.is_null() {
        name.clone()
    } else {
        unsafe { CStr::from_ptr(desc.name_pretty) }
            .to_string_lossy()
            .into_owned()
    };
    Ok(Candidate {
        desc,
        name,
        name_pretty,
        origin,
    })
}

/// Whether the ELF file at `path` exports the provider entry point. Checked
/// before dlopen, because dlopen runs the library's initialisers: other
/// `.so` files in the search dirs (Go elephant's plugins live in
/// `/etc/xdg/elephant/providers`) would otherwise start their runtimes
/// inside our process.
pub fn exports_entry(path: &Path) -> Result<bool, String> {
    use object::{Object, ObjectSymbol};
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let cache = object::ReadCache::new(file);
    let obj = object::File::parse(&cache).map_err(|e| e.to_string())?;
    let name = &abi::RELEPHANT_PROVIDER_ENTRY[..abi::RELEPHANT_PROVIDER_ENTRY.len() - 1];
    Ok(obj
        .dynamic_symbols()
        .any(|s| s.is_definition() && s.is_global() && s.name_bytes() == Ok(name)))
}

/// dlopen `path` and fetch its descriptor. The library is never unloaded.
pub fn open_library(path: &Path) -> Result<Candidate, String> {
    if !exports_entry(path)? {
        return Err(format!(
            "not a relephant provider (no {} export)",
            String::from_utf8_lossy(
                &abi::RELEPHANT_PROVIDER_ENTRY[..abi::RELEPHANT_PROVIDER_ENTRY.len() - 1]
            )
        ));
    }
    let lib = unsafe { libloading::Library::new(path) }.map_err(|e| e.to_string())?;
    let entry: abi::el_provider_entry_fn = unsafe {
        *lib.get::<abi::el_provider_entry_fn>(abi::RELEPHANT_PROVIDER_ENTRY)
            .map_err(|e| e.to_string())?
    };
    let desc = unsafe { entry() };
    // Providers may run background threads and hand out static pointers;
    // keep the code mapped for the life of the process.
    std::mem::forget(lib);
    unsafe { validate(desc, Origin::Library(path.to_path_buf())) }
}

const LIB_DIRS: &[&str] = &[
    "/usr/lib/relephant",
    "/usr/lib64/relephant",
    "/usr/local/lib/relephant",
    "/usr/local/lib64/relephant",
    "/lib/relephant",
    "/lib64/relephant",
];

/// Directories searched for `.so` providers, in priority order.
pub fn library_dirs() -> Vec<PathBuf> {
    if let Some(v) = std::env::var_os("RELEPHANT_PROVIDER_DIR").filter(|v| !v.is_empty()) {
        return std::env::split_paths(&v).collect();
    }
    let mut dirs: Vec<PathBuf> = LIB_DIRS.iter().map(PathBuf::from).collect();
    dirs.extend(config::config_dirs());
    dirs
}

fn find_libraries(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    if depth > 6 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        // metadata() follows symlinks, like Go's fastwalk with Follow.
        let Ok(md) = std::fs::metadata(&p) else {
            continue;
        };
        if md.is_dir() {
            find_libraries(&p, depth + 1, out);
        } else if p.extension().is_some_and(|e| e == "so") {
            out.push(p);
        }
    }
}

/// Every candidate: built-ins first, then shared objects. Later candidates
/// with an already-seen name are dropped.
pub fn discover() -> Vec<Candidate> {
    let mut out = Vec::new();
    let mut names = HashSet::new();

    for entry in crate::builtin::entries() {
        match unsafe { validate(entry(), Origin::Builtin) } {
            Ok(c) => {
                if names.insert(c.name.clone()) {
                    out.push(c);
                }
            }
            Err(e) => log::error!("built-in provider: {e}"),
        }
    }

    let mut files = HashSet::new();
    for dir in library_dirs() {
        let mut libs = Vec::new();
        find_libraries(&dir, 0, &mut libs);
        for path in libs {
            // Foreign .so files (e.g. Go elephant's plugins) are skipped
            // without being loaded, and don't shadow providers elsewhere.
            match exports_entry(&path) {
                Ok(true) => {}
                Ok(false) => {
                    log::debug!("{}: not a relephant provider, skipping", path.display());
                    continue;
                }
                Err(e) => {
                    log::warn!("{}: {e}", path.display());
                    continue;
                }
            }
            // Same file name in several dirs: the first dir wins.
            let base = path
                .file_name()
                .map(|f| f.to_os_string())
                .unwrap_or_default();
            if !files.insert(base) {
                continue;
            }
            match open_library(&path) {
                Ok(c) => {
                    if names.insert(c.name.clone()) {
                        out.push(c);
                    } else {
                        log::info!(
                            "{}: provider {:?} already loaded, skipping",
                            path.display(),
                            c.name
                        );
                    }
                }
                Err(e) => log::error!("{}: {e}", path.display()),
            }
        }
    }
    out
}

fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// Apply `ignored_providers`, `provider_hosts` and `available()`.
pub fn filter(candidates: Vec<Candidate>, cfg: &RelephantConfig) -> Vec<Candidate> {
    let host = hostname();
    candidates
        .into_iter()
        .filter(|c| {
            if cfg.ignored_providers.contains(&c.name) {
                log::info!("{}: ignored by config", c.name);
                return false;
            }
            if let Some(hosts) = cfg.provider_hosts.get(&c.name)
                && !hosts.is_empty()
                && !hosts.contains(&host)
            {
                log::info!("{}: not enabled on host {host}", c.name);
                return false;
            }
            if let Some(avail) = c.desc.available
                && !unsafe { avail() }
            {
                log::info!("{}: not available", c.name);
                return false;
            }
            true
        })
        .collect()
}

/// Instantiate a provider. Returns `None` if `create` fails.
pub fn instantiate(c: Candidate, events: Arc<dyn HostEvents>) -> Option<Provider> {
    let cache_dir = config::cache_dir();
    let _ = std::fs::create_dir_all(&cache_dir);
    let config_path = config::provider_config(&c.name)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let cache_dir = cache_dir.to_string_lossy().into_owned();

    let mut ctx = Box::new(HostCtx {
        name: c.name.clone(),
        events,
        _config_path: config_path,
        _cache_dir: cache_dir,
    });
    let host = Box::new(abi::el_host {
        abi_version: abi::RELEPHANT_ABI_VERSION,
        struct_size: std::mem::size_of::<abi::el_host>() as u32,
        data: (&mut *ctx as *mut HostCtx).cast(),
        config_path: el_str::new(&ctx._config_path),
        cache_dir: el_str::new(&ctx._cache_dir),
        log: host_log,
        notify_updated: host_notify_updated,
        push_async_item: host_push_async_item,
        fuzzy_match: host_fuzzy_match,
        spawn: host_spawn,
    });

    let create = c.desc.create.unwrap();
    let instance = unsafe { create(&*host) };
    if instance.is_null() {
        log::error!("{}: create failed", c.name);
        return None;
    }
    let icon = c
        .desc
        .icon
        .map(|f| unsafe { f(instance).as_str() }.into_owned())
        .unwrap_or_default();
    let hidden = c
        .desc
        .hidden
        .map(|f| unsafe { f(instance) })
        .unwrap_or(false);

    Some(Provider {
        name: c.name,
        name_pretty: c.name_pretty,
        icon,
        hidden,
        origin: c.origin,
        desc: c.desc,
        instance,
        host,
        _ctx: ctx,
    })
}

impl Provider {
    /// The `el_host` handed to this provider (for tests).
    pub fn host(&self) -> &abi::el_host {
        &self.host
    }
}

/// Discover, filter and instantiate all providers, creating them in
/// parallel since some (desktop files) do noticeable I/O on setup.
pub fn load_all(cfg: &RelephantConfig, events: Arc<dyn HostEvents>) -> Vec<Arc<Provider>> {
    let candidates = filter(discover(), cfg);
    std::thread::scope(|s| {
        let handles: Vec<_> = candidates
            .into_iter()
            .map(|c| {
                let events = events.clone();
                s.spawn(move || {
                    let start = std::time::Instant::now();
                    let p = instantiate(c, events)?;
                    log::info!("loaded {} ({}) in {:?}", p.name, p.origin, start.elapsed());
                    Some(Arc::new(p))
                })
            })
            .collect();
        handles
            .into_iter()
            .filter_map(|h| h.join().ok().flatten())
            .collect()
    })
}
