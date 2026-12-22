//! "Connect to a computer…": another inalterm's terminals as tabs of this window.
//!
//! The dialog (`ConnectDialog`) walks one screen at a time: the computers found on the LAN and the known ones with a field
//! for a pairing link, the code to compare (pairing), the PIN, then the other computer's terminals grouped by window and
//! tab, and a "New tab" item. Everything with the network happens on a tokio runtime of its own (`runtime`), in one worker
//! task per dialog that the dialog talks to with `Cmd`s and hears from with `Msg`s. A chosen terminal becomes a tab whose
//! engine reads a `NetIo`: an `ExternalIo` over a channel the worker's pump task fills from the connection.
//!
//! The connection lives as long as a terminal uses it (each pump task holds the `Client`), not as long as the dialog;
//! a second tab on the same computer reuses it (no second PIN prompt even without "Remember").

use std::{
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use futures::{StreamExt as _, channel::mpsc as ui_channel};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use inal_remote::{
    client::{AuthOutcome, Client, ClientTerminal, TermSender},
    lan::{self, LanEvent, LanPeer},
    link::{self, PairLink},
    proto::{DeviceKind, TermMsg, TerminalInfo},
    secret,
    store::{self, Computer, Store},
};
use inal_term::{ExternalIo, ExternalRead, ExternalSpawn};
use inal_ui::{
    Settings, Theme,
    icons::{IconName, icon},
    look::Palette,
    motion::{Clock, Motion, springs},
    t,
};
use inal_remote::EndpointAddr;
use tokio::sync::mpsc as tokio_mpsc;

use super::service;

// ---- the stream a tab reads ----------------------------------------------------------------------------------------

/// What the other computer's terminal says, as the pump task hands it to the tab's reader thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetEvent {
    Output(Vec<u8>),
    Size(u16, u16),
    Exit(Option<u32>),
}

/// The tab's way to talk back (a `TermSender` in production, a stand-in in tests).
pub trait NetSender: Send + Sync + 'static {
    fn input(&self, bytes: Vec<u8>);
    fn resize(&self, cols: u16, rows: u16);
}

impl NetSender for TermSender {
    fn input(&self, bytes: Vec<u8>) {
        TermSender::input(self, bytes);
    }
    fn resize(&self, cols: u16, rows: u16) {
        TermSender::resize(self, cols, rows);
    }
}

/// How often a waiting `read` looks at whether the tab was closed.
const POLL: Duration = Duration::from_millis(50);
/// The most output one `read` collects (a flood is parsed in several rounds, so the screen stays live).
const READ_CHUNK: usize = 256 * 1024;

struct Reader {
    rx: mpsc::Receiver<NetEvent>,
    /// An event that came after output already collected: the next `read` answers it.
    pending: Option<NetEvent>,
    ended: Option<Option<u32>>,
}

/// An `ExternalIo` over a connection to another computer's terminal: the engine's reader thread calls `read`; `write`
/// and `resize` go out through the sender from any thread; `close` ends the connection's task and any waiting `read`.
pub struct NetIo {
    reader: Mutex<Reader>,
    sender: Box<dyn NetSender>,
    closed: AtomicBool,
    on_close: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl NetIo {
    pub fn new(rx: mpsc::Receiver<NetEvent>, sender: Box<dyn NetSender>, on_close: Box<dyn FnOnce() + Send>) -> NetIo {
        NetIo { reader: Mutex::new(Reader { rx, pending: None, ended: None }), sender, closed: AtomicBool::new(false), on_close: Mutex::new(Some(on_close)) }
    }
}

impl ExternalIo for NetIo {
    fn read(&self, wait_ms: u32, out: &mut Vec<u8>) -> ExternalRead {
        let mut r = self.reader.lock().unwrap();
        if let Some(code) = r.ended {
            return ExternalRead::End(code);
        }
        let deadline = (wait_ms != u32::MAX).then(|| Instant::now() + Duration::from_millis(u64::from(wait_ms)));
        loop {
            if self.closed.load(Ordering::SeqCst) {
                r.ended = Some(None);
                return ExternalRead::End(None);
            }
            let slice = deadline.map_or(POLL, |d| d.saturating_duration_since(Instant::now()).min(POLL));
            let event = match r.pending.take() {
                Some(e) => Some(e),
                None => match r.rx.recv_timeout(slice) {
                    Ok(e) => Some(e),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        r.ended = Some(None);
                        return ExternalRead::End(None);
                    }
                },
            };
            match event {
                None if deadline.is_some_and(|d| Instant::now() >= d) => return ExternalRead::Timeout,
                None => {}
                Some(NetEvent::Output(bytes)) => {
                    out.clear();
                    out.extend_from_slice(&bytes);
                    while out.len() < READ_CHUNK {
                        match r.rx.try_recv() {
                            Ok(NetEvent::Output(more)) => out.extend_from_slice(&more),
                            Ok(other) => {
                                r.pending = Some(other);
                                break;
                            }
                            Err(_) => break,
                        }
                    }
                    return ExternalRead::Data;
                }
                Some(NetEvent::Size(cols, rows)) => return ExternalRead::Size(cols, rows),
                Some(NetEvent::Exit(code)) => {
                    r.ended = Some(code);
                    return ExternalRead::End(code);
                }
            }
        }
    }

    fn write(&self, bytes: Vec<u8>) {
        self.sender.input(bytes);
    }

    fn resize(&self, cols: u16, rows: u16) {
        self.sender.resize(cols, rows);
    }

    fn close(&self) {
        if !self.closed.swap(true, Ordering::SeqCst)
            && let Some(f) = self.on_close.lock().unwrap().take()
        {
            f();
        }
    }
}

impl Drop for NetIo {
    fn drop(&mut self) {
        self.close();
    }
}

/// Feeds the channel from the connection until the terminal ends, the stream drops or the tab is gone.
async fn pump(mut term: ClientTerminal, tx: mpsc::Sender<NetEvent>, _client: Arc<Client>) {
    while let Some(msg) = term.next().await {
        let event = match msg {
            TermMsg::Output(bytes) => NetEvent::Output(bytes),
            TermMsg::Size { cols, rows } => NetEvent::Size(cols, rows),
            TermMsg::Exit(code) => NetEvent::Exit(code),
            _ => continue,
        };
        let last = matches!(event, NetEvent::Exit(_));
        if tx.send(event).is_err() || last {
            return;
        }
    }
    // the connection went: the tab shows it as ended
    let _ = tx.send(NetEvent::Exit(None));
}

// ---- the runtime and the worker ------------------------------------------------------------------------------------

fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("inalterm-connect")
            .build()
            .expect("a tokio runtime for connecting out")
    })
}

/// Connections still open, by the other computer's id (a second tab on it needs no new sign-in).
static LIVE: Mutex<Vec<(String, Weak<Client>)>> = Mutex::new(Vec::new());

fn live_client(id: &str) -> Option<Arc<Client>> {
    let mut live = LIVE.lock().unwrap();
    live.retain(|(_, w)| w.upgrade().is_some_and(|c| !c.is_closed()));
    live.iter().find(|(i, _)| i == id).and_then(|(_, w)| w.upgrade())
}

fn register_live(id: &str, client: &Arc<Client>) {
    let mut live = LIVE.lock().unwrap();
    live.retain(|(i, w)| i != id && w.upgrade().is_some());
    live.push((id.to_string(), Arc::downgrade(client)));
}

/// What the dialog asks of its worker.
enum Cmd {
    Connect { addr: EndpointAddr, name: String, link: Option<PairLink>, token: Option<[u8; 32]> },
    Pin { pin: String, remember: bool },
    Open { terminal: TerminalInfo, cols: u16, rows: u16 },
    NewTab { cols: u16, rows: u16 },
}

/// What the worker tells the dialog.
enum Msg {
    Lan(LanEvent),
    /// Pairing: the code to compare with the other computer's.
    PairCode(String),
    /// The PIN is needed (`wrong`: the last one was not right); `locked_secs` > 0: too many wrong ones, wait.
    NeedPin { wrong: bool, locked_secs: u32 },
    /// Signed in: its terminals now (and again whenever they change).
    List { name: String, terminals: Vec<TerminalInfo> },
    Opened { name: String, title: String, spawn: ExternalSpawn },
    Failed(String),
}

type Out = ui_channel::UnboundedSender<Msg>;

/// A connection waiting for the PIN.
struct Pending {
    client: Client,
    name: String,
    addr: EndpointAddr,
    token: Option<[u8; 32]>,
    token_worked: bool,
}

/// A signed-in connection the worker can open terminals on.
struct Live {
    client: Arc<Client>,
    name: String,
}

/// How a terminal is called in lists and tab names: the tab's name, else its title, else its shell.
pub fn terminal_label(t: &TerminalInfo) -> String {
    t.tab_name
        .as_deref()
        .filter(|n| !n.trim().is_empty())
        .or(Some(t.title.as_str()).filter(|n| !n.trim().is_empty()))
        .map(str::to_string)
        .unwrap_or_else(|| if t.shell.is_empty() { t!("Terminal").to_string() } else { t.shell.clone() })
}

/// The other computer's terminals as windows holding tabs holding panes, each in the order that computer numbers them.
pub fn group(list: &[TerminalInfo]) -> Vec<Vec<Vec<&TerminalInfo>>> {
    type Tabs<'a> = Vec<(u64, Vec<&'a TerminalInfo>)>;
    let mut sorted: Vec<&TerminalInfo> = list.iter().collect();
    sorted.sort_by_key(|t| (t.window, t.tab, t.pane));
    let mut windows: Vec<(u64, Tabs)> = Vec::new();
    for t in sorted {
        if windows.last().is_none_or(|(w, _)| *w != t.window) {
            windows.push((t.window, Vec::new()));
        }
        let tabs = &mut windows.last_mut().expect("just pushed").1;
        if tabs.last().is_none_or(|(tab, _)| *tab != t.tab) {
            tabs.push((t.tab, Vec::new()));
        }
        tabs.last_mut().expect("just pushed").1.push(t);
    }
    windows.into_iter().map(|(_, tabs)| tabs.into_iter().map(|(_, panes)| panes).collect()).collect()
}

fn my_key() -> inal_remote::Secret {
    secret::client_key(&secret::load_or_create_key(&service::key_path()))
}

async fn worker(mut cmds: tokio_mpsc::UnboundedReceiver<Cmd>, out: Out, my_name: String) {
    let mut pending: Option<Pending> = None;
    let mut live: Option<Live> = None;
    while let Some(cmd) = cmds.recv().await {
        let result: anyhow::Result<()> = async {
            match cmd {
                Cmd::Connect { addr, name, link, token } => {
                    pending = None;
                    live = None;
                    if link.is_none()
                        && let Some(client) = live_client(&addr.id.to_string())
                    {
                        send_list(&client, &name, &out);
                        live = Some(Live { client, name });
                        return Ok(());
                    }
                    let mut client = Client::connect(my_key(), addr.clone(), my_name.clone(), DeviceKind::Computer).await?;
                    if let Some(link) = &link {
                        let code = client.pair(link).await?;
                        let _ = out.unbounded_send(Msg::PairCode(code));
                        if !client.pair_result().await? {
                            anyhow::bail!("{}", inal_ui::i18n::fill(t!("{name} did not accept this computer"), &[("name", &name)]));
                        }
                    }
                    let outcome = client.auth(None, token, false).await?;
                    let p = Pending { client, name, addr, token, token_worked: outcome.ok && token.is_some() };
                    live = answer(p, outcome, false, &mut pending, &out).await?;
                }
                Cmd::Pin { pin, remember } => {
                    let Some(mut p) = pending.take() else { return Ok(()) };
                    let outcome = p.client.auth(Some(&pin), None, remember).await?;
                    live = answer(p, outcome, true, &mut pending, &out).await?;
                }
                Cmd::Open { terminal, cols, rows } => {
                    let Some(l) = &live else { return Ok(()) };
                    open_terminal(&l.client, &terminal, cols, rows, &l.name, &out).await?;
                }
                Cmd::NewTab { cols, rows } => {
                    let Some(l) = &live else { return Ok(()) };
                    let before: Vec<String> = l.client.updates().borrow().iter().map(|t| t.session.clone()).collect();
                    l.client.new_tab().await?;
                    // the new tab reaches the list a moment later; it is the one to open
                    let mut updates = l.client.updates();
                    let found = tokio::time::timeout(Duration::from_secs(8), async {
                        loop {
                            if let Some(t) = updates.borrow_and_update().iter().find(|t| !before.contains(&t.session)).cloned() {
                                return Some(t);
                            }
                            if updates.changed().await.is_err() {
                                return None;
                            }
                        }
                    })
                    .await
                    .ok()
                    .flatten();
                    if let Some(t) = found {
                        open_terminal(&l.client, &t, cols, rows, &l.name, &out).await?;
                    }
                }
            }
            Ok(())
        }
        .await;
        if let Err(e) = result {
            let _ = out.unbounded_send(Msg::Failed(format!("{e:#}")));
        }
    }
}

/// What to do with the computer's verdict on the token or PIN: sign in, or ask again.
async fn answer(p: Pending, outcome: AuthOutcome, attempted: bool, pending: &mut Option<Pending>, out: &Out) -> anyhow::Result<Option<Live>> {
    if !outcome.ok {
        let _ = out.unbounded_send(Msg::NeedPin { wrong: attempted && outcome.locked_secs == 0, locked_secs: outcome.locked_secs });
        // (a lockout ends the connection on the other side: the next try starts over)
        if outcome.locked_secs == 0 {
            *pending = Some(p);
        }
        return Ok(None);
    }
    let Pending { mut client, name, addr, token, token_worked } = p;
    let issued = outcome.token.or(token.filter(|_| token_worked));
    let terminals = client.terminals().await?;
    remember(&name, &addr, issued);
    let client = Arc::new(client);
    register_live(&addr.id.to_string(), &client);
    follow(&client, &name, out);
    let _ = out.unbounded_send(Msg::List { name: name.clone(), terminals });
    Ok(Some(Live { client, name }))
}

/// Keeps the computer in `remote.toml` (with the PIN token when it gave one).
fn remember(name: &str, addr: &EndpointAddr, token: Option<[u8; 32]>) {
    let computer = Computer::new(name, addr, token);
    let path = service::store_path();
    if let Err(e) = store::update_computers(&path, |list| match list.iter_mut().find(|c| c.id == computer.id) {
        Some(known) => *known = computer,
        None => list.push(computer),
    }) {
        log::warn!("remote: cannot save {}: {e}", path.display());
    }
}

/// Passes the computer's terminal list on whenever it changes (ends with the dialog or the connection).
fn follow(client: &Arc<Client>, name: &str, out: &Out) {
    let (mut updates, name, out) = (client.updates(), name.to_string(), out.clone());
    tokio::spawn(async move {
        while updates.changed().await.is_ok() {
            let terminals = updates.borrow_and_update().clone();
            if out.unbounded_send(Msg::List { name: name.clone(), terminals }).is_err() {
                break;
            }
        }
    });
}

fn send_list(client: &Arc<Client>, name: &str, out: &Out) {
    let terminals = client.updates().borrow().clone();
    let _ = out.unbounded_send(Msg::List { name: name.to_string(), terminals });
    follow(client, name, out);
}

async fn open_terminal(client: &Arc<Client>, t: &TerminalInfo, cols: u16, rows: u16, name: &str, out: &Out) -> anyhow::Result<()> {
    let term = client.open(&t.session, cols, rows).await?;
    let replay = term.replay().to_vec();
    let sender = term.sender();
    let (tx, rx) = mpsc::channel();
    let task = tokio::spawn(pump(term, tx, client.clone()));
    let io = NetIo::new(rx, Box::new(sender), Box::new(move || task.abort()));
    let _ = out.unbounded_send(Msg::Opened { name: name.to_string(), title: terminal_label(t), spawn: ExternalSpawn::new(Box::new(io), replay, name) });
    Ok(())
}

// ---- the dialog ----------------------------------------------------------------------------------------------------

const CARD_W: f32 = 460.;

/// What the dialog asks of its window.
pub enum DialogEvent {
    /// It is over (cancelled, or a terminal was chosen): drop it.
    Closed,
    /// A terminal was chosen: open a tab named `tab_name` on `spawn`.
    Open { spawn: ExternalSpawn, tab_name: String },
}

impl EventEmitter<DialogEvent> for ConnectDialog {}

enum Screen {
    /// Computers found and known, and the field for a pairing link.
    Pick,
    /// A computer seen on the LAN that is not paired yet: its link is needed.
    Link { name: String, addr: EndpointAddr },
    Busy(String),
    Compare { name: String, code: String },
    Pin { name: String, wrong: bool, locked_until: Option<Instant> },
    Terminals { name: String, list: Vec<TerminalInfo> },
    Failed(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Focus {
    Link,
    Pin,
    Dialog,
}

pub struct ConnectDialog {
    cmds: tokio_mpsc::UnboundedSender<Cmd>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    screen: Screen,
    /// Who the dialog is connecting to or signed in to (the list updates of another computer are not for this).
    target: String,
    lan: Vec<LanPeer>,
    known: Vec<Computer>,
    link_input: Entity<InputState>,
    pin_input: Entity<InputState>,
    remember: bool,
    /// What is wrong with what was typed.
    note: Option<String>,
    /// The size the new tab opens at: the pane it replaces.
    size: (u16, u16),
    clear_inputs: bool,
    /// The PIN field's text once stripped of what is not a digit.
    pin_fix: Option<String>,
    focus_next: Option<Focus>,
    clock: Clock,
    appear: Motion,
    focus_handle: FocusHandle,
    _subs: Vec<Subscription>,
}

impl Drop for ConnectDialog {
    fn drop(&mut self) {
        // the worker (and so a sign-in not finished) and the LAN listener end with the dialog; a connection a tab uses lives on
        for task in &self.tasks {
            task.abort();
        }
    }
}

impl Focusable for ConnectDialog {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ConnectDialog {
    /// The dialog; a terminal opens at `size` (columns, rows).
    pub fn new(size: (u16, u16), window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (cmds, cmd_rx) = tokio_mpsc::unbounded_channel();
        let (out, mut out_rx) = ui_channel::unbounded::<Msg>();

        let settings_name = Settings::get(cx).remote_name.trim().to_string();
        let my_name = if settings_name.is_empty() { service::computer_name() } else { settings_name };
        let mut tasks = vec![runtime().spawn(worker(cmd_rx, out.clone(), my_name))];
        let (me, skip) = (my_key().public(), vec![secret::load_or_create_key(&service::key_path()).public().to_string()]);
        tasks.push(runtime().spawn(async move {
            let (tx, mut rx) = tokio_mpsc::unbounded_channel();
            let forward = async {
                while let Some(event) = rx.recv().await {
                    if out.unbounded_send(Msg::Lan(event)).is_err() {
                        break;
                    }
                }
            };
            tokio::select! {
                result = lan::browse(me, skip, tx) => {
                    if let Err(e) = result {
                        log::info!("remote: no LAN search: {e}");
                    }
                }
                _ = forward => {}
            }
        }));

        let link_input = cx.new(|cx| InputState::new(window, cx).placeholder("inalterm://pair/…"));
        let pin_input = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder(t!("PIN")));
        let subs = vec![
            cx.subscribe_in(&link_input, window, |this, _, ev: &InputEvent, _, cx| match ev {
                InputEvent::Change => {
                    this.note = None;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.submit_link(cx),
                _ => {}
            }),
            cx.subscribe_in(&pin_input, window, |this, input, ev: &InputEvent, _, cx| match ev {
                InputEvent::Change => {
                    // digits only, at most eight
                    let text = input.read(cx).value().to_string();
                    if text.chars().any(|c| !c.is_ascii_digit()) || text.chars().count() > 8 {
                        this.pin_fix = Some(text.chars().filter(char::is_ascii_digit).take(8).collect());
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.submit_pin(cx),
                _ => {}
            }),
        ];

        cx.spawn(async move |this, cx| {
            while let Some(msg) = out_rx.next().await {
                if this.update(cx, |this, cx| this.on_msg(msg, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        let mut clock = Clock::new();
        clock.tick(Instant::now());
        let mut appear = Motion::at(springs::LIVELY, 0.);
        appear.set_target(1., clock.now(), Theme::get(cx).animate());
        let focus_handle = cx.focus_handle();
        Self {
            cmds,
            tasks,
            screen: Screen::Pick,
            target: String::new(),
            lan: Vec::new(),
            known: Store::load(&service::store_path()).computers,
            link_input,
            pin_input,
            remember: true,
            note: None,
            size,
            clear_inputs: false,
            pin_fix: None,
            focus_next: Some(Focus::Link),
            clock,
            appear,
            focus_handle,
            _subs: subs,
        }
    }

    fn on_msg(&mut self, msg: Msg, cx: &mut Context<Self>) {
        match msg {
            Msg::Lan(LanEvent::Found(peer)) => match self.lan.iter_mut().find(|p| p.id == peer.id) {
                Some(known) => *known = peer,
                None => self.lan.push(peer),
            },
            Msg::Lan(LanEvent::Gone(id)) => self.lan.retain(|p| p.id != id),
            Msg::PairCode(code) => self.screen = Screen::Compare { name: self.target.clone(), code },
            Msg::NeedPin { wrong, locked_secs } => {
                let locked_until = (locked_secs > 0).then(|| Instant::now() + Duration::from_secs(u64::from(locked_secs)));
                self.screen = Screen::Pin { name: self.target.clone(), wrong, locked_until };
                self.clear_inputs = true;
                self.focus_next = Some(if locked_until.is_some() { Focus::Dialog } else { Focus::Pin });
                if locked_until.is_some() {
                    self.tick_lockout(cx);
                }
            }
            Msg::List { name, terminals } => {
                if name == self.target && matches!(self.screen, Screen::Busy(_) | Screen::Compare { .. } | Screen::Pin { .. } | Screen::Terminals { .. }) {
                    self.screen = Screen::Terminals { name, list: terminals };
                    self.focus_next = Some(Focus::Dialog);
                    self.known = Store::load(&service::store_path()).computers;
                }
            }
            Msg::Opened { name, title, spawn } => cx.emit(DialogEvent::Open { spawn, tab_name: format!("{name} · {title}") }),
            Msg::Failed(error) => {
                self.screen = Screen::Failed(error);
                self.focus_next = Some(Focus::Dialog);
            }
        }
        cx.notify();
    }

    /// Redraws once a second while a lockout counts down.
    fn tick_lockout(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let more = this.update(cx, |this, cx| {
                    cx.notify();
                    matches!(&this.screen, Screen::Pin { locked_until: Some(until), .. } if *until > Instant::now())
                });
                if !more.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        cx.emit(DialogEvent::Closed);
    }

    /// One screen back (the first one closes the dialog).
    fn back(&mut self, cx: &mut Context<Self>) {
        if matches!(self.screen, Screen::Pick) {
            self.close(cx);
            return;
        }
        self.screen = Screen::Pick;
        self.note = None;
        self.clear_inputs = true;
        self.focus_next = Some(Focus::Link);
        cx.notify();
    }

    fn connect(&mut self, addr: EndpointAddr, name: String, link: Option<PairLink>, token: Option<[u8; 32]>, cx: &mut Context<Self>) {
        self.target = name.clone();
        self.screen = Screen::Busy(inal_ui::i18n::fill(t!("Connecting to {name}…"), &[("name", &name)]));
        let _ = self.cmds.send(Cmd::Connect { addr, name, link, token });
        cx.notify();
    }

    /// A computer chosen from the list: a known one signs in with its token, a new one asks for its pairing link.
    fn pick(&mut self, id: &str, cx: &mut Context<Self>) {
        let found = self.lan.iter().find(|p| p.id == id).cloned();
        if let Some(known) = self.known.iter().find(|c| c.id == id).cloned() {
            if let Some(addr) = found.map(|p| p.addr).or_else(|| known.addr()) {
                self.connect(addr, known.name.clone(), None, known.token(), cx);
            }
        } else if let Some(peer) = found {
            self.screen = Screen::Link { name: peer.name, addr: peer.addr };
            self.note = None;
            self.clear_inputs = true;
            self.focus_next = Some(Focus::Link);
            cx.notify();
        }
    }

    /// The pairing link typed or pasted: pairs (the computer's name is the link's).
    fn submit_link(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.screen, Screen::Pick | Screen::Link { .. }) {
            return;
        }
        let text = self.link_input.read(cx).value().to_string();
        if text.trim().is_empty() {
            return;
        }
        let link = match link::decode_link(&text) {
            Ok(l) => l,
            Err(_) => {
                self.note = Some(t!("That is not an inalterm pairing link").to_string());
                cx.notify();
                return;
            }
        };
        if let Screen::Link { addr, .. } = &self.screen
            && addr.id != link.server.id
        {
            self.note = Some(t!("That link is for another computer").to_string());
            cx.notify();
            return;
        }
        self.clear_inputs = true;
        let name = if link.name.trim().is_empty() { link.server.id.to_string().chars().take(8).collect() } else { link.name.clone() };
        self.connect(link.server.clone(), name, Some(link), None, cx);
    }

    fn submit_pin(&mut self, cx: &mut Context<Self>) {
        if !matches!(&self.screen, Screen::Pin { locked_until: None, .. }) {
            return;
        }
        let pin = self.pin_input.read(cx).value().to_string();
        if !inal_remote::auth::pin_valid(&pin) {
            return;
        }
        self.clear_inputs = true;
        self.screen = Screen::Busy(inal_ui::i18n::fill(t!("Signing in to {name}…"), &[("name", &self.target)]));
        let _ = self.cmds.send(Cmd::Pin { pin, remember: self.remember });
        cx.notify();
    }

    fn open(&mut self, terminal: TerminalInfo, cx: &mut Context<Self>) {
        let (cols, rows) = self.size;
        self.screen = Screen::Busy(inal_ui::i18n::fill(t!("Opening {title}…"), &[("title", &terminal_label(&terminal))]));
        let _ = self.cmds.send(Cmd::Open { terminal, cols, rows });
        cx.notify();
    }

    fn new_tab(&mut self, cx: &mut Context<Self>) {
        let (cols, rows) = self.size;
        self.screen = Screen::Busy(t!("Opening a new tab…").to_string());
        let _ = self.cmds.send(Cmd::NewTab { cols, rows });
        cx.notify();
    }

    fn forget(&mut self, id: &str, cx: &mut Context<Self>) {
        let id = id.to_string();
        let path = service::store_path();
        if let Err(e) = store::update_computers(&path, |list| list.retain(|c| c.id != id)) {
            log::warn!("remote: cannot save {}: {e}", path.display());
        }
        self.known = Store::load(&path).computers;
        cx.notify();
    }

    // ---- drawing ---------------------------------------------------------------------------------------------------

    fn heading(text: String, p: &Palette) -> Div {
        div().px(px(20.)).pt(px(10.)).pb(px(3.)).text_xs().font_weight(FontWeight::SEMIBOLD).text_color(p.text_tertiary).child(text)
    }

    fn row(id: impl Into<ElementId>, glyph: IconName, label: String, sub: Option<String>, p: &Palette) -> Stateful<Div> {
        let (hover, pressed) = (p.hover, p.pressed);
        div()
            .id(id)
            .mx(px(8.))
            .min_h(px(38.))
            .px(px(12.))
            .py(px(5.))
            .flex()
            .items_center()
            .gap(px(11.))
            .rounded(px(8.))
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .active(move |s| s.bg(pressed))
            .child(icon(glyph, px(15.), p.text_tertiary).flex_none())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().truncate().text_sm().text_color(p.text).child(label))
                    .when_some(sub, |d, sub| d.child(div().truncate().text_xs().text_color(p.text_tertiary).child(sub))),
            )
    }

    fn button(id: &'static str, label: &'static str, primary: bool, enabled: bool, p: &Palette) -> Stateful<Div> {
        div()
            .id(id)
            .h(px(30.))
            .px(px(14.))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(px(7.))
            .text_sm()
            .when(primary, |d| d.bg(p.accent).text_color(p.accent_text).font_weight(FontWeight::MEDIUM))
            .when(!primary, |d| d.bg(p.tile_bg).border_1().border_color(p.divider).text_color(p.text_secondary))
            .when(enabled, |d| d.cursor_pointer().hover(|s| s.opacity(0.9)).active(|s| s.opacity(0.8)))
            .when(!enabled, |d| d.opacity(0.5))
            .child(label)
    }

    fn field(input: &Entity<InputState>, mono: Option<SharedString>, p: &Palette) -> Div {
        div()
            .w_full()
            .h(px(32.))
            .flex()
            .items_center()
            .px(px(8.))
            .rounded(px(7.))
            .bg(p.tile_bg)
            .border_1()
            .border_color(p.divider)
            .text_sm()
            .when_some(mono, |d, f| d.font_family(f))
            .child(div().flex_1().child(Input::new(input).appearance(false).bordered(false).focus_bordered(false)))
    }

    fn note(text: impl Into<SharedString>, color: Hsla) -> Div {
        div().mx(px(20.)).text_xs().text_color(color).child(text.into())
    }

    fn status_mark(status: &str, p: &Palette) -> Option<(Hsla, &'static str)> {
        match status {
            "working" => Some((p.accent, t!("Working"))),
            "waiting" => Some((hsla(0.11, 0.9, 0.55, 1.), t!("Waiting for you"))),
            "done" => Some((hsla(0.38, 0.6, 0.5, 1.), t!("Done"))),
            _ => None,
        }
    }

    fn back_button(p: &Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        Self::button("back", t!("Back"), false, true, p).on_click(cx.listener(|this, _, _, cx| this.back(cx)))
    }

    fn body(&mut self, p: &Palette, mono: SharedString, cx: &mut Context<Self>) -> AnyElement {
        let col = div().flex().flex_col();
        match &self.screen {
            Screen::Pick => {
                let mut list = div().flex().flex_col();
                let mut any = false;
                for (i, c) in self.known.iter().enumerate() {
                    any = true;
                    let (id, forget_id) = (c.id.clone(), c.id.clone());
                    let seen = self.lan.iter().any(|p| p.id == c.id);
                    let sub = if seen { t!("On this network") } else { t!("Paired") };
                    list = list.child(
                        Self::row(("known", i), IconName::Monitor, c.name.clone(), Some(sub.to_string()), p)
                            .on_click(cx.listener(move |this, _, _, cx| this.pick(&id, cx)))
                            .child(
                                div()
                                    .id(("forget", i))
                                    .flex_none()
                                    .h(px(22.))
                                    .px(px(7.))
                                    .flex()
                                    .items_center()
                                    .rounded(px(5.))
                                    .text_xs()
                                    .text_color(p.text_tertiary)
                                    .hover({
                                        let (hover, danger) = (p.hover, p.danger);
                                        move |s| s.bg(hover).text_color(danger)
                                    })
                                    .child(t!("Forget"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.forget(&forget_id, cx);
                                    })),
                            ),
                    );
                }
                let strangers: Vec<&LanPeer> = self.lan.iter().filter(|peer| !self.known.iter().any(|c| c.id == peer.id)).collect();
                for (i, peer) in strangers.into_iter().enumerate() {
                    any = true;
                    let id = peer.id.clone();
                    list = list.child(
                        Self::row(("lan", i), IconName::Monitor, peer.name.clone(), Some(t!("On this network").to_string()), p)
                            .on_click(cx.listener(move |this, _, _, cx| this.pick(&id, cx))),
                    );
                }
                if !any {
                    list = list.child(div().mx(px(20.)).py(px(8.)).text_sm().text_color(p.text_tertiary).child(t!("No computers found on this network yet")));
                }
                let typed = !self.link_input.read(cx).value().trim().is_empty();
                col.child(Self::heading(t!("Computers").to_string(), p))
                    .child(list)
                    .child(div().h(px(1.)).mx(px(14.)).my(px(8.)).bg(p.divider))
                    .child(Self::heading(t!("Paste link").to_string(), p))
                    .child(
                        div()
                            .px(px(20.))
                            .pb(px(4.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().flex_1().min_w_0().child(Self::field(&self.link_input, Some(mono), p)))
                            .child(Self::button("link-go", t!("Connect"), true, typed, p).on_click(cx.listener(|this, _, _, cx| this.submit_link(cx)))),
                    )
                    .when_some(self.note.clone(), |d, n| d.child(Self::note(n, p.danger)))
                    .child(Self::note(t!("The other computer shows its link under Add device"), p.text_tertiary).pb(px(12.)))
                    .into_any_element()
            }
            Screen::Link { name, .. } => {
                let typed = !self.link_input.read(cx).value().trim().is_empty();
                col.child(Self::heading(name.clone(), p))
                    .child(div().px(px(20.)).pb(px(8.)).text_sm().text_color(p.text_secondary).child(inal_ui::i18n::fill(
                        t!("This computer is not paired with {name} yet. Paste the link it shows under Add device"),
                        &[("name", name)],
                    )))
                    .child(
                        div()
                            .px(px(20.))
                            .pb(px(4.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().flex_1().min_w_0().child(Self::field(&self.link_input, Some(mono), p)))
                            .child(Self::button("link-go", t!("Pair"), true, typed, p).on_click(cx.listener(|this, _, _, cx| this.submit_link(cx)))),
                    )
                    .when_some(self.note.clone(), |d, n| d.child(Self::note(n, p.danger)))
                    .child(div().px(px(20.)).py(px(12.)).flex().child(Self::back_button(p, cx)))
                    .into_any_element()
            }
            Screen::Busy(text) => col.child(div().px(px(20.)).py(px(26.)).text_sm().text_color(p.text_secondary).child(text.clone())).into_any_element(),
            Screen::Compare { name, code } => {
                let spaced = if code.len() == 6 { format!("{} {}", &code[..3], &code[3..]) } else { code.clone() };
                col.child(Self::heading(name.clone(), p))
                    .child(div().px(px(20.)).pb(px(8.)).text_sm().text_color(p.text_secondary).child(t!("Does this code match the one on the other computer?")))
                    .child(
                        div()
                            .mx(px(20.))
                            .py(px(12.))
                            .rounded(px(8.))
                            .bg(p.tile_bg)
                            .border_1()
                            .border_color(p.divider)
                            .flex()
                            .justify_center()
                            .font_family(mono)
                            .text_size(px(30.))
                            .line_height(px(36.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(spaced),
                    )
                    .child(div().px(px(20.)).pt(px(8.)).pb(px(14.)).text_xs().text_color(p.text_tertiary).child(inal_ui::i18n::fill(t!("Waiting for {name} to confirm…"), &[("name", name)])))
                    .into_any_element()
            }
            Screen::Pin { name, wrong, locked_until } => {
                let left = locked_until.map(|u| u.saturating_duration_since(Instant::now()).as_secs_f32().ceil() as u64);
                let valid = inal_remote::auth::pin_valid(&self.pin_input.read(cx).value());
                let remember = self.remember;
                let mut body = col.child(Self::heading(name.clone(), p));
                match left {
                    Some(secs) => {
                        let text = if secs > 0 {
                            inal_ui::i18n::fill(t!("Too many wrong PINs. Try again in {secs} s"), &[("secs", &secs.to_string())])
                        } else {
                            t!("You can try again now").to_string()
                        };
                        body = body
                            .child(Self::note(text, p.danger))
                            .child(div().px(px(20.)).py(px(14.)).flex().child(Self::back_button(p, cx)));
                    }
                    None => {
                        body = body
                            .child(div().px(px(20.)).pb(px(8.)).text_sm().text_color(p.text_secondary).child(inal_ui::i18n::fill(t!("Enter the PIN set on {name}"), &[("name", name)])))
                            .child(div().px(px(20.)).pb(px(8.)).child(Self::field(&self.pin_input, None, p)))
                            .when(*wrong, |d| d.child(Self::note(t!("That PIN is not right"), p.danger).pb(px(6.))))
                            .child(
                                div()
                                    .id("remember")
                                    .mx(px(20.))
                                    .pb(px(8.))
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .cursor_pointer()
                                    .child(
                                        div()
                                            .size(px(16.))
                                            .flex_none()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(4.))
                                            .border_1()
                                            .border_color(if remember { p.accent } else { p.text_tertiary })
                                            .when(remember, |d| d.bg(p.accent).child(icon(IconName::Check, px(11.), p.accent_text))),
                                    )
                                    .child(div().text_sm().text_color(p.text_secondary).child(t!("Remember")))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.remember = !this.remember;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .px(px(20.))
                                    .pt(px(2.))
                                    .pb(px(14.))
                                    .flex()
                                    .gap(px(8.))
                                    .child(Self::back_button(p, cx))
                                    .child(Self::button("pin-go", t!("Sign in"), true, valid, p).on_click(cx.listener(|this, _, _, cx| this.submit_pin(cx)))),
                            );
                    }
                }
                body.into_any_element()
            }
            Screen::Terminals { name, list } => {
                let groups = group(list);
                let many = groups.len() > 1;
                let mut rows = div().id("remote-terminals").flex().flex_col().max_h(px(340.)).overflow_y_scroll();
                if list.is_empty() {
                    rows = rows.child(div().mx(px(20.)).py(px(8.)).text_sm().text_color(p.text_tertiary).child(t!("No terminals are open on this computer")));
                }
                let mut at = 0usize;
                for (w, tabs) in groups.iter().enumerate() {
                    if many {
                        rows = rows.child(Self::heading(inal_ui::i18n::fill(t!("Window {n}"), &[("n", &(w + 1).to_string())]), p));
                    }
                    for info in tabs.iter().flatten() {
                        at += 1;
                        let chosen = (*info).clone();
                        let mark = Self::status_mark(&info.status, p);
                        let sub = mark.map(|(_, text)| text.to_string());
                        let mut row = Self::row(("terminal", at), IconName::SquareTerminal, terminal_label(info), sub, p)
                            .on_click(cx.listener(move |this, _, _, cx| this.open(chosen.clone(), cx)));
                        if let Some((color, _)) = mark {
                            row = row.child(div().size(px(8.)).flex_none().rounded_full().bg(color));
                        }
                        rows = rows.child(row);
                    }
                }
                col.child(Self::heading(name.clone(), p))
                    .child(rows)
                    .child(div().h(px(1.)).mx(px(14.)).my(px(6.)).bg(p.divider))
                    .child(div().pb(px(8.)).child(Self::row("new-tab", IconName::Plus, t!("New tab").to_string(), None, p).on_click(cx.listener(|this, _, _, cx| this.new_tab(cx)))))
                    .into_any_element()
            }
            Screen::Failed(error) => col
                .child(Self::heading(t!("Could not connect").to_string(), p))
                .child(div().px(px(20.)).pb(px(10.)).text_sm().text_color(p.danger).child(error.clone()))
                .child(div().px(px(20.)).pb(px(14.)).flex().child(Self::back_button(p, cx)))
                .into_any_element(),
        }
    }
}

impl Render for ConnectDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.clock.tick(Instant::now());
        let now = self.clock.now();
        let v = self.appear.value(now);
        if self.appear.running(now) {
            window.request_animation_frame();
        }
        if self.clear_inputs {
            self.clear_inputs = false;
            for input in [self.link_input.clone(), self.pin_input.clone()] {
                input.update(cx, |i, cx| i.set_value("", window, cx));
            }
        }
        if let Some(fixed) = self.pin_fix.take() {
            self.pin_input.update(cx, |i, cx| i.set_value(fixed, window, cx));
        }
        match self.focus_next.take() {
            Some(Focus::Link) => self.link_input.update(cx, |i, cx| i.focus(window, cx)),
            Some(Focus::Pin) => self.pin_input.update(cx, |i, cx| i.focus(window, cx)),
            Some(Focus::Dialog) => self.focus_handle.focus(window, cx),
            None => {}
        }
        let theme = Theme::get(cx);
        let (p, mono) = (*theme.palette(), theme.fonts.mono_family.clone());
        let fade = v.clamp(0., 1.);
        let viewport = window.viewport_size();
        let width = (f32::from(viewport.width) - 32.).clamp(300., CARD_W) * (0.94 + 0.06 * v.min(1.05));
        let top = (f32::from(viewport.height) * 0.11).max(10.) - (1. - v) * 10.;
        let shadow = BoxShadow { color: Hsla { a: 0.28 * fade, ..black() }, offset: point(px(0.), px(18.)), blur_radius: px(48.), spread_radius: px(-8.), inset: false };
        let body = self.body(&p, mono, cx);
        div()
            .id("connect-dialog")
            .track_focus(&self.focus_handle)
            .absolute()
            .inset_0()
            .occlude()
            .bg(Hsla { a: 0.22 * fade, ..black() })
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" {
                    this.back(cx);
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close(cx)))
            .flex()
            .justify_center()
            .items_start()
            .child(
                div()
                    .mt(px(top))
                    .w(px(width))
                    .opacity(fade)
                    .flex()
                    .flex_col()
                    .rounded(px(14.))
                    .bg(p.card_bg)
                    .border_1()
                    .border_color(p.border)
                    .shadow(vec![shadow])
                    .overflow_hidden()
                    .text_color(p.text)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .h(px(48.))
                            .px(px(20.))
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(icon(IconName::Monitor, px(16.), p.accent))
                            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(t!("Connect to a computer"))),
                    )
                    .child(body),
            )
    }
}

#[cfg(test)]
mod tests {
    // not `super::*`: gpui's glob brings its own `test` macro
    use super::{NetEvent, NetIo, NetSender, TerminalInfo, group, terminal_label};
    use inal_term::{ExternalIo, ExternalRead};
    use std::sync::{Arc, Mutex, mpsc};

    #[derive(Default)]
    struct Seen {
        input: Vec<Vec<u8>>,
        sizes: Vec<(u16, u16)>,
    }

    struct Stand(Arc<Mutex<Seen>>);

    impl NetSender for Stand {
        fn input(&self, bytes: Vec<u8>) {
            self.0.lock().unwrap().input.push(bytes);
        }
        fn resize(&self, cols: u16, rows: u16) {
            self.0.lock().unwrap().sizes.push((cols, rows));
        }
    }

    #[test]
    fn net_io_adapter_round_trip() {
        let (tx, rx) = mpsc::channel();
        let seen = Arc::new(Mutex::new(Seen::default()));
        let io = NetIo::new(rx, Box::new(Stand(seen.clone())), Box::new(|| {}));
        let mut out = Vec::new();

        // output arrives through read, several pieces in one go
        tx.send(NetEvent::Output(b"he".to_vec())).unwrap();
        tx.send(NetEvent::Output(b"llo".to_vec())).unwrap();
        assert_eq!(io.read(500, &mut out), ExternalRead::Data);
        assert_eq!(out, b"hello");

        // a size report comes after the data before it, as its own answer
        tx.send(NetEvent::Output(b"x".to_vec())).unwrap();
        tx.send(NetEvent::Size(40, 10)).unwrap();
        assert_eq!(io.read(500, &mut out), ExternalRead::Data);
        assert_eq!(out, b"x");
        assert_eq!(io.read(500, &mut out), ExternalRead::Size(40, 10));

        // nothing to say: the wait ends
        assert_eq!(io.read(20, &mut out), ExternalRead::Timeout);

        // writes and resizes reach the other side
        io.write(b"ls\r".to_vec());
        io.resize(100, 30);
        {
            let seen = seen.lock().unwrap();
            assert_eq!(seen.input, vec![b"ls\r".to_vec()]);
            assert_eq!(seen.sizes, vec![(100, 30)]);
        }

        // the program ending is the stream ending, with its code
        tx.send(NetEvent::Exit(Some(3))).unwrap();
        assert_eq!(io.read(500, &mut out), ExternalRead::End(Some(3)));
        assert_eq!(io.read(500, &mut out), ExternalRead::End(Some(3)), "and it stays ended");
    }

    #[test]
    fn closing_ends_a_waiting_read_and_tells_the_task() {
        let (_tx, rx) = mpsc::channel::<NetEvent>();
        let closed = Arc::new(Mutex::new(0));
        let c = closed.clone();
        let io = Arc::new(NetIo::new(rx, Box::new(Stand(Arc::default())), Box::new(move || *c.lock().unwrap() += 1)));
        let reader = {
            let io = io.clone();
            std::thread::spawn(move || io.read(u32::MAX, &mut Vec::new()))
        };
        std::thread::sleep(std::time::Duration::from_millis(60));
        io.close();
        assert_eq!(reader.join().unwrap(), ExternalRead::End(None));
        io.close();
        assert_eq!(*closed.lock().unwrap(), 1, "the task is told once");
    }

    #[test]
    fn a_dropped_connection_ends_the_stream() {
        let (tx, rx) = mpsc::channel::<NetEvent>();
        let io = NetIo::new(rx, Box::new(Stand(Arc::default())), Box::new(|| {}));
        drop(tx);
        assert_eq!(io.read(500, &mut Vec::new()), ExternalRead::End(None));
    }

    fn info(session: &str, window: u64, tab: u64, pane: u64) -> TerminalInfo {
        TerminalInfo { session: session.into(), title: session.into(), tab_name: None, shell: "pwsh".into(), window, tab, pane, status: String::new(), cols: 80, rows: 24 }
    }

    #[test]
    fn terminals_group_by_window_then_tab() {
        let list = vec![info("c", 2, 1, 1), info("b", 1, 2, 1), info("a", 1, 1, 1), info("a2", 1, 1, 2)];
        let groups = group(&list);
        let names: Vec<Vec<Vec<&str>>> = groups.iter().map(|w| w.iter().map(|t| t.iter().map(|i| i.session.as_str()).collect()).collect()).collect();
        assert_eq!(names, vec![vec![vec!["a", "a2"], vec!["b"]], vec![vec!["c"]]]);
    }

    #[test]
    fn a_terminal_is_named_by_its_tab_then_title_then_shell() {
        let mut t = info("s", 1, 1, 1);
        t.title = "claude".into();
        assert_eq!(terminal_label(&t), "claude");
        t.tab_name = Some("api".into());
        assert_eq!(terminal_label(&t), "api");
        t.tab_name = Some("  ".into());
        t.title = String::new();
        assert_eq!(terminal_label(&t), "pwsh");
    }
}
