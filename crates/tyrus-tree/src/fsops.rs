//! Disk work for the tree: reading a folder, renaming, creating, the Recycle Bin, opening File Explorer. Everything here
//! blocks, so the view calls it on a background thread.

use std::io;
use std::path::Path;

use crate::model::Entry;

/// The folder's entries, unsorted.
pub fn read_dir_entries(dir: &Path) -> io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    for de in std::fs::read_dir(dir)? {
        let Ok(de) = de else { continue };
        let path = de.path();
        let ft = de.file_type().ok();
        let symlink = ft.is_some_and(|t| t.is_symlink());
        // a link (or junction) to a folder is shown as a folder
        let is_dir = if symlink { path.is_dir() } else { ft.is_some_and(|t| t.is_dir()) };
        let mut e = Entry::new(path, is_dir);
        e.symlink = symlink;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            const HIDDEN: u32 = 0x2;
            const SYSTEM: u32 = 0x4;
            if let Ok(m) = de.metadata()
                && m.file_attributes() & (HIDDEN | SYSTEM) != 0 {
                    e.hidden = true;
                }
        }
        out.push(e);
    }
    Ok(out)
}

/// Why a name typed for a new or renamed item cannot be used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameError {
    Empty,
    BadChars,
}

/// Checks a single file name typed by the user (trimmed by the caller).
pub fn check_name(name: &str) -> Result<(), NameError> {
    if name.is_empty() || name == "." || name == ".." {
        return Err(NameError::Empty);
    }
    if name.chars().any(|c| "\\/:*?\"<>|".contains(c) || c.is_control()) || name.ends_with('.') || name.ends_with(' ') {
        return Err(NameError::BadChars);
    }
    Ok(())
}

pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    // a case-only rename on Windows is the same file: let it through
    let same_file = from.to_string_lossy().to_lowercase() == to.to_string_lossy().to_lowercase();
    if to.exists() && !same_file {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, "exists"));
    }
    std::fs::rename(from, to)
}

pub fn create(path: &Path, is_dir: bool) -> io::Result<()> {
    if is_dir {
        std::fs::create_dir(path)
    } else {
        std::fs::OpenOptions::new().write(true).create_new(true).open(path).map(|_| ())
    }
}

/// Moves `path` to the Recycle Bin (Windows asks for confirmation if the user has that on, and the move can be
/// undone from the bin).
#[cfg(windows)]
pub fn trash(path: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::UI::Shell::{FO_DELETE, FOF_ALLOWUNDO, FOF_WANTNUKEWARNING, SHFILEOPSTRUCTW, SHFileOperationW};
    use windows::core::PCWSTR;

    // double NUL-terminated list of one path
    let mut from: Vec<u16> = path.as_os_str().encode_wide().collect();
    from.extend([0, 0]);
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO.0 | FOF_WANTNUKEWARNING.0) as u16,
        ..Default::default()
    };
    // SAFETY: `from` outlives the call and is double NUL-terminated as SHFileOperationW requires.
    let r = unsafe { SHFileOperationW(&mut op) };
    if r != 0 {
        return Err(io::Error::other(format!("SHFileOperation failed ({r:#x})")));
    }
    if op.fAnyOperationsAborted.as_bool() {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn trash(_path: &Path) -> io::Result<()> {
    // TODO(macos): NSFileManager trashItemAtURL
    Err(io::Error::new(io::ErrorKind::Unsupported, "no recycle bin on this platform yet"))
}

/// Shows `path` in the system file manager (a file is selected in its folder).
pub fn reveal(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        let mut c = std::process::Command::new("explorer.exe");
        if path.is_dir() {
            c.arg(path);
        } else {
            use std::os::windows::process::CommandExt;
            c.raw_arg(format!("/select,\"{}\"", path.display()));
        }
        c.spawn()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg("-R").arg(path).spawn()?;
        Ok(())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let dir = if path.is_dir() { path } else { path.parent().unwrap_or(path) };
        std::process::Command::new("xdg-open").arg(dir).spawn()?;
        Ok(())
    }
}

/// `path` relative to `root` with the platform's separator, or the full path when it is not under `root`.
pub fn relative(path: &Path, root: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(r) if !r.as_os_str().is_empty() => r.to_string_lossy().into_owned(),
        Ok(_) => ".".into(),
        Err(_) => path.to_string_lossy().into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::{NameError, check_name, create, read_dir_entries, relative, rename};
    use std::path::Path;

    #[test]
    fn names() {
        assert_eq!(check_name("a.txt"), Ok(()));
        assert_eq!(check_name(""), Err(NameError::Empty));
        assert_eq!(check_name(".."), Err(NameError::Empty));
        assert_eq!(check_name("a/b"), Err(NameError::BadChars));
        assert_eq!(check_name("what?"), Err(NameError::BadChars));
        assert_eq!(check_name("dot."), Err(NameError::BadChars));
        assert_eq!(check_name(".gitignore"), Ok(()));
    }

    #[test]
    fn relative_paths() {
        assert_eq!(relative(Path::new("r/a/b.txt"), Path::new("r")), Path::new("a/b.txt").to_string_lossy());
        assert_eq!(relative(Path::new("r"), Path::new("r")), ".");
        assert_eq!(relative(Path::new("q/x"), Path::new("r")), Path::new("q/x").to_string_lossy());
    }

    #[test]
    fn disk_ops() {
        let dir = std::env::temp_dir().join(format!("tyrus-tree-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        create(&dir.join("f.txt"), false).unwrap();
        assert!(create(&dir.join("f.txt"), false).is_err(), "create never overwrites");
        create(&dir.join("sub"), true).unwrap();
        create(&dir.join("g.txt"), false).unwrap();
        assert!(rename(&dir.join("g.txt"), &dir.join("f.txt")).is_err(), "rename never overwrites");
        rename(&dir.join("g.txt"), &dir.join("h.txt")).unwrap();
        let mut got: Vec<(String, bool)> =
            read_dir_entries(&dir).unwrap().into_iter().map(|e| (e.name.to_string(), e.is_dir)).collect();
        got.sort();
        assert_eq!(got, [("f.txt".into(), false), ("h.txt".into(), false), ("sub".into(), true)]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
