//! The bridge from the iroh server to the session host: what the server lists is what `host::list` reports (every
//! window tells the host about its terminals), and a device viewing a terminal is one more client of its session
//! (`host::watch`), next to the window that owns it.

use std::{
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::Result;
use inal_remote::{
    proto::{TermMsg, TerminalInfo},
    server::{Bridge, BridgeSession},
};
use inal_term::host::{self, FromHost, Remote, RemoteReader, SessionInfo, ToHost};
use tokio::sync::watch;

/// How the bridge asks the host for its sessions (`host::list` in the app; a test host's own in tests).
pub type Lister = Arc<dyn Fn() -> io::Result<Vec<SessionInfo>> + Send + Sync>;
/// What a device's "+" does (the app opens a tab in its last active window).
pub type NewTab = Arc<dyn Fn() + Send + Sync>;

/// How often the list is looked at for changes.
pub const POLL: Duration = Duration::from_secs(1);
/// How long `next` waits on the host before it looks at the closed flag again (so a close is noticed soon).
const READ_WAIT_MS: u32 = 100;

pub struct HostBridge {
    lister: Lister,
    new_tab: NewTab,
    changed: watch::Receiver<u64>,
    stop: Arc<AtomicBool>,
}

impl HostBridge {
    /// The bridge to this user's session hosts.
    pub fn new(new_tab: NewTab) -> HostBridge {
        HostBridge::with_lister(Arc::new(host::list), new_tab, POLL)
    }

    /// A bridge over `lister`, looking at it every `every` for changes.
    pub fn with_lister(lister: Lister, new_tab: NewTab, every: Duration) -> HostBridge {
        let (tx, rx) = watch::channel(0u64);
        let stop = Arc::new(AtomicBool::new(false));
        let (poll_lister, poll_stop) = (lister.clone(), stop.clone());
        let spawned = std::thread::Builder::new().name("inalterm-remote-poll".into()).spawn(move || {
            let mut last = terminals_of(&poll_lister);
            while !poll_stop.load(Ordering::Relaxed) {
                // sleeping in short steps: dropping the bridge ends the thread soon
                let mut slept = Duration::ZERO;
                while slept < every && !poll_stop.load(Ordering::Relaxed) {
                    let step = Duration::from_millis(50).min(every - slept);
                    std::thread::sleep(step);
                    slept += step;
                }
                if poll_stop.load(Ordering::Relaxed) {
                    return;
                }
                let now = terminals_of(&poll_lister);
                if now != last {
                    last = now;
                    tx.send_modify(|v| *v += 1);
                }
            }
        });
        if let Err(e) = spawned {
            log::warn!("remote: cannot watch the session list: {e}");
        }
        HostBridge { lister, new_tab, changed: rx, stop }
    }
}

impl Drop for HostBridge {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// The sessions as devices see them; a host that is not there lists nothing.
fn terminals_of(lister: &Lister) -> Vec<TerminalInfo> {
    match lister() {
        Ok(sessions) => sessions.into_iter().map(info).collect(),
        Err(e) => {
            log::debug!("remote: no session list: {e}");
            Vec::new()
        }
    }
}

fn info(s: SessionInfo) -> TerminalInfo {
    TerminalInfo {
        session: s.session,
        title: s.meta.title,
        tab_name: s.meta.tab_name,
        shell: s.meta.shell,
        window: s.meta.window,
        tab: s.meta.tab,
        pane: s.meta.pane,
        status: s.meta.status,
        cols: s.cols,
        rows: s.rows,
    }
}

impl Bridge for HostBridge {
    fn terminals(&self) -> Vec<TerminalInfo> {
        terminals_of(&self.lister)
    }

    fn open(&self, session: &str, device: &str) -> Result<Box<dyn BridgeSession>> {
        let (remote, reader, replay) = host::watch(session)?;
        log::info!("remote: {device} views {session}");
        // the window that owns the terminal marks its tab "on <device>" (the host's, so it works across processes)
        let _ = remote.send(ToHost::Viewer(device.to_string()));
        Ok(Box::new(HostSession { remote, reader: Mutex::new(reader), replay, closed: AtomicBool::new(false) }))
    }

    fn new_tab(&self) {
        (self.new_tab)();
    }

    fn changed(&self) -> watch::Receiver<u64> {
        self.changed.clone()
    }
}

/// A device's view of a session: a watcher connection to the host. Dropping it lets go of the connection, and the
/// host drops the watcher (the session runs on).
struct HostSession {
    remote: Remote,
    reader: Mutex<RemoteReader>,
    replay: Vec<u8>,
    closed: AtomicBool,
}

impl BridgeSession for HostSession {
    fn replay(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.replay)
    }

    fn next(&self) -> Option<TermMsg> {
        loop {
            if self.closed.load(Ordering::Relaxed) {
                return None;
            }
            let got = self.reader.lock().unwrap().next(READ_WAIT_MS);
            match got {
                Ok(Some(FromHost::Output(bytes))) => return Some(TermMsg::Output(bytes)),
                Ok(Some(FromHost::Size(cols, rows))) => return Some(TermMsg::Size { cols, rows }),
                Ok(Some(FromHost::Exit(code))) => return Some(TermMsg::Exit(code)),
                // (the owner's to hear, not a watcher's)
                Ok(None | Some(FromHost::Viewer(_))) => {}
                // the session is gone
                Err(_) => return None,
            }
        }
    }

    fn input(&self, bytes: Vec<u8>) {
        let _ = self.remote.send(ToHost::Input(bytes));
    }

    fn resize(&self, cols: u16, rows: u16) {
        let _ = self.remote.send(ToHost::Resize(cols, rows));
    }

    fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use inal_term::host::{SessionMeta, SpawnRequest, ToHost, testing};
    use std::sync::atomic::AtomicUsize;
    use std::time::Instant;

    fn build_name(name: &str) -> String {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        format!("b{name}-{}-{nanos:x}", std::process::id())
    }

    fn cmd() -> SpawnRequest {
        #[cfg(windows)]
        let program = r"C:\Windows\System32\cmd.exe";
        #[cfg(not(windows))]
        let program = "/bin/sh";
        SpawnRequest { program: program.into(), args: vec![], cwd: None, env: vec![], cols: 80, rows: 24 }
    }

    fn until<T>(secs: u64, mut f: impl FnMut() -> Option<T>) -> Option<T> {
        let end = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < end {
            if let Some(v) = f() {
                return Some(v);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        None
    }

    #[test]
    fn bridge_lists_and_opens() {
        let build = build_name("list");
        testing::serve(&build).unwrap();
        let (owner, _owner_reader, _) = testing::spawn(&build, &cmd()).unwrap();
        let meta = SessionMeta {
            title: "build server".into(),
            tab_name: Some("ci".into()),
            shell: "cmd".into(),
            window: 7,
            tab: 2,
            pane: 3,
            status: "working".into(),
            viewer: None,
        };
        owner.send(ToHost::Meta(meta)).unwrap();

        let taps = Arc::new(AtomicUsize::new(0));
        let tapped = taps.clone();
        let b = build.clone();
        let bridge = HostBridge::with_lister(
            Arc::new(move || testing::list(&b)),
            Arc::new(move || {
                tapped.fetch_add(1, Ordering::Relaxed);
            }),
            Duration::from_millis(100),
        );
        let mut changed = bridge.changed();

        let found = until(10, || bridge.terminals().into_iter().find(|t| t.title == "build server")).expect("the session with its meta");
        assert_eq!(found.session, owner.session_ref());
        assert_eq!(found.tab_name.as_deref(), Some("ci"));
        assert_eq!((found.shell.as_str(), found.window, found.tab, found.pane), ("cmd", 7, 2, 3));
        assert_eq!(found.status, "working");
        assert_eq!((found.cols, found.rows), (80, 24));

        // the poll notices a difference (whatever it saw before, the list is now settled)
        std::thread::sleep(Duration::from_millis(400));
        changed.mark_unchanged();
        owner.send(ToHost::Meta(SessionMeta { title: "renamed".into(), ..Default::default() })).unwrap();
        assert!(until(10, || changed.has_changed().unwrap_or(false).then_some(())).is_some(), "changed() is bumped by a poll that sees a difference");

        // opening: a replay, input reaches the shell, its answer comes back, and closing ends `next` soon
        let mut view = bridge.open(&owner.session_ref(), "Pixel").unwrap();
        let _replay = view.replay();
        let marked = until(10, || testing::list(&build).ok().filter(|l| l.first().is_some_and(|i| i.meta.viewer.as_deref() == Some("Pixel"))));
        assert!(marked.is_some(), "the host knows which device views the session (its window marks the tab)");
        // (the typed line itself never reads "br1": only the shell's answer does)
        #[cfg(windows)]
        view.input(b"echo br%COMPUTERNAME:~0,0%1\r\n".to_vec());
        #[cfg(not(windows))]
        view.input(b"echo br''1\r".to_vec());
        let mut heard = String::new();
        let end = Instant::now() + Duration::from_secs(10);
        while !heard.contains("br1") && Instant::now() < end {
            if let Some(TermMsg::Output(b)) = view.next() {
                heard.push_str(&String::from_utf8_lossy(&b));
            }
        }
        assert!(heard.contains("br1"), "the shell's answer arrives as Output: {heard:?}");
        let started = Instant::now();
        view.close();
        assert!(view.next().is_none(), "after close, next is over");
        assert!(started.elapsed() < Duration::from_millis(600), "and soon: {:?}", started.elapsed());
        drop(view);
        let watchers = until(10, || testing::list(&build).ok().filter(|l| l.first().is_some_and(|i| i.watchers == 0)));
        assert!(watchers.is_some(), "dropping the view releases the host's watcher");

        assert!(bridge.open("not a session", "Pixel").is_err());
        bridge.new_tab();
        bridge.new_tab();
        assert_eq!(taps.load(Ordering::Relaxed), 2, "a new tab request reaches the app");
        owner.send(ToHost::Close).unwrap();
    }
}
