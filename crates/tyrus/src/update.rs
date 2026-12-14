//! Updates for the copy installed with `tyrus-win-Setup.exe` (Velopack, from this repository's GitHub releases).
//!
//! The zip run from any folder is not a Velopack install, and nothing here does anything for it (`UpdateManager::new`
//! fails outside one).
//!
//! HOW AN UPDATE ARRIVES. A while after the start, and then twice a day, a thread asks GitHub for a newer release and
//! downloads it. It is applied at the next start of Tyrus, before any window opens; Velopack then starts the new
//! version in its place. Nothing is applied while Tyrus runs: Velopack stops every process in the install folder to
//! swap the files, and those are the user's shells. For the same reason the start only applies it when no other Tyrus
//! is running (a named mutex, held for the life of the process).

use std::time::Duration;

use velopack::sources::{FileSource, GithubSource};
use velopack::{UpdateCheck, UpdateManager, VelopackApp};

const REPO: &str = "https://github.com/tutkuofnight/tyrus";
/// The first check waits until the window is up and the shell has started.
const FIRST_CHECK: Duration = Duration::from_secs(30);
const EVERY: Duration = Duration::from_secs(12 * 60 * 60);

/// Velopack's install, update and uninstall hooks (they return quickly and exit), and a downloaded update applied when
/// this is the only Tyrus running. The first thing `main` does.
pub fn startup() {
    let alone = only_tyrus_running();
    VelopackApp::build().set_auto_apply_on_startup(alone).run();
}

/// Looks for a newer version now and then, and downloads it for the next start. Does nothing outside a Velopack install.
pub fn check_in_background() {
    std::thread::Builder::new()
        .name("updates".into())
        .spawn(|| {
            let Some(um) = manager() else { return };
            std::thread::sleep(FIRST_CHECK);
            loop {
                match um.check_for_updates() {
                    Ok(UpdateCheck::UpdateAvailable(info)) => match um.download_updates(&info, None) {
                        Ok(()) => log::info!("Tyrus {} is downloaded; it is applied at the next start", info.TargetFullRelease.Version),
                        Err(e) => log::warn!("update download: {e}"),
                    },
                    Ok(_) => {}
                    Err(e) => log::warn!("update check: {e}"),
                }
                std::thread::sleep(EVERY);
            }
        })
        .ok();
}

/// The Velopack install this copy belongs to. `TYRUS_UPDATE_FEED` names a local folder of packed releases to update
/// from instead of GitHub (for trying an update before it is released).
fn manager() -> Option<UpdateManager> {
    let made = match std::env::var_os("TYRUS_UPDATE_FEED") {
        Some(dir) => UpdateManager::new(FileSource::new(dir), None, None),
        None => UpdateManager::new(GithubSource::new(REPO, None, false), None, None),
    };
    made.ok()
}

/// Whether no other Tyrus is running (any copy: they share the mutex). Also takes the mutex for this process.
#[cfg(windows)]
fn only_tyrus_running() -> bool {
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::core::w;
    // SAFETY: a named mutex with default security; the handle is kept open until the process ends
    match unsafe { CreateMutexW(None, false, w!("Local\\tyrus.running")) } {
        Ok(_handle) => (unsafe { GetLastError() }) != ERROR_ALREADY_EXISTS,
        Err(_) => false,
    }
}

#[cfg(not(windows))]
fn only_tyrus_running() -> bool {
    true
}
