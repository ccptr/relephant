//! Minimal client used by the CLI subcommands (and the integration tests).
//! Always speaks JSON.

use crate::proto;
use crate::protocol::*;
use std::io::{BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;

pub struct Client {
    reader: BufReader<UnixStream>,
    writer: UnixStream,
}

/// One server message as seen by a client.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Item(proto::QueryResponse),
    AsyncItem(proto::QueryResponse),
    NoResults,
    QueryDone,
    ActivationFinished,
    State(proto::ProviderStateResponse),
    StatusDone,
    /// Subscription notification (shares code 0 with `Item`; only sent on
    /// subscription connections).
    Changed(proto::SubscribeResponse),
}

impl Client {
    pub fn connect(socket: &Path) -> std::io::Result<Client> {
        let s = UnixStream::connect(socket)?;
        Ok(Client {
            reader: BufReader::new(s.try_clone()?),
            writer: s,
        })
    }

    pub fn send<M: prost::Message + serde::Serialize>(
        &mut self,
        kind: u8,
        msg: &M,
    ) -> std::io::Result<()> {
        let payload = encode(FORMAT_JSON, msg);
        self.writer
            .write_all(&request_frame(kind, FORMAT_JSON, &payload))
    }

    /// Next event; `subscription` decides how code 0 is decoded.
    pub fn next(&mut self, subscription: bool) -> std::io::Result<Option<Event>> {
        let Some((code, payload)) = read_response(&mut self.reader)? else {
            return Ok(None);
        };
        let bad = |e: String| std::io::Error::new(std::io::ErrorKind::InvalidData, e);
        Ok(Some(match code {
            RESP_QUERY_ITEM if subscription => {
                Event::Changed(decode(FORMAT_JSON, &payload).map_err(bad)?)
            }
            RESP_QUERY_ITEM => Event::Item(decode(FORMAT_JSON, &payload).map_err(bad)?),
            RESP_QUERY_ASYNC_ITEM => Event::AsyncItem(decode(FORMAT_JSON, &payload).map_err(bad)?),
            RESP_ACTIVATION_FINISHED => Event::ActivationFinished,
            RESP_PROVIDER_STATE => Event::State(decode(FORMAT_JSON, &payload).map_err(bad)?),
            RESP_STATUS_DONE => Event::StatusDone,
            RESP_QUERY_NO_RESULTS => Event::NoResults,
            RESP_QUERY_DONE => Event::QueryDone,
            c => return Err(bad(format!("unknown response code {c}"))),
        }))
    }

    pub fn set_read_timeout(&self, d: Option<std::time::Duration>) {
        let _ = self.reader.get_ref().set_read_timeout(d);
    }

    /// Run a query and collect items until `QueryDone`.
    pub fn query(&mut self, req: &proto::QueryRequest) -> std::io::Result<Vec<proto::Item>> {
        self.send(REQ_QUERY, req)?;
        let mut items = Vec::new();
        while let Some(ev) = self.next(false)? {
            match ev {
                Event::Item(r) => items.extend(r.item),
                Event::QueryDone => break,
                _ => {}
            }
        }
        Ok(items)
    }

    pub fn activate(&mut self, req: &proto::ActivateRequest) -> std::io::Result<()> {
        self.send(REQ_ACTIVATE, req)?;
        while let Some(ev) = self.next(false)? {
            if ev == Event::ActivationFinished {
                break;
            }
        }
        Ok(())
    }

    pub fn state(
        &mut self,
        provider: &str,
    ) -> std::io::Result<Option<proto::ProviderStateResponse>> {
        self.send(
            REQ_STATE,
            &proto::ProviderStateRequest {
                provider: provider.to_string(),
            },
        )?;
        let mut out = None;
        while let Some(ev) = self.next(false)? {
            match ev {
                Event::State(s) => out = Some(s),
                Event::StatusDone => break,
                _ => {}
            }
        }
        Ok(out)
    }
}

/// Parse `providers;query;limit[;exactsearch]`.
pub fn parse_query(spec: &str) -> Result<proto::QueryRequest, String> {
    let v: Vec<&str> = spec.split(';').collect();
    if !(3..=4).contains(&v.len()) {
        return Err("query expects '<providers>;<query>;<limit>[;exactsearch]'".into());
    }
    let maxresults = v[2]
        .parse()
        .map_err(|e| format!("invalid limit {:?}: {e}", v[2]))?;
    let exactsearch = match v.get(3) {
        Some(s) => s
            .parse()
            .map_err(|e| format!("invalid exactsearch {s:?}: {e}"))?,
        None => false,
    };
    Ok(proto::QueryRequest {
        providers: v[0].split(',').map(str::to_string).collect(),
        query: v[1].to_string(),
        maxresults,
        exactsearch,
    })
}

/// Parse `provider;identifier;action;query;arguments`.
pub fn parse_activate(spec: &str) -> Result<proto::ActivateRequest, String> {
    let v: Vec<&str> = spec.splitn(5, ';').collect();
    if v.len() < 3 {
        return Err(
            "activate expects '<provider>;<identifier>;<action>[;query[;arguments]]'".into(),
        );
    }
    Ok(proto::ActivateRequest {
        provider: v[0].to_string(),
        identifier: v[1].to_string(),
        action: v[2].to_string(),
        query: v.get(3).unwrap_or(&"").to_string(),
        arguments: v.get(4).unwrap_or(&"").to_string(),
        single: false,
    })
}

pub fn print_item(item: &proto::Item, json: bool) {
    if json {
        println!("{}", serde_json::to_string(item).unwrap_or_default());
        return;
    }
    let mut line = format!("{:>7}  {}", item.score, item.text);
    if !item.subtext.is_empty() {
        line.push_str(&format!(" — {}", item.subtext));
    }
    line.push_str(&format!("  [{}:{}]", item.provider, item.identifier));
    if !item.state.is_empty() {
        line.push_str(&format!(" ({})", item.state.join(",")));
    }
    println!("{line}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_specs() {
        let q = parse_query("a,b;fire fox;10;true").unwrap();
        assert_eq!(q.providers, vec!["a", "b"]);
        assert_eq!(q.query, "fire fox");
        assert_eq!(q.maxresults, 10);
        assert!(q.exactsearch);
        assert!(parse_query("a;b").is_err());

        let a = parse_activate("files;id;open;;--x;y").unwrap();
        assert_eq!(
            (
                a.provider.as_str(),
                a.identifier.as_str(),
                a.action.as_str()
            ),
            ("files", "id", "open")
        );
        assert_eq!(a.arguments, "--x;y");
    }

    #[test]
    fn json_matches_go_omitempty() {
        let item = proto::Item {
            identifier: "x".into(),
            text: "X".into(),
            preview_type: "text".into(),
            ..Default::default()
        };
        let resp = proto::QueryResponse {
            query: String::new(),
            item: Some(item),
            qid: 3,
        };
        assert_eq!(
            serde_json::to_string(&resp).unwrap(),
            r#"{"item":{"identifier":"x","text":"X","preview_type":"text"},"qid":3}"#
        );
    }
}
