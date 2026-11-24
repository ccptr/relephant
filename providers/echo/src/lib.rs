//! Test provider exercising most of the ABI surface from Rust:
//! query (+ host fuzzy matching), activate, state, notify_updated, config,
//! and error/panic handling.

use relephant_sdk::{
    ActivateError, Activation, FuzzyInfo, Host, Item, ItemSink, Provider, Query, State,
};
use serde::Deserialize;
use std::sync::Mutex;

#[derive(Deserialize)]
#[serde(default)]
struct Config {
    /// Prepended to the echoed text.
    prefix: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            prefix: "echo: ".into(),
        }
    }
}

pub struct Echo {
    host: Host,
    config: Config,
    remembered: Mutex<Vec<String>>,
}

impl Provider for Echo {
    fn new(host: Host) -> Result<Self, String> {
        let config: Config = host.load_config();
        host.debug(format!("prefix {:?}", config.prefix));
        Ok(Echo {
            host,
            config,
            remembered: Mutex::new(Vec::new()),
        })
    }

    fn icon(&self) -> &str {
        "dialog-information"
    }

    fn query(&self, q: &Query, out: &mut ItemSink) {
        if !q.text.is_empty() {
            let mut item = Item::new(q.text, format!("{}{}", self.config.prefix, q.text));
            item.subtext = format!(
                "{} chars, exact={}, single={}",
                q.text.chars().count(),
                q.exact,
                q.single
            );
            item.score = 1;
            item.actions = vec!["remember".into(), "fail".into(), "panic".into()];
            out.push(&item);
        }

        // Remembered entries matching the query, highlighted via the host.
        for r in self.remembered.lock().unwrap().iter() {
            let m = if q.text.is_empty() {
                Some(Default::default())
            } else {
                self.host.fuzzy_match(q.text, r, q.exact)
            };
            let Some(m) = m else { continue };
            let mut item = Item::new(format!("remembered:{r}"), r.clone());
            item.score = m.score + 100;
            item.state = vec!["remembered".into()];
            item.actions = vec!["forget".into()];
            item.fuzzy = Some(FuzzyInfo {
                start: m.start,
                field: "text".into(),
                positions: m.positions,
            });
            out.push(&item);
        }
    }

    fn activate(&self, a: &Activation) -> Result<(), ActivateError> {
        match a.action {
            "remember" => {
                self.remembered
                    .lock()
                    .unwrap()
                    .push(a.identifier.to_string());
                self.host.notify_updated(None);
                Ok(())
            }
            "forget" => {
                let id = a
                    .identifier
                    .strip_prefix("remembered:")
                    .unwrap_or(a.identifier);
                self.remembered.lock().unwrap().retain(|r| r != id);
                self.host.notify_updated(Some("echo:forgot"));
                Ok(())
            }
            "fail" => Err(ActivateError::Failed("asked to fail".into())),
            "panic" => panic!("asked to panic"),
            _ => Err(ActivateError::UnknownAction),
        }
    }

    fn state(&self, provider: &str) -> State {
        State {
            states: vec![
                format!("remembered:{}", self.remembered.lock().unwrap().len()),
                format!("asked-as:{provider}"),
            ],
            actions: vec!["forget".into()],
        }
    }
}

relephant_sdk::export_provider!(Echo, name: "echo", pretty: "Echo");
