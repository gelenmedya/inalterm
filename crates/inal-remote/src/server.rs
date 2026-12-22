//! The sharing side: an iroh endpoint that accepts only paired devices, pairs new ones, checks the PIN, lists the
//! computer's terminals and serves one stream per terminal a device views.
//!
//! Everything about the PC itself (its terminals, the session host) comes through the [`Bridge`] trait, so this
//! crate stays portable and testable without a window or a host.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use iroh::{
    Endpoint, SecretKey,
    endpoint::{Connection, Incoming, RecvStream, SendStream},
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::{JoinHandle, JoinSet},
    time::timeout,
};

use crate::{
    auth,
    proto::{Control, DeviceKind, TermMsg, TerminalInfo, read_msg, write_msg},
    link::PairLink,
    store::{Device, Store},
};

/// The protocol version in `Hello`.
pub const VERSION: u32 = 1;
/// How long a pairing link stays valid.
pub const PAIRING_TTL: Duration = Duration::from_secs(5 * 60);
/// How long the PC waits for the user to confirm or reject a pairing.
pub const CONFIRM_TIMEOUT: Duration = Duration::from_secs(2 * 60);
/// How long a device that is not yet authenticated may stay silent between steps.
const STEP_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the PIN answer may take (the user is typing it).
const PIN_TIMEOUT: Duration = Duration::from_secs(2 * 60);
/// Most remembered-PIN tokens kept per device (the oldest are dropped).
const MAX_TOKENS: usize = 8;

/// Application close codes the server uses.
pub mod close {
    /// Normal end (shutdown, disconnect by the PC, the device said goodbye).
    pub const NORMAL: u32 = 0;
    /// An endpoint id that is not paired and no pairing is open.
    pub const UNKNOWN: u32 = 1;
    /// Pairing refused (wrong secret, rejected on the PC) or no PIN is set.
    pub const REFUSED: u32 = 2;
    /// The PC ended this device's connection.
    pub const DISCONNECTED: u32 = 3;
    /// The device broke the protocol.
    pub const PROTOCOL: u32 = 4;
}

/// What the server needs from the PC.
pub trait Bridge: Send + Sync + 'static {
    /// Every terminal that can be viewed now.
    fn terminals(&self) -> Vec<TerminalInfo>;
    /// Starts viewing a terminal for `device` (a device name). Called on a blocking thread.
    fn open(&self, session: &str, device: &str) -> Result<Box<dyn BridgeSession>>;
    /// A device asked for a new tab with the default shell.
    fn new_tab(&self);
    /// A receiver whose value changes whenever the list of terminals (or anything in it) changes.
    fn changed(&self) -> watch::Receiver<u64>;
}

/// One device's view of one terminal.
///
/// `next` runs on its own thread and blocks; `input`, `resize` and `close` are called from other threads meanwhile,
/// so an implementation keeps its reader behind a lock of its own. `close` is called when the device stops
/// viewing (or vanishes); after it `next` must return `None` soon (within a few hundred milliseconds), and the
/// implementation must release its view of the terminal when dropped.
pub trait BridgeSession: Send + Sync + 'static {
    /// The host's snapshot of the screen; called once, before `next`.
    fn replay(&mut self) -> Vec<u8>;
    /// The next `Output`, `Size` or `Exit`; `None` when the view is over.
    fn next(&self) -> Option<TermMsg>;
    fn input(&self, bytes: Vec<u8>);
    fn resize(&self, cols: u16, rows: u16);
    /// Asks `next` to return `None` and the view to be released.
    fn close(&self) {}
}

/// What happened, for the PC's interface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServerEvent {
    /// A device is pairing: compare `code` with the one it shows, then `confirm_pairing`.
    PairRequest { client_id: String, name: String, kind: DeviceKind, code: String },
    /// A device passed the PIN (or token) check.
    Connected { device_id: String },
    /// A device that was `Connected` is gone.
    Disconnected { device_id: String },
    /// A device started (`Some`) or stopped (`None`) viewing a terminal.
    Viewing { device_id: String, session: Option<String> },
    /// A device is locked out for `secs` more seconds.
    Locked { device_id: String, secs: u64 },
}

/// Seconds since the Unix epoch.
pub fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

struct Pairing {
    secret: [u8; 32],
    deadline: Instant,
}

struct ConnEntry {
    /// The remote endpoint id.
    remote: String,
    conn: Connection,
}

struct State {
    store: Store,
    pairing: Option<Pairing>,
    confirms: HashMap<String, oneshot::Sender<bool>>,
    conns: HashMap<u64, ConnEntry>,
    next_conn: u64,
}

struct Shared {
    endpoint: Endpoint,
    id: String,
    name: String,
    store_path: PathBuf,
    bridge: Arc<dyn Bridge>,
    events: mpsc::UnboundedSender<ServerEvent>,
    state: Mutex<State>,
}

impl Shared {
    fn emit(&self, e: ServerEvent) {
        let _ = self.events.send(e);
    }

    fn save(&self, st: &State) {
        // the computers this one connects to are kept by the client side (the file, not this copy, is their truth)
        let mut store = st.store.clone();
        store.computers = Store::load(&self.store_path).computers;
        if let Err(e) = store.save(&self.store_path) {
            eprintln!("inal-remote: cannot save {}: {e}", self.store_path.display());
        }
    }

    fn close_where(&self, code: u32, reason: &[u8], pick: impl Fn(&ConnEntry) -> bool) {
        let st = self.state.lock().unwrap();
        for entry in st.conns.values().filter(|c| pick(c)) {
            entry.conn.close(code.into(), reason);
        }
    }
}

/// The running server.
pub struct Server {
    shared: Arc<Shared>,
    stop: watch::Sender<bool>,
    task: Option<JoinHandle<()>>,
}

impl Server {
    /// Starts the production server: an iroh endpoint on n0's defaults (or the store's relay when set), with LAN
    /// discovery, on the secret `key`. `store_path` is `remote.toml`.
    pub async fn start(
        key: SecretKey,
        store_path: PathBuf,
        name: String,
        bridge: Arc<dyn Bridge>,
        events: mpsc::UnboundedSender<ServerEvent>,
    ) -> Result<Server> {
        let relay = Store::load(&store_path).relay;
        let endpoint = crate::bind_endpoint(key, relay.as_deref(), true, true).await?;
        // the computer's name rides along in the LAN announcement, so another inalterm lists it by name
        if let Ok(user_data) = name.parse::<iroh::endpoint_info::UserData>() {
            endpoint.set_user_data_for_address_lookup(Some(user_data));
        }
        Server::start_with(endpoint, store_path, name, bridge, events).await
    }

    /// Starts on an endpoint the caller built (it must accept `proto::ALPN`); tests use this with loopback sockets.
    pub async fn start_with(
        endpoint: Endpoint,
        store_path: PathBuf,
        name: String,
        bridge: Arc<dyn Bridge>,
        events: mpsc::UnboundedSender<ServerEvent>,
    ) -> Result<Server> {
        let store = Store::load(&store_path);
        let shared = Arc::new(Shared {
            id: endpoint.id().to_string(),
            endpoint,
            name,
            store_path,
            bridge,
            events,
            state: Mutex::new(State { store, pairing: None, confirms: HashMap::new(), conns: HashMap::new(), next_conn: 0 }),
        });
        let (stop, stopped) = watch::channel(false);
        let task = tokio::spawn(accept_loop(shared.clone(), stopped));
        Ok(Server { shared, stop, task: Some(task) })
    }

    /// Where devices can reach this computer.
    pub fn addr(&self) -> iroh::EndpointAddr {
        self.shared.endpoint.addr()
    }

    /// This computer's endpoint id as a string.
    pub fn id(&self) -> &str {
        &self.shared.id
    }

    /// A snapshot of the paired devices.
    pub fn devices(&self) -> Vec<Device> {
        self.shared.state.lock().unwrap().store.devices.clone()
    }

    /// Opens pairing for 5 minutes (one use); a new call replaces the previous link.
    pub fn begin_pairing(&self) -> PairLink {
        self.begin_pairing_for(PAIRING_TTL)
    }

    /// Like `begin_pairing` with a chosen lifetime (tests use zero to get an expired link).
    pub fn begin_pairing_for(&self, ttl: Duration) -> PairLink {
        let mut secret = [0u8; 32];
        rand::fill(&mut secret);
        self.shared.state.lock().unwrap().pairing = Some(Pairing { secret, deadline: Instant::now() + ttl });
        PairLink { server: self.addr(), secret, name: self.shared.name.clone(), expires: unix_now() + ttl.as_secs() }
    }

    /// Cancels an open pairing link.
    pub fn cancel_pairing(&self) {
        self.shared.state.lock().unwrap().pairing = None;
    }

    /// The user's answer to a `PairRequest`.
    pub fn confirm_pairing(&self, client_id: &str, accept: bool) {
        let tx = self.shared.state.lock().unwrap().confirms.remove(client_id);
        if let Some(tx) = tx {
            let _ = tx.send(accept);
        }
    }

    /// Ends every connection of a device now (it stays paired).
    pub fn disconnect(&self, device_id: &str) {
        self.shared.close_where(close::DISCONNECTED, b"disconnected", |c| c.remote == device_id);
    }

    /// Unpairs a device and ends its connections.
    pub fn remove(&self, device_id: &str) {
        {
            let mut st = self.shared.state.lock().unwrap();
            st.store.devices.retain(|d| d.id != device_id);
            self.shared.save(&st);
        }
        self.disconnect(device_id);
    }

    /// Sets the PIN (4 to 8 digits) and invalidates every remembered-PIN token.
    pub fn set_pin(&self, pin: &str) -> Result<()> {
        // (the Argon2 derivation runs before the lock is taken: it takes a moment)
        let mut next = Store::default();
        next.set_pin(pin)?;
        let mut st = self.shared.state.lock().unwrap();
        st.store.pin = next.pin;
        st.store.forget_tokens();
        self.shared.save(&st);
        Ok(())
    }

    /// Invalidates every remembered-PIN token (devices must type the PIN again).
    pub fn forget_tokens(&self) {
        let mut st = self.shared.state.lock().unwrap();
        st.store.forget_tokens();
        self.shared.save(&st);
    }

    /// Closes every connection, stops accepting and closes the endpoint.
    pub async fn shutdown(mut self) {
        let _ = self.stop.send(true);
        self.shared.close_where(close::NORMAL, b"shutdown", |_| true);
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
        self.shared.endpoint.close().await;
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
        self.shared.close_where(close::NORMAL, b"shutdown", |_| true);
    }
}

async fn accept_loop(shared: Arc<Shared>, mut stop: watch::Receiver<bool>) {
    let mut set: JoinSet<()> = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = stop.changed() => break,
            incoming = shared.endpoint.accept() => match incoming {
                Some(incoming) => {
                    set.spawn(handle(shared.clone(), incoming));
                }
                None => break,
            },
            Some(_) = set.join_next(), if !set.is_empty() => {}
        }
    }
    shared.close_where(close::NORMAL, b"shutdown", |_| true);
    // every handler ends when its connection closes; give them a moment to report, then cut what is left
    let _ = timeout(Duration::from_secs(3), async { while set.join_next().await.is_some() {} }).await;
    set.shutdown().await;
}

/// Registers a connection while it lives.
struct Registered {
    shared: Arc<Shared>,
    id: u64,
}

impl Drop for Registered {
    fn drop(&mut self) {
        self.shared.state.lock().unwrap().conns.remove(&self.id);
    }
}

async fn handle(shared: Arc<Shared>, incoming: Incoming) {
    let Ok(conn) = incoming.await else { return };
    let remote = conn.remote_id().to_string();
    let (known, pairing_open) = {
        let st = shared.state.lock().unwrap();
        (
            st.store.devices.iter().any(|d| d.id == remote),
            st.pairing.as_ref().is_some_and(|p| Instant::now() < p.deadline),
        )
    };
    if !known && !pairing_open {
        // before any application data: nothing is read from this connection
        conn.close(close::UNKNOWN.into(), b"unknown device");
        return;
    }
    let id = {
        let mut st = shared.state.lock().unwrap();
        st.next_conn += 1;
        let id = st.next_conn;
        st.conns.insert(id, ConnEntry { remote: remote.clone(), conn: conn.clone() });
        id
    };
    let _registered = Registered { shared: shared.clone(), id };
    let mut connected = false;
    let result = session(&shared, &conn, &remote, known, &mut connected).await;
    if connected {
        shared.emit(ServerEvent::Disconnected { device_id: remote.clone() });
    }
    match result {
        Ok(()) => conn.close(close::NORMAL.into(), b""),
        Err(_) => conn.close(close::PROTOCOL.into(), b"protocol"),
    }
}

/// Reads one control message within `limit`.
async fn control(recv: &mut RecvStream, limit: Duration) -> Result<Control> {
    timeout(limit, read_msg::<Control>(recv)).await.context("timed out")??.context("the device hung up")
}

/// Finishes a stream, waits (briefly) until the device has read it, then closes the connection with `code`.
async fn finish_and_close(conn: &Connection, send: &mut SendStream, code: u32, reason: &[u8]) {
    let _ = send.finish();
    let _ = timeout(Duration::from_secs(2), send.stopped()).await;
    conn.close(code.into(), reason);
}

async fn session(shared: &Arc<Shared>, conn: &Connection, remote: &str, known: bool, connected: &mut bool) -> Result<()> {
    let (mut send, mut recv) = timeout(STEP_TIMEOUT, conn.accept_bi()).await.context("no control stream")??;
    let Control::Hello { version, name, kind } = control(&mut recv, STEP_TIMEOUT).await? else {
        bail!("expected Hello");
    };
    if version != VERSION {
        bail!("unsupported version {version}");
    }

    if !known {
        let Control::PairStart { secret } = control(&mut recv, STEP_TIMEOUT).await? else { bail!("expected PairStart") };
        // the link is used up the moment the right secret arrives; a wrong secret leaves it open
        let claimed = {
            let mut st = shared.state.lock().unwrap();
            let right = st.pairing.as_ref().is_some_and(|p| {
                Instant::now() < p.deadline && auth::proof_eq(&p.secret, &secret)
            });
            if right {
                st.pairing = None;
            }
            right
        };
        if !claimed {
            conn.close(close::UNKNOWN.into(), b"bad pairing secret");
            return Ok(());
        }
        let code = auth::pair_code(&shared.id, remote, &secret);
        write_msg(&mut send, &Control::PairCode { code: code.clone() }).await?;
        let (tx, rx) = oneshot::channel();
        shared.state.lock().unwrap().confirms.insert(remote.to_string(), tx);
        shared.emit(ServerEvent::PairRequest { client_id: remote.to_string(), name: name.clone(), kind, code });
        let accepted = matches!(timeout(CONFIRM_TIMEOUT, rx).await, Ok(Ok(true)));
        shared.state.lock().unwrap().confirms.remove(remote);
        write_msg(&mut send, &Control::PairResult { ok: accepted }).await?;
        if !accepted {
            finish_and_close(conn, &mut send, close::REFUSED, b"pairing refused").await;
            return Ok(());
        }
        let now = unix_now();
        let mut st = shared.state.lock().unwrap();
        if !st.store.devices.iter().any(|d| d.id == remote) {
            st.store.devices.push(Device {
                id: remote.to_string(),
                name: name.clone(),
                kind,
                paired_at: now,
                last_seen: now,
                token_hashes: Vec::new(),
                failures: 0,
                locked_until: 0,
            });
        }
        shared.save(&st);
    }

    if !authenticate(shared, conn, remote, &mut send, &mut recv).await? {
        return Ok(());
    }

    {
        let mut st = shared.state.lock().unwrap();
        if let Some(d) = st.store.devices.iter_mut().find(|d| d.id == remote) {
            d.last_seen = unix_now();
        }
        shared.save(&st);
    }
    *connected = true;
    shared.emit(ServerEvent::Connected { device_id: remote.to_string() });
    serve(shared, conn, remote, send, recv).await
}

/// The PIN / token step. `true` once the device is in.
async fn authenticate(
    shared: &Arc<Shared>,
    conn: &Connection,
    remote: &str,
    send: &mut SendStream,
    recv: &mut RecvStream,
) -> Result<bool> {
    loop {
        let now = unix_now();
        let (pin, has_tokens, locked) = {
            let st = shared.state.lock().unwrap();
            let dev = st.store.devices.iter().find(|d| d.id == remote).context("not paired")?;
            (st.store.pin.clone(), !dev.token_hashes.is_empty(), auth::is_locked(dev, now))
        };
        if let Some(left) = locked {
            write_msg(send, &Control::AuthResult { ok: false, token: None, locked_secs: left as u32 }).await?;
            shared.emit(ServerEvent::Locked { device_id: remote.to_string(), secs: left });
            finish_and_close(conn, send, close::NORMAL, b"locked").await;
            return Ok(false);
        }
        let Some(pin) = pin else {
            write_msg(send, &Control::AuthResult { ok: false, token: None, locked_secs: 0 }).await?;
            finish_and_close(conn, send, close::REFUSED, b"no PIN set").await;
            return Ok(false);
        };
        let mut nonce = [0u8; 32];
        rand::fill(&mut nonce);
        write_msg(send, &Control::AuthChallenge { salt: pin.salt, nonce, token_ok: has_tokens }).await?;
        match control(recv, PIN_TIMEOUT).await? {
            Control::AuthToken { token } => {
                let hash = auth::token_hash(&token);
                let ok = {
                    let st = shared.state.lock().unwrap();
                    st.store.devices.iter().find(|d| d.id == remote).is_some_and(|d| d.token_hashes.contains(&hash))
                };
                // a token is 32 random bytes: a wrong one is no guess worth counting
                write_msg(send, &Control::AuthResult { ok, token: None, locked_secs: 0 }).await?;
                if ok {
                    return Ok(true);
                }
            }
            Control::AuthPin { proof, remember } => {
                let expected = auth::proof(&pin.key, &nonce, remote);
                if auth::proof_eq(&expected, &proof) {
                    let token = remember.then(|| {
                        let mut t = [0u8; 32];
                        rand::fill(&mut t);
                        t
                    });
                    {
                        let mut st = shared.state.lock().unwrap();
                        if let Some(d) = st.store.devices.iter_mut().find(|d| d.id == remote) {
                            auth::register_success(d);
                            if let Some(t) = &token {
                                d.token_hashes.push(auth::token_hash(t));
                                let extra = d.token_hashes.len().saturating_sub(MAX_TOKENS);
                                d.token_hashes.drain(..extra);
                            }
                        }
                        shared.save(&st);
                    }
                    write_msg(send, &Control::AuthResult { ok: true, token, locked_secs: 0 }).await?;
                    return Ok(true);
                }
                let now = unix_now();
                let left = {
                    let mut st = shared.state.lock().unwrap();
                    let mut left = None;
                    if let Some(d) = st.store.devices.iter_mut().find(|d| d.id == remote) {
                        auth::register_failure(d, now);
                        left = auth::is_locked(d, now);
                    }
                    shared.save(&st);
                    left
                };
                write_msg(send, &Control::AuthResult { ok: false, token: None, locked_secs: left.unwrap_or(0) as u32 }).await?;
                if let Some(left) = left {
                    shared.emit(ServerEvent::Locked { device_id: remote.to_string(), secs: left });
                    finish_and_close(conn, send, close::NORMAL, b"locked").await;
                    return Ok(false);
                }
            }
            _ => bail!("expected an answer to the challenge"),
        }
    }
}

/// After the device is in: pushes the list, handles control messages and terminal streams.
async fn serve(shared: &Arc<Shared>, conn: &Connection, remote: &str, send: SendStream, recv: RecvStream) -> Result<()> {
    let pusher = tokio::spawn(push_terminals(shared.bridge.clone(), send));
    let name = {
        let st = shared.state.lock().unwrap();
        st.store.devices.iter().find(|d| d.id == remote).map(|d| d.name.clone()).unwrap_or_default()
    };
    let ctl = control_loop(shared.bridge.clone(), recv);
    tokio::pin!(ctl);
    let mut views: JoinSet<()> = JoinSet::new();
    loop {
        tokio::select! {
            _ = &mut ctl => break,
            accepted = conn.accept_bi() => match accepted {
                Ok((s, r)) => {
                    views.spawn(terminal(shared.clone(), remote.to_string(), name.clone(), s, r));
                }
                Err(_) => break,
            },
            Some(_) = views.join_next(), if !views.is_empty() => {}
        }
    }
    pusher.abort();
    // every view releases its terminal (and reports `Viewing { None }`) before the caller reports `Disconnected`
    views.shutdown().await;
    Ok(())
}

async fn push_terminals(bridge: Arc<dyn Bridge>, mut send: SendStream) {
    let mut changed = bridge.changed();
    loop {
        let b = bridge.clone();
        let Ok(list) = tokio::task::spawn_blocking(move || b.terminals()).await else { return };
        if write_msg(&mut send, &Control::Terminals(list)).await.is_err() {
            return;
        }
        if changed.changed().await.is_err() {
            return;
        }
    }
}

async fn control_loop(bridge: Arc<dyn Bridge>, mut recv: RecvStream) {
    loop {
        match read_msg::<Control>(&mut recv).await {
            Ok(Some(Control::NewTab)) => {
                let b = bridge.clone();
                let _ = tokio::task::spawn_blocking(move || b.new_tab()).await;
            }
            Ok(Some(Control::Bye)) | Ok(None) | Err(_) => return,
            Ok(Some(_)) => {}
        }
    }
}

/// Reports the end of a view however the task ends (finished, failed or cut off).
struct ViewGuard {
    shared: Arc<Shared>,
    device_id: String,
    session: Arc<dyn BridgeSession>,
}

impl Drop for ViewGuard {
    fn drop(&mut self) {
        self.session.close();
        self.shared.emit(ServerEvent::Viewing { device_id: self.device_id.clone(), session: None });
    }
}

async fn terminal(shared: Arc<Shared>, device_id: String, device_name: String, mut send: SendStream, mut recv: RecvStream) {
    let _ = terminal_inner(&shared, &device_id, &device_name, &mut send, &mut recv).await;
    let _ = send.finish();
}

async fn terminal_inner(
    shared: &Arc<Shared>,
    device_id: &str,
    device_name: &str,
    send: &mut SendStream,
    recv: &mut RecvStream,
) -> Result<()> {
    let Some(TermMsg::Open { session, cols, rows }) = timeout(STEP_TIMEOUT, read_msg::<TermMsg>(recv)).await.context("timed out")?? else {
        bail!("expected Open");
    };
    let bridge = shared.bridge.clone();
    let (sess, dev) = (session.clone(), device_name.to_string());
    let opened = tokio::task::spawn_blocking(move || -> Result<_> {
        let mut s = bridge.open(&sess, &dev)?;
        // opening takes the terminal to this device's size (the last device used sets it); the program redraws for it
        if cols > 0 && rows > 0 {
            s.resize(cols, rows);
        }
        let replay = s.replay();
        Ok((s, replay))
    })
    .await?;
    let (view, replay) = match opened {
        Ok(v) => v,
        Err(_) => {
            write_msg(send, &TermMsg::Exit(None)).await?;
            return Ok(());
        }
    };
    let view: Arc<dyn BridgeSession> = Arc::from(view);
    let _guard = ViewGuard { shared: shared.clone(), device_id: device_id.to_string(), session: view.clone() };
    shared.emit(ServerEvent::Viewing { device_id: device_id.to_string(), session: Some(session) });
    write_msg(send, &TermMsg::Replay(replay)).await?;

    // output: a thread blocks in `next` and hands messages over
    let (tx, mut rx) = mpsc::channel::<TermMsg>(256);
    let reader = view.clone();
    std::thread::Builder::new().name("remote-terminal".into()).spawn(move || {
        loop {
            match reader.next() {
                Some(m) => {
                    let last = matches!(m, TermMsg::Exit(_));
                    if tx.blocking_send(m).is_err() || last {
                        return;
                    }
                }
                None => {
                    let _ = tx.blocking_send(TermMsg::Exit(None));
                    return;
                }
            }
        }
    })?;

    let inbound = async {
        loop {
            match read_msg::<TermMsg>(recv).await {
                Ok(Some(TermMsg::Input(bytes))) => view.input(bytes),
                Ok(Some(TermMsg::Resize { cols, rows })) => view.resize(cols, rows),
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => return,
            }
        }
    };
    let outbound = async {
        while let Some(m) = rx.recv().await {
            let done = matches!(m, TermMsg::Exit(_));
            if write_msg(send, &m).await.is_err() || done {
                return;
            }
        }
    };
    tokio::pin!(inbound, outbound);
    tokio::select! {
        _ = &mut inbound => {}
        _ = &mut outbound => {}
    }
    Ok(())
}
