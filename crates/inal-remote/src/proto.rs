//! The wire protocol: ALPN, control and terminal messages, and length-prefixed postcard framing.
//!
//! Every message is a `u32` little-endian length followed by that many bytes of postcard. Frames over 16 MiB are
//! refused. The pure helpers (`encode`, `decode_frames`) are what the tests use; `write_msg` and `read_msg` put the
//! same frames on iroh streams.

use anyhow::{Context, Result, bail};
use iroh::endpoint::{ReadExactError, RecvStream, SendStream};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// The ALPN of every inalterm remote connection.
pub const ALPN: &[u8] = b"inalterm/remote/1";

/// Largest frame accepted, in bytes.
pub const MAX_FRAME: usize = 16 * 1024 * 1024;

/// What kind of device is on the other end.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceKind {
    Phone,
    Computer,
}

/// Messages on the control stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Control {
    Hello { version: u32, name: String, kind: DeviceKind },
    PairStart { secret: [u8; 32] },
    /// The six digits the other side computed, to compare.
    PairCode { code: String },
    PairResult { ok: bool },
    AuthChallenge { salt: [u8; 16], nonce: [u8; 32], token_ok: bool },
    AuthPin { proof: [u8; 32], remember: bool },
    AuthToken { token: [u8; 32] },
    AuthResult { ok: bool, token: Option<[u8; 32]>, locked_secs: u32 },
    Terminals(Vec<TerminalInfo>),
    NewTab,
    Bye,
}

/// One terminal (a pane) of the sharing computer, as listed to a device.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalInfo {
    pub session: String,
    pub title: String,
    pub tab_name: Option<String>,
    pub shell: String,
    pub window: u64,
    pub tab: u64,
    pub pane: u64,
    pub status: String,
    pub cols: u16,
    pub rows: u16,
}

/// Messages on the stream of one viewed terminal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TermMsg {
    Open { session: String, cols: u16, rows: u16 },
    Replay(Vec<u8>),
    Output(Vec<u8>),
    Input(Vec<u8>),
    Resize { cols: u16, rows: u16 },
    Size { cols: u16, rows: u16 },
    Exit(Option<u32>),
}

/// One frame: length prefix and postcard bytes.
pub fn encode<T: Serialize>(msg: &T) -> Vec<u8> {
    let body = postcard::to_allocvec(msg).expect("postcard serialization of a protocol message");
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    out
}

/// Takes every complete frame off the front of `buf`; a partial frame stays for the next call.
pub fn decode_frames<T: DeserializeOwned>(buf: &mut Vec<u8>) -> Result<Vec<T>> {
    let mut out = Vec::new();
    let mut at = 0;
    while buf.len() - at >= 4 {
        let len = u32::from_le_bytes(buf[at..at + 4].try_into().unwrap()) as usize;
        if len > MAX_FRAME {
            bail!("frame of {len} bytes is over the {MAX_FRAME} limit");
        }
        if buf.len() - at - 4 < len {
            break;
        }
        let body = &buf[at + 4..at + 4 + len];
        out.push(postcard::from_bytes(body).context("bad frame")?);
        at += 4 + len;
    }
    buf.drain(..at);
    Ok(out)
}

/// Writes one message to a stream.
pub async fn write_msg<T: Serialize>(w: &mut SendStream, msg: &T) -> Result<()> {
    w.write_all(&encode(msg)).await?;
    Ok(())
}

/// Reads one message; `None` when the stream ended cleanly before a new frame.
pub async fn read_msg<T: DeserializeOwned>(r: &mut RecvStream) -> Result<Option<T>> {
    let mut head = [0u8; 4];
    match r.read_exact(&mut head).await {
        Ok(()) => {}
        Err(ReadExactError::FinishedEarly(0)) => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    let len = u32::from_le_bytes(head) as usize;
    if len > MAX_FRAME {
        bail!("frame of {len} bytes is over the {MAX_FRAME} limit");
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body).await.context("stream ended inside a frame")?;
    Ok(Some(postcard::from_bytes(&body).context("bad frame")?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_controls() -> Vec<Control> {
        vec![
            Control::Hello { version: 1, name: "Pixel".into(), kind: DeviceKind::Phone },
            Control::Hello { version: 1, name: "Mac".into(), kind: DeviceKind::Computer },
            Control::PairStart { secret: [7; 32] },
            Control::PairCode { code: "012345".into() },
            Control::PairResult { ok: true },
            Control::AuthChallenge { salt: [1; 16], nonce: [2; 32], token_ok: false },
            Control::AuthPin { proof: [3; 32], remember: true },
            Control::AuthToken { token: [4; 32] },
            Control::AuthResult { ok: true, token: Some([5; 32]), locked_secs: 0 },
            Control::AuthResult { ok: false, token: None, locked_secs: 60 },
            Control::Terminals(vec![TerminalInfo {
                session: "s1".into(),
                title: "claude".into(),
                tab_name: Some("work".into()),
                shell: "pwsh".into(),
                window: 1,
                tab: 2,
                pane: 3,
                status: "working".into(),
                cols: 100,
                rows: 30,
            }]),
            Control::NewTab,
            Control::Bye,
        ]
    }

    #[test]
    fn round_trip_every_control() {
        let mut buf = Vec::new();
        let all = sample_controls();
        for c in &all {
            buf.extend(encode(c));
        }
        let got: Vec<Control> = decode_frames(&mut buf).unwrap();
        assert_eq!(got, all);
        assert!(buf.is_empty());
    }

    #[test]
    fn round_trip_term_output_with_bytes_0_to_255() {
        let bytes: Vec<u8> = (0..=255).collect();
        let msgs = vec![
            TermMsg::Open { session: "s".into(), cols: 80, rows: 24 },
            TermMsg::Replay(bytes.clone()),
            TermMsg::Output(bytes.clone()),
            TermMsg::Input(bytes),
            TermMsg::Resize { cols: 1, rows: 2 },
            TermMsg::Size { cols: 3, rows: 4 },
            TermMsg::Exit(Some(1)),
            TermMsg::Exit(None),
        ];
        let mut buf: Vec<u8> = msgs.iter().flat_map(encode).collect();
        let got: Vec<TermMsg> = decode_frames(&mut buf).unwrap();
        assert_eq!(got, msgs);
    }

    #[test]
    fn partial_frames_wait_for_more() {
        let frame = encode(&Control::NewTab);
        let mut buf = frame[..frame.len() - 1].to_vec();
        assert!(decode_frames::<Control>(&mut buf).unwrap().is_empty());
        assert_eq!(buf.len(), frame.len() - 1, "partial bytes stay in the buffer");
        buf.push(*frame.last().unwrap());
        assert_eq!(decode_frames::<Control>(&mut buf).unwrap(), vec![Control::NewTab]);
        // a header split in the middle waits too
        let mut buf = vec![1u8, 0];
        assert!(decode_frames::<Control>(&mut buf).unwrap().is_empty());
    }

    #[test]
    fn oversized_frame_is_an_error() {
        let mut buf = (MAX_FRAME as u32 + 1).to_le_bytes().to_vec();
        assert!(decode_frames::<Control>(&mut buf).is_err());
    }
}
