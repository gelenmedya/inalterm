//! URLs and file paths in the output, found under the mouse when ctrl is held.

use std::ops::Range;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Candidate {
    Url(String),
    /// A path as written; [`resolve_path`] checks it against the file system.
    Path(String),
}

const SCHEMES: [&str; 6] = ["https://", "http://", "file://", "ftp://", "mailto:", "ssh://"];

fn is_delimiter(c: char) -> bool {
    c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '<' | '>' | '|' | '│' | '{' | '}' | '\0')
}

/// The link around character `at` of a line, with the range of characters it covers.
pub fn find(line: &[char], at: usize) -> Option<(Candidate, Range<usize>)> {
    if at >= line.len() || is_delimiter(line[at]) {
        return None;
    }
    let mut start = at;
    while start > 0 && !is_delimiter(line[start - 1]) {
        start -= 1;
    }
    let mut end = at + 1;
    while end < line.len() && !is_delimiter(line[end]) {
        end += 1;
    }
    let token: String = line[start..end].iter().collect();

    // a URL may sit inside the token: "(see https://x.y/z)."
    for scheme in SCHEMES {
        if let Some(pos) = token.find(scheme) {
            let s = start + token[..pos].chars().count();
            let url = trim_trailing(&token[pos..]);
            let e = s + url.chars().count();
            if at < s || at >= e || url.len() <= scheme.len() {
                continue;
            }
            return Some((Candidate::Url(url.to_string()), s..e));
        }
    }
    // a bare www. address
    if let Some(pos) = token.find("www.") {
        let s = start + token[..pos].chars().count();
        let url = trim_trailing(&token[pos..]);
        let e = s + url.chars().count();
        if at >= s && at < e && url.len() > 6 {
            return Some((Candidate::Url(format!("https://{url}")), s..e));
        }
    }

    // a path: strip brackets around it and a compiler's line:column after it
    let lead = token.chars().take_while(|c| matches!(c, '(' | '[' | ',' | ';')).count();
    let body: String = token.chars().skip(lead).collect();
    let body = trim_trailing(&body);
    let body = strip_location(body);
    if body.is_empty() || !looks_like_path(body) {
        return None;
    }
    let s = start + lead;
    let e = s + body.chars().count();
    (at >= s && at < e).then(|| (Candidate::Path(body.to_string()), s..e))
}

/// Punctuation a sentence puts after a link, and a closing bracket that has no opening one in the link.
fn trim_trailing(s: &str) -> &str {
    let mut s = s;
    loop {
        let Some(last) = s.chars().last() else { return s };
        let drop = match last {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"' => true,
            ')' => s.matches('(').count() < s.matches(')').count(),
            ']' => s.matches('[').count() < s.matches(']').count(),
            _ => false,
        };
        if !drop {
            return s;
        }
        s = &s[..s.len() - last.len_utf8()];
    }
}

/// `src/main.rs:12:5` and `file.cs(12,5)` without the location.
fn strip_location(s: &str) -> &str {
    let mut s = s;
    if let Some(open) = s.rfind('(')
        && s.ends_with(')')
        && s[open + 1..s.len() - 1].chars().all(|c| c.is_ascii_digit() || c == ',')
    {
        s = &s[..open];
    }
    // up to two ":number" at the end (a drive's "C:" is never followed by digits only)
    for _ in 0..2 {
        if let Some(colon) = s.rfind(':') {
            let tail = &s[colon + 1..];
            if !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) {
                s = &s[..colon];
            }
        }
    }
    s
}

fn looks_like_path(s: &str) -> bool {
    let b = s.as_bytes();
    let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/');
    drive
        || s.starts_with("\\\\")
        || s.starts_with("~/")
        || s.starts_with("./")
        || s.starts_with(".\\")
        || s.starts_with("../")
        || s.starts_with("..\\")
        || s.contains('/')
        || s.contains('\\')
        // a bare file name with an extension ("Cargo.toml"); checked against the folder before it is shown
        || (s.contains('.') && !s.starts_with('.') && !s.ends_with('.') && s.chars().any(|c| c.is_alphabetic()))
}

/// The file or folder a path candidate names, if it exists: relative paths are taken from `cwd`.
pub fn resolve_path(text: &str, cwd: Option<&Path>) -> Option<PathBuf> {
    if let Some((distro, dir)) = cwd.and_then(tyrus_ui::wsl::split) {
        return in_wsl(text, &distro, &dir).filter(|p| p.exists());
    }
    let expanded = if let Some(rest) = text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\")) {
        let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
        PathBuf::from(home).join(rest)
    } else {
        PathBuf::from(text)
    };
    let full = if expanded.is_absolute() { expanded } else { cwd?.join(expanded) };
    // a network path is not looked up: an unreachable server would hold the UI for seconds
    let s = full.as_os_str().to_string_lossy();
    if s.starts_with("\\\\") || s.starts_with("//") {
        return (full.components().count() > 2).then_some(full);
    }
    full.exists().then_some(full)
}

/// A path printed by a program inside WSL, as Windows opens it. `dir`: the Linux folder the program is in.
fn in_wsl(text: &str, distro: &str, dir: &str) -> Option<PathBuf> {
    if let Some(rest) = text.strip_prefix("~/") {
        // the home folder is known only while the terminal is under it
        let user = dir.strip_prefix("/home/")?.split('/').next()?;
        return Some(tyrus_ui::wsl::windows_path(distro, &format!("/home/{user}/{rest}")));
    }
    if Path::new(text).is_absolute() && !text.starts_with('/') {
        return Some(PathBuf::from(text));
    }
    let full = if text.starts_with('/') { text.to_string() } else { format!("{}/{text}", dir.trim_end_matches('/')) };
    crate::osc::normalize(&full).filter(|_| full.starts_with("/mnt/")).or_else(|| Some(tyrus_ui::wsl::windows_path(distro, &full)))
}

#[cfg(test)]
mod tests {
    use super::{Candidate, find, in_wsl, resolve_path};

    fn at(line: &str, needle: &str) -> Option<(Candidate, String)> {
        let chars: Vec<char> = line.chars().collect();
        let i = line[..line.find(needle).unwrap()].chars().count();
        find(&chars, i).map(|(c, r)| (c, chars[r].iter().collect()))
    }

    #[test]
    fn urls_without_the_sentence_around_them() {
        let (c, text) = at("see (https://example.com/a_(b)) now.", "example").unwrap();
        assert_eq!(c, Candidate::Url("https://example.com/a_(b)".into()));
        assert_eq!(text, "https://example.com/a_(b)");
        let (c, _) = at("docs at https://x.io/p?q=1.", "x.io").unwrap();
        assert_eq!(c, Candidate::Url("https://x.io/p?q=1".into()));
        let (c, _) = at("go to www.rust-lang.org", "rust").unwrap();
        assert_eq!(c, Candidate::Url("https://www.rust-lang.org".into()));
    }

    #[test]
    fn paths_with_compiler_locations() {
        let (c, text) = at("  --> src\\main.rs:12:5", "main").unwrap();
        assert_eq!(c, Candidate::Path("src\\main.rs".into()));
        assert_eq!(text, "src\\main.rs");
        let (c, _) = at("error in C:\\x\\y.cs(10,4): bad", "y.cs").unwrap();
        assert_eq!(c, Candidate::Path("C:\\x\\y.cs".into()));
        let (c, _) = at("edit Cargo.toml please", "Cargo").unwrap();
        assert_eq!(c, Candidate::Path("Cargo.toml".into()));
    }

    #[cfg(windows)]
    #[test]
    fn linux_paths_open_from_windows() {
        let p = |text: &str| in_wsl(text, "Arch", "/home/me/src").unwrap().to_string_lossy().into_owned();
        assert_eq!(p("a/b.rs"), r"\\wsl.localhost\Arch\home\me\src\a\b.rs");
        assert_eq!(p("~/x"), r"\\wsl.localhost\Arch\home\me\x");
        assert_eq!(p("/etc/hosts"), r"\\wsl.localhost\Arch\etc\hosts");
        assert_eq!(p("/mnt/c/x"), r"C:\x");
        assert_eq!(p(r"C:\x"), r"C:\x");
    }

    #[test]
    fn plain_words_are_not_links() {
        assert_eq!(at("hello world", "world"), None);
        assert_eq!(at("a  b", " b").map(|x| x.0), None);
    }

    #[test]
    fn only_existing_paths_resolve() {
        let here = std::env::current_dir().unwrap();
        assert!(resolve_path("Cargo.toml", Some(&here)).is_some());
        assert!(resolve_path("no-such-file-here.txt", Some(&here)).is_none());
    }
}
