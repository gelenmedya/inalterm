//! Where a link or a picture in a Markdown file leads.

use std::path::{Component, Path, PathBuf};

use tyrus_ui::wsl;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// For the browser or the mail program.
    Web(String),
    File(PathBuf),
    /// A heading of this file, by the name GitHub gives it.
    Heading(String),
    /// A note of the vault by name, and a tag: only on cards.
    Note(String),
    Tag(String),
}

/// `file`: the Markdown file the link is in. `None` for what is not followed: a file can come from anywhere, and a link
/// of another kind could start a program, or sign in to a server (`\\server\share`).
pub fn resolve(link: &str, file: &Path) -> Option<Target> {
    let link = link.trim();
    if let Some(heading) = link.strip_prefix('#') {
        return (!heading.is_empty()).then(|| Target::Heading(unescape(heading).to_lowercase()));
    }
    let scheme = link.split_once(':').map(|(s, _)| s).filter(|s| s.len() > 1 && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)));
    if let Some(scheme) = scheme {
        let known = ["http", "https", "mailto"].iter().any(|k| scheme.eq_ignore_ascii_case(k));
        return known.then(|| Target::Web(link.to_string()));
    }
    let path = unescape(link.split(['#', '?']).next().unwrap_or(link)).replace('\\', "/");
    if path.is_empty() || path.starts_with("//") {
        return None;
    }
    let target = match (path.strip_prefix('/'), wsl::split(file)) {
        // from the root of the Linux the file is in
        (Some(_), Some((distro, _))) => wsl::windows_path(&distro, &path),
        (Some(_), None) if cfg!(windows) => return None,
        _ => file.parent()?.join(if cfg!(windows) { path.replace('/', "\\") } else { path }),
    };
    Some(Target::File(tidy(&target)))
}

/// Without `.` and `..`, so the same file always has the same path.
fn tidy(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

/// `a%20b` is `a b`.
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let hex = |i: usize| b.get(i).and_then(|c| (*c as char).to_digit(16)).map(|d| d as u8);
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match (b[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(hi), Some(lo)) => {
                out.push(hi * 16 + lo);
                i += 3;
            }
            (c, ..) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn at(link: &str, file: &str) -> Option<Target> {
        resolve(link, Path::new(file))
    }

    fn file(path: &str) -> Option<Target> {
        Some(Target::File(PathBuf::from(path)))
    }

    #[test]
    fn files_next_to_the_note() {
        let note = r"C:\a\docs\n.md";
        assert_eq!(at("img/x%20y.png", note), file(r"C:\a\docs\img\x y.png"));
        assert_eq!(at("./../README.md#top", note), file(r"C:\a\README.md"));
        assert_eq!(at(r"C:\b\c.md", note), file(r"C:\b\c.md"));
        let linux = r"\\wsl.localhost\Arch\home\me\n.md";
        assert_eq!(at("../x.md", linux), file(r"\\wsl.localhost\Arch\home\x.md"));
        assert_eq!(at("/etc/hosts", linux), file(r"\\wsl.localhost\Arch\etc\hosts"));
        // never out of the distribution
        assert_eq!(at("../../../../../x.md", linux), file(r"\\wsl.localhost\Arch\x.md"));
    }

    #[test]
    fn only_safe_links_leave_the_panel() {
        let note = r"C:\a\n.md";
        assert_eq!(at("https://x.dev/a?b#c", note), Some(Target::Web("https://x.dev/a?b#c".into())));
        assert_eq!(at("mailto:a@example.com", note), Some(Target::Web("mailto:a@example.com".into())));
        assert_eq!(at("#K%C3%BC%C3%A7%C3%BCk-Ba%C5%9F", note), Some(Target::Heading("küçük-baş".into())));
        for bad in ["ms-msdt:/id", "file:///C:/Windows/notepad.exe", "javascript:alert(1)", r"\\server\share\x.md", "//server/share/x.md", "%5C%5Cserver/x", "/x", "", "#"] {
            assert_eq!(at(bad, note), None, "{bad}");
        }
    }
}
