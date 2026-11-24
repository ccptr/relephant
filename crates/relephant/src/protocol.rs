//! Socket framing, identical to the Go implementation.
//!
//! client -> server: `[type u8][format u8][len u32 BE][payload]`
//! server -> client: `[code u8][len u32 BE][payload]`

use std::io::{self, Read, Write};
use std::path::PathBuf;

// Request types.
pub const REQ_QUERY: u8 = 0;
pub const REQ_ACTIVATE: u8 = 1;
pub const REQ_SUBSCRIBE: u8 = 2;
pub const REQ_MENU: u8 = 3;
pub const REQ_STATE: u8 = 4;

// Payload formats.
pub const FORMAT_PROTOBUF: u8 = 0;
pub const FORMAT_JSON: u8 = 1;

// Response codes.
pub const RESP_QUERY_ITEM: u8 = 0;
pub const RESP_QUERY_ASYNC_ITEM: u8 = 1;
pub const RESP_ACTIVATION_FINISHED: u8 = 2;
pub const RESP_PROVIDER_STATE: u8 = 3;
pub const RESP_SUBSCRIPTION_DATA_CHANGED: u8 = 0;
pub const RESP_STATUS_DONE: u8 = 253;
pub const RESP_QUERY_NO_RESULTS: u8 = 254;
pub const RESP_QUERY_DONE: u8 = 255;

/// Default socket: `$RELEPHANT_SOCKET`, else
/// `$XDG_RUNTIME_DIR/relephant/relephant.sock`.
pub fn socket_path() -> PathBuf {
    if let Some(p) = std::env::var_os("RELEPHANT_SOCKET") {
        return PathBuf::from(p);
    }
    runtime_dir().join("relephant").join("relephant.sock")
}

/// Go elephant's socket, `$XDG_RUNTIME_DIR/elephant/elephant.sock`, which the
/// server also listens on so that clients made for elephant find it.
pub fn elephant_socket_path() -> PathBuf {
    runtime_dir().join("elephant").join("elephant.sock")
}

fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
}

pub fn encode<M>(format: u8, msg: &M) -> Vec<u8>
where
    M: prost::Message + serde::Serialize,
{
    match format {
        FORMAT_JSON => serde_json::to_vec(msg).unwrap_or_default(),
        _ => msg.encode_to_vec(),
    }
}

pub fn decode<M>(format: u8, data: &[u8]) -> Result<M, String>
where
    M: prost::Message + Default + serde::de::DeserializeOwned,
{
    match format {
        FORMAT_JSON => serde_json::from_slice(data).map_err(|e| e.to_string()),
        FORMAT_PROTOBUF => M::decode(data).map_err(|e| e.to_string()),
        f => Err(format!("unknown format {f}")),
    }
}

/// A server → client frame.
pub fn frame(code: u8, payload: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(5 + payload.len());
    b.push(code);
    b.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    b.extend_from_slice(payload);
    b
}

/// A client → server frame.
pub fn request_frame(kind: u8, format: u8, payload: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(6 + payload.len());
    b.push(kind);
    b.push(format);
    b.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    b.extend_from_slice(payload);
    b
}

/// Upper bound for a single payload, to not allocate garbage lengths.
const MAX_PAYLOAD: u32 = 16 << 20;

/// Read one client request. `Ok(None)` on clean EOF.
pub fn read_request(r: &mut impl Read) -> io::Result<Option<(u8, u8, Vec<u8>)>> {
    let mut head = [0u8; 6];
    match r.read_exact(&mut head[..1]) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    r.read_exact(&mut head[1..])?;
    let len = u32::from_be_bytes([head[2], head[3], head[4], head[5]]);
    if len > MAX_PAYLOAD {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "payload too large",
        ));
    }
    let mut payload = vec![0u8; len as usize];
    r.read_exact(&mut payload)?;
    Ok(Some((head[0], head[1], payload)))
}

/// Read one server response. `Ok(None)` on clean EOF.
pub fn read_response(r: &mut impl Read) -> io::Result<Option<(u8, Vec<u8>)>> {
    let mut head = [0u8; 5];
    match r.read_exact(&mut head[..1]) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    r.read_exact(&mut head[1..])?;
    let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]);
    if len > MAX_PAYLOAD {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "payload too large",
        ));
    }
    let mut payload = vec![0u8; len as usize];
    r.read_exact(&mut payload)?;
    Ok(Some((head[0], payload)))
}

pub fn write_all(w: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    w.write_all(bytes)?;
    w.flush()
}
