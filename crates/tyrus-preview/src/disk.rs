//! The open text file on disk. Other programs (git, Obsidian, an agent in the terminal) write to it too: what is there is
//! compared with what was read before anything is written over it. Blocks: called on a background thread, or for a last
//! save while closing.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use crate::picture::{Stamp, stamp};
use crate::text::{self, Form};

/// Past this the editor gets slow, and the file is most likely data.
const MAX_BYTES: u64 = 4 * 1024 * 1024;

pub struct Disk {
    path: PathBuf,
    /// The file as it was read or written last.
    bytes: Vec<u8>,
    form: Form,
    stamp: Option<Stamp>,
    /// The newest save so far: one that was started before it and comes after it is dropped.
    turn: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Unreadable {
    Gone,
    TooBig,
    NotText,
    Failed(String),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Saved {
    Written,
    /// A newer save was there first.
    Late,
    /// Something else wrote to the file since it was read: nothing was written.
    Changed,
    Gone,
    Failed(String),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Look {
    Same,
    Changed,
    Gone,
}

impl Disk {
    /// Reads the file. `turn`: the newest save of the one before, when this is the same file read again.
    pub fn open(path: &Path, turn: u64) -> Result<(Self, String), Unreadable> {
        let failed = |e: std::io::Error| if e.kind() == ErrorKind::NotFound { Unreadable::Gone } else { Unreadable::Failed(e.to_string()) };
        let before = stamp(path);
        if before.is_some_and(|s| s.len > MAX_BYTES) {
            return Err(Unreadable::TooBig);
        }
        let bytes = std::fs::read(path).map_err(failed)?;
        let (text, form) = text::decode(&bytes).ok_or(Unreadable::NotText)?;
        Ok((Self { path: path.to_path_buf(), bytes, form, stamp: before, turn }, text))
    }

    /// Writes `text`. `over`: also when the file changed or is gone.
    pub fn save(&mut self, turn: u64, text: &str, over: bool) -> Saved {
        if turn < self.turn {
            return Saved::Late;
        }
        self.turn = turn;
        let bytes = text::encode(text, self.form);
        if !over {
            match self.now() {
                Ok(true) => {}
                // the same change was made elsewhere
                Ok(false) if std::fs::read(&self.path).is_ok_and(|now| now == bytes) => {
                    self.took(bytes);
                    return Saved::Written;
                }
                Ok(false) => return Saved::Changed,
                Err(e) if e.kind() == ErrorKind::NotFound => return Saved::Gone,
                Err(e) => return Saved::Failed(e.to_string()),
            }
        }
        // in place: a new file put over it would lose the Linux rights and break a link
        if let Err(e) = std::fs::write(&self.path, &bytes) {
            return Saved::Failed(e.to_string());
        }
        self.took(bytes);
        Saved::Written
    }

    /// Whether something else wrote to the file.
    pub fn look(&mut self) -> Look {
        let now = stamp(&self.path);
        if now.is_some() && now == self.stamp {
            return Look::Same;
        }
        match self.now() {
            Ok(true) => {
                self.stamp = now;
                Look::Same
            }
            Ok(false) => Look::Changed,
            Err(e) if e.kind() == ErrorKind::NotFound => Look::Gone,
            // locked for a moment, the network: the next look tells
            Err(_) => Look::Same,
        }
    }

    /// Whether the file still holds what was read or written last.
    fn now(&self) -> std::io::Result<bool> {
        if std::fs::metadata(&self.path)?.len() != self.bytes.len() as u64 {
            return Ok(false);
        }
        Ok(std::fs::read(&self.path)? == self.bytes)
    }

    fn took(&mut self, bytes: Vec<u8>) {
        self.bytes = bytes;
        self.stamp = stamp(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str, text: &str) -> Self {
            let path = std::env::temp_dir().join(format!("tyrus-disk-{}-{name}.md", std::process::id()));
            std::fs::write(&path, text).unwrap();
            Self(path)
        }

        fn text(&self) -> String {
            std::fs::read_to_string(&self.0).unwrap()
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn saves_what_was_typed() {
        let f = Temp::new("saves", "a\r\nb\r\n");
        let (mut disk, text) = Disk::open(&f.0, 0).unwrap();
        assert_eq!(text, "a\nb\n");
        assert_eq!(disk.save(1, "a\nb\nc\n", false), Saved::Written);
        assert_eq!(f.text(), "a\r\nb\r\nc\r\n");
        // its own save is no change
        assert_eq!(disk.look(), Look::Same);
        assert_eq!(disk.save(2, "", false), Saved::Written);
        assert_eq!(f.text(), "");
    }

    #[test]
    fn never_writes_over_a_change_unasked() {
        let f = Temp::new("change", "one");
        let (mut disk, _) = Disk::open(&f.0, 0).unwrap();
        // as long as before: the length alone does not tell
        std::fs::write(&f.0, "two").unwrap();
        assert_eq!(disk.save(1, "mine", false), Saved::Changed);
        assert_eq!(f.text(), "two");
        assert_eq!(disk.save(2, "mine", true), Saved::Written);
        assert_eq!(f.text(), "mine");
        assert_eq!(disk.save(3, "mine!", false), Saved::Written);
    }

    #[test]
    fn the_same_change_twice_is_no_conflict() {
        let f = Temp::new("same", "one");
        let (mut disk, _) = Disk::open(&f.0, 0).unwrap();
        std::fs::write(&f.0, "two!").unwrap();
        assert_eq!(disk.look(), Look::Changed);
        assert_eq!(disk.save(1, "two!", false), Saved::Written);
        assert_eq!(disk.look(), Look::Same);
    }

    #[test]
    fn a_late_save_is_dropped() {
        let f = Temp::new("late", "");
        let (mut disk, _) = Disk::open(&f.0, 0).unwrap();
        assert_eq!(disk.save(2, "new", false), Saved::Written);
        assert_eq!(disk.save(1, "old", false), Saved::Late);
        assert_eq!(f.text(), "new");
    }

    #[test]
    fn a_deleted_file_is_not_brought_back_unasked() {
        let f = Temp::new("gone", "one");
        let (mut disk, _) = Disk::open(&f.0, 0).unwrap();
        std::fs::remove_file(&f.0).unwrap();
        assert_eq!(disk.look(), Look::Gone);
        assert_eq!(disk.save(1, "mine", false), Saved::Gone);
        assert!(!f.0.exists());
        assert_eq!(disk.save(2, "mine", true), Saved::Written);
        assert_eq!(f.text(), "mine");
        assert_eq!(Disk::open(&f.0.join("x"), 0).err().map(|e| e == Unreadable::NotText), Some(false));
    }
}
