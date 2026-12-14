//! WSL's folders as Windows sees them (`\\wsl.localhost\<distribution>\home\me`, `C:\x`) and as Linux does
//! (`/home/me`, `/mnt/c/x`).

use std::path::{Path, PathBuf};

/// The server name Windows gives WSL's file systems (`wsl$` is the older one).
const HOST: &str = "wsl.localhost";

/// The distribution and the Linux path of a `\\wsl.localhost\<distribution>\...` path. `None` for any other path.
pub fn split(path: &Path) -> Option<(String, String)> {
    let s = path.to_string_lossy().replace('\\', "/");
    let rest = s.strip_prefix("//")?;
    let (host, rest) = rest.split_once('/')?;
    if !host.eq_ignore_ascii_case(HOST) && !host.eq_ignore_ascii_case("wsl$") {
        return None;
    }
    let (distro, path) = rest.split_once('/').unwrap_or((rest, ""));
    (!distro.is_empty()).then(|| (distro.to_string(), format!("/{path}")))
}

/// Whether `path` is inside a WSL distribution.
pub fn is_wsl(path: &Path) -> bool {
    split(path).is_some()
}

/// A path as Linux sees it: `C:\Users\x` is `/mnt/c/Users/x`, `\\wsl.localhost\Arch\home` is `/home`; other paths only
/// get forward slashes.
pub fn linux_path(path: &Path) -> String {
    if let Some((_, linux)) = split(path) {
        return linux;
    }
    let s = path.to_string_lossy().replace('\\', "/");
    let b = s.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        format!("/mnt/{}{}", (b[0] as char).to_ascii_lowercase(), &s[2..])
    } else {
        s
    }
}

/// A Linux path of `distro` as Windows opens it.
pub fn windows_path(distro: &str, linux: &str) -> PathBuf {
    PathBuf::from(format!("\\\\{HOST}\\{distro}{}", linux.replace('/', "\\")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distribution_paths_split() {
        let s = |p: &str| split(Path::new(p));
        assert_eq!(s(r"\\wsl.localhost\Arch\home\me"), Some(("Arch".into(), "/home/me".into())));
        assert_eq!(s(r"\\wsl$\Ubuntu-24.04\a b"), Some(("Ubuntu-24.04".into(), "/a b".into())));
        assert_eq!(s(r"\\wsl.localhost\Arch"), Some(("Arch".into(), "/".into())));
        assert_eq!(s(r"\\wsl.localhost\Arch\"), Some(("Arch".into(), "/".into())));
        assert_eq!(s(r"\\wsl.localhost\"), None);
        assert_eq!(s(r"\\server\share\x"), None);
        assert_eq!(s(r"C:\wsl.localhost\Arch"), None);
    }

    #[test]
    fn linux_paths() {
        assert_eq!(linux_path(Path::new(r"C:\Users\x y")), "/mnt/c/Users/x y");
        assert_eq!(linux_path(Path::new(r"\\wsl.localhost\Arch\home\me")), "/home/me");
        assert_eq!(linux_path(Path::new("/tmp/a")), "/tmp/a");
    }

    #[test]
    fn windows_paths_come_back() {
        let p = windows_path("Arch", "/home/me/a b");
        assert_eq!(p, PathBuf::from(r"\\wsl.localhost\Arch\home\me\a b"));
        assert_eq!(split(&p), Some(("Arch".into(), "/home/me/a b".into())));
    }
}
