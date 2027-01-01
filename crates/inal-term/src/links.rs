//! URLs and file paths in the output, found under the mouse when ctrl is held.

use std::ops::Range;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Candidate {
    Url(String),
    /// A path as written; [`resolve_path`] checks it against the file system.
    Path(String),
    /// A web address without its scheme (`example.com/a/b`): the file or folder of that name when there is one, else
    /// `https://` and the address.
    Web(String),
}

/// Endings a bare address with no path after it must have to be taken for one ("example.com" is a site, "Cargo.toml"
/// and "main.rs" are files). Country codes that are also common file extensions (rs, sh, py, md, ps, pl...) are left out.
const BARE_TLDS: [&str; 44] = [
    "com", "net", "org", "io", "dev", "app", "co", "ai", "me", "tv", "info", "biz", "xyz", "site", "online", "store",
    "shop", "tech", "cloud", "gg", "so", "to", "ly", "tr", "de", "uk", "us", "eu", "fr", "it", "es", "nl", "ru", "jp",
    "cn", "in", "br", "ca", "au", "ch", "se", "edu", "gov", "page",
];

/// `example.com/x`, `shop.example.com.tr`, `localhost:3000/x`: the host (with an optional port) and what follows.
/// `None` for anything that is no web address.
fn bare_address(s: &str) -> Option<&str> {
    if s.contains(['@', '\\']) || s.starts_with(['.', '/', '~', '-']) {
        return None;
    }
    let host_end = s.find('/').unwrap_or(s.len());
    let (host, port) = match s[..host_end].split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (&s[..host_end], None),
    };
    if port.is_some_and(|p| p.is_empty() || p.len() > 5 || !p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let has_more = host_end < s.len() || port.is_some();
    if host.eq_ignore_ascii_case("localhost") {
        return has_more.then_some(s);
    }
    let labels: Vec<&str> = host.split('.').collect();
    let label_ok = |l: &str| {
        !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-') && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    if labels.len() < 2 || !labels.iter().all(|l| label_ok(l)) {
        return None;
    }
    let tld = labels.last()?.to_ascii_lowercase();
    let tld_ok = (2..=24).contains(&tld.len()) && (tld.bytes().all(|b| b.is_ascii_alphabetic()) || tld.starts_with("xn--"));
    // with a path or a port any real ending will do; alone, only the common ones
    (tld_ok && (has_more || BARE_TLDS.contains(&tld.as_str()))).then_some(s)
}

const SCHEMES: [&str; 6] = ["https://", "http://", "file://", "ftp://", "mailto:", "ssh://"];

fn is_delimiter(c: char) -> bool {
    c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '<' | '>' | '|' | '│' | '{' | '}' | '\0')
}

/// Brackets and quotes of Chinese and Japanese text, and the curly ones of other languages.
const WIDE_PAIRS: [(char, char); 13] = [
    ('（', '）'), ('「', '」'), ('『', '』'), ('【', '】'), ('《', '》'), ('〈', '〉'), ('［', '］'), ('｛', '｝'), ('〔', '〕'),
    ('｢', '｣'), ('“', '”'), ('‘', '’'), ('„', '“'),
];

/// Punctuation that is never part of a web address: Chinese and Japanese text has no space between an address and it
/// ("（https://example.com/a）。").
fn ends_address(c: char) -> bool {
    matches!(c, '。' | '｡' | '、' | '､' | '，' | '．' | '：' | '；' | '！' | '？' | '～' | '…')
        || WIDE_PAIRS.iter().any(|(open, close)| c == *open || c == *close)
}

/// The characters around `at` up to the nearest `stop` on each side.
fn word_at(line: &[char], at: usize, stop: impl Fn(char) -> bool) -> Option<Range<usize>> {
    if at >= line.len() || stop(line[at]) {
        return None;
    }
    let start = line[..at].iter().rposition(|c| stop(*c)).map_or(0, |i| i + 1);
    let end = line[at..].iter().position(|c| stop(*c)).map_or(line.len(), |i| at + i);
    Some(start..end)
}

/// The link around character `at` of a line, with the range of characters it covers.
pub fn find(line: &[char], at: usize) -> Option<(Candidate, Range<usize>)> {
    if let Some(word) = word_at(line, at, |c| is_delimiter(c) || ends_address(c))
        && let Some(found) = find_url(line, at, word)
    {
        return Some(found);
    }
    let Range { start, end } = word_at(line, at, is_delimiter)?;
    let token: String = line[start..end].iter().collect();

    // a path: strip brackets around it and a compiler's line:column after it
    let lead = token.chars().take_while(|c| matches!(c, '(' | '[' | ',' | ';') || WIDE_PAIRS.iter().any(|(open, _)| c == open)).count();
    let body: String = token.chars().skip(lead).collect();
    let body = trim_trailing(&body);
    // a web address written without its scheme (a file of that name still wins, see `Candidate::Web`)
    if let Some(addr) = bare_address(trim_trailing(body.split(ends_address).next().unwrap_or(body))) {
        let s = start + lead;
        let e = s + addr.chars().count();
        return (at >= s && at < e).then(|| (Candidate::Web(addr.to_string()), s..e));
    }
    let body = strip_location(body);
    if body.is_empty() || body.contains("://") || !looks_like_path(body) {
        return None;
    }
    let s = start + lead;
    let e = s + body.chars().count();
    (at >= s && at < e).then(|| (Candidate::Path(body.to_string()), s..e))
}

/// The address with a scheme, or the bare `www.` one, that covers `at` in this stretch of the line.
fn find_url(line: &[char], at: usize, word: Range<usize>) -> Option<(Candidate, Range<usize>)> {
    let start = word.start;
    let token: String = line[word].iter().collect();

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
    None
}

/// A path with spaces in it ("C:\\Users\\me\\video drone v1.mp4"): around character `at`, the longest stretch of the line
/// that starts like a path (a drive, `\\\\`, `~\\`, `%VAR%\\`, after a quote or a space) and that `exists` says is
/// there, ending where a word ends. Tried when the word under the pointer is not a link by itself; `exists` is asked
/// a few times at most (each start, then each word end from the longest). A network path is not looked up (see
/// [`resolve_path`]), so only quotes around it tell where it ends.
pub fn find_spaced_path(line: &[char], at: usize, exists: impl Fn(&str) -> bool) -> Option<(String, Range<usize>)> {
    if at >= line.len() {
        return None;
    }
    let starts_like_path = |i: usize| {
        let rest = &line[i..];
        let drive = rest.len() >= 3 && rest[0].is_ascii_alphabetic() && rest[1] == ':' && matches!(rest[2], '\\' | '/');
        let begins_here = i == 0 || line[i - 1].is_whitespace() || matches!(line[i - 1], '"' | '\'' | '`' | '(' | '[' | '<');
        let quoted_network = rest.starts_with(&['\\', '\\']) && i > 0 && line[i - 1] == '"';
        begins_here && (drive || quoted_network || rest.starts_with(&['~', '\\']) || rest.starts_with(&['~', '/']) || rest.first() == Some(&'%'))
    };
    // starts at or before the pointer, nearest first, on this stretch of text (not past a quote or a bar)
    let mut starts = Vec::new();
    let mut i = at + 1;
    while i > 0 && starts.len() < 3 {
        i -= 1;
        if matches!(line[i], '"' | '|' | '│' | '<' | '>' | '\0') && i != at {
            break;
        }
        if starts_like_path(i) {
            starts.push(i);
        }
    }
    for s in starts {
        // word ends after the pointer, longest first; a link stops at a quote, a bar or the line's end
        let limit = (at..line.len()).find(|j| matches!(line[*j], '"' | '\'' | '`' | '|' | '│' | '<' | '>' | '\0')).unwrap_or(line.len());
        let mut ends: Vec<usize> = (at + 1..=limit).filter(|e| *e == limit || line[*e].is_whitespace()).collect();
        ends.reverse();
        for e in ends.into_iter().take(8) {
            let text: String = line[s..e].iter().collect();
            let text = trim_trailing(text.trim_end());
            if !text.contains(' ') {
                continue;
            }
            if exists(text) {
                let end = s + text.chars().count();
                return (at < end).then(|| (text.to_string(), s..end));
            }
        }
    }
    None
}

/// Punctuation a sentence puts after a link, and a closing bracket that has no opening one in the link.
fn trim_trailing(s: &str) -> &str {
    let mut s = s;
    loop {
        let Some(last) = s.chars().last() else { return s };
        let drop = match last {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"' | '。' | '、' | '，' | '；' | '：' => true,
            ')' => s.matches('(').count() < s.matches(')').count(),
            ']' => s.matches('[').count() < s.matches(']').count(),
            _ => WIDE_PAIRS.iter().any(|(open, close)| last == *close && s.matches(*open).count() < s.matches(*close).count()),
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
/// What a link opens when its address is not on the screen: an OSC 8 hyperlink, whose text can say
/// "https://example.com" over any target, or a `file:` address. Only a web or mail address opens as it is. A `file:`
/// target is the file or folder it names when that is on this computer (it then opens like a path in the output, see
/// [`resolve_path`]); a network one is not looked up. Anything else (a bare path, `ms-settings:`, `search-ms:`…) is
/// not opened: an OSC 8 link with such a target is read as the text under it.
pub fn hidden_target(uri: &str) -> Option<HiddenTarget> {
    let lower = uri.trim().to_ascii_lowercase();
    if ["http://", "https://", "mailto:"].iter().any(|s| lower.starts_with(s)) {
        return Some(HiddenTarget::Web(uri.trim().to_string()));
    }
    let rest = lower.strip_prefix("file://").map(|_| &uri.trim()[7..])?;
    let slash = rest.find('/')?;
    let host = &rest[..slash];
    if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
        return None;
    }
    let path = crate::osc::normalize(&crate::osc::percent_decode(&rest[slash..]))?;
    let s = path.as_os_str().to_string_lossy();
    if s.starts_with("\\\\") || s.starts_with("//") {
        return None;
    }
    path.exists().then_some(HiddenTarget::File(path))
}

/// See [`hidden_target`].
#[derive(Clone, Debug, PartialEq)]
pub enum HiddenTarget {
    Web(String),
    File(PathBuf),
}

/// Whether the system runs this file when it is opened with its default program (a program, a script, a shortcut, an
/// installer): a click on such a path shows it in the file manager instead.
pub fn runs_when_opened(path: &Path) -> bool {
    const RUN: &[&str] = &[
        "exe", "com", "bat", "cmd", "ps1", "psm1", "psd1", "vbs", "vbe", "js", "jse", "wsf", "wsh", "msi", "msp", "msc",
        "scr", "cpl", "hta", "pif", "lnk", "url", "reg", "inf", "appref-ms", "application", "jar", "py", "pyw", "sh",
        "appx", "appxbundle", "msix", "msixbundle", "settingcontent-ms", "library-ms", "diagcab", "chm", "scf", "xll",
    ];
    // The Mac's `open` runs more than Windows' list: an app bundle (a folder), Terminal's command files, installers,
    // Automator and AppleScript files, and Finder's link files, which open what they point at.
    #[cfg(target_os = "macos")]
    const RUN_MAC: &[&str] = &[
        "app", "command", "tool", "terminal", "workflow", "action", "pkg", "mpkg", "scpt", "scptd", "applescript",
        "webloc", "inetloc", "fileloc", "prefpane", "saver", "osax",
    ];
    #[cfg(not(target_os = "macos"))]
    const RUN_MAC: &[&str] = &[];
    let ext = path.extension().and_then(|e| e.to_str());
    if ext.is_some_and(|e| RUN.iter().chain(RUN_MAC).any(|r| r.eq_ignore_ascii_case(e))) {
        return true;
    }
    // On the Mac `open` runs a file with no extension that may be executed in Terminal
    #[cfg(target_os = "macos")]
    if ext.is_none() {
        use std::os::unix::fs::PermissionsExt;
        return std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
    }
    false
}

pub fn resolve_path(text: &str, cwd: Option<&Path>) -> Option<PathBuf> {
    let text = &expand_env(text);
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

/// `%NAME%` replaced by that environment variable (`%LOCALAPPDATA%\rustyfiles`, as Windows' own dialogs and many
/// tools print paths). A name that is not set stays as written.
fn expand_env(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('%') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        match after.find('%') {
            Some(close) if close > 0 && !after[..close].contains(['\\', '/', ' ']) => {
                match std::env::var(&after[..close]) {
                    Ok(v) => out.push_str(&v),
                    Err(_) => out.push_str(&rest[open..open + close + 2]),
                }
                rest = &after[close + 1..];
            }
            _ => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// How many folders a search below the terminal's folder looks into at most.
pub const SEARCH_BUDGET: usize = 20_000;

/// Whether a path that is not in the terminal's folder is looked for in the folders below it: a relative path of
/// two parts or more (`out\bench.png`). A bare name ("Cargo.toml") would match a file in many folders.
pub fn worth_searching_below(text: &str) -> bool {
    let p = Path::new(text);
    !p.is_absolute()
        && !text.starts_with('~')
        && !text.starts_with('%')
        && !text.starts_with("..")
        && !text.starts_with("\\")
        && p.components().filter(|c| matches!(c, std::path::Component::Normal(_))).count() >= 2
}

/// The nearest folder below `cwd` (breadth first) that holds `rel`, looking into at most `budget` folders. Hidden
/// folders are left out; build output (`target`, `node_modules`) is large and holds copies, so it is looked into
/// only after everything else (a program's output under `target\tmp` is still found).
pub fn find_below(cwd: &Path, rel: &str, budget: usize) -> Option<PathBuf> {
    let rel = rel.strip_prefix(".\\").or_else(|| rel.strip_prefix("./")).unwrap_or(rel);
    let mut queue = std::collections::VecDeque::from([cwd.to_path_buf()]);
    let mut later = std::collections::VecDeque::new();
    let mut seen = 0;
    while let Some(dir) = queue.pop_front().or_else(|| later.pop_front()) {
        seen += 1;
        if seen > budget {
            return None;
        }
        if seen > 1 {
            let candidate = dir.join(rel);
            if candidate.exists() {
                return Some(candidate);
            }
        }
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') {
                continue;
            }
            // (a junction or link to a folder is not followed: it can lead back up)
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                if name == "target" || name == "node_modules" {
                    later.push_back(entry.path());
                } else {
                    queue.push_back(entry.path());
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{Candidate, expand_env, find, find_below, resolve_path, worth_searching_below};

    // %VAR% is how Windows writes a variable and LOCALAPPDATA is a Windows one: the test is for Windows only
    #[cfg(windows)]
    #[test]
    fn environment_variables_in_a_path() {
        let local = std::env::var("LOCALAPPDATA").unwrap();
        assert_eq!(expand_env("%LOCALAPPDATA%\\rustyfiles"), format!("{local}\\rustyfiles"));
        assert_eq!(expand_env("%NOT_SET_HERE_X%\\a"), "%NOT_SET_HERE_X%\\a");
        assert_eq!(expand_env("100% sure"), "100% sure");
        assert_eq!(resolve_path("%LOCALAPPDATA%", None), Some(std::path::PathBuf::from(&local)));
    }

    #[test]
    fn a_path_with_spaces_is_found_from_any_of_its_words() {
        use super::find_spaced_path;
        let line: Vec<char> = r"Video burada: C:\Users\me\palmera drone v1.mp4 (son hali)".chars().collect();
        let exists = |p: &str| p == r"C:\Users\me\palmera drone v1.mp4";
        let pos = |w: &str| line.iter().collect::<String>().find(w).map(|b| line.iter().collect::<String>()[..b].chars().count()).unwrap();
        for word in ["C:", "palmera drone", "drone", "v1.mp4"] {
            let (text, range) = find_spaced_path(&line, pos(word) + 1, exists).unwrap_or_else(|| panic!("{word}"));
            assert_eq!(text, r"C:\Users\me\palmera drone v1.mp4");
            assert_eq!(range.start, pos("C:"));
        }
        // words before the path or after it are not part of it
        assert_eq!(find_spaced_path(&line, pos("burada"), exists), None);
        assert_eq!(find_spaced_path(&line, pos("hali"), exists), None);
        // nothing that does not exist
        assert_eq!(find_spaced_path(&line, pos("drone"), |_| false), None);

        // a folder, with spaces in several of its parts and a word glued on after it
        let line: Vec<char> = r"Files are in D:\my work 2026\shop\2026 12 paper bag folder:".chars().collect();
        let folder = r"D:\my work 2026\shop\2026 12 paper bag";
        let pos = |w: &str| line.iter().collect::<String>().find(w).map(|b| line.iter().collect::<String>()[..b].chars().count()).unwrap();
        for word in ["D:", "work", "shop", "12", "bag"] {
            let found = find_spaced_path(&line, pos(word) + 1, |p| p == folder).map(|(text, _)| text);
            assert_eq!(found.as_deref(), Some(folder), "{word}");
        }
        assert_eq!(find_spaced_path(&line, pos("folder") + 2, |p| p == folder), None);
    }

    #[test]
    fn a_hidden_target_opens_only_web_mail_and_local_files() {
        use super::{HiddenTarget, hidden_target, runs_when_opened};
        use std::path::Path;
        assert_eq!(hidden_target("https://example.com/docs"), Some(HiddenTarget::Web("https://example.com/docs".into())));
        assert_eq!(hidden_target("MAILTO:a@b.c"), Some(HiddenTarget::Web("MAILTO:a@b.c".into())));
        // a bare path or another scheme is not opened
        assert_eq!(hidden_target("D:/test/marker.cmd"), None);
        assert_eq!(hidden_target(r"C:\Windows\System32\calc.exe"), None);
        assert_eq!(hidden_target("ms-settings:privacy"), None);
        assert_eq!(hidden_target("search-ms:query=x"), None);
        // a network file is not looked up
        assert_eq!(hidden_target("file://server/share/a.txt"), None);
        assert_eq!(hidden_target("file:////server/share/a.txt"), None);
        // a local file that is there
        let dir = std::env::temp_dir();
        let file = dir.join(format!("inal-hidden-{}.txt", std::process::id()));
        std::fs::write(&file, "x").unwrap();
        let uri = format!("file:///{}", file.to_string_lossy().replace('\\', "/").trim_start_matches('/').replace(' ', "%20"));
        assert_eq!(hidden_target(&uri), Some(HiddenTarget::File(file.clone())));
        assert_eq!(hidden_target(&uri.replace("file:///", "file://localhost/")), Some(HiddenTarget::File(file.clone())));
        let _ = std::fs::remove_file(&file);
        assert_eq!(hidden_target(&uri), None);
        assert!(runs_when_opened(Path::new(r"D:\test\marker.CMD")));
        assert!(runs_when_opened(Path::new(r"C:\x\setup.exe")));
        assert!(!runs_when_opened(Path::new(r"C:\x\notes.txt")));
        assert!(!runs_when_opened(Path::new(r"C:\x\folder")));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_mac_runs_bundles_scripts_and_executables() {
        use super::runs_when_opened;
        use std::os::unix::fs::PermissionsExt;
        use std::path::Path;
        for p in ["/Applications/Calculator.app", "/x/run.command", "/x/Setup.PKG", "/x/a.mpkg", "/x/s.scpt", "/x/s.applescript",
                  "/x/w.workflow", "/x/t.terminal", "/x/t.tool", "/x/site.webloc", "/x/i.inetloc", "/x/f.fileloc", "/x/run.sh"] {
            assert!(runs_when_opened(Path::new(p)), "{p}");
        }
        assert!(!runs_when_opened(Path::new("/x/notes.txt")));
        assert!(!runs_when_opened(Path::new("/x/no-such-file")));
        // a file with no extension runs in Terminal when it may be executed, and opens as text otherwise
        let dir = std::env::temp_dir().join(format!("inal-exec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("tool");
        std::fs::write(&file, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!runs_when_opened(&file));
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(runs_when_opened(&file));
        assert!(!runs_when_opened(&dir), "a plain folder is shown, not run");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn words_after_a_network_path_are_not_part_of_it() {
        use super::find_spaced_path;
        // (a network path always counts as there)
        let find = |line: &str, word: &str| {
            let chars: Vec<char> = line.chars().collect();
            find_spaced_path(&chars, line.find(word).unwrap(), |_| true).map(|(text, _)| text)
        };
        assert_eq!(find(r"copied \\nas\share\report.pdf to the backup folder", "backup"), None);
        assert_eq!(find(r#"copied "\\nas\share\my report.pdf" to the backup folder"#, "report").as_deref(), Some(r"\\nas\share\my report.pdf"));
        assert_eq!(find(r#"copied "\\nas\share\my report.pdf" to the backup folder"#, "backup"), None);
    }

    #[test]
    fn a_relative_path_is_found_in_a_folder_below() {
        let root = std::env::temp_dir().join(format!("inal-links-{}", std::process::id()));
        let deep = root.join("notes").join("marketing").join("out");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::create_dir_all(root.join(".git").join("out")).unwrap();
        std::fs::write(root.join(".git").join("out").join("bench.png"), b"").unwrap();
        std::fs::write(deep.join("bench.png"), b"").unwrap();
        // the separator of the system the test runs on (a backslash is an ordinary character in a Unix file name)
        let rel = format!("out{}bench.png", std::path::MAIN_SEPARATOR);
        assert_eq!(find_below(&root, &rel, 100), Some(deep.join("bench.png")));
        assert_eq!(find_below(&root, "out/missing.png", 100), None);
        assert_eq!(find_below(&root, &rel, 2), None, "the budget ends the walk");
        // build output is looked into last, but it is looked into
        let built = root.join("target").join("tmp").join("cards").join("out");
        std::fs::create_dir_all(&built).unwrap();
        std::fs::write(built.join("avatar.png"), b"").unwrap();
        let rel2 = format!("out{0}avatar.png", std::path::MAIN_SEPARATOR);
        assert_eq!(find_below(&root, &rel2, 100), Some(built.join("avatar.png")));
        let _ = std::fs::remove_dir_all(&root);
        assert!(worth_searching_below(&format!("threads-1.3{0}out{0}bench.png", std::path::MAIN_SEPARATOR)));
        assert!(!worth_searching_below("Cargo.toml"));
        assert!(!worth_searching_below("C:\\x\\y.txt"));
        assert!(!worth_searching_below("..\\x\\y.txt"));
    }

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
    fn full_width_punctuation_ends_an_address() {
        let url = |u: &str| Some(Candidate::Url(u.into()));
        let first = |line: &str, needle: &str| at(line, needle).map(|(c, _)| c);
        assert_eq!(at("详见文档（https://example.com/a）。", "example"), Some((Candidate::Url("https://example.com/a".into()), "https://example.com/a".into())));
        assert_eq!(first("打开https://example.com/a，然后登录", "example"), url("https://example.com/a"));
        assert_eq!(first("「https://example.com/a」を開く", "example"), url("https://example.com/a"));
        assert_eq!(first("see “https://example.com/a”.", "example"), url("https://example.com/a"));
        assert_eq!(first("（www.example.com/a）", "example"), url("https://www.example.com/a"));
        assert_eq!(first("（example.com/a）。", "example"), Some(Candidate::Web("example.com/a".into())));
        // each of two addresses, and nothing for the words after one
        let two = "https://example.com/a、https://example.org/b。完了";
        assert_eq!(first(two, "example.com"), url("https://example.com/a"));
        assert_eq!(first(two, "example.org"), url("https://example.org/b"));
        assert_eq!(first(two, "完了"), None);
        // letters of any language stay in the address
        assert_eq!(first("https://ja.wikipedia.org/wiki/日本_(曖昧さ回避)", "wiki/"), url("https://ja.wikipedia.org/wiki/日本_(曖昧さ回避)"));
        // a path loses the punctuation around it, and keeps its own
        assert_eq!(first("（C:\\x\\a.txt）。", "x"), Some(Candidate::Path("C:\\x\\a.txt".into())));
        assert_eq!(first("C:\\x\\报告（1）.pdf", "x"), Some(Candidate::Path("C:\\x\\报告（1）.pdf".into())));
        assert_eq!(first("C:\\x\\资料（新）", "x"), Some(Candidate::Path("C:\\x\\资料（新）".into())));
    }

    #[test]
    fn addresses_without_a_scheme() {
        let (c, text) = at("bak: buharlounge.net/urun/vozol-rave-56000-pro-cherry-lime.", "urun").unwrap();
        assert_eq!(c, Candidate::Web("buharlounge.net/urun/vozol-rave-56000-pro-cherry-lime".into()));
        assert_eq!(text, "buharlounge.net/urun/vozol-rave-56000-pro-cherry-lime");
        assert_eq!(at("(github.com/gelenmedya/inalterm)", "github").unwrap().0, Candidate::Web("github.com/gelenmedya/inalterm".into()));
        assert_eq!(at("open example.com.tr now", "example").unwrap().0, Candidate::Web("example.com.tr".into()));
        assert_eq!(at("on localhost:3000/api", "local").unwrap().0, Candidate::Web("localhost:3000/api".into()));
        assert_eq!(at("see docs.rs/serde", "docs").unwrap().0, Candidate::Web("docs.rs/serde".into()));
        // files stay files
        assert_eq!(at("edit main.rs", "main").unwrap().0, Candidate::Path("main.rs".into()));
        assert_eq!(at("edit Cargo.toml", "Cargo").unwrap().0, Candidate::Path("Cargo.toml".into()));
        assert_eq!(at("run install.sh", "install").unwrap().0, Candidate::Path("install.sh".into()));
        assert_eq!(at("  --> src/main.rs:12:5", "main").unwrap().0, Candidate::Path("src/main.rs".into()));
        assert_eq!(at("v1.2.3/notes", "notes").unwrap().0, Candidate::Path("v1.2.3/notes".into()));
        assert_eq!(at("mail a@b.com", "b.com").map(|x| x.0), Some(Candidate::Path("a@b.com".into())));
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
