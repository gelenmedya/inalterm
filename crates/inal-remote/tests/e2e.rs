//! End-to-end tests of the server and client: two iroh endpoints in one process, bound to loopback, finding each
//! other through an in-memory address lookup, with a fake bridge that echoes input back as output. No network.

use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc as std_mpsc,
    },
    time::Duration,
};

use inal_remote::{
    auth,
    client::{AuthOutcome, Client},
    link::PairLink,
    proto::{ALPN, DeviceKind, TermMsg, TerminalInfo},
    server::{Bridge, BridgeSession, Server, ServerEvent},
    store::Store,
};
use iroh::{
    Endpoint, EndpointAddr, RelayMode, SecretKey, address_lookup::memory::MemoryLookup, endpoint::presets,
};
use tokio::{
    sync::{mpsc, watch},
    time::timeout,
};

const WAIT: Duration = Duration::from_secs(20);
const PIN: &str = "4821";

// ---------------------------------------------------------------- the fake PC

struct FakeBridge {
    terms: Mutex<Vec<TerminalInfo>>,
    changed: watch::Sender<u64>,
    new_tabs: AtomicUsize,
    resizes: Arc<Mutex<Vec<(u16, u16)>>>,
    live: Arc<AtomicUsize>,
}

impl FakeBridge {
    fn new() -> Arc<FakeBridge> {
        Arc::new(FakeBridge {
            terms: Mutex::new(vec![info("s1", "claude")]),
            changed: watch::channel(0).0,
            new_tabs: AtomicUsize::new(0),
            resizes: Arc::new(Mutex::new(Vec::new())),
            live: Arc::new(AtomicUsize::new(0)),
        })
    }

    fn set_terminals(&self, list: Vec<TerminalInfo>) {
        *self.terms.lock().unwrap() = list;
        self.changed.send_modify(|v| *v += 1);
    }
}

fn info(session: &str, title: &str) -> TerminalInfo {
    TerminalInfo { session: session.into(), title: title.into(), shell: "pwsh".into(), cols: 100, rows: 30, ..Default::default() }
}

impl Bridge for FakeBridge {
    fn terminals(&self) -> Vec<TerminalInfo> {
        self.terms.lock().unwrap().clone()
    }

    fn open(&self, session: &str, _device: &str) -> anyhow::Result<Box<dyn BridgeSession>> {
        if !self.terms.lock().unwrap().iter().any(|t| t.session == session) {
            anyhow::bail!("no such session");
        }
        let (tx, rx) = std_mpsc::channel();
        self.live.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(FakeSession {
            session: session.to_string(),
            tx: Mutex::new(tx),
            rx: Mutex::new(rx),
            closed: AtomicBool::new(false),
            resizes: self.resizes.clone(),
            live: self.live.clone(),
        }))
    }

    fn new_tab(&self) {
        self.new_tabs.fetch_add(1, Ordering::SeqCst);
    }

    fn changed(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }
}

struct FakeSession {
    session: String,
    tx: Mutex<std_mpsc::Sender<TermMsg>>,
    rx: Mutex<std_mpsc::Receiver<TermMsg>>,
    closed: AtomicBool,
    resizes: Arc<Mutex<Vec<(u16, u16)>>>,
    live: Arc<AtomicUsize>,
}

impl Drop for FakeSession {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Ordering::SeqCst);
    }
}

impl BridgeSession for FakeSession {
    fn replay(&mut self) -> Vec<u8> {
        format!("replay:{}", self.session).into_bytes()
    }

    fn next(&self) -> Option<TermMsg> {
        let rx = self.rx.lock().unwrap();
        loop {
            if self.closed.load(Ordering::SeqCst) {
                return None;
            }
            match rx.recv_timeout(Duration::from_millis(10)) {
                Ok(m) => return Some(m),
                Err(std_mpsc::RecvTimeoutError::Timeout) => {}
                Err(std_mpsc::RecvTimeoutError::Disconnected) => return None,
            }
        }
    }

    fn input(&self, bytes: Vec<u8>) {
        let _ = self.tx.lock().unwrap().send(TermMsg::Output(bytes));
    }

    fn resize(&self, cols: u16, rows: u16) {
        self.resizes.lock().unwrap().push((cols, rows));
        let _ = self.tx.lock().unwrap().send(TermMsg::Size { cols, rows });
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

// ---------------------------------------------------------------- harness

struct Pc {
    server: Option<Server>,
    events: mpsc::UnboundedReceiver<ServerEvent>,
    bridge: Arc<FakeBridge>,
    store_path: PathBuf,
    addr: EndpointAddr,
    lookup: MemoryLookup,
    id: String,
}

fn temp_store(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("inal-remote-e2e-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("remote.toml")
}

async fn loopback_endpoint(key: SecretKey, serve: bool, lookup: &MemoryLookup) -> (Endpoint, SocketAddr) {
    let mut b = Endpoint::builder(presets::Minimal)
        .secret_key(key)
        .relay_mode(RelayMode::Disabled)
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0")
        .unwrap()
        .address_lookup(lookup.clone());
    if serve {
        b = b.alpns(vec![ALPN.to_vec()]);
    }
    let ep = b.bind().await.unwrap();
    let sock = ep.bound_sockets().into_iter().find(|s| s.is_ipv4()).unwrap();
    (ep, sock)
}

async fn start_pc(tag: &str, with_pin: bool) -> Pc {
    let lookup = MemoryLookup::new();
    let key = SecretKey::generate();
    let (ep, sock) = loopback_endpoint(key, true, &lookup).await;
    let addr = EndpointAddr::new(ep.id()).with_ip_addr(sock);
    lookup.add_endpoint_info(addr.clone());
    let (tx, events) = mpsc::unbounded_channel();
    let bridge = FakeBridge::new();
    let store_path = temp_store(tag);
    let id = ep.id().to_string();
    let server = Server::start_with(ep, store_path.clone(), "Test PC".into(), bridge.clone(), tx).await.unwrap();
    if with_pin {
        server.set_pin(PIN).unwrap();
    }
    Pc { server: Some(server), events, bridge, store_path, addr, lookup, id }
}

impl Pc {
    fn server(&self) -> &Server {
        self.server.as_ref().unwrap()
    }

    async fn event(&mut self) -> ServerEvent {
        timeout(WAIT, self.events.recv()).await.expect("an event in time").expect("event channel open")
    }

    /// Waits for an event the predicate picks, skipping others.
    async fn event_where(&mut self, pick: impl Fn(&ServerEvent) -> bool) -> ServerEvent {
        loop {
            let e = self.event().await;
            if pick(&e) {
                return e;
            }
        }
    }

    fn assert_no_event(&mut self) {
        assert_eq!(self.events.try_recv().ok(), None, "no event expected");
    }

    async fn client(&self, key: SecretKey, name: &str) -> Client {
        let (ep, _) = loopback_endpoint(key, false, &self.lookup).await;
        // the address is resolved by the in-memory lookup: only the id is given
        Client::connect_with(ep, EndpointAddr::new(self.addr.id), name.into(), DeviceKind::Phone).await.unwrap()
    }

    fn link(&self) -> PairLink {
        self.server().begin_pairing()
    }
}

/// Pairs a fresh device (accepting on the PC side) and returns its key, still connected and past pairing.
async fn pair_device(pc: &mut Pc, name: &str) -> (SecretKey, Client) {
    let key = SecretKey::generate();
    let link = pc.link();
    let mut c = pc.client(key.clone(), name).await;
    let code = c.pair(&link).await.unwrap();
    let ev = pc.event_where(|e| matches!(e, ServerEvent::PairRequest { .. })).await;
    let ServerEvent::PairRequest { client_id, code: pc_code, .. } = ev else { unreachable!() };
    assert_eq!(code, pc_code);
    pc.server().confirm_pairing(&client_id, true);
    assert!(c.pair_result().await.unwrap());
    (key, c)
}

/// A paired device whose connection is dropped, ready to connect again.
async fn paired_key(pc: &mut Pc, name: &str) -> SecretKey {
    let (key, c) = pair_device(pc, name).await;
    drop(c);
    key
}

async fn login(pc: &Pc, key: &SecretKey, pin: &str, remember: bool) -> (Client, AuthOutcome) {
    let mut c = pc.client(key.clone(), "Phone").await;
    let out = timeout(WAIT, c.auth(Some(pin), None, remember)).await.expect("auth in time").unwrap();
    (c, out)
}

// ---------------------------------------------------------------- tests

#[tokio::test]
async fn unknown_device_is_dropped() {
    let mut pc = start_pc("unknown", true).await;
    let mut c = pc.client(SecretKey::generate(), "Stranger").await;
    let res = timeout(WAIT, c.auth(Some(PIN), None, false)).await.expect("no hang");
    assert!(res.is_err(), "an unknown device never gets an auth challenge");
    assert_eq!(timeout(WAIT, c.closed_code()).await.unwrap(), Some(1), "closed with code 1");
    pc.assert_no_event();
    assert!(Store::load(&pc.store_path).devices.is_empty());
}

#[tokio::test]
async fn pairing_with_matching_code() {
    let mut pc = start_pc("pair-ok", true).await;
    let key = SecretKey::generate();
    let link = pc.link();
    let mut c = pc.client(key.clone(), "My Phone").await;
    let code = c.pair(&link).await.unwrap();
    assert_eq!(code.len(), 6);
    let ev = pc.event_where(|e| matches!(e, ServerEvent::PairRequest { .. })).await;
    let ServerEvent::PairRequest { client_id, name, kind, code: pc_code } = ev else { unreachable!() };
    assert_eq!(client_id, key.public().to_string());
    assert_eq!(name, "My Phone");
    assert_eq!(kind, DeviceKind::Phone);
    assert_eq!(pc_code, code, "both sides show the same six digits");
    assert_eq!(code, auth::pair_code(&pc.id, &client_id, &link.secret));
    pc.server().confirm_pairing(&client_id, true);
    assert!(c.pair_result().await.unwrap());
    let store = Store::load(&pc.store_path);
    assert_eq!(store.devices.len(), 1);
    assert_eq!(store.devices[0].id, client_id);
    assert_eq!(store.devices[0].name, "My Phone");
    // the link was one use: a second device cannot reuse it
    let mut other = pc.client(SecretKey::generate(), "Other").await;
    assert!(timeout(WAIT, other.pair(&link)).await.expect("no hang").is_err());
}

#[tokio::test]
async fn pairing_rejected_on_pc() {
    let mut pc = start_pc("pair-no", true).await;
    let key = SecretKey::generate();
    let link = pc.link();
    let mut c = pc.client(key.clone(), "Phone").await;
    c.pair(&link).await.unwrap();
    let ServerEvent::PairRequest { client_id, .. } = pc.event_where(|e| matches!(e, ServerEvent::PairRequest { .. })).await else {
        unreachable!()
    };
    pc.server().confirm_pairing(&client_id, false);
    assert!(!c.pair_result().await.unwrap());
    assert!(Store::load(&pc.store_path).devices.is_empty(), "nothing stored");
    // and it is not paired afterwards: the connection is refused as unknown
    let mut again = pc.client(key, "Phone").await;
    assert!(timeout(WAIT, again.auth(Some(PIN), None, false)).await.expect("no hang").is_err());
}

#[tokio::test]
async fn expired_pairing_link_fails() {
    let pc = start_pc("pair-expired", true).await;
    let link = pc.server().begin_pairing_for(Duration::ZERO);
    let mut c = pc.client(SecretKey::generate(), "Phone").await;
    let res = timeout(WAIT, c.pair(&link)).await.expect("no hang");
    assert!(res.is_err(), "an expired link pairs nothing");
    assert!(Store::load(&pc.store_path).devices.is_empty());
}

#[tokio::test]
async fn pin_right_then_token_remembered() {
    let mut pc = start_pc("token", true).await;
    let key = paired_key(&mut pc, "Phone").await;

    let (mut c, out) = login(&pc, &key, PIN, true).await;
    assert!(out.ok);
    let token = out.token.expect("remember gives a token");
    assert_eq!(out.locked_secs, 0);
    let ServerEvent::Connected { device_id } = pc.event_where(|e| matches!(e, ServerEvent::Connected { .. })).await else {
        unreachable!()
    };
    assert_eq!(device_id, key.public().to_string());
    let terms = timeout(WAIT, c.terminals()).await.unwrap().unwrap();
    assert_eq!(terms, vec![info("s1", "claude")]);
    let store = Store::load(&pc.store_path);
    assert_eq!(store.devices[0].token_hashes, vec![auth::token_hash(&token)], "only its hash is kept");
    drop(c);

    // later: the token instead of the PIN
    let mut c2 = pc.client(key.clone(), "Phone").await;
    let out2 = timeout(WAIT, c2.auth(None, Some(token), false)).await.unwrap().unwrap();
    assert!(out2.ok);
    assert!(out2.token.is_none());
    // a wrong token falls back to the PIN in the same call
    let mut c3 = pc.client(key.clone(), "Phone").await;
    let out3 = timeout(WAIT, c3.auth(Some(PIN), Some([9; 32]), false)).await.unwrap().unwrap();
    assert!(out3.ok);
    // and a wrong token alone is a plain failure, not a lockout
    let mut c4 = pc.client(key.clone(), "Phone").await;
    let out4 = timeout(WAIT, c4.auth(None, Some([9; 32]), false)).await.unwrap().unwrap();
    assert!(!out4.ok);
    assert_eq!(out4.locked_secs, 0);
    assert_eq!(Store::load(&pc.store_path).devices[0].failures, 0);
}

#[tokio::test]
async fn pin_wrong_reports_failure() {
    let mut pc = start_pc("wrong", true).await;
    let key = paired_key(&mut pc, "Phone").await;
    let (mut c, out) = login(&pc, &key, "0000", true).await;
    assert!(!out.ok);
    assert!(out.token.is_none());
    assert_eq!(out.locked_secs, 0);
    assert_eq!(Store::load(&pc.store_path).devices[0].failures, 1);
    // the same connection may try again with the right PIN
    let again = timeout(WAIT, c.auth(Some(PIN), None, false)).await.unwrap().unwrap();
    assert!(again.ok);
    assert_eq!(Store::load(&pc.store_path).devices[0].failures, 0, "success clears the failures");
    // the PC never gets terminals before a right answer
    let (mut c2, _) = login(&pc, &key, "1111", false).await;
    assert!(timeout(WAIT, c2.terminals()).await.unwrap().is_err());
}

#[tokio::test]
async fn lockout_across_connections() {
    let mut pc = start_pc("lockout", true).await;
    let key = paired_key(&mut pc, "Phone").await;
    for i in 1..=5u32 {
        let (c, out) = login(&pc, &key, "0000", false).await;
        assert!(!out.ok);
        if i < 5 {
            assert_eq!(out.locked_secs, 0, "attempt {i}");
        } else {
            assert!(out.locked_secs > 0 && out.locked_secs <= 60, "the 5th wrong answer locks for a minute");
        }
        drop(c);
    }
    let ServerEvent::Locked { device_id, secs } = pc.event_where(|e| matches!(e, ServerEvent::Locked { .. })).await else {
        unreachable!()
    };
    assert_eq!(device_id, key.public().to_string());
    assert!(secs > 0 && secs <= 60);
    // even the right PIN is refused on a new connection while locked
    let (_c, out) = login(&pc, &key, PIN, false).await;
    assert!(!out.ok);
    assert!(out.locked_secs > 0);
    // the lock is in the store, so a restart keeps it
    let stored = Store::load(&pc.store_path);
    assert!(auth::is_locked(&stored.devices[0], inal_remote::server::unix_now()).is_some());
}

#[tokio::test]
async fn set_pin_invalidates_tokens() {
    let mut pc = start_pc("setpin", true).await;
    let key = paired_key(&mut pc, "Phone").await;
    let (_c, out) = login(&pc, &key, PIN, true).await;
    let token = out.token.unwrap();
    pc.server().set_pin("97531").unwrap();
    assert!(pc.server().set_pin("12").is_err(), "a bad PIN is refused");
    assert!(Store::load(&pc.store_path).devices[0].token_hashes.is_empty());
    let mut c = pc.client(key.clone(), "Phone").await;
    let out = timeout(WAIT, c.auth(None, Some(token), false)).await.unwrap().unwrap();
    assert!(!out.ok, "the old token is dead");
    let out = timeout(WAIT, c.auth(Some("97531"), None, true)).await.unwrap().unwrap();
    assert!(out.ok, "the new PIN works");
    // forget_tokens clears again
    let tok = out.token.unwrap();
    pc.server().forget_tokens();
    let mut c2 = pc.client(key.clone(), "Phone").await;
    assert!(!timeout(WAIT, c2.auth(None, Some(tok), false)).await.unwrap().unwrap().ok);
}

#[tokio::test]
async fn list_and_updates() {
    let mut pc = start_pc("list", true).await;
    let key = paired_key(&mut pc, "Phone").await;
    let (mut c, out) = login(&pc, &key, PIN, false).await;
    assert!(out.ok);
    let mut updates = c.updates();
    let first = timeout(WAIT, c.terminals()).await.unwrap().unwrap();
    assert_eq!(first.len(), 1);
    updates.mark_unchanged();
    pc.bridge.set_terminals(vec![info("s1", "claude"), info("s2", "pwsh")]);
    timeout(WAIT, updates.changed()).await.expect("a pushed update").unwrap();
    let now = updates.borrow().clone();
    assert_eq!(now.iter().map(|t| t.session.as_str()).collect::<Vec<_>>(), vec!["s1", "s2"]);
    // a new tab request reaches the bridge
    c.new_tab().await.unwrap();
    timeout(WAIT, async {
        while pc.bridge.new_tabs.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn open_replay_then_echo() {
    let mut pc = start_pc("echo", true).await;
    let key = paired_key(&mut pc, "Phone").await;
    let (c, out) = login(&pc, &key, PIN, false).await;
    assert!(out.ok);
    let mut t = timeout(WAIT, c.open("s1", 80, 24)).await.unwrap().unwrap();
    assert_eq!(t.replay(), b"replay:s1");
    // opening took the terminal to this device's size
    assert_eq!(timeout(WAIT, t.next()).await.unwrap(), Some(TermMsg::Size { cols: 80, rows: 24 }));
    let ServerEvent::Viewing { device_id, session } = pc.event_where(|e| matches!(e, ServerEvent::Viewing { .. })).await else {
        unreachable!()
    };
    assert_eq!(device_id, key.public().to_string());
    assert_eq!(session.as_deref(), Some("s1"));
    let all: Vec<u8> = (0..=255).collect();
    t.input(all.clone());
    assert_eq!(timeout(WAIT, t.next()).await.unwrap(), Some(TermMsg::Output(all)));
    t.input(b"echo hi\r".to_vec());
    assert_eq!(timeout(WAIT, t.next()).await.unwrap(), Some(TermMsg::Output(b"echo hi\r".to_vec())));
    // an unknown session is an error, not a hang
    assert!(timeout(WAIT, c.open("nope", 80, 24)).await.unwrap().is_err());
}

#[tokio::test]
async fn resize_reaches_bridge_and_size_comes_back() {
    let mut pc = start_pc("resize", true).await;
    let key = paired_key(&mut pc, "Phone").await;
    let (c, _) = login(&pc, &key, PIN, false).await;
    let mut t = timeout(WAIT, c.open("s1", 40, 20)).await.unwrap().unwrap();
    assert_eq!(timeout(WAIT, t.next()).await.unwrap(), Some(TermMsg::Size { cols: 40, rows: 20 }));
    t.resize(50, 20);
    assert_eq!(timeout(WAIT, t.next()).await.unwrap(), Some(TermMsg::Size { cols: 50, rows: 20 }));
    // the first is the open: a terminal takes the size of the device that opens it
    assert_eq!(pc.bridge.resizes.lock().unwrap().as_slice(), &[(40, 20), (50, 20)]);
}

#[tokio::test]
async fn abrupt_disconnect_releases_view() {
    let mut pc = start_pc("abrupt", true).await;
    let key = paired_key(&mut pc, "Phone").await;
    let (c, _) = login(&pc, &key, PIN, false).await;
    let _t = timeout(WAIT, c.open("s1", 80, 24)).await.unwrap().unwrap();
    pc.event_where(|e| matches!(e, ServerEvent::Viewing { session: Some(_), .. })).await;
    assert_eq!(pc.bridge.live.load(Ordering::SeqCst), 1);
    drop(_t);
    drop(c);
    let ev = pc.event_where(|e| matches!(e, ServerEvent::Viewing { session: None, .. })).await;
    assert_eq!(ev, ServerEvent::Viewing { device_id: key.public().to_string(), session: None });
    pc.event_where(|e| matches!(e, ServerEvent::Disconnected { .. })).await;
    timeout(WAIT, async {
        while pc.bridge.live.load(Ordering::SeqCst) != 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the bridge session is released");
}

#[tokio::test]
async fn shutdown_closes_connections() {
    let mut pc = start_pc("shutdown", true).await;
    let key = paired_key(&mut pc, "Phone").await;
    let (c, out) = login(&pc, &key, PIN, false).await;
    assert!(out.ok);
    let _t = timeout(WAIT, c.open("s1", 80, 24)).await.unwrap().unwrap();
    pc.event_where(|e| matches!(e, ServerEvent::Viewing { session: Some(_), .. })).await;
    let server = pc.server.take().unwrap();
    timeout(WAIT, server.shutdown()).await.expect("shutdown does not hang");
    timeout(WAIT, c.closed_code()).await.expect("the client's connection is closed");
    pc.event_where(|e| matches!(e, ServerEvent::Disconnected { .. })).await;
}
