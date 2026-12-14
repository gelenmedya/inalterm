//! Text files as the editor holds them: what is in the bytes, and the bytes to write back.

use std::path::Path;

use gpui_kit::SharedString;

/// What the editor does not see and the file keeps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Form {
    /// Starts with the UTF-8 mark.
    pub bom: bool,
    /// Lines end in CR LF (most of them, where a file mixes both).
    pub crlf: bool,
}

const BOM: &str = "\u{FEFF}";

/// The text of a UTF-8 file, its lines ending in LF. `None` for anything else.
pub fn decode(bytes: &[u8]) -> Option<(String, Form)> {
    let text = std::str::from_utf8(bytes).ok()?;
    if text.contains('\0') {
        return None;
    }
    let (text, bom) = text.strip_prefix(BOM).map_or((text, false), |t| (t, true));
    let pairs = text.matches("\r\n").count();
    let crlf = pairs * 2 > text.matches('\n').count();
    Some((text.replace("\r\n", "\n"), Form { bom, crlf }))
}

pub fn encode(text: &str, form: Form) -> Vec<u8> {
    let mut out = String::with_capacity(text.len() + 3);
    if form.bom {
        out.push_str(BOM);
    }
    if form.crlf {
        // pasted text can bring its own
        out.push_str(&text.replace("\r\n", "\n").replace('\n', "\r\n"));
    } else {
        out.push_str(text);
    }
    out.into_bytes()
}

pub fn is_markdown(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| ["md", "markdown", "mdown", "mkd"].iter().any(|m| e.eq_ignore_ascii_case(m)))
}

/// What the highlighter looks a language up by: the extension, or the whole name ("Makefile").
pub fn language(path: &Path) -> SharedString {
    let name = path.extension().or_else(|| path.file_name()).map(|n| n.to_string_lossy().into_owned());
    name.unwrap_or_default().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_keeps_its_form() {
        for bytes in ["a\nb\n", "a\r\nb\r\n", "\u{FEFF}a\r\nş\r\n", "", "no end"] {
            let (text, form) = decode(bytes.as_bytes()).unwrap();
            assert!(!text.contains('\r') && !text.starts_with('\u{FEFF}'));
            assert_eq!(encode(&text, form), bytes.as_bytes());
        }
        // the ending most lines have
        assert!(!decode(b"a\nb\nc\r\n").unwrap().1.crlf);
        assert!(decode(b"a\r\nb\r\nc\n").unwrap().1.crlf);
        assert_eq!(encode("a\r\nb\n", Form { bom: false, crlf: true }), b"a\r\nb\r\n");
    }

    #[test]
    fn other_encodings_are_not_text_here() {
        assert!(decode(b"\xFF\xFEa\0").is_none());
        assert!(decode(b"caf\xE9").is_none());
        assert!(decode(b"a\0b").is_none());
    }

    #[test]
    fn kinds_by_name() {
        assert!(is_markdown(Path::new("a/README.MD")));
        assert!(!is_markdown(Path::new("md")));
        assert_eq!(language(Path::new("a/main.rs")), "rs");
        assert_eq!(language(Path::new("a/Makefile")), "Makefile");
    }
}
