//! Socket server: connection handling, request dispatch, subscriptions.

use crate::proto::{self, Item};
use crate::protocol::*;
use crate::provider::{ActivateArgs, HostEvents, Provider};
use std::collections::HashMap;
use std::io::{BufReader, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

/// Added by the server to items carrying the history state (see
/// `relephant_sdk::history`); the provider handles the activation.
const ACTION_ERASE_HISTORY: &str = "erase_history";
const STATE_HISTORY: &str = "history";

/// A socket this server listens on.
pub struct Bound {
    pub path: PathBuf,
    pub listener: UnixListener,
    /// The socket file's device and inode, to tell it apart from a file
    /// another process put at the same path later.
    id: (u64, u64),
}

impl Bound {
    /// Listen at `path`. A socket file nobody listens on any more is
    /// replaced; one that another process still listens on is left alone,
    /// and the error (`AddrInUse`) names that process.
    pub fn new(path: &Path) -> std::io::Result<Bound> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        if let Ok(s) = UnixStream::connect(path) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AddrInUse,
                format!("{} is in use by {}", path.display(), peer(&s)),
            ));
        }
        let _ = std::fs::remove_file(path);
        let listener = UnixListener::bind(path)?;
        let m = std::fs::metadata(path)?;
        Ok(Bound {
            path: path.to_path_buf(),
            listener,
            id: (m.dev(), m.ino()),
        })
    }

    /// Remove the socket file, unless it has been replaced by someone else's.
    pub fn remove(&self) {
        if let Ok(m) = std::fs::metadata(&self.path)
            && (m.dev(), m.ino()) == self.id
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// "name (pid N)" of the process at the other end of `s`.
fn peer(s: &UnixStream) -> String {
    // SAFETY: getsockopt writes at most `len` bytes into `cred`.
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let r = unsafe {
        libc::getsockopt(
            s.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast(),
            &mut len,
        )
    };
    if r != 0 || cred.pid <= 0 {
        return "another process".into();
    }
    match std::fs::read_to_string(format!("/proc/{}/comm", cred.pid)) {
        Ok(name) => format!("{} (pid {})", name.trim(), cred.pid),
        Err(_) => format!("pid {}", cred.pid),
    }
}

pub struct Conn {
    pub id: u64,
    writer: Mutex<UnixStream>,
    alive: AtomicBool,
    /// Cancellation flag of the query currently running on this connection.
    current_query: Mutex<Option<Arc<AtomicBool>>>,
}

impl Conn {
    /// Write one whole frame; frames from different threads never interleave.
    fn send(&self, bytes: &[u8]) -> bool {
        if !self.alive.load(Ordering::Relaxed) {
            return false;
        }
        let mut w = self.writer.lock().unwrap();
        let ok = w.write_all(bytes).and_then(|_| w.flush()).is_ok();
        if !ok {
            self.alive.store(false, Ordering::Relaxed);
        }
        ok
    }

    fn send_status(&self, code: u8) -> bool {
        self.send(&frame(code, &[]))
    }

    fn send_msg<M: prost::Message + serde::Serialize>(
        &self,
        code: u8,
        format: u8,
        msg: &M,
    ) -> bool {
        self.send(&frame(code, &encode(format, msg)))
    }
}

struct Sub {
    conn: Weak<Conn>,
    format: u8,
    provider: String,
    query: String,
    interval: u32,
}

/// Connection and subscription bookkeeping, also the providers' event sink.
#[derive(Default)]
pub struct Shared {
    conns: Mutex<HashMap<u64, (Weak<Conn>, u8)>>,
    subs: Mutex<HashMap<u64, Sub>>,
    next_sub: AtomicU64,
}

impl Shared {
    /// Tell realtime subscribers of `provider` about `value`.
    pub fn notify(&self, provider: &str, value: &str) {
        let mut subs = self.subs.lock().unwrap();
        subs.retain(|_, s| {
            if s.provider != provider || s.interval != 0 || !s.query.is_empty() {
                return true;
            }
            let Some(conn) = s.conn.upgrade() else {
                return false;
            };
            conn.send_msg(
                RESP_SUBSCRIPTION_DATA_CHANGED,
                s.format,
                &proto::SubscribeResponse {
                    value: value.to_string(),
                },
            )
        });
    }
}

impl HostEvents for Shared {
    fn notify_updated(&self, provider: &str, value: &str) {
        self.notify(provider, value);
    }

    fn push_async_item(&self, conn_id: u64, query: &str, item: Item) -> bool {
        let entry = self.conns.lock().unwrap().get(&conn_id).cloned();
        let Some((conn, format)) = entry else {
            return false;
        };
        let Some(conn) = conn.upgrade() else {
            return false;
        };
        let resp = proto::QueryResponse {
            query: query.to_string(),
            item: Some(item),
            qid: 0,
        };
        conn.send_msg(RESP_QUERY_ASYNC_ITEM, format, &resp)
    }
}

pub struct Server {
    pub shared: Arc<Shared>,
    providers: OnceLock<HashMap<String, Arc<Provider>>>,
    next_conn: AtomicU64,
    qid: AtomicU32,
}

/// Sort by score descending, then text case-insensitively.
pub fn sort_items(items: &mut [Item]) {
    items.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.text.to_lowercase().cmp(&b.text.to_lowercase()))
    });
}

/// `"menus:foo"` → (`"menus"`, Some(`"foo"`)).
fn split_provider(name: &str) -> (&str, Option<&str>) {
    match name.split_once(':') {
        Some((p, sub)) => (p, Some(sub)),
        None => (name, None),
    }
}

impl Server {
    pub fn new(shared: Arc<Shared>) -> Arc<Server> {
        Arc::new(Server {
            shared,
            providers: OnceLock::new(),
            next_conn: AtomicU64::new(0),
            qid: AtomicU32::new(0),
        })
    }

    pub fn set_providers(&self, providers: Vec<Arc<Provider>>) {
        let map = providers.into_iter().map(|p| (p.name.clone(), p)).collect();
        let _ = self.providers.set(map);
    }

    pub fn providers(&self) -> impl Iterator<Item = &Arc<Provider>> {
        self.providers.get().into_iter().flat_map(|m| m.values())
    }

    fn provider(&self, name: &str) -> Option<&Arc<Provider>> {
        self.providers.get()?.get(name)
    }

    pub fn serve(self: &Arc<Self>, listener: UnixListener) {
        for stream in listener.incoming() {
            match stream {
                Ok(stream) => {
                    let server = self.clone();
                    std::thread::spawn(move || server.handle_conn(stream));
                }
                Err(e) => log::error!("accept: {e}"),
            }
        }
    }

    fn handle_conn(self: Arc<Self>, stream: UnixStream) {
        let Ok(writer) = stream.try_clone() else {
            return;
        };
        let id = self.next_conn.fetch_add(1, Ordering::Relaxed) + 1;
        let conn = Arc::new(Conn {
            id,
            writer: Mutex::new(writer),
            alive: AtomicBool::new(true),
            current_query: Mutex::new(None),
        });
        log::debug!("connection {id} opened");

        let mut reader = BufReader::new(stream);
        loop {
            match read_request(&mut reader) {
                Ok(Some((kind, format, payload))) => {
                    // Remember the format for async pushes on this connection.
                    self.shared
                        .conns
                        .lock()
                        .unwrap()
                        .insert(id, (Arc::downgrade(&conn), format));
                    let server = self.clone();
                    let conn = conn.clone();
                    std::thread::spawn(move || server.dispatch(&conn, kind, format, &payload));
                }
                Ok(None) => break,
                Err(e) => {
                    log::debug!("connection {id}: {e}");
                    break;
                }
            }
        }

        conn.alive.store(false, Ordering::Relaxed);
        if let Some(c) = conn.current_query.lock().unwrap().take() {
            c.store(true, Ordering::Relaxed);
        }
        self.shared.conns.lock().unwrap().remove(&id);
        log::debug!("connection {id} closed");
    }

    fn dispatch(self: &Arc<Self>, conn: &Arc<Conn>, kind: u8, format: u8, payload: &[u8]) {
        macro_rules! decode_or_log {
            ($t:ty) => {
                match decode::<$t>(format, payload) {
                    Ok(v) => v,
                    Err(e) => {
                        log::error!("decode {}: {e}", stringify!($t));
                        return;
                    }
                }
            };
        }
        match kind {
            REQ_QUERY => self.handle_query(conn, format, decode_or_log!(proto::QueryRequest)),
            REQ_ACTIVATE => self.handle_activate(conn, decode_or_log!(proto::ActivateRequest)),
            REQ_SUBSCRIBE => {
                self.handle_subscribe(conn, format, decode_or_log!(proto::SubscribeRequest))
            }
            REQ_MENU => {
                let req = decode_or_log!(proto::MenuRequest);
                self.shared.notify("menus", &format!("menus:{}", req.menu));
            }
            REQ_STATE => {
                self.handle_state(conn, format, decode_or_log!(proto::ProviderStateRequest))
            }
            k => log::error!("unknown request type {k}"),
        }
    }

    /// Query one provider (`name` may carry a `:sub` part, which is
    /// prepended to the query, the convention for sub-menus).
    fn query_one(
        &self,
        name: &str,
        query: &str,
        exact: bool,
        single: bool,
        conn_id: u64,
        cancel: &AtomicBool,
    ) -> Vec<Item> {
        let (base, sub) = split_provider(name);
        let Some(p) = self.provider(base) else {
            log::debug!("query: unknown provider {name:?}");
            return Vec::new();
        };
        let q = match sub {
            Some(sub) => format!("{sub}:{query}"),
            None => query.to_string(),
        };
        p.query(&q, exact, single, conn_id, cancel)
    }

    fn handle_query(&self, conn: &Conn, format: u8, req: proto::QueryRequest) {
        let start = Instant::now();
        let qid = self.qid.fetch_add(1, Ordering::Relaxed) as i32 + 1;

        // A new query supersedes the connection's previous one.
        let cancel = Arc::new(AtomicBool::new(false));
        if let Some(prev) = conn.current_query.lock().unwrap().replace(cancel.clone()) {
            prev.store(true, Ordering::Relaxed);
        }

        let single = req.providers.len() == 1;
        let mut items: Vec<Item> = std::thread::scope(|s| {
            let handles: Vec<_> = req
                .providers
                .iter()
                .map(|name| {
                    let cancel = &cancel;
                    let req = &req;
                    s.spawn(move || {
                        self.query_one(name, &req.query, req.exactsearch, single, conn.id, cancel)
                    })
                })
                .collect();
            handles
                .into_iter()
                .flat_map(|h| h.join().unwrap_or_default())
                .collect()
        });

        if cancel.load(Ordering::Relaxed) {
            return;
        }

        sort_items(&mut items);
        if req.maxresults > 0 {
            items.truncate(req.maxresults as usize);
        }

        if items.is_empty() {
            conn.send_status(RESP_QUERY_NO_RESULTS);
        }
        let count = items.len();
        for mut item in items {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            if item.state.iter().any(|s| s == STATE_HISTORY)
                && !item.actions.iter().any(|a| a == ACTION_ERASE_HISTORY)
            {
                item.actions.push(ACTION_ERASE_HISTORY.to_string());
            }
            let resp = proto::QueryResponse {
                query: req.query.clone(),
                item: Some(item),
                qid,
            };
            if !conn.send_msg(RESP_QUERY_ITEM, format, &resp) {
                return;
            }
        }
        conn.send_status(RESP_QUERY_DONE);
        log::info!(
            "query {:?} on {} → {count} results in {:?}",
            req.query,
            req.providers.join(","),
            start.elapsed()
        );
    }

    fn handle_activate(&self, conn: &Conn, req: proto::ActivateRequest) {
        let (base, _) = split_provider(&req.provider);
        match self.provider(base) {
            Some(p) => {
                let status = p.activate(&ActivateArgs {
                    identifier: &req.identifier,
                    action: &req.action,
                    query: &req.query,
                    arguments: &req.arguments,
                    single: req.single,
                    conn_id: conn.id,
                });
                if status == 0 {
                    log::info!(
                        "{}: activated {:?} ({})",
                        p.name,
                        req.identifier,
                        req.action
                    );
                } else {
                    log::warn!(
                        "{}: activating {:?} ({}) failed with status {status}",
                        p.name,
                        req.identifier,
                        req.action
                    );
                }
            }
            None => log::error!("activate: unknown provider {:?}", req.provider),
        }
        conn.send_status(RESP_ACTIVATION_FINISHED);
    }

    fn handle_state(&self, conn: &Conn, format: u8, req: proto::ProviderStateRequest) {
        let (base, _) = split_provider(&req.provider);
        match self.provider(base) {
            Some(p) => {
                let (states, actions) = p.state(&req.provider);
                let resp = proto::ProviderStateResponse {
                    states,
                    actions,
                    provider: req.provider,
                };
                conn.send_msg(RESP_PROVIDER_STATE, format, &resp);
            }
            None => log::error!("state: unknown provider {:?}", req.provider),
        }
        conn.send_status(RESP_STATUS_DONE);
    }

    fn handle_subscribe(
        self: &Arc<Self>,
        conn: &Arc<Conn>,
        format: u8,
        req: proto::SubscribeRequest,
    ) {
        let id = self.shared.next_sub.fetch_add(1, Ordering::Relaxed) + 1;
        let interval = req.interval.max(0) as u32;
        self.shared.subs.lock().unwrap().insert(
            id,
            Sub {
                conn: Arc::downgrade(conn),
                format,
                provider: req.provider.clone(),
                query: req.query.clone(),
                interval,
            },
        );
        log::info!(
            "subscription {id} on {:?} (interval {interval}ms)",
            req.provider
        );
        if interval > 0 {
            let server = self.clone();
            std::thread::spawn(move || server.poll_subscription(id));
        }
    }

    /// Re-run a subscription's query every `interval` ms and notify the
    /// client when the results change.
    fn poll_subscription(self: Arc<Self>, id: u64) {
        let mut previous: Option<Vec<Item>> = None;
        loop {
            let (conn, format, provider, query, interval) = {
                let subs = self.shared.subs.lock().unwrap();
                let Some(s) = subs.get(&id) else { return };
                let Some(conn) = s.conn.upgrade() else {
                    drop(subs);
                    self.shared.subs.lock().unwrap().remove(&id);
                    return;
                };
                (
                    conn,
                    s.format,
                    s.provider.clone(),
                    s.query.clone(),
                    s.interval,
                )
            };
            drop(conn);
            std::thread::sleep(Duration::from_millis(interval as u64));

            let Some(conn) = self
                .shared
                .subs
                .lock()
                .unwrap()
                .get(&id)
                .and_then(|s| s.conn.upgrade())
            else {
                self.shared.subs.lock().unwrap().remove(&id);
                return;
            };
            let never = AtomicBool::new(false);
            // conn_id 0: internal query; async pushes from it go nowhere
            // rather than onto the subscription connection.
            let mut res = self.query_one(&provider, &query, false, true, 0, &never);
            sort_items(&mut res);

            let changed = previous.as_ref().is_some_and(|prev| {
                prev.len() != res.len()
                    || prev.iter().zip(&res).any(|(a, b)| {
                        a.icon != b.icon
                            || a.text != b.text
                            || a.subtext != b.subtext
                            || a.score != b.score
                    })
            });
            previous = Some(res);
            if changed
                && !conn.send_msg(
                    RESP_SUBSCRIPTION_DATA_CHANGED,
                    format,
                    &proto::SubscribeResponse {
                        value: String::new(),
                    },
                )
            {
                self.shared.subs.lock().unwrap().remove(&id);
                return;
            }
        }
    }
}
