//! The connecting side: pairs with a computer, answers its PIN challenge, follows its terminal list and opens its
//! terminals. A desktop inalterm and the phone core use the same code.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use iroh::{Endpoint, EndpointAddr, SecretKey, endpoint::{Connection, ConnectionError, RecvStream, SendStream}};
use tokio::{
    sync::{Mutex, mpsc, watch},
    task::JoinHandle,
    time::timeout,
};

use crate::{
    auth,
    link::PairLink,
    proto::{ALPN, Control, DeviceKind, TermMsg, TerminalInfo, read_msg, write_msg},
    server::VERSION,
};

/// How long a step with the computer may take before it counts as lost.
const STEP: Duration = Duration::from_secs(30);

/// The computer's verdict on a PIN or token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuthOutcome {
    pub ok: bool,
    /// The remembered-PIN token, when `remember` was asked and the PIN was right.
    pub token: Option<[u8; 32]>,
    /// Seconds this device is locked out for (0 when it is not).
    pub locked_secs: u32,
}

struct Challenge {
    salt: [u8; 16],
    nonce: [u8; 32],
    token_ok: bool,
}

/// A connection to one computer.
pub struct Client {
    endpoint: Endpoint,
    conn: Connection,
    my_id: String,
    server_id: String,
    send: Arc<Mutex<SendStream>>,
    recv: Option<RecvStream>,
    pending: Option<Challenge>,
    pair_secret: Option<[u8; 32]>,
    updates: watch::Receiver<Vec<TerminalInfo>>,
    first: watch::Receiver<bool>,
    feed: Option<(watch::Sender<Vec<TerminalInfo>>, watch::Sender<bool>)>,
    reader: Option<JoinHandle<()>>,
}

impl Client {
    /// Connects to `server` with the production endpoint (n0 defaults and LAN discovery) on `key`.
    pub async fn connect(key: SecretKey, server: EndpointAddr, name: String, kind: DeviceKind) -> Result<Client> {
        let endpoint = crate::bind_endpoint(key, None, false, false).await?;
        Client::connect_with(endpoint, server, name, kind).await
    }

    /// Connects on an endpoint the caller built (tests use loopback sockets and an in-memory lookup).
    pub async fn connect_with(endpoint: Endpoint, server: EndpointAddr, name: String, kind: DeviceKind) -> Result<Client> {
        let server_id = server.id.to_string();
        let conn = endpoint.connect(server, ALPN).await.context("cannot reach the computer")?;
        let (mut send, recv) = conn.open_bi().await?;
        write_msg(&mut send, &Control::Hello { version: VERSION, name, kind }).await?;
        let (updates_tx, updates) = watch::channel(Vec::new());
        let (first_tx, first) = watch::channel(false);
        Ok(Client {
            my_id: endpoint.id().to_string(),
            endpoint,
            conn,
            server_id,
            send: Arc::new(Mutex::new(send)),
            recv: Some(recv),
            pending: None,
            pair_secret: None,
            updates,
            first,
            feed: Some((updates_tx, first_tx)),
            reader: None,
        })
    }

    async fn read(&mut self, limit: Duration) -> Result<Control> {
        let recv = self.recv.as_mut().context("already signed in")?;
        timeout(limit, read_msg::<Control>(recv)).await.context("the computer did not answer")??.context("the computer hung up")
    }

    /// Starts pairing with a link; returns the six digits to compare with the ones the computer shows.
    pub async fn pair(&mut self, link: &PairLink) -> Result<String> {
        {
            let mut send = self.send.lock().await;
            write_msg(&mut send, &Control::PairStart { secret: link.secret }).await?;
        }
        let theirs = match self.read(STEP).await? {
            Control::PairCode { code } => code,
            other => bail!("unexpected answer to pairing: {other:?}"),
        };
        let mine = auth::pair_code(&self.server_id, &self.my_id, &link.secret);
        if theirs != mine {
            bail!("the pairing codes differ; someone is in the way");
        }
        self.pair_secret = Some(link.secret);
        Ok(mine)
    }

    /// Waits for the person at the computer to accept (`true`) or reject (`false`) this device.
    pub async fn pair_result(&mut self) -> Result<bool> {
        match self.read(Duration::from_secs(3 * 60)).await? {
            Control::PairResult { ok } => Ok(ok),
            other => bail!("unexpected answer to pairing: {other:?}"),
        }
    }

    async fn challenge(&mut self) -> Result<std::result::Result<Challenge, AuthOutcome>> {
        if let Some(c) = self.pending.take() {
            return Ok(Ok(c));
        }
        match self.read(STEP).await? {
            Control::AuthChallenge { salt, nonce, token_ok } => Ok(Ok(Challenge { salt, nonce, token_ok })),
            Control::AuthResult { ok, token, locked_secs } => Ok(Err(AuthOutcome { ok, token, locked_secs })),
            _ => bail!("unexpected message while signing in"),
        }
    }

    /// Answers the computer's challenge. A token (from an earlier "remember") is tried first when the computer
    /// accepts tokens for this device; the PIN is the fallback, and either may be missing. A wrong PIN comes back as
    /// `ok: false` and may be retried with another call on the same connection (until a lockout).
    pub async fn auth(&mut self, pin: Option<&str>, token: Option<[u8; 32]>, remember: bool) -> Result<AuthOutcome> {
        let mut token = token;
        let mut pin = pin;
        loop {
            let ch = match self.challenge().await? {
                Ok(c) => c,
                Err(outcome) => return Ok(outcome),
            };
            let tried_token;
            let answer = match (token.take(), pin) {
                (Some(t), _) if ch.token_ok => {
                    tried_token = true;
                    Control::AuthToken { token: t }
                }
                (_, Some(p)) => {
                    tried_token = false;
                    pin = None;
                    let (p, salt) = (p.to_string(), ch.salt);
                    let key = tokio::task::spawn_blocking(move || auth::pin_key(&p, &salt)).await?;
                    Control::AuthPin { proof: auth::proof(&key, &ch.nonce, &self.my_id), remember }
                }
                _ => {
                    // nothing to answer with: keep the challenge for the next call
                    self.pending = Some(ch);
                    return Ok(AuthOutcome { ok: false, token: None, locked_secs: 0 });
                }
            };
            {
                let mut send = self.send.lock().await;
                write_msg(&mut send, &answer).await?;
            }
            let Control::AuthResult { ok, token: new_token, locked_secs } = self.read(Duration::from_secs(60)).await? else {
                bail!("unexpected answer to the PIN");
            };
            let outcome = AuthOutcome { ok, token: new_token, locked_secs };
            if ok {
                self.start_reader();
                return Ok(outcome);
            }
            if tried_token && pin.is_some() && locked_secs == 0 {
                continue; // the token failed; the PIN is next
            }
            return Ok(outcome);
        }
    }

    fn start_reader(&mut self) {
        let (Some(mut recv), Some((terms, first))) = (self.recv.take(), self.feed.take()) else { return };
        self.reader = Some(tokio::spawn(async move {
            while let Ok(Some(msg)) = read_msg::<Control>(&mut recv).await {
                if let Control::Terminals(list) = msg {
                    let _ = terms.send(list);
                    let _ = first.send(true);
                }
            }
        }));
    }

    /// The computer's terminals: waits for the first list after signing in, then returns the latest.
    pub async fn terminals(&mut self) -> Result<Vec<TerminalInfo>> {
        if self.reader.is_none() {
            bail!("not signed in");
        }
        self.first.wait_for(|got| *got).await.context("the computer hung up")?;
        Ok(self.updates.borrow().clone())
    }

    /// A receiver that changes whenever the computer pushes a new list.
    pub fn updates(&self) -> watch::Receiver<Vec<TerminalInfo>> {
        self.updates.clone()
    }

    /// Starts viewing a terminal; the computer answers with its replay.
    pub async fn open(&self, session: &str, cols: u16, rows: u16) -> Result<ClientTerminal> {
        let (mut send, mut recv) = self.conn.open_bi().await?;
        write_msg(&mut send, &TermMsg::Open { session: session.to_string(), cols, rows }).await?;
        let replay = match timeout(STEP, read_msg::<TermMsg>(&mut recv)).await.context("the computer did not answer")?? {
            Some(TermMsg::Replay(bytes)) => bytes,
            Some(TermMsg::Exit(_)) => bail!("that terminal is gone"),
            _ => bail!("unexpected answer to open"),
        };
        let (tx, mut rx) = mpsc::unbounded_channel::<TermMsg>();
        // ends (finishing the stream) when the `ClientTerminal` is dropped and its sender with it
        tokio::spawn(async move {
            while let Some(m) = rx.recv().await {
                if write_msg(&mut send, &m).await.is_err() {
                    return;
                }
            }
            let _ = send.finish();
        });
        Ok(ClientTerminal { replay, recv, tx, _conn: self.conn.clone() })
    }

    /// Asks the computer to open a new tab with its default shell.
    pub async fn new_tab(&self) -> Result<()> {
        let mut send = self.send.lock().await;
        write_msg(&mut send, &Control::NewTab).await
    }

    /// Resolves with the application error code when the computer closed the connection (1: not paired, 2:
    /// refused, 3: disconnected by the computer, 0: shut down or finished); `None` when it ended some other way.
    pub async fn closed_code(&self) -> Option<u32> {
        match self.conn.closed().await {
            ConnectionError::ApplicationClosed(c) => u32::try_from(u64::from(c.error_code)).ok(),
            _ => None,
        }
    }

    /// Whether the connection has ended (the computer left, or it was closed).
    pub fn is_closed(&self) -> bool {
        self.conn.close_reason().is_some()
    }

    /// Says goodbye and closes the endpoint, waiting until it is done.
    pub async fn close(mut self) {
        if let Ok(mut send) = self.send.try_lock() {
            let _ = write_msg(&mut send, &Control::Bye).await;
        }
        self.conn.close(0u32.into(), b"bye");
        if let Some(r) = self.reader.take() {
            r.abort();
        }
        self.endpoint.close().await;
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if let Some(r) = self.reader.take() {
            r.abort();
        }
        self.conn.close(0u32.into(), b"bye");
        // the close frame only leaves once the endpoint has been closed; do it in the background
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let endpoint = self.endpoint.clone();
            rt.spawn(async move { endpoint.close().await });
        }
    }
}

/// One viewed terminal.
pub struct ClientTerminal {
    replay: Vec<u8>,
    recv: RecvStream,
    tx: mpsc::UnboundedSender<TermMsg>,
    _conn: Connection,
}

impl ClientTerminal {
    /// The computer's snapshot of the screen, to feed the grid first.
    pub fn replay(&self) -> &[u8] {
        &self.replay
    }

    /// The next `Output`, `Size` or `Exit`; `None` when the stream is over.
    pub async fn next(&mut self) -> Option<TermMsg> {
        read_msg::<TermMsg>(&mut self.recv).await.ok().flatten()
    }

    pub fn input(&self, bytes: Vec<u8>) {
        let _ = self.tx.send(TermMsg::Input(bytes));
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        let _ = self.tx.send(TermMsg::Resize { cols, rows });
    }

    /// The writing half, for a task other than the one waiting in `next` (a pending `next` cannot be cancelled
    /// without losing part of a frame). The stream ends once this and every clone of it are dropped.
    pub fn sender(&self) -> TermSender {
        TermSender(self.tx.clone())
    }
}

/// Input and resizes for a viewed terminal, from any thread.
#[derive(Clone)]
pub struct TermSender(mpsc::UnboundedSender<TermMsg>);

impl TermSender {
    pub fn input(&self, bytes: Vec<u8>) {
        let _ = self.0.send(TermMsg::Input(bytes));
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        let _ = self.0.send(TermMsg::Resize { cols, rows });
    }
}
