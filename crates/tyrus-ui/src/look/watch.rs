//! Keeps the look in step with rustyfiles, Tyrus's own settings file and Windows. A thread of its own reads the
//! files and the registry every couple of seconds, so the UI thread never touches the disk or the registry; it sends
//! the result only when something changed.

use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime};

use futures::channel::mpsc;

use super::accent::parse_palette;
use super::resolve::Sources;
use super::rf_settings::{RfLook, ThemePref, config_dir, parse_settings};
use super::sys;
use super::theme_folder::{ThemeColors, parse_theme_colors, theme_toml_path};
use crate::settings::Settings;

/// How often the sources are checked.
const POLL: Duration = Duration::from_secs(2);

/// One reading of everything the look depends on.
#[derive(Clone, Debug, PartialEq)]
pub struct Update {
    pub sources: Sources,
    /// Tyrus's settings.toml (defaults when there is none).
    pub settings: Settings,
}

/// `None`: the file isn't there: use the default. `Some(Err)`: it couldn't be read, most likely because it is being
/// written right now: keep what was shown, so the window doesn't flash to the default look and back.
fn pick<T: Clone + Default>(prev: &T, read: Option<Result<T, String>>) -> T {
    match read {
        None => T::default(),
        Some(Ok(v)) => v,
        Some(Err(_)) => prev.clone(),
    }
}

/// A file read only when its modification time changed, so a broken file is parsed (and logged) once, not every poll.
struct Cached<T> {
    path: Option<PathBuf>,
    stamp: Option<SystemTime>,
    value: Option<Result<T, String>>,
}

impl<T: Clone> Cached<T> {
    fn new() -> Self {
        Self { path: None, stamp: None, value: None }
    }

    fn get(&mut self, path: Option<&Path>, parse: impl Fn(&str) -> Result<T, String>) -> Option<Result<T, String>> {
        let Some(path) = path else {
            self.stamp = None;
            self.value = None;
            return None;
        };
        if self.path.as_deref() != Some(path) {
            self.path = Some(path.to_path_buf());
            self.stamp = None;
            self.value = None;
        }
        let stamp = match std::fs::metadata(path) {
            Ok(m) => m.modified().ok(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.stamp = None;
                self.value = None;
                return None;
            }
            Err(e) => return Some(Err(e.to_string())),
        };
        if stamp.is_none() || stamp != self.stamp || self.value.is_none() {
            let read = std::fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|text| parse(&text));
            if let Err(e) = &read {
                log::warn!("{}: {e}", path.display());
            }
            self.stamp = stamp;
            self.value = Some(read);
        }
        self.value.clone()
    }
}

/// The look when rustyfiles' settings.toml is not there: defaults, with the theme rustyfiles passed if it did.
fn without_settings(theme_arg: Option<ThemePref>) -> RfLook {
    RfLook { theme: theme_arg.unwrap_or_default(), ..RfLook::default() }
}

/// Reads everything once, on the calling thread. Used for the first frame, so the window opens in the right colours.
pub fn read_now(theme_arg: Option<ThemePref>) -> Update {
    Reader::new(theme_arg).read(None)
}

struct Reader {
    theme_arg: Option<ThemePref>,
    dir: Option<PathBuf>,
    mica: bool,
    rf: Cached<RfLook>,
    theme: Cached<ThemeColors>,
    own: Cached<Settings>,
}

impl Reader {
    fn new(theme_arg: Option<ThemePref>) -> Self {
        Self {
            theme_arg,
            dir: config_dir(),
            mica: sys::mica_supported(),
            rf: Cached::new(),
            theme: Cached::new(),
            own: Cached::new(),
        }
    }

    fn read(&mut self, prev: Option<&Update>) -> Update {
        let base_sources = prev.map(|p| p.sources.clone()).unwrap_or_default();
        let base_settings = prev.map(|p| p.settings.clone()).unwrap_or_default();
        let settings_path = self.dir.as_ref().map(|d| d.join("settings.toml"));
        let rf = match self.rf.get(settings_path.as_deref(), parse_settings) {
            None => without_settings(self.theme_arg),
            read => pick(&base_sources.rf, read),
        };
        let theme_path = self
            .dir
            .as_deref()
            .zip(rf.theme_folder.as_deref())
            .and_then(|(d, name)| theme_toml_path(d, name));
        let theme = pick(&base_sources.theme, self.theme.get(theme_path.as_deref(), parse_theme_colors));
        let windows_accent = sys::accent_palette().and_then(|raw| parse_palette(&raw));
        let own_path = crate::paths::settings_file();
        let settings = pick(&base_settings, self.own.get(Some(&own_path), Settings::parse));
        Update { sources: Sources { rf, theme, windows_accent, mica_supported: self.mica }, settings }
    }
}

/// `theme_arg` is `--theme`: rustyfiles' light/dark/black choice as it started Tyrus. It is used while rustyfiles'
/// settings.toml can't be found; when the file is there, the file wins. `first` is what the caller already shows.
pub fn watch(theme_arg: Option<ThemePref>, first: Update) -> mpsc::Receiver<Update> {
    let (mut tx, rx) = mpsc::channel::<Update>(1);
    thread::Builder::new()
        .name("tyrus-look".into())
        .spawn(move || {
            let mut reader = Reader::new(theme_arg);
            let mut prev = first;
            loop {
                thread::sleep(POLL);
                let next = reader.read(Some(&prev));
                if next != prev {
                    match tx.try_send(next.clone()) {
                        Ok(()) => prev = next,
                        Err(e) if e.is_disconnected() => break,
                        Err(_) => {} // the UI hasn't taken the last one yet: try again next round
                    }
                }
                if tx.is_closed() {
                    break;
                }
            }
        })
        .expect("spawn the look watcher");
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broken_file_keeps_previous_value() {
        let prev = RfLook { theme: ThemePref::Dark, ..Default::default() };
        assert_eq!(pick(&prev, Some(Err("eof".into()))), prev);
        assert_eq!(pick(&prev, None), RfLook::default());
    }

    #[test]
    fn without_settings_the_passed_theme_is_used() {
        assert_eq!(without_settings(Some(ThemePref::Black)).theme, ThemePref::Black);
        assert_eq!(without_settings(None), RfLook::default());
    }
}
