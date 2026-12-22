//! Pairing links (`inalterm://pair/<base32>`) and their QR codes.

use anyhow::{Context, Result, bail};
use data_encoding::BASE32_NOPAD;
use iroh::EndpointAddr;
use qrcode::{Color, EcLevel, QrCode};
use serde::{Deserialize, Serialize};

const PREFIX: &str = "inalterm://pair/";

/// What a device needs to start pairing: where the computer is, a one-time secret, its name and when the link ends.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairLink {
    pub server: EndpointAddr,
    pub secret: [u8; 32],
    pub name: String,
    /// Seconds since the Unix epoch.
    pub expires: u64,
}

/// `inalterm://pair/` and the base32 (no padding) of the postcard bytes. The QR code carries the same string.
pub fn encode_link(l: &PairLink) -> String {
    let bytes = postcard::to_allocvec(l).expect("postcard serialization of a pairing link");
    format!("{PREFIX}{}", BASE32_NOPAD.encode(&bytes))
}

/// Reads a link; surrounding whitespace, line breaks inside it and letter case do not matter.
pub fn decode_link(s: &str) -> Result<PairLink> {
    let s: String = s.split_whitespace().collect();
    let Some(head) = s.get(..PREFIX.len()).filter(|h| h.eq_ignore_ascii_case(PREFIX)) else {
        bail!("not an inalterm pairing link");
    };
    let payload = s[head.len()..].to_ascii_uppercase();
    if payload.is_empty() {
        bail!("the pairing link is empty");
    }
    let bytes = BASE32_NOPAD.decode(payload.as_bytes()).context("the pairing link is damaged")?;
    postcard::from_bytes(&bytes).context("the pairing link is damaged")
}

/// The text as a QR code (error correction M) in SVG: black modules, a 2-module margin.
pub fn qr_svg(text: &str) -> String {
    const MARGIN: usize = 2;
    let code = QrCode::with_error_correction_level(text.as_bytes(), EcLevel::M).expect("a pairing link fits a QR code");
    let width = code.width();
    let size = width + 2 * MARGIN;
    let mut path = String::new();
    for (i, c) in code.to_colors().into_iter().enumerate() {
        if c == Color::Dark {
            let (x, y) = (i % width + MARGIN, i / width + MARGIN);
            path.push_str(&format!("M{x} {y}h1v1h-1z"));
        }
    }
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {size} {size}\" shape-rendering=\"crispEdges\">\
         <rect width=\"{size}\" height=\"{size}\" fill=\"#fff\"/><path d=\"{path}\" fill=\"#000\"/></svg>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::{EndpointAddr, SecretKey};

    fn link() -> PairLink {
        let id = SecretKey::from_bytes(&[5; 32]).public();
        PairLink {
            server: EndpointAddr::new(id).with_ip_addr("192.168.1.20:4433".parse().unwrap()),
            secret: [0xAB; 32],
            name: "Masaüstü PC".into(),
            expires: 1_800_000_000,
        }
    }

    #[test]
    fn link_round_trip() {
        let l = link();
        let s = encode_link(&l);
        assert!(s.starts_with("inalterm://pair/"));
        assert!(!s.contains('='), "no padding");
        assert_eq!(decode_link(&s).unwrap(), l);
    }

    #[test]
    fn link_rejects_other_schemes() {
        let s = encode_link(&link());
        let other = s.replacen("inalterm://pair/", "https://example.com/", 1);
        assert!(decode_link(&other).is_err());
        assert!(decode_link("inalterm://other/AAAA").is_err());
        assert!(decode_link("inalterm://pair/").is_err());
        assert!(decode_link("inalterm://pair/!!!!").is_err());
        assert!(decode_link("").is_err());
    }

    #[test]
    fn link_tolerates_case_and_spaces() {
        let l = link();
        let s = encode_link(&l);
        assert_eq!(decode_link(&format!("  \n{s}\t ")).unwrap(), l);
        assert_eq!(decode_link(&s.to_lowercase()).unwrap(), l);
        let (head, tail) = s.split_at(s.len() / 2);
        assert_eq!(decode_link(&format!("{head}\n{tail}")).unwrap(), l, "a link wrapped by a chat app");
    }

    #[test]
    fn qr_svg_is_svg() {
        let svg = qr_svg(&encode_link(&link()));
        assert!(svg.starts_with("<svg"));
        assert!(svg.trim_end().ends_with("</svg>"));
        assert!(svg.contains("#000"));
    }
}
