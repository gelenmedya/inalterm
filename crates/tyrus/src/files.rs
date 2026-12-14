//! What a file is, to choose where it opens.

use std::io::Read as _;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Folder,
    /// The preview panel shows it.
    Preview,
    /// An editor can open it.
    Text,
    /// For the program Windows has for it.
    Other,
}

/// Reads the start of the file: called on a background thread.
pub fn kind(path: &Path) -> Kind {
    if path.is_dir() {
        return Kind::Folder;
    }
    if tyrus_preview::can_show(path) {
        return Kind::Preview;
    }
    let mut start = Vec::new();
    let read = std::fs::File::open(path).and_then(|f| f.take(8192).read_to_end(&mut start));
    if read.is_ok() && is_text(&start) { Kind::Text } else { Kind::Other }
}

/// Text holds no zero byte, unless it is UTF-16 and says so.
fn is_text(start: &[u8]) -> bool {
    // a PDF can start without one
    if start.starts_with(b"%PDF-") {
        return false;
    }
    !start.contains(&0) || start.starts_with(&[0xFF, 0xFE]) || start.starts_with(&[0xFE, 0xFF])
}

#[cfg(test)]
mod tests {
    use super::is_text;

    #[test]
    fn programs_are_not_text() {
        assert!(is_text(b""));
        assert!(is_text("ğüşiöç\n".as_bytes()));
        assert!(is_text(b"\xFF\xFEa\0"));
        assert!(!is_text(b"MZ\x90\0\x03\0"));
        assert!(!is_text(b"%PDF-1.7\n"));
    }
}
