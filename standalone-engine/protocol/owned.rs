//! Fucha owned service wire format. Only inherited process pipes, no discovery/auth toggles.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{self, BufRead, Read, Write};

// Do not handshake with the earlier volatile-profile development companion.
pub const VERSION: u32 = 2;
pub const REQUEST_LIMIT: usize = 8192;
pub const REPLY_LIMIT: usize = 4 << 20;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub version: u32,
    pub command: Command,
}
#[derive(Serialize, Deserialize)]
#[serde(
    tag = "op",
    content = "args",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Command {
    Hello,
    Snapshot,
    Add(Add),
    Act(Act),
    Queue(Queue),
    Exit,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Add {
    pub url: String,
    pub name: Option<String>,
    pub category: Option<String>,
    pub later: bool,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Act {
    pub verb: String,
    pub ids: Vec<u64>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Queue {
    pub name: String,
    pub start: bool,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reply {
    pub version: u32,
    pub body: Value,
}
pub fn read<T: serde::de::DeserializeOwned>(
    src: &mut impl BufRead,
    cap: usize,
) -> io::Result<Option<T>> {
    let mut bytes = Vec::new();
    src.take((cap + 1) as u64).read_until(b'\n', &mut bytes)?;
    if bytes.is_empty() {
        return Ok(None);
    }
    if bytes.len() > cap || bytes.last() != Some(&b'\n') {
        return Err(io::ErrorKind::InvalidData.into());
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(io::Error::other)
}
pub fn write<T: Serialize>(dest: &mut impl Write, frame: &T, cap: usize) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(frame).map_err(io::Error::other)?;
    if bytes.len() >= cap {
        return Err(io::ErrorKind::InvalidData.into());
    }
    bytes.push(b'\n');
    dest.write_all(&bytes)?;
    dest.flush()
}
