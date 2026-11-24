//! Test provider for the asynchronous parts of the ABI: a background
//! thread (stopped on destroy), async item pushes to the querying
//! connection, polling subscriptions, and host-side process spawning.

use relephant_sdk::{
    ActivateError, Activation, Host, Item, ItemSink, Provider, Query, Spawn, State,
};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

pub struct Ticker {
    host: Host,
    ticks: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    last_status: Mutex<Option<i64>>,
}

impl Provider for Ticker {
    fn new(host: Host) -> Result<Self, String> {
        let ticks = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (t, s) = (ticks.clone(), stop.clone());
        std::thread::spawn(move || {
            while !s.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(50));
                t.fetch_add(1, Ordering::Relaxed);
            }
        });
        Ok(Ticker {
            host,
            ticks,
            stop,
            last_status: Mutex::new(None),
        })
    }

    fn hidden(&self) -> bool {
        true
    }

    fn query(&self, q: &Query, out: &mut ItemSink) {
        let n = self.ticks.load(Ordering::Relaxed);
        let mut item = Item::new("tick", format!("tick {n}"));
        if let Some(s) = *self.last_status.lock().unwrap() {
            item.subtext = format!("last exit status {s}");
        }
        item.actions = vec!["spawn".into()];
        out.push(&item);

        // Follow up with async updates on the same connection.
        let (host, conn, query) = (self.host, q.conn_id, q.text.to_string());
        std::thread::spawn(move || {
            for i in 1..=3 {
                std::thread::sleep(Duration::from_millis(20));
                let item = Item::new("tick", format!("async {i}"));
                if !host.push_async_item(conn, &query, &item) {
                    break;
                }
            }
        });
    }

    fn activate(&self, a: &Activation) -> Result<(), ActivateError> {
        match a.action {
            "spawn" => {
                let r = self.host.spawn(&Spawn {
                    command: a.arguments,
                    no_prefix: true,
                    wait: true,
                    ..Default::default()
                });
                let status = r.map_err(|errno| ActivateError::Failed(format!("errno {errno}")))?;
                *self.last_status.lock().unwrap() = Some(status);
                Ok(())
            }
            _ => Err(ActivateError::UnknownAction),
        }
    }

    fn state(&self, _provider: &str) -> State {
        State {
            states: vec![format!("ticks:{}", self.ticks.load(Ordering::Relaxed))],
            actions: vec![],
        }
    }
}

impl Drop for Ticker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.host.info("ticker stopped");
    }
}

relephant_sdk::export_provider!(Ticker, name: "ticker", pretty: "Ticker");
