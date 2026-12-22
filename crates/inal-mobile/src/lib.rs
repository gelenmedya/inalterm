//! The phone's core, shared by the iOS and the Android app: the connection to a computer (pairing, PIN,
//! its terminal list) and the terminals it views (`grid`). Exposed to Swift with UniFFI; the app draws the screens and
//! keeps the keys and tokens in the Keychain.
//!
//! Everything slow runs on the core's own tokio runtime; the exported `async` methods hand their work to it, so Swift
//! may await them from any executor.

use std::fmt;
use std::sync::Arc;

use data_encoding::BASE32_NOPAD;
use inal_remote::client::Client;
use inal_remote::proto::{DeviceKind, TerminalInfo};
use iroh::{EndpointAddr, SecretKey};
use tokio::runtime::{Handle, Runtime};
use tokio::sync::Mutex;

mod grid;
#[cfg(any(target_vendor = "apple", target_os = "android"))]
mod render;
#[cfg(target_os = "android")]
mod android;

pub use grid::{GridSize, Terminal, TerminalListener};
#[cfg(any(target_vendor = "apple", target_os = "android"))]
pub use render::{EmojiDrawer, Renderer};

uniffi::setup_scaffolding!();

/// What went wrong, in words for the person (Swift shows `message`).
#[derive(Debug, uniffi::Error)]
#[uniffi(flat_error)]
pub enum MobileError {
    Failed(String),
}

impl fmt::Display for MobileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MobileError::Failed(m) => f.write_str(m),
        }
    }
}

impl From<anyhow::Error> for MobileError {
    fn from(e: anyhow::Error) -> Self {
        MobileError::Failed(format!("{e:#}"))
    }
}

pub(crate) fn failed(m: impl Into<String>) -> MobileError {
    MobileError::Failed(m.into())
}

type Result<T> = std::result::Result<T, MobileError>;

/// Runs `fut` on the core's runtime and waits for it (from whatever executor the caller is on).
async fn on<T: Send + 'static>(rt: &Handle, fut: impl Future<Output = Result<T>> + Send + 'static) -> Result<T> {
    rt.spawn(fut).await.map_err(|e| failed(format!("the task ended: {e}")))?
}

// ---- keys and links ------------------------------------------------------------------------------------------------

/// A new random device key (32 bytes), for the Keychain. The phone's identity: a computer knows it by its public half.
#[uniffi::export]
pub fn new_device_key() -> Vec<u8> {
    SecretKey::generate().to_bytes().to_vec()
}

/// A scanned pairing link, read.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct PairLinkInfo {
    /// The computer's name.
    pub name: String,
    /// Where the computer is (pass to `Core::connect`; keep it with the pairing to connect again later).
    pub server: String,
    /// Seconds since the Unix epoch after which the link no longer pairs.
    pub expires: u64,
    /// The link itself, for `Connection::pair`.
    pub link: String,
}

/// Reads a pairing link (the QR code's text).
#[uniffi::export]
pub fn read_pair_link(link: String) -> Result<PairLinkInfo> {
    let l = inal_remote::link::decode_link(&link)?;
    Ok(PairLinkInfo { name: l.name.clone(), server: encode_server(&l.server), expires: l.expires, link })
}

fn encode_server(addr: &EndpointAddr) -> String {
    BASE32_NOPAD.encode(&postcard::to_allocvec(addr).expect("postcard serialization of an address"))
}

fn decode_server(s: &str) -> Result<EndpointAddr> {
    let bytes = BASE32_NOPAD.decode(s.trim().to_ascii_uppercase().as_bytes()).map_err(|_| failed("not a computer's address"))?;
    postcard::from_bytes(&bytes).map_err(|_| failed("not a computer's address"))
}

// ---- the core ------------------------------------------------------------------------------------------------------

/// The app's one core: the device key, the device's name and the runtime every connection runs on.
#[derive(uniffi::Object)]
pub struct Core {
    rt: Runtime,
    key: SecretKey,
    name: String,
}

#[uniffi::export]
impl Core {
    /// `key`: the 32 bytes from `new_device_key`, kept in the Keychain; `device_name`: what computers call this phone.
    #[uniffi::constructor]
    pub fn new(key: Vec<u8>, device_name: String) -> Result<Arc<Core>> {
        let key: [u8; 32] = key.as_slice().try_into().map_err(|_| failed("the device key is damaged"))?;
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("inal-mobile")
            .enable_all()
            .build()
            .map_err(|e| failed(format!("cannot start: {e}")))?;
        Ok(Arc::new(Core { rt, key: SecretKey::from_bytes(&key), name: device_name }))
    }

    /// This phone's id, as a computer lists it.
    pub fn device_id(&self) -> String {
        self.key.public().to_string()
    }

    /// Connects to a computer (`server` from `PairLinkInfo` or a saved pairing). Then either `pair` (a new pairing)
    /// or `auth` (a paired computer).
    pub async fn connect(&self, server: String) -> Result<Arc<Connection>> {
        let addr = decode_server(&server)?;
        let (key, name, rt) = (self.key.clone(), self.name.clone(), self.rt.handle().clone());
        let client = on(&rt, async move { Ok(Client::connect(key, addr, name, DeviceKind::Phone).await?) }).await?;
        Ok(Connection::new(client, rt))
    }
}

// ---- a connection --------------------------------------------------------------------------------------------------

/// The computer's answer to a PIN or token.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct AuthResult {
    pub ok: bool,
    /// The remembered-PIN token, when "Remember" was asked and the PIN was right: keep it in the Keychain.
    pub token: Option<Vec<u8>>,
    /// Seconds this phone is locked out for (0 when it is not).
    pub locked_secs: u32,
}

/// One terminal (a pane) of the computer.
#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct RemoteTerminal {
    /// What `Connection::open` takes.
    pub session: String,
    pub title: String,
    pub tab_name: Option<String>,
    pub shell: String,
    /// The computer's window, tab and pane, for grouping.
    pub window: u64,
    pub tab: u64,
    pub pane: u64,
    /// inalterm's status mark: "" (none), "working", "waiting", "done" or "error".
    pub status: String,
    pub cols: u16,
    pub rows: u16,
}

impl From<TerminalInfo> for RemoteTerminal {
    fn from(t: TerminalInfo) -> Self {
        RemoteTerminal {
            session: t.session,
            title: t.title,
            tab_name: t.tab_name,
            shell: t.shell,
            window: t.window,
            tab: t.tab,
            pane: t.pane,
            status: t.status,
            cols: t.cols,
            rows: t.rows,
        }
    }
}

/// Hears the computer's terminal list.
#[uniffi::export(with_foreign)]
pub trait TerminalsListener: Send + Sync {
    /// The whole list, after signing in and whenever anything in it changes.
    fn on_terminals(&self, terminals: Vec<RemoteTerminal>);
    /// The connection is over (the computer went away, or disconnected this phone).
    fn on_closed(&self);
}

/// A connection to one computer.
#[derive(uniffi::Object)]
pub struct Connection {
    rt: Handle,
    client: Arc<Mutex<Option<Client>>>,
}

impl Connection {
    /// Wraps a client connected by the caller (tests connect on loopback endpoints).
    #[doc(hidden)]
    pub fn new(client: Client, rt: Handle) -> Arc<Connection> {
        Arc::new(Connection { rt, client: Arc::new(Mutex::new(Some(client))) })
    }
}

/// Runs `$body` with the connection's client bound to `$c`, on the core's runtime.
macro_rules! with_client {
    ($conn:expr, |$c:ident| $body:expr) => {{
        let client = $conn.client.clone();
        on(&$conn.rt, async move {
            let mut guard = client.lock().await;
            let $c = guard.as_mut().ok_or_else(|| failed("the connection is closed"))?;
            Ok($body)
        })
        .await
    }};
}

#[uniffi::export]
impl Connection {
    /// Starts pairing with a scanned link; returns the six digits to compare with the computer's.
    pub async fn pair(&self, link: String) -> Result<String> {
        let link = inal_remote::link::decode_link(&link)?;
        with_client!(self, |c| c.pair(&link).await?)
    }

    /// Waits (up to three minutes) for the person at the computer to accept (`true`) or reject this phone. After an
    /// accept, the same connection goes on to `auth`.
    pub async fn pair_result(&self) -> Result<bool> {
        with_client!(self, |c| c.pair_result().await?)
    }

    /// Signs in with the remembered token (tried first) or the PIN. A wrong PIN returns `ok: false` and can be tried
    /// again on this connection, until a lockout.
    pub async fn auth(&self, pin: Option<String>, token: Option<Vec<u8>>, remember: bool) -> Result<AuthResult> {
        let token: Option<[u8; 32]> = token.and_then(|t| t.as_slice().try_into().ok());
        let out = with_client!(self, |c| c.auth(pin.as_deref(), token, remember).await?)?;
        Ok(AuthResult { ok: out.ok, token: out.token.map(|t| t.to_vec()), locked_secs: out.locked_secs })
    }

    /// The computer's terminals (after signing in).
    pub async fn terminals(&self) -> Result<Vec<RemoteTerminal>> {
        let list = with_client!(self, |c| c.terminals().await?)?;
        Ok(list.into_iter().map(Into::into).collect())
    }

    /// Calls `listener` with every new terminal list until the connection ends (after signing in).
    pub fn watch_terminals(&self, listener: Arc<dyn TerminalsListener>) {
        let client = self.client.clone();
        self.rt.spawn(async move {
            let mut updates = match client.lock().await.as_ref() {
                Some(c) => c.updates(),
                None => return listener.on_closed(),
            };
            // the current list first (it may have come before the watch began)
            let first: Vec<RemoteTerminal> = updates.borrow_and_update().iter().cloned().map(Into::into).collect();
            if !first.is_empty() {
                listener.on_terminals(first);
            }
            while updates.changed().await.is_ok() {
                let list: Vec<RemoteTerminal> = updates.borrow_and_update().iter().cloned().map(Into::into).collect();
                listener.on_terminals(list);
            }
            listener.on_closed();
        });
    }

    /// Asks the computer for a new tab with its default shell.
    pub async fn new_tab(&self) -> Result<()> {
        with_client!(self, |c| c.new_tab().await?)
    }

    /// Starts viewing a terminal at the phone's size: the computer resizes it to `cols` × `rows`, then sends its
    /// replay and everything after it.
    pub async fn open(&self, session: String, cols: u16, rows: u16, listener: Arc<dyn TerminalListener>) -> Result<Arc<Terminal>> {
        let rt = self.rt.clone();
        let term = with_client!(self, |c| c.open(&session, cols, rows).await?)?;
        Ok(Terminal::start(term, GridSize { cols, rows }, listener, &rt))
    }

    /// Says goodbye and closes the connection.
    pub async fn close(&self) {
        let client = self.client.clone();
        let _ = on(&self.rt, async move {
            if let Some(c) = client.lock().await.take() {
                c.close().await;
            }
            Ok(())
        })
        .await;
    }
}
