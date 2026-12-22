//! The remote service: one inalterm process serves this computer's terminals to paired devices. It runs a tokio runtime
//! on a thread of its own, starts the iroh server while Settings › Remote is on and a PIN exists, stops it when it is
//! turned off (every connection closes at once), and keeps a `RemoteState` global up to date for the interface.
//!
//! Only one process serves (a `Local\inalterm.remote` named mutex on Windows, an advisory lock on a file in the data
//! folder on the Mac), and an elevated one never does; a process that wants to serve and cannot tries again every few
//! seconds, so it takes over when the other exits.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use futures::{StreamExt as _, channel::mpsc as ui_channel};
use gpui_kit::{App, Global};
use inal_remote::{
    link,
    proto::DeviceKind,
    secret,
    server::{Server, ServerEvent, unix_now},
    store::Store,
};
use tokio::sync::mpsc;
#[cfg(windows)]
use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE},
        System::Threading::CreateMutexW,
    },
    core::PCWSTR,
};

use super::bridge::HostBridge;

/// The named mutex of the serving process (per logon session).
#[cfg(windows)]
pub const MUTEX_NAME: &str = "Local\\inalterm.remote";
/// How often a process that wants to serve but cannot (another one does) tries again.
pub const RETRY: Duration = Duration::from_secs(5);
/// How long quitting waits for the connections to be closed properly.
const QUIT_WAIT: Duration = Duration::from_millis(1500);

// ---- who serves ----------------------------------------------------------------------------------------------------

/// The right to serve: the named mutex, held while this exists.
#[cfg(windows)]
#[derive(Debug)]
pub struct ServeLock(isize);

/// The right to serve: an exclusive lock on the lock file, held while the file stays open (the system lets go of it
/// when the process ends, however it ends).
#[cfg(not(windows))]
#[derive(Debug)]
pub struct ServeLock(#[allow(dead_code)] std::fs::File);

#[cfg(windows)]
impl Drop for ServeLock {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(HANDLE(self.0 as *mut _));
        }
    }
}

/// Takes the right to serve for this process: `None` when it runs elevated (an administrator's inalterm never serves, and
/// never takes the mutex either) or when another process holds the mutex.
pub fn may_serve() -> Option<ServeLock> {
    #[cfg(windows)]
    let name = MUTEX_NAME.to_string();
    #[cfg(not(windows))]
    let name = inal_ui::paths::data_dir().join("remote.lock").to_string_lossy().into_owned();
    may_serve_with(inal_term::host::elevated(), &name)
}

/// `may_serve` for a given elevation and lock: the lock file's path off Windows (the tests use places of their own).
#[cfg(not(windows))]
pub fn may_serve_with(elevated: bool, lock_path: &str) -> Option<ServeLock> {
    if elevated {
        return None;
    }
    let path = Path::new(lock_path);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).ok()?;
    }
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(path).ok()?;
    // (a lock per open file: a second open in this same process is refused like another process would be)
    file.try_lock().ok()?;
    Some(ServeLock(file))
}

/// `may_serve` for a given elevation and mutex name (the tests use names of their own).
#[cfg(windows)]
pub fn may_serve_with(elevated: bool, mutex_name: &str) -> Option<ServeLock> {
    if elevated {
        return None;
    }
    let name: Vec<u16> = mutex_name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let handle = CreateMutexW(None, false, PCWSTR(name.as_ptr())).ok()?;
        // (the error is read at once: a second creation of an existing mutex still hands out a handle)
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(handle);
            return None;
        }
        Some(ServeLock(handle.0 as isize))
    }
}

// ---- the PIN while serving is off ------------------------------------------------------------------------------------

/// Whether a PIN is set in the store at `path`.
pub fn has_pin(path: &Path) -> bool {
    Store::load(path).pin.is_some()
}

/// Sets the PIN in the store file directly (what the server does in memory, through the same derivation).
pub fn set_pin_in_file(path: &Path, pin: &str) -> anyhow::Result<()> {
    let mut store = Store::load(path);
    store.set_pin(pin)?;
    store.save(path)?;
    Ok(())
}

// ---- what the interface sees ---------------------------------------------------------------------------------------

/// A paired device.
#[derive(Clone, Debug, PartialEq)]
pub struct DeviceView {
    pub id: String,
    pub name: String,
    pub kind: DeviceKind,
    pub connected: bool,
    /// Seconds since the Unix epoch.
    pub last_seen: u64,
    /// The session (as the session host spells it) it is looking at.
    pub viewing: Option<String>,
}

/// An open pairing: the link and its QR code, and the request waiting for the user's answer.
#[derive(Clone, Debug, PartialEq)]
pub struct PairingView {
    pub link: String,
    pub qr_svg: String,
    /// The device's name and the six digits to compare with the ones it shows.
    pub request: Option<(String, String)>,
}

/// The service's state, a GPUI global the settings page and the device panel read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RemoteState {
    /// This process serves right now.
    pub serving: bool,
    /// Remote access is on but this process does not serve (another inalterm does, or this one is elevated).
    pub standby: bool,
    pub has_pin: bool,
    pub devices: Vec<DeviceView>,
    pub pairing: Option<PairingView>,
    pub error: Option<String>,
}

impl Global for RemoteState {}

// ---- the actions ---------------------------------------------------------------------------------------------------

enum Command {
    Configure { enabled: bool, name: String },
    BeginPairing,
    CancelPairing,
    Confirm(bool),
    Disconnect(String),
    Remove(String),
    SetPin(String),
    ForgetTokens,
    Stop(std::sync::mpsc::Sender<()>),
}

enum Ui {
    State(RemoteState),
    NewTab,
}

struct Service {
    tx: mpsc::UnboundedSender<Command>,
}

impl Global for Service {}

fn send(cx: &App, command: Command) {
    if let Some(s) = cx.try_global::<Service>() {
        let _ = s.tx.send(command);
    }
}

/// Opens pairing: `RemoteState::pairing` gets the link and its QR code (while serving).
pub fn begin_pairing(cx: &App) {
    send(cx, Command::BeginPairing);
}

/// Closes the pairing window without pairing.
pub fn cancel_pairing(cx: &App) {
    send(cx, Command::CancelPairing);
}

/// The user's answer to the pairing request on screen.
pub fn confirm(cx: &App, accept: bool) {
    send(cx, Command::Confirm(accept));
}

/// Ends a device's connections (it stays paired).
pub fn disconnect(cx: &App, id: &str) {
    send(cx, Command::Disconnect(id.to_string()));
}

/// Unpairs a device.
pub fn remove(cx: &App, id: &str) {
    send(cx, Command::Remove(id.to_string()));
}

/// Sets the PIN (4 to 8 digits), whether serving is on or off; every device then asks for it afresh.
pub fn set_pin(cx: &App, pin: &str) -> Result<(), &'static str> {
    if !inal_remote::auth::pin_valid(pin) {
        // (the interface translates it: it is a key of the Turkish table)
        return Err("A PIN is 4 to 8 digits");
    }
    send(cx, Command::SetPin(pin.to_string()));
    Ok(())
}

/// Devices must type the PIN again.
pub fn forget_tokens(cx: &App) {
    send(cx, Command::ForgetTokens);
}

/// The relay devices use to reach this computer, when remote.toml names one (otherwise the default relays).
pub fn relay_in_use() -> Option<String> {
    Store::load(&store_path()).relay.filter(|r| !r.trim().is_empty())
}

/// Starts the service: the runtime thread, the state global, and the follow-up of Settings.
pub fn init(cx: &mut App) {
    cx.set_global(RemoteState { has_pin: has_pin(&store_path()), ..RemoteState::default() });
    let (ui_tx, mut ui_rx) = ui_channel::unbounded::<Ui>();
    let (tx, rx) = mpsc::unbounded_channel::<Command>();
    cx.set_global(Service { tx: tx.clone() });

    let settings = inal_ui::Settings::get(cx);
    let _ = tx.send(Command::Configure { enabled: settings.remote_enabled, name: settings.remote_name.clone() });
    cx.observe_global::<inal_ui::Settings>(move |cx| {
        let s = inal_ui::Settings::get(cx);
        let _ = tx.send(Command::Configure { enabled: s.remote_enabled, name: s.remote_name.clone() });
    })
    .detach();

    let started = std::thread::Builder::new().name("inalterm-remote".into()).spawn(move || {
        let runtime = match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().thread_name("inalterm-remote-io").build() {
            Ok(rt) => rt,
            Err(e) => {
                log::warn!("remote: no runtime: {e}");
                return;
            }
        };
        runtime.block_on(Runner::new(ui_tx).run(rx));
    });
    if let Err(e) = started {
        log::warn!("remote: cannot start the service: {e}");
    }

    cx.spawn(async move |cx| {
        while let Some(message) = ui_rx.next().await {
            cx.update(|cx| match message {
                Ui::State(state) => cx.set_global(state),
                Ui::NewTab => crate::handoff::open_tab_in_last_window(cx),
            });
        }
    })
    .detach();

    // quitting closes the connections properly (a device would otherwise find out by its idle timeout)
    let quit = cx.global::<Service>().tx.clone();
    cx.on_app_quit(move |_| {
        let (done, wait) = std::sync::mpsc::channel();
        if quit.send(Command::Stop(done)).is_ok() {
            let _ = wait.recv_timeout(QUIT_WAIT);
        }
        async {}
    })
    .detach();
}

// ---- the thread ----------------------------------------------------------------------------------------------------

pub(crate) fn store_path() -> PathBuf {
    inal_ui::paths::data_dir().join("remote.toml")
}

pub(crate) fn key_path() -> PathBuf {
    inal_ui::paths::data_dir().join("remote.key")
}

/// This computer's name, for devices to show.
#[cfg(windows)]
pub fn computer_name() -> String {
    std::env::var("COMPUTERNAME").ok().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| "inalterm".into())
}

/// This computer's name, for devices to show: the name set in System Settings › General › Sharing ("Özer's MacBook
/// Pro"), which the host name only spells in a shortened form.
#[cfg(not(windows))]
pub fn computer_name() -> String {
    let named = std::process::Command::new("/usr/sbin/scutil")
        .args(["--get", "ComputerName"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty());
    named.unwrap_or_else(|| {
        let host = std::process::Command::new("/bin/hostname").arg("-s").output().ok().and_then(|o| String::from_utf8(o.stdout).ok());
        host.map(|h| h.trim().to_string()).filter(|h| !h.is_empty()).unwrap_or_else(|| "inalterm".into())
    })
}

struct Runner {
    ui: ui_channel::UnboundedSender<Ui>,
    bridge: Arc<HostBridge>,
    events_tx: mpsc::UnboundedSender<ServerEvent>,
    events_rx: Option<mpsc::UnboundedReceiver<ServerEvent>>,
    enabled: bool,
    name: String,
    server: Option<Server>,
    started_name: String,
    lock: Option<ServeLock>,
    connected: HashSet<String>,
    viewing: HashMap<String, String>,
    pairing: Option<PairingView>,
    /// When the link in `pairing` stops working (Unix seconds).
    pairing_expires: u64,
    /// The device waiting for the user's answer.
    pending: Option<String>,
    standby: bool,
    error: Option<String>,
    last: Option<RemoteState>,
}

impl Runner {
    fn new(ui: ui_channel::UnboundedSender<Ui>) -> Runner {
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let ui_for_tabs = ui.clone();
        let bridge = Arc::new(HostBridge::new(Arc::new(move || {
            let _ = ui_for_tabs.unbounded_send(Ui::NewTab);
        })));
        Runner {
            ui,
            bridge,
            events_tx,
            events_rx: Some(events_rx),
            enabled: false,
            name: String::new(),
            server: None,
            started_name: String::new(),
            lock: None,
            connected: HashSet::new(),
            viewing: HashMap::new(),
            pairing: None,
            pairing_expires: 0,
            pending: None,
            standby: false,
            error: None,
            last: None,
        }
    }

    async fn run(mut self, mut commands: mpsc::UnboundedReceiver<Command>) {
        let mut events = self.events_rx.take().expect("run once");
        let mut tick = tokio::time::interval(RETRY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                command = commands.recv() => match command {
                    Some(Command::Stop(done)) => {
                        self.stop().await;
                        let _ = done.send(());
                        return;
                    }
                    Some(command) => self.command(command).await,
                    None => {
                        self.stop().await;
                        return;
                    }
                },
                Some(event) = events.recv() => self.event(event),
                _ = tick.tick() => {
                    if self.pairing.as_ref().is_some_and(|p| p.request.is_none()) && unix_now() >= self.pairing_expires {
                        self.pairing = None;
                    }
                    self.reconcile().await;
                }
            }
            self.publish();
        }
    }

    async fn command(&mut self, command: Command) {
        match command {
            Command::Configure { enabled, name } => {
                self.enabled = enabled;
                self.name = name;
                self.reconcile().await;
            }
            Command::BeginPairing => {
                if let Some(server) = &self.server {
                    let l = server.begin_pairing();
                    let text = link::encode_link(&l);
                    self.pairing = Some(PairingView { qr_svg: link::qr_svg(&text), link: text, request: None });
                    self.pairing_expires = l.expires;
                    self.pending = None;
                    log::info!("remote: pairing is open");
                }
            }
            Command::CancelPairing => {
                if let Some(server) = &self.server {
                    server.cancel_pairing();
                }
                self.pairing = None;
                self.pending = None;
            }
            Command::Confirm(accept) => {
                if let (Some(server), Some(id)) = (&self.server, self.pending.take()) {
                    server.confirm_pairing(&id, accept);
                    log::info!("remote: pairing {}", if accept { "accepted" } else { "rejected" });
                }
                self.pairing = None;
            }
            Command::Disconnect(id) => {
                if let Some(server) = &self.server {
                    server.disconnect(&id);
                }
            }
            Command::Remove(id) => match &self.server {
                Some(server) => server.remove(&id),
                None => {
                    let path = store_path();
                    let mut store = Store::load(&path);
                    store.devices.retain(|d| d.id != id);
                    if let Err(e) = store.save(&path) {
                        log::warn!("remote: cannot save {}: {e}", path.display());
                    }
                }
            },
            Command::SetPin(pin) => {
                let done = match &self.server {
                    Some(server) => server.set_pin(&pin),
                    None => set_pin_in_file(&store_path(), &pin),
                };
                match done {
                    Ok(()) => {
                        log::info!("remote: the PIN was changed");
                        self.reconcile().await;
                    }
                    Err(e) => log::warn!("remote: the PIN was not set: {e}"),
                }
            }
            Command::ForgetTokens => match &self.server {
                Some(server) => server.forget_tokens(),
                None => {
                    let path = store_path();
                    let mut store = Store::load(&path);
                    store.forget_tokens();
                    if let Err(e) = store.save(&path) {
                        log::warn!("remote: cannot save {}: {e}", path.display());
                    }
                }
            },
            Command::Stop(_) => {}
        }
    }

    fn event(&mut self, event: ServerEvent) {
        log::info!("remote: {event:?}");
        match event {
            ServerEvent::PairRequest { client_id, name, code, .. } => {
                self.pending = Some(client_id);
                if let Some(p) = &mut self.pairing {
                    p.request = Some((name, code));
                }
            }
            ServerEvent::Connected { device_id } => {
                self.connected.insert(device_id);
            }
            ServerEvent::Disconnected { device_id } => {
                self.connected.remove(&device_id);
                self.viewing.remove(&device_id);
            }
            ServerEvent::Viewing { device_id, session } => match session {
                Some(s) => {
                    self.viewing.insert(device_id, s);
                }
                None => {
                    self.viewing.remove(&device_id);
                }
            },
            ServerEvent::Locked { .. } => {}
        }
    }

    /// Starts or stops the server to match the settings, the PIN and who may serve.
    async fn reconcile(&mut self) {
        let want = self.enabled && has_pin(&store_path());
        // a new computer name shows in the next pairing link: the server starts over with it
        if self.server.is_some() && self.started_name != self.resolved_name() {
            self.stop_server().await;
        }
        match (want, self.server.is_some()) {
            (true, false) => match may_serve() {
                Some(lock) => {
                    self.standby = false;
                    match self.start().await {
                        Ok(server) => {
                            log::info!("remote: serving as {} ({})", self.resolved_name(), server.id());
                            self.started_name = self.resolved_name();
                            self.server = Some(server);
                            self.lock = Some(lock);
                            self.error = None;
                        }
                        Err(e) => {
                            let text = e.to_string();
                            if self.error.as_deref() != Some(text.as_str()) {
                                log::warn!("remote: the server did not start: {text}");
                            }
                            self.error = Some(text);
                        }
                    }
                }
                None => self.standby = true,
            },
            (false, true) => self.stop_server().await,
            (false, false) => {
                self.standby = false;
                self.error = None;
            }
            (true, true) => {}
        }
    }

    fn resolved_name(&self) -> String {
        if self.name.trim().is_empty() { computer_name() } else { self.name.trim().to_string() }
    }

    async fn start(&self) -> anyhow::Result<Server> {
        let key = secret::load_or_create_key(&key_path());
        Server::start(key, store_path(), self.resolved_name(), self.bridge.clone(), self.events_tx.clone()).await
    }

    /// Closes every connection and the endpoint, and lets go of the right to serve.
    async fn stop_server(&mut self) {
        if let Some(server) = self.server.take() {
            server.shutdown().await;
            log::info!("remote: stopped");
        }
        self.lock = None;
        self.connected.clear();
        self.viewing.clear();
        self.pairing = None;
        self.pending = None;
    }

    async fn stop(&mut self) {
        self.stop_server().await;
        self.publish();
    }

    fn publish(&mut self) {
        let path = store_path();
        let store = Store::load(&path);
        let paired = match &self.server {
            Some(server) => server.devices(),
            None => store.devices.clone(),
        };
        let state = RemoteState {
            serving: self.server.is_some(),
            standby: self.standby,
            has_pin: store.pin.is_some(),
            devices: paired
                .into_iter()
                .map(|d| DeviceView {
                    connected: self.connected.contains(&d.id),
                    viewing: self.viewing.get(&d.id).cloned(),
                    id: d.id,
                    name: d.name,
                    kind: d.kind,
                    last_seen: d.last_seen,
                })
                .collect(),
            pairing: self.pairing.clone(),
            error: self.error.clone(),
        };
        if self.last.as_ref() != Some(&state) {
            self.last = Some(state.clone());
            let _ = self.ui.unbounded_send(Ui::State(state));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unique(name: &str) -> String {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        #[cfg(windows)]
        return format!("Local\\inalterm.remote.test.{name}.{}.{nanos:x}", std::process::id());
        #[cfg(not(windows))]
        return std::env::temp_dir()
            .join(format!("inalterm-remote-lock-{name}-{}-{nanos:x}", std::process::id()))
            .to_string_lossy()
            .into_owned();
    }

    /// Two inalterm processes (rustyfiles' "Open in inalterm" starts one each time): only one serves, and when it
    /// lets go the other can take over.
    #[test]
    fn second_process_does_not_serve() {
        let name = unique("second");
        let first = may_serve_with(false, &name);
        assert!(first.is_some(), "the first one serves");
        assert!(may_serve_with(false, &name).is_none(), "the second does not while the first holds it");
        drop(first);
        assert!(may_serve_with(false, &name).is_some(), "it takes over when the first is gone");
    }

    /// An elevated inalterm must not take the mutex, or a normal one could never serve.
    #[test]
    fn elevated_never_serves() {
        let name = unique("elevated");
        assert!(may_serve_with(true, &name).is_none());
        assert!(may_serve_with(false, &name).is_some(), "and it left the mutex free");
    }

    #[test]
    fn a_pin_can_be_set_while_serving_is_off() {
        let dir = std::env::temp_dir().join(format!("inalterm-remote-pin-{}", std::process::id()));
        let path = dir.join("remote.toml");
        assert!(!has_pin(&path));
        assert!(set_pin_in_file(&path, "12").is_err() && !has_pin(&path), "a short PIN is refused");
        set_pin_in_file(&path, "123456").unwrap();
        assert!(has_pin(&path));
        let store = inal_remote::store::Store::load(&path);
        let pin = store.pin.unwrap();
        assert_eq!(pin.key, inal_remote::auth::pin_key("123456", &pin.salt), "the same derivation the server uses");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
