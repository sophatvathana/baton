//! Local control socket: newline-delimited JSON between batond and the CLI / tray / settings UI.

use crate::clip::HistoryEntry;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    Status,
    /// `machine: None` switches to the next machine.
    Switch { machine: Option<String> },
    /// `on: None` toggles.
    Pause { on: Option<bool> },
    ClipboardPause { on: Option<bool> },
    ClipboardHistory,
    ClipboardRestore { id: u64 },
    ClipboardClear,
    /// Re-read config.toml.
    Reload,
    PairStart { address: Option<String> },
    PairRespond { fingerprint: String, accept: bool },
    PairCancel,
    Unpair { name: String },
    /// Switch only the monitor to a machine's input; keyboard and mouse stay where they are.
    MonitorOnly { machine: String },
    DdcGet { display: Option<String> },
    DdcSet { display: Option<String>, input: u16 },
    Brightness { value: u16 },
    /// Keep the connection open and stream events.
    Subscribe,
    Shutdown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    Ok,
    Error { message: String },
    Status(Status),
    History { entries: Vec<HistoryEntry> },
    Value { value: u16 },
    Event(Event),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Status(Status),
    PairPrompt(PairPrompt),
    PairDone { name: String, accepted: bool },
    Notice { text: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Status {
    pub name: String,
    pub os: String,
    pub version: String,
    pub fingerprint: String,
    pub active: String,
    pub paused: bool,
    pub clipboard_paused: bool,
    pub clipboard_enabled: bool,
    pub capture: bool,
    pub forwarding_to: Option<String>,
    pub receiving_from: Option<String>,
    pub machines: Vec<String>,
    pub peers: Vec<PeerStatus>,
    pub warnings: Vec<String>,
    pub pairing: bool,
    pub pending_pairs: Vec<PairPrompt>,
    pub hotkeys: Vec<(String, String)>,
    pub uptime_secs: u64,
    pub switches: u64,
    pub last_switch_ms: Option<f64>,
    pub config_path: String,
    pub log_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PeerStatus {
    pub name: String,
    pub fingerprint: String,
    pub connected: bool,
    pub os: Option<String>,
    pub address: Option<String>,
    pub rtt_ms: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PairPrompt {
    pub name: String,
    pub fingerprint: String,
    pub address: String,
    pub code: String,
}

impl Response {
    pub fn err(e: impl std::fmt::Display) -> Self {
        Response::Error { message: e.to_string() }
    }

    pub fn into_result(self) -> Result<Response> {
        match self {
            Response::Error { message } => bail!(message),
            r => Ok(r),
        }
    }
}

/// Blocking one-shot request (CLI, UI threads).
pub fn request(socket: &Path, req: &Request) -> Result<Response> {
    let mut stream = std::os::unix::net::UnixStream::connect(socket)
        .with_context(|| format!("cannot reach batond at {} (is it running?)", socket.display()))?;
    stream.set_read_timeout(Some(std::time::Duration::from_secs(15)))?;
    let mut line = serde_json::to_string(req)?;
    line.push('\n');
    stream.write_all(line.as_bytes())?;
    let mut reader = BufReader::new(stream);
    let mut out = String::new();
    reader.read_line(&mut out)?;
    if out.is_empty() {
        bail!("batond closed the connection");
    }
    serde_json::from_str::<Response>(&out)?.into_result()
}

/// Blocking subscription: calls `f` for each event until it returns false or the socket closes.
pub fn subscribe(socket: &Path, mut f: impl FnMut(Event) -> bool) -> Result<()> {
    let mut stream = std::os::unix::net::UnixStream::connect(socket)
        .with_context(|| format!("cannot reach batond at {}", socket.display()))?;
    let mut line = serde_json::to_string(&Request::Subscribe)?;
    line.push('\n');
    stream.write_all(line.as_bytes())?;
    let reader = BufReader::new(stream);
    for line in reader.lines() {
        let line = line?;
        if let Ok(Response::Event(ev)) = serde_json::from_str::<Response>(&line) {
            if !f(ev) {
                break;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_shape_is_stable() {
        let s = serde_json::to_string(&Request::Switch { machine: Some("mac".into()) }).unwrap();
        assert_eq!(s, r#"{"cmd":"switch","machine":"mac"}"#);
        let r: Request = serde_json::from_str(r#"{"cmd":"status"}"#).unwrap();
        assert_eq!(r, Request::Status);
        let ev = Response::Event(Event::Notice { text: "hi".into() });
        let back: Response = serde_json::from_str(&serde_json::to_string(&ev).unwrap()).unwrap();
        assert_eq!(back, ev);
    }
}
