//! Wire protocol between batond instances. Frames are u32 big-endian length + postcard.

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// v2: motion and scroll may arrive as QUIC datagrams (sent only to peers that say v2 or later).
/// v3: motion carries the sender's capture time (`MotionAt`), so the receiver can accelerate by
/// real speed whatever the network does.
pub const PROTOCOL_VERSION: u32 = 3;
pub const DATAGRAM_INPUT_SINCE: u32 = 2;
pub const TIMED_MOTION_SINCE: u32 = 3;
pub const ALPN: &[u8] = b"baton/1";
pub const DEFAULT_PORT: u16 = 24801;
pub const MAX_CONTROL_FRAME: usize = 1 << 20;

/// First byte of every unidirectional stream.
pub const STREAM_INPUT: u8 = 1;
pub const STREAM_CLIPBOARD: u8 = 2;

/// Microseconds on a process-wide monotonic clock, wrapping every ~71 minutes; only differences
/// between consecutive stamps matter.
pub fn capture_clock_us() -> u32 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_micros() as u32
}

impl Input {
    /// Motion and scroll may be dropped or reordered without harm: they travel as datagrams so a
    /// lost packet never stalls the keys behind it. Keys and buttons stay on the ordered stream.
    pub fn is_lossy(&self) -> bool {
        matches!(self, Input::Motion { .. } | Input::MotionAt { .. } | Input::Scroll { .. })
    }
}

/// Merge runs of consecutive motion (and of scroll) that are already queued, keeping order
/// against everything else. It never waits for more input, so it adds no latency.
pub fn coalesce(events: impl IntoIterator<Item = Input>) -> Vec<Input> {
    let mut out: Vec<Input> = Vec::new();
    for ev in events {
        match (out.last_mut(), &ev) {
            (Some(Input::Motion { dx, dy }), Input::Motion { dx: x, dy: y }) => {
                *dx = dx.saturating_add(*x);
                *dy = dy.saturating_add(*y);
            }
            // Keep the latest stamp: the receiver then sees the summed motion over the real span.
            (Some(Input::MotionAt { dx, dy, t_us }), Input::MotionAt { dx: x, dy: y, t_us: t }) => {
                *dx = dx.saturating_add(*x);
                *dy = dy.saturating_add(*y);
                *t_us = *t;
            }
            (Some(Input::Scroll { v, h }), Input::Scroll { v: a, h: b }) => {
                *v = v.saturating_add(*a);
                *h = h.saturating_add(*b);
            }
            _ => out.push(ev),
        }
    }
    out
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Caps {
    pub capture: bool,
    pub inject: bool,
    pub clipboard: bool,
    pub ddc: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DisplayInput {
    pub display: String,
    pub input: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum Control {
    Hello {
        version: u32,
        name: String,
        os: String,
        caps: Caps,
        /// This machine's input code on each shared display.
        inputs: Vec<DisplayInput>,
        /// Our current view of who is active, so late joiners converge.
        active: String,
        seq: u64,
    },
    /// `machine` is now in front (monitor + input). Highest seq wins; ties broken by name.
    Active { machine: String, previous: String, seq: u64, origin: String },
    /// Ask the receiver to start a switch (e.g. tray click on a machine without input devices).
    SwitchRequest { machine: Option<String> },
    /// Sender will stream input to the receiver from now on.
    Enter,
    /// Sender stops streaming input; receiver must release everything it holds.
    Leave,
    /// Ask the receiver to switch a display (fallback when the sender's DDC failed).
    DdcRequest { display: String, input: u16 },
    /// Pairing: the user confirmed the short code on the sender's side.
    PairAccept { name: String },
    PairReject,
    Notice { text: String },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum KeyState {
    Up,
    Down,
    Repeat,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub enum Input {
    /// evdev key code.
    Key { code: u16, state: KeyState },
    /// evdev button code (BTN_LEFT = 0x110 ...).
    Button { code: u16, down: bool },
    /// Raw relative motion in device units.
    Motion { dx: i32, dy: i32 },
    /// Scroll in 1/120 notch units (hi-res wheel), positive = up / right.
    Scroll { v: i32, h: i32 },
    ReleaseAll,
    /// Motion stamped with the sender's capture clock in µs (wrapping). Appended last so the
    /// earlier variants keep their wire encoding; sent only to peers on v3 or later.
    MotionAt { dx: i32, dy: i32, t_us: u32 },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClipFormat {
    pub mime: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FileEntry {
    /// Relative path, '/' separated.
    pub path: String,
    pub dir: bool,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClipPayload {
    pub id: u64,
    pub origin: String,
    pub hash: u64,
    pub formats: Vec<ClipFormat>,
}

pub async fn write_frame<W: AsyncWrite + Unpin, T: Serialize>(w: &mut W, msg: &T) -> anyhow::Result<()> {
    let buf = postcard::to_stdvec(msg)?;
    let mut out = Vec::with_capacity(buf.len() + 4);
    out.extend_from_slice(&(buf.len() as u32).to_be_bytes());
    out.extend_from_slice(&buf);
    w.write_all(&out).await?;
    Ok(())
}

pub async fn read_frame<R: AsyncRead + Unpin, T: DeserializeOwned>(r: &mut R, max: usize) -> anyhow::Result<T> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len).await?;
    let len = u32::from_be_bytes(len) as usize;
    if len > max {
        anyhow::bail!("frame too large: {len} > {max}");
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).await?;
    Ok(postcard::from_bytes(&buf)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesce_timed_motion_keeps_latest_stamp() {
        let out = coalesce([
            Input::MotionAt { dx: 2, dy: 0, t_us: 1_000 },
            Input::MotionAt { dx: 3, dy: 1, t_us: 2_000 },
        ]);
        assert_eq!(out, vec![Input::MotionAt { dx: 5, dy: 1, t_us: 2_000 }]);
    }

    #[test]
    fn coalesce_merges_only_adjacent_runs() {
        let k = Input::Key { code: 30, state: KeyState::Down };
        let out = coalesce([
            Input::Motion { dx: 1, dy: 2 },
            Input::Motion { dx: 3, dy: -1 },
            k,
            Input::Motion { dx: 5, dy: 0 },
            Input::Scroll { v: 120, h: 0 },
            Input::Scroll { v: 120, h: 0 },
        ]);
        assert_eq!(out, vec![Input::Motion { dx: 4, dy: 1 }, k, Input::Motion { dx: 5, dy: 0 }, Input::Scroll { v: 240, h: 0 }]);
    }

    #[tokio::test]
    async fn frames_round_trip() {
        let msgs = vec![
            Control::Hello {
                version: 1,
                name: "pc".into(),
                os: "linux".into(),
                caps: Caps { capture: true, inject: true, clipboard: true, ddc: true },
                inputs: vec![DisplayInput { display: "main".into(), input: 0x11 }],
                active: "pc".into(),
                seq: 3,
            },
            Control::Active { machine: "mac".into(), previous: "pc".into(), seq: 4, origin: "pc".into() },
            Control::Leave,
        ];
        let mut buf = Vec::new();
        for m in &msgs {
            write_frame(&mut buf, m).await.unwrap();
        }
        let mut r = &buf[..];
        for m in &msgs {
            let got: Control = read_frame(&mut r, MAX_CONTROL_FRAME).await.unwrap();
            assert_eq!(&got, m);
        }
    }

    #[tokio::test]
    async fn rejects_oversized() {
        let mut buf = Vec::new();
        write_frame(&mut buf, &vec![0u8; 100]).await.unwrap();
        let mut r = &buf[..];
        assert!(read_frame::<_, Vec<u8>>(&mut r, 10).await.is_err());
    }
}
