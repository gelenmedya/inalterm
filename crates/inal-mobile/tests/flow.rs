//! The phone core's whole flow against inal-remote's real server, in one process: pairing, PIN with "remember", the
//! token on the next connection, the terminal list, a terminal's replay, typed keys and text, resizes both ways and
//! win32-input-mode. The PC is a fake bridge whose terminals echo input back as output. Loopback only, no network.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc as std_mpsc};
use std::time::{Duration, Instant};

use inal_mobile::{Connection, RemoteTerminal, Terminal, TerminalListener, TerminalsListener};
use inal_remote::client::Client;
use inal_remote::proto::{ALPN, DeviceKind, TermMsg, TerminalInfo};
use inal_remote::server::{Bridge, BridgeSession, Server, ServerEvent};
use iroh::address_lookup::memory::MemoryLookup;
use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, RelayMode, SecretKey};
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;

const WAIT: Duration = Duration::from_secs(20);
const PIN: &str = "4821";

// ---------------------------------------------------------------- the fake PC

struct FakeBridge {
    terms: Mutex<Vec<TerminalInfo>>,
    changed: watch::Sender<u64>,
    new_tabs: AtomicUsize,
    resizes: Arc<Mutex<Vec<(u16, u16)>>>,
    /// The open session's output side, to push output as the program would.
    out: Mutex<Option<std_mpsc::Sender<TermMsg>>>,
    /// Bytes the phone typed.
    typed: Arc<Mutex<Vec<u8>>>,
}

impl FakeBridge {
    fn new() -> Arc<FakeBridge> {
        Arc::new(FakeBridge {
            terms: Mutex::new(vec![info("s1", "claude")]),
            changed: watch::channel(0).0,
            new_tabs: AtomicUsize::new(0),
            resizes: Arc::new(Mutex::new(Vec::new())),
            out: Mutex::new(None),
            typed: Arc::new(Mutex::new(Vec::new())),
        })
    }

    fn push(&self, m: TermMsg) {
        let _ = self.out.lock().unwrap().as_ref().unwrap().send(m);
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
        *self.out.lock().unwrap() = Some(tx.clone());
        Ok(Box::new(FakeSession {
            tx: Mutex::new(tx),
            rx: Mutex::new(rx),
            closed: AtomicBool::new(false),
            resizes: self.resizes.clone(),
            typed: self.typed.clone(),
        }))
    }

    fn new_tab(&self) {
        self.new_tabs.fetch_add(1, Ordering::SeqCst);
        self.terms.lock().unwrap().push(info("s2", "new"));
        self.changed.send_modify(|v| *v += 1);
    }

    fn changed(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }
}

struct FakeSession {
    tx: Mutex<std_mpsc::Sender<TermMsg>>,
    rx: Mutex<std_mpsc::Receiver<TermMsg>>,
    closed: AtomicBool,
    resizes: Arc<Mutex<Vec<(u16, u16)>>>,
    typed: Arc<Mutex<Vec<u8>>>,
}

impl BridgeSession for FakeSession {
    fn replay(&mut self) -> Vec<u8> {
        b"\x1b[1mreplayed\x1b[0m line\r\n".to_vec()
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
        self.typed.lock().unwrap().extend_from_slice(&bytes);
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
    server: Server,
    events: mpsc::UnboundedReceiver<ServerEvent>,
    bridge: Arc<FakeBridge>,
    addr: EndpointAddr,
    lookup: MemoryLookup,
}

fn temp_store(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("inal-mobile-flow-{}-{tag}", std::process::id()));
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

async fn start_pc(tag: &str) -> Pc {
    let lookup = MemoryLookup::new();
    let (ep, sock) = loopback_endpoint(SecretKey::generate(), true, &lookup).await;
    let addr = EndpointAddr::new(ep.id()).with_ip_addr(sock);
    lookup.add_endpoint_info(addr.clone());
    let (tx, events) = mpsc::unbounded_channel();
    let bridge = FakeBridge::new();
    let server = Server::start_with(ep, temp_store(tag), "Test PC".into(), bridge.clone(), tx).await.unwrap();
    server.set_pin(PIN).unwrap();
    Pc { server, events, bridge, addr, lookup }
}

impl Pc {
    async fn event_where(&mut self, pick: impl Fn(&ServerEvent) -> bool) -> ServerEvent {
        loop {
            let e = timeout(WAIT, self.events.recv()).await.expect("an event in time").expect("event channel open");
            if pick(&e) {
                return e;
            }
        }
    }

    /// The phone core's connection, on a loopback endpoint.
    async fn connect(&self, key: &SecretKey) -> Arc<Connection> {
        let (ep, _) = loopback_endpoint(key.clone(), false, &self.lookup).await;
        let client = Client::connect_with(ep, EndpointAddr::new(self.addr.id), "Phone".into(), DeviceKind::Phone).await.unwrap();
        Connection::new(client, tokio::runtime::Handle::current())
    }
}

#[derive(Default)]
struct Heard {
    updates: AtomicUsize,
    sizes: Mutex<Vec<(u16, u16)>>,
    exit: Mutex<Option<Option<u32>>>,
    lists: Mutex<Vec<Vec<RemoteTerminal>>>,
    closed: AtomicBool,
}

struct Ear(Arc<Heard>);

impl TerminalListener for Ear {
    fn on_update(&self) {
        self.0.updates.fetch_add(1, Ordering::SeqCst);
    }

    fn on_size(&self, cols: u16, rows: u16) {
        self.0.sizes.lock().unwrap().push((cols, rows));
    }

    fn on_title(&self, _title: String) {}

    fn on_exit(&self, code: Option<u32>) {
        *self.0.exit.lock().unwrap() = Some(code);
    }
}

impl TerminalsListener for Ear {
    fn on_terminals(&self, terminals: Vec<RemoteTerminal>) {
        self.0.lists.lock().unwrap().push(terminals);
    }

    fn on_closed(&self) {
        self.0.closed.store(true, Ordering::SeqCst);
    }
}

/// Waits until `f` holds (the grid is fed on the core's tasks).
async fn until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + WAIT;
    while !f() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn screen_has(t: &Terminal, needle: &str) -> bool {
    t.screen_text().iter().any(|l| l.contains(needle))
}

// ---------------------------------------------------------------- the flow

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pair_sign_in_view_and_type() {
    let mut pc = start_pc("flow").await;
    let key = SecretKey::generate();

    // pairing from the link the PC shows, the same six digits on both sides, then the PIN on the same connection
    let link = inal_remote::link::encode_link(&pc.server.begin_pairing());
    let info = inal_mobile::read_pair_link(link.clone()).unwrap();
    assert_eq!(info.name, "Test PC");
    let conn = pc.connect(&key).await;
    let code = conn.pair(info.link.clone()).await.unwrap();
    let ServerEvent::PairRequest { client_id, code: pc_code, .. } = pc.event_where(|e| matches!(e, ServerEvent::PairRequest { .. })).await
    else {
        unreachable!()
    };
    assert_eq!(code, pc_code);
    pc.server.confirm_pairing(&client_id, true);
    assert!(conn.pair_result().await.unwrap());

    let wrong = conn.auth(Some("0000".into()), None, false).await.unwrap();
    assert!(!wrong.ok, "a wrong PIN is refused");
    let ok = conn.auth(Some(PIN.into()), None, true).await.unwrap();
    assert!(ok.ok);
    let token = ok.token.clone().expect("a token when asked to remember");
    assert_eq!(token.len(), 32);

    // the list, pushed again when it changes
    let list = conn.terminals().await.unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!((list[0].session.as_str(), list[0].title.as_str()), ("s1", "claude"));
    let heard = Arc::new(Heard::default());
    conn.watch_terminals(Arc::new(Ear(heard.clone())));
    conn.new_tab().await.unwrap();
    until("the new tab in the list", || heard.lists.lock().unwrap().last().is_some_and(|l| l.len() == 2)).await;
    assert_eq!(pc.bridge.new_tabs.load(Ordering::SeqCst), 1);

    // opening resizes the terminal to the phone and feeds the replay
    let t = conn.open("s1".into(), 48, 20, Arc::new(Ear(heard.clone()))).await.unwrap();
    until("the replay on screen", || screen_has(&t, "replayed line")).await;
    until("the PC resized to the phone", || pc.bridge.resizes.lock().unwrap().contains(&(48, 20))).await;
    assert!(heard.updates.load(Ordering::SeqCst) >= 1);
    assert!(t.take_dirty());

    // text and keys reach the program (the fake echoes them as output)
    t.text("hello".into());
    until("typed text echoed", || screen_has(&t, "hello")).await;
    pc.bridge.typed.lock().unwrap().clear();
    t.key("enter".into(), false, false, false, None);
    t.key("c".into(), true, false, false, Some("c".into()));
    t.key("up".into(), false, false, false, None);
    until("keys typed", || pc.bridge.typed.lock().unwrap().len() >= 5).await;
    assert_eq!(pc.bridge.typed.lock().unwrap().as_slice(), b"\r\x03\x1b[A");

    // a line break in committed text is Enter
    pc.bridge.typed.lock().unwrap().clear();
    t.text("a\nb".into());
    until("text with a line break", || pc.bridge.typed.lock().unwrap().len() >= 3).await;
    assert_eq!(pc.bridge.typed.lock().unwrap().as_slice(), b"a\rb");

    // the program asks for kitty keys: Shift+Enter is told apart, as on the PC
    pc.bridge.push(TermMsg::Output(b"\x1b[>1u".to_vec()));
    until("kitty flags", || t.mode().intersects(alacritty_terminal::term::TermMode::KITTY_KEYBOARD_PROTOCOL)).await;
    pc.bridge.typed.lock().unwrap().clear();
    t.key("enter".into(), false, false, true, None);
    until("shift+enter typed", || !pc.bridge.typed.lock().unwrap().is_empty()).await;
    assert_eq!(pc.bridge.typed.lock().unwrap().as_slice(), b"\x1b[13;2u");
    pc.bridge.push(TermMsg::Output(b"\x1b[<u".to_vec()));

    // ConPTY's win32-input-mode: keys become input records
    pc.bridge.push(TermMsg::Output(b"\x1b[?9001h".to_vec()));
    tokio::time::sleep(Duration::from_millis(100)).await;
    pc.bridge.typed.lock().unwrap().clear();
    t.key("enter".into(), false, false, true, None);
    until("a win32 record", || pc.bridge.typed.lock().unwrap().ends_with(b"_")).await;
    let rec = String::from_utf8(pc.bridge.typed.lock().unwrap().clone()).unwrap();
    // Vk;Sc;Uc;Kd;Cs;Rc: the control-key state has Shift (0x10); Windows adds Num Lock (0x20) when it is on
    let cs = rec.trim_start_matches("\x1b[").split(';').nth(4).and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
    assert!(rec.starts_with("\x1b[13;") && cs & 0x10 != 0, "shift+enter as a win32 record: {rec:?}");

    // the phone's view changes size: the PC is told; the PC takes it back: the phone hears it
    t.resize(40, 18);
    until("the PC resized again", || pc.bridge.resizes.lock().unwrap().contains(&(40, 18))).await;
    assert_eq!(t.size(), inal_mobile::GridSize { cols: 40, rows: 18 });
    pc.bridge.push(TermMsg::Size { cols: 100, rows: 30 });
    until("the PC's size", || heard.sizes.lock().unwrap().contains(&(100, 30))).await;
    assert_eq!(t.size(), inal_mobile::GridSize { cols: 100, rows: 30 });

    // the history scrolls on a swipe (a plain shell does not take the mouse)
    for i in 0..60 {
        pc.bridge.push(TermMsg::Output(format!("line {i}\r\n").into_bytes()));
    }
    until("the output", || screen_has(&t, "line 59")).await;
    t.scroll(10);
    assert!(!screen_has(&t, "line 59"), "scrolled back");
    t.text("x".into());
    until("typing goes back to the bottom", || screen_has(&t, "line 59")).await;

    // the shell exits
    pc.bridge.push(TermMsg::Exit(Some(3)));
    until("the exit", || heard.exit.lock().unwrap().is_some()).await;
    assert_eq!(*heard.exit.lock().unwrap(), Some(Some(3)));
    t.close();
    conn.close().await;

    // the next connection signs in with the remembered token alone
    let conn = pc.connect(&key).await;
    let again = conn.auth(None, Some(token), false).await.unwrap();
    assert!(again.ok, "the token signs in without the PIN");
    assert_eq!(conn.terminals().await.unwrap().len(), 2);
    conn.close().await;
    pc.server.shutdown().await;
}

#[test]
fn pairing_links_and_addresses() {
    assert!(inal_mobile::read_pair_link("https://example.com".into()).is_err());
    let key = inal_mobile::new_device_key();
    assert_eq!(key.len(), 32);
    assert_ne!(key, inal_mobile::new_device_key());
}
