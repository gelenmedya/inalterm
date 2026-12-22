# Remote terminals, Windows side: implementation plan

> For agentic workers: implement task by task, in order; each task ends with its tests passing, clippy clean
> (`cargo clippy --workspace --all-targets --locked -- -D warnings`) and a commit on branch `remote`. Steps use
> checkboxes.

**Goal:** On Windows, an inalterm shares its terminals with paired devices over iroh (pairing, PIN, device panel,
Settings › Remote) and opens another inalterm's terminal as a tab.

**Architecture:** The session host learns protocol 2 (several clients per session, per-session metadata, size
reports). A new crate `inal-remote` holds everything that is not Windows- or GPUI-specific: the wire protocol, the
store (paired devices, PIN, tokens), pairing and PIN math, and the iroh server and client on a tokio runtime; the
phone core reuses it later. The `inalterm` app runs the server in one process (a named mutex), bridges it to the
host, shows the device badge and panel, and opens remote terminals through an engine source fed by `inal-remote`'s
client.

**Tech stack:** Rust 2024, iroh 1.x (latest 1.x on crates.io), tokio, serde + postcard, argon2, hmac + sha2, rand,
data-encoding (base32), qrcode, windows crate (DPAPI), GPUI (existing).

**Spec:** `docs/design/2026-12-22-mobile-remote.md` (read it first; this plan covers its "Order of work" step 2).

## Global constraints

- Remote access is off until the user turns it on; turning it on requires a PIN of 4-8 digits.
- Only endpoint ids of paired devices are accepted; anything else is dropped before any application data.
- The PIN never crosses the wire; 5 wrong answers lock that device out for 60 s, doubling each time (state kept in
  `remote.toml`, so a restart does not reset it).
- An elevated (administrator) inalterm never runs the remote endpoint and never lists sessions of the elevated host.
- The session host stays local: it only ever listens on its pipe.
- Terminal bytes are passed through unchanged (the client's alacritty grid gets exactly what the PC's gets).
- ALPN `inalterm/remote/1`; host `PROTOCOL` = 2.
- Files: `%APPDATA%\inalterm\remote.toml` (through `inal_ui::paths::data_dir()`, so `INALTERM_CONFIG_DIR` works).
- UI strings in English in code and Turkish in `crates/inalterm/src/i18n_tr.rs` (the other 20 languages fall back to
  English until translated).
- No changes to how terminals behave when remote access is off.
- Change from the spec (simpler, same result): the phone's "+" opens the new tab in the remote-serving process's last
  active window; no cross-process `NewTab` frame.

## Review focus

1. A client vanishes mid-session (network drop, phone locked): the PC session keeps running, the watcher is removed,
   and the PC terminal returns to its own size at the next interaction. Test: Task 1 `watcher_drop_keeps_session`,
   Task 6 `abrupt_disconnect_releases_view`.
2. Remote access switched off while devices are connected: every connection closes at once and the endpoint stops.
   Test: Task 6 `shutdown_closes_connections`.
3. A device keeps reconnecting with wrong PINs: the lockout holds across connections and restarts. Test: Task 4
   `lockout_survives_reload`, Task 6 `lockout_across_connections`.
4. Two inalterm processes (rustyfiles' "Open in inalterm" starts one each time): only one serves; when it exits the
   other takes over. Test: Task 8 `second_process_does_not_serve` (mutex unit test).
5. An elevated inalterm starts first: it must not take the mutex. Test: Task 8 `elevated_never_serves`.

---

### Task 1: Session host protocol 2 (Watch, Meta, List, Size)

**Files:**
- Modify: `crates/inal-term/src/host.rs`

**Interfaces:**
- Produces (in `inal_term::host`):
  - `pub fn watch(session: &str) -> io::Result<(Remote, RemoteReader, Vec<u8>)>` — joins as an extra client.
  - `pub fn list() -> io::Result<Vec<SessionInfo>>` — every live session of this user's non-elevated host of this
    build.
  - `#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)] pub struct SessionInfo { pub session: String
    /* session_ref */, pub meta: SessionMeta, pub cols: u16, pub rows: u16, pub watchers: u16 }`
  - `#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)] pub struct SessionMeta { pub title: String,
    pub tab_name: Option<String>, pub shell: String, pub window: u64, pub tab: u64, pub pane: u64, pub status:
    String /* "", "working", "waiting", "done" */, pub viewer: Option<String> /* device name viewing it */ }`
  - `ToHost::Meta(SessionMeta)`; `FromHost::Size(u16, u16)` (sent to every client whenever any client resizes).
- Frames: `WATCH = 7` (first frame; payload the id), `META = 8` (JSON), `LIST = 9` (first frame; reply `LISTED = 69`
  with JSON `Vec<SessionInfo>`, then the host closes), `SIZE = 70` (cols u16 LE, rows u16 LE). `PROTOCOL = 2`.

- [ ] **Step 1: Make the host testable in-process.** Add `pub(crate) fn serve_in_thread(build: &str) ->
  io::Result<()>` (`#[cfg(test)]`) that runs the host's accept loop on a thread for a unique test build string, and
  let `host::enabled()` stay false in tests for windows code paths other than these tests.
- [ ] **Step 2: Write the failing tests** in `host.rs` `mod tests` (each with its own build string):
  - `watch_gets_replay_and_output`: spawn `cmd /c echo hello & ping -n 2 127.0.0.1 >nul` via `spawn`, `watch` it,
    assert the watcher's replay or next outputs contain `hello`, and that the owner still receives output.
  - `input_from_watcher_reaches_shell`: spawn `cmd`, watch, send `ToHost::Input(b"echo w1\r\n")` from the watcher,
    assert both readers see `w1`.
  - `watcher_drop_keeps_session`: drop the watcher connection; `list()` still has the session; owner still works.
  - `resize_is_reported_to_all`: watcher sends `Resize(50, 20)`; owner reader yields `FromHost::Size(50, 20)`.
  - `meta_shows_in_list`: owner sends `Meta(SessionMeta { title: "t".into(), .. })`; `list()` returns it with
    `watchers: 1` after a watch.
- [ ] **Step 3: Run** `cargo test -p inal-term --lib host::` — expected FAIL (functions missing).
- [ ] **Step 4: Implement.** `Inner::client` becomes the owner (unchanged rules) plus `watchers: Vec<(u64, Arc<Conn>)>`;
  output fans out to owner and watchers under the same lock as today; a failed send to a watcher removes it; `Meta`
  stored on `Session`; `Size` sent to every client after `console.resize`; `LIST` answered from `sessions()`.
- [ ] **Step 5: Run** the host tests and `cargo test --workspace --locked` — PASS.
- [ ] **Step 6: Commit** `Session host protocol 2: watchers, metadata, list, size reports`.

### Task 2: Engine source for an outside stream, and a terminal that shows another device's size

**Files:**
- Modify: `crates/inal-term/src/engine.rs`, `crates/inal-term/src/view.rs`, `crates/inal-term/src/lib.rs`

**Interfaces:**
- Produces:
  - `pub trait ExternalIo: Send + 'static { fn read(&mut self, wait_ms: u32, out: &mut Vec<u8>) -> ExternalRead;
    fn write(&self, bytes: Vec<u8>); fn resize(&self, cols: u16, rows: u16); }` and `pub enum ExternalRead { Data,
    Size(u16, u16), Timeout, End(Option<u32>) }` in `engine.rs`, re-exported from `lib.rs`.
  - `Engine::external(io: Box<dyn ExternalIo>, replay: Vec<u8>, scrollback: usize, cursor: CursorStyle, size: GridSize,
    cell_px: (u16, u16), theme: Option<inal_ui::TerminalColors>) -> io::Result<(Engine, UnboundedReceiver<EngineEvent>)>`
    (Windows and Unix; runs the same `read_loop` on Windows, an equivalent thread on Unix).
  - `EngineEvent::ForeignSize(u16, u16)` — the grid was resized by another client (from `FromHost::Size` or
    `ExternalRead::Size` when it differs from the engine's own last size).
  - `SpawnOptions { external: Option<ExternalSpawn>, .. }` where `pub struct ExternalSpawn { pub io: Arc<Mutex<Option<Box<dyn ExternalIo>>>>, pub replay: Vec<u8>, pub device: String }` (taken once by the view).
  - `TerminalView::foreign_size(&self) -> Option<(u16, u16)>` and `TerminalView::take_size_back(&mut self, cx)`.
  - `TerminalEvent::SizeTakenBy(Option<String>)` (device name or None) for the tab badge.
- Behaviour: on `ForeignSize`, the view stops pushing its own size, resizes the grid to the foreign size, draws it
  at its normal cell size from the top left (rest of the pane empty), and shows an "on <device>" mark in the
  terminal's top right. A mouse-down or key-down in that terminal calls `take_size_back`: it sends the pane's size
  again (which reaches the other clients as `Size`).

- [ ] **Step 1: Write the failing tests** (engine tests, Windows): `external_source_feeds_grid` — an `ExternalIo`
  test double returning `b"\x1b[31mred\x1b[0m"` then `End(Some(0))`; assert the grid's row 0 starts with `red` and a
  `ChildExit` event arrives. `foreign_size_event` — the double returns `Size(40, 10)`; assert
  `EngineEvent::ForeignSize(40, 10)`.
- [ ] **Step 2: Run** `cargo test -p inal-term --lib engine::` — FAIL.
- [ ] **Step 3: Implement** `ExternalIo`, `Engine::external`, the `ForeignSize` path from both the host source and the
  external source, and the view behaviour above. The foreign-size mark text goes through `t!("on {device}")`.
- [ ] **Step 4: Run** `cargo test --workspace --locked` — PASS; `cargo build -p inalterm` — OK.
- [ ] **Step 5: Commit** `A terminal can be fed by an outside stream and show another device's size`.

### Task 3: `inal-remote` crate — wire protocol

**Files:**
- Create: `crates/inal-remote/Cargo.toml`, `crates/inal-remote/src/lib.rs`, `crates/inal-remote/src/proto.rs`
- Modify: root `Cargo.toml` (workspace member + dependencies)

**Interfaces:**
- Produces (`inal_remote::proto`):
  - `pub const ALPN: &[u8] = b"inalterm/remote/1";`
  - `pub enum Control` (serde, postcard) with variants: `Hello { version: u32, name: String, kind: DeviceKind }`,
    `PairStart { secret: [u8; 32] }`, `PairCode { code: String /* 6 digits */ }`, `PairResult { ok: bool }`,
    `AuthChallenge { salt: [u8; 16], nonce: [u8; 32], token_ok: bool }`, `AuthPin { proof: [u8; 32], remember: bool }`,
    `AuthToken { token: [u8; 32] }`, `AuthResult { ok: bool, token: Option<[u8; 32]>, locked_secs: u32 }`,
    `Terminals(Vec<TerminalInfo>)`, `NewTab`, `Bye`.
  - `pub enum DeviceKind { Phone, Computer }`.
  - `pub struct TerminalInfo { pub session: String, pub title: String, pub tab_name: Option<String>, pub shell: String,
    pub window: u64, pub tab: u64, pub pane: u64, pub status: String, pub cols: u16, pub rows: u16 }`.
  - `pub enum TermMsg { Open { session: String, cols: u16, rows: u16 }, Replay(Vec<u8>), Output(Vec<u8>), Input(Vec<u8>),
    Resize { cols: u16, rows: u16 }, Size { cols: u16, rows: u16 }, Exit(Option<u32>) }`.
  - `pub async fn write_msg<T: Serialize>(w: &mut iroh::endpoint::SendStream, msg: &T) -> anyhow::Result<()>` and
    `pub async fn read_msg<T: DeserializeOwned>(r: &mut iroh::endpoint::RecvStream) -> anyhow::Result<Option<T>>`:
    u32 LE length + postcard; reject frames over 16 MiB.
  - Pure framing helpers for tests: `pub fn encode<T: Serialize>(msg: &T) -> Vec<u8>`, `pub fn decode_frames<T:
    DeserializeOwned>(buf: &mut Vec<u8>) -> anyhow::Result<Vec<T>>`.

- [ ] **Step 1: Failing tests** `proto::tests`: `round_trip_every_control`, `round_trip_term_output_with_bytes_0_to_255`,
  `partial_frames_wait_for_more`, `oversized_frame_is_an_error`.
- [ ] **Step 2: Run** `cargo test -p inal-remote` — FAIL.
- [ ] **Step 3: Implement.** Add the crate with dependencies `iroh = "1"`, `tokio` (rt-multi-thread, macros, sync,
  time), `serde`, `postcard` (alloc), `anyhow`. `cargo update -p iroh` and commit `Cargo.lock` (the build uses
  `--locked`).
- [ ] **Step 4: Run** tests — PASS; clippy clean.
- [ ] **Step 5: Commit** `inal-remote: the wire protocol`.

### Task 4: `inal-remote` — store, pairing code, PIN proof, lockout

**Files:**
- Create: `crates/inal-remote/src/store.rs`, `crates/inal-remote/src/auth.rs`, `crates/inal-remote/src/secret.rs`

**Interfaces:**
- Produces:
  - `store::Store { pub devices: Vec<Device>, pub pin: Option<PinRecord>, pub relay: Option<String> }` (serde TOML) with
    `pub fn load(path: &Path) -> Store`, `pub fn save(&self, path: &Path) -> io::Result<()>` (atomic write).
  - `store::Device { pub id: String /* EndpointId string */, pub name: String, pub kind: DeviceKind, pub paired_at:
    u64, pub last_seen: u64, pub token_hashes: Vec<String> /* hex sha256 */, pub failures: u32, pub locked_until: u64 }`.
  - `store::PinRecord { pub salt: [u8; 16] /* hex in TOML */, pub key: [u8; 32] /* hex */ }`.
  - `auth::pin_key(pin: &str, salt: &[u8; 16]) -> [u8; 32]` — argon2id (m=19456 KiB, t=2, p=1), output 32 bytes.
  - `auth::pin_valid(pin: &str) -> bool` — 4 to 8 ASCII digits.
  - `auth::proof(key: &[u8; 32], nonce: &[u8; 32], client_id: &str) -> [u8; 32]` — HMAC-SHA256 over nonce ‖ client id.
  - `auth::pair_code(server_id: &str, client_id: &str, secret: &[u8; 32]) -> String` — 6 digits from SHA-256 of
    `"inalterm-pair" ‖ server_id ‖ client_id ‖ secret`, first 4 bytes as u32 big-endian mod 1 000 000, zero-padded.
  - `auth::Lockout`: `fn register_failure(dev: &mut Device, now: u64)` (5th consecutive failure locks 60 s, each
    further lock doubles, capped at 1 h), `fn is_locked(dev: &Device, now: u64) -> Option<u64 /* secs left */>`,
    `fn register_success(dev: &mut Device)`.
  - `secret::load_or_create_key(path: &Path) -> iroh::SecretKey` — the endpoint secret in `remote.key`, protected
    with DPAPI (`CryptProtectData`, current user) on Windows, file mode 0600 elsewhere.
  - `pub fn remote_dir() -> PathBuf` is NOT here: the app passes paths in (`inal_ui::paths::data_dir()`).

- [ ] **Step 1: Failing tests:** `pin_valid_bounds` ("123" no, "1234" yes, "12345678" yes, "123456789" no, "12a4" no),
  `proof_matches_only_with_same_pin`, `pair_code_is_six_digits_and_symmetric_inputs_matter` (swapping ids changes
  it), `lockout_after_five_failures_then_doubles`, `success_resets_failures`, `lockout_survives_reload` (save, load,
  still locked), `store_round_trip`, `key_round_trip` (load_or_create twice gives the same public key).
- [ ] **Step 2: Run** — FAIL.
- [ ] **Step 3: Implement** with crates `argon2`, `hmac`, `sha2`, `rand`, `hex`, `toml`, and `windows` (feature
  `Win32_Security_Cryptography`) for DPAPI.
- [ ] **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** `inal-remote: store, pairing code, PIN proof and lockout`.

### Task 5: `inal-remote` — pairing links and LAN discovery

**Files:**
- Create: `crates/inal-remote/src/link.rs`

**Interfaces:**
- Produces:
  - `pub struct PairLink { pub server: iroh::EndpointAddr, pub secret: [u8; 32], pub name: String, pub expires: u64 }`.
  - `pub fn encode_link(l: &PairLink) -> String` → `inalterm://pair/<base32 no padding of postcard bytes>` (the QR
    code carries the same string); `pub fn decode_link(s: &str) -> anyhow::Result<PairLink>` (accepts surrounding
    whitespace and upper/lower case).
  - `pub fn qr_svg(text: &str) -> String` (qrcode crate, error correction M, dark modules `#000`, no margin wider
    than 2 modules).
- [ ] **Step 1: Failing tests:** `link_round_trip`, `link_rejects_other_schemes`, `link_tolerates_case_and_spaces`,
  `qr_svg_is_svg`.
- [ ] **Step 2-4:** run (FAIL), implement, run (PASS).
- [ ] **Step 5: Commit** `inal-remote: pairing links and QR codes`.

### Task 6: `inal-remote` — server and client over iroh

**Files:**
- Create: `crates/inal-remote/src/server.rs`, `crates/inal-remote/src/client.rs`, `crates/inal-remote/tests/e2e.rs`

**Interfaces:**
- Consumes: Tasks 3-5.
- Produces:
  - `pub trait Bridge: Send + Sync + 'static` — what the server needs from the PC:
    `fn terminals(&self) -> Vec<TerminalInfo>`; `fn open(&self, session: &str, device: &str) ->
    anyhow::Result<Box<dyn BridgeSession>>`; `fn new_tab(&self)`; `fn changed(&self) -> tokio::sync::watch::Receiver<u64>`
    (bumped when the list changes).
  - `pub trait BridgeSession: Send + 'static { fn replay(&mut self) -> Vec<u8>; fn next(&mut self) -> Option<TermMsg>
    /* blocking: Output, Size, Exit */; fn input(&self, bytes: Vec<u8>); fn resize(&self, cols: u16, rows: u16); }`.
  - `pub struct Server` with `pub async fn start(key: iroh::SecretKey, store_path: PathBuf, name: String, bridge:
    Arc<dyn Bridge>, events: tokio::sync::mpsc::UnboundedSender<ServerEvent>) -> anyhow::Result<Server>`,
    `pub fn addr(&self) -> iroh::EndpointAddr`, `pub fn begin_pairing(&self) -> PairLink` (valid 5 min, one use),
    `pub fn confirm_pairing(&self, client_id: &str, accept: bool)`, `pub fn disconnect(&self, device_id: &str)`,
    `pub fn remove(&self, device_id: &str)`, `pub fn set_pin(&self, pin: &str) -> anyhow::Result<()>` (clears every
    token), `pub fn forget_tokens(&self)`, `pub async fn shutdown(self)`.
  - `pub enum ServerEvent { PairRequest { client_id: String, name: String, kind: DeviceKind, code: String },
    Connected { device_id: String }, Disconnected { device_id: String }, Viewing { device_id: String, session:
    Option<String> }, Locked { device_id: String, secs: u64 } }`.
  - `pub struct Client` with `pub async fn connect(key: iroh::SecretKey, server: iroh::EndpointAddr, name: String,
    kind: DeviceKind) -> anyhow::Result<Client>`, `pub async fn pair(&mut self, link: &PairLink) ->
    anyhow::Result<String /* code to show */>` then `pub async fn pair_result(&mut self) -> anyhow::Result<bool>`,
    `pub async fn auth(&mut self, pin: Option<&str>, token: Option<[u8; 32]>, remember: bool) ->
    anyhow::Result<AuthOutcome>` (`AuthOutcome { ok, token, locked_secs }`), `pub async fn terminals(&mut self) ->
    anyhow::Result<Vec<TerminalInfo>>`, `pub fn updates(&self) -> tokio::sync::watch::Receiver<Vec<TerminalInfo>>`,
    `pub async fn open(&self, session: &str, cols: u16, rows: u16) -> anyhow::Result<ClientTerminal>`,
    `pub async fn new_tab(&self) -> anyhow::Result<()>`.
  - `pub struct ClientTerminal` with `pub fn replay(&self) -> &[u8]`, `pub async fn next(&mut self) -> Option<TermMsg>`,
    `pub fn input(&self, bytes: Vec<u8>)`, `pub fn resize(&self, cols: u16, rows: u16)`.
- Flow: on accept, the server reads the remote id; an id not in the store and no pairing open → close with code 1
  before reading anything. Hello; then pairing (`PairStart` with the open secret → both compute `pair_code`; the
  server emits `PairRequest` and waits for `confirm_pairing`, max 2 min) or auth (`AuthChallenge` with the store's
  salt and a fresh nonce; `AuthToken` checked against `token_hashes`, else `AuthPin` proof; lockout per Task 4;
  remember → new token, its hash saved). Then `Terminals` on the control stream (pushed again when `changed()`
  bumps), and one bidirectional stream per `TermMsg::Open`. Endpoint: `presets::N0` with the user's relay when set;
  LAN discovery on (iroh's mDNS address lookup).

- [ ] **Step 1: Failing integration tests** in `tests/e2e.rs`, two endpoints in one process with an in-memory
  address lookup (`presets::Minimal` + `MemoryLookup`, as iroh's own tests do) and a fake `Bridge` that echoes input
  back as output:
  `unknown_device_is_dropped`, `pairing_with_matching_code`, `pairing_rejected_on_pc`, `expired_pairing_link_fails`,
  `pin_right_then_token_remembered`, `pin_wrong_reports_failure`, `lockout_across_connections`,
  `set_pin_invalidates_tokens`, `list_and_updates`, `open_replay_then_echo`, `resize_reaches_bridge_and_size_comes_back`,
  `abrupt_disconnect_releases_view` (drop the client; `Viewing { session: None }` and `Disconnected` arrive),
  `shutdown_closes_connections`.
- [ ] **Step 2: Run** `cargo test -p inal-remote --test e2e` — FAIL.
- [ ] **Step 3: Implement** server and client.
- [ ] **Step 4: Run** — PASS (no network needed: in-memory lookup and loopback).
- [ ] **Step 5: Commit** `inal-remote: server and client`.

### Task 7: Windows bridge (host ↔ server) and session metadata from the windows

**Files:**
- Create: `crates/inalterm/src/remote/bridge.rs`
- Modify: `crates/inalterm/src/app.rs` (send `ToHost::Meta` for each terminal), `crates/inal-term/src/view.rs`
  (`TerminalView::send_meta(&self, meta: SessionMeta)`), `crates/inalterm/Cargo.toml` (depend on `inal-remote`)

**Interfaces:**
- Consumes: Task 1 (`host::list`, `host::watch`, `SessionMeta`), Task 6 (`Bridge`, `BridgeSession`).
- Produces: `pub struct HostBridge` implementing `Bridge` (`terminals()` from `host::list()` mapped to `TerminalInfo`,
  `open()` via `host::watch()`, `new_tab()` through a channel to the GPUI side, `changed()` bumped by a 1 s poll of
  `host::list()` that compares results).
- Windows send their terminals' metadata (title, tab name, shell id, window/tab/pane ids, status mark) when any of
  these changes; window ids are stable per window for its lifetime.

- [ ] **Step 1: Failing test** (`bridge.rs`, uses `host::serve_in_thread` from Task 1 through a `#[cfg(test)] pub`
  re-export): `bridge_lists_and_opens` — spawn a session with meta, `terminals()` has it with the title, `open()`
  yields replay and echoes input.
- [ ] **Step 2-4:** FAIL, implement, PASS.
- [ ] **Step 5: Commit** `The remote server reaches the session host`.

### Task 8: The remote service in the app

**Files:**
- Create: `crates/inalterm/src/remote/mod.rs`, `crates/inalterm/src/remote/service.rs`
- Modify: `crates/inal-ui/src/settings.rs` (`pub remote_enabled: bool`, default false; `pub remote_name: String`,
  default empty = the computer name), `crates/inalterm/src/main.rs` (start the service)

**Interfaces:**
- Consumes: Tasks 4-7.
- Produces:
  - A GPUI global `RemoteState { pub serving: bool, pub devices: Vec<DeviceView>, pub pairing: Option<PairingView>,
    pub error: Option<String> }` with `DeviceView { id, name, kind, connected: bool, last_seen: u64, viewing:
    Option<String> }` and `PairingView { link: String, qr_svg: String, request: Option<(String /* name */, String /* code */)> }`.
  - Actions on the service: `remote::begin_pairing(cx)`, `remote::confirm(cx, accept: bool)`,
    `remote::disconnect(cx, id)`, `remote::remove(cx, id)`, `remote::set_pin(cx, pin) -> Result<(), String>`,
    `remote::forget_tokens(cx)`.
  - `fn may_serve() -> bool` — false when elevated; else tries `CreateMutexW(Local\inalterm.remote)` and holds it.
- The service runs a tokio runtime on its own thread; starts the server when `remote_enabled` and a PIN exists,
  stops it when turned off; a process without the mutex retries every 5 s (takes over when the other exits); events
  update `RemoteState` on the GPUI thread.

- [ ] **Step 1: Failing tests:** `second_process_does_not_serve` (two `may_serve` holders in one test: the second
  gets false while the first holds), `elevated_never_serves` (`may_serve_with(elevated: true)` false).
- [ ] **Step 2-4:** FAIL, implement, PASS.
- [ ] **Step 5: Commit** `The remote service: one process serves, an elevated one never`.

### Task 9: Settings › Remote, the device badge and panel, pairing and PIN dialogs

**Files:**
- Create: `crates/inalterm/src/remote/ui.rs`
- Modify: `crates/inalterm/src/settings_page.rs` (new section "Remote" after "Shortcuts"), `crates/inalterm/src/app.rs`
  (badge next to the logo, panel), `crates/inalterm/src/i18n_tr.rs`

**Interfaces:**
- Consumes: Task 8 (`RemoteState`, actions).
- Produces: the badge (phone glyph + count of connected devices, shown while ≥ 1 or while pairing), a click opens
  the panel; the panel lists devices (name, connected / last seen, viewing which terminal) with "Disconnect" and
  "Remove", "Add device" (QR + link with a copy button, then the 6-digit code and "Confirm" / "Reject"), "Connect to a
  computer…" (Task 10), "Remote settings". Settings › Remote: on/off (disabled until a PIN is set, with the reason
  shown), PIN set/change (masked input, 4-8 digits), and on each tab whose terminal another device sized (Task 2's
  `TerminalEvent::SizeTakenBy`) a small "on <device>" mark; "Forget remembered PINs", this computer's name, the relay in
  use, the paired devices.
- Strings (English → Turkish), add to `i18n_tr.rs`: "Remote" → "Uzaktan erişim", "Add device" → "Cihaz ekle",
  "Connect to a computer…" → "Bilgisayara bağlan…", "Disconnect" → "Bağlantıyı kes", "Remove" → "Kaldır", "Set a PIN
  first" → "Önce bir PIN belirleyin", "Forget remembered PINs" → "Hatırlanan PIN'leri unut", "Confirm" → "Onayla",
  "Reject" → "Reddet", "Does this code match the one on the device?" → "Bu kod cihazdakiyle aynı mı?", "on {device}"
  → "{device} cihazında", "Connected now" → "Şu an bağlı", "Last seen {time}" → "Son görülme {time}".
- [ ] **Step 1:** Build the UI; `cargo build -p inalterm`; clippy clean.
- [ ] **Step 2:** Verify by hand with the app's own test config (`INALTERM_CONFIG_DIR`): set a PIN, turn on, open
  "Add device", see the QR and link. (Agents: only when the user is not at the computer; else leave it to the user.)
- [ ] **Step 3: Commit** `Settings › Remote, the device badge and panel`.

### Task 10: Opening another computer's terminal as a tab

**Files:**
- Create: `crates/inalterm/src/remote/connect.rs`
- Modify: `crates/inalterm/src/app.rs` (palette "Connect to a computer…", the remote tab), `crates/inalterm/src/i18n_tr.rs`

**Interfaces:**
- Consumes: Task 2 (`ExternalIo`, `SpawnOptions.external`), Task 6 (`Client`, `ClientTerminal`), Task 5 (`decode_link`).
- Produces: a dialog listing computers found on the LAN plus a "Paste link" field; pairing shows the 6-digit code;
  then PIN with "Remember"; then the other computer's terminal list (grouped by window and tab) — choosing one opens
  a tab named "<computer> · <title>" whose engine is `Engine::external` over a `ClientTerminal` adapter
  (`NetIo: ExternalIo`, a tokio↔thread channel pair). Saved layouts do not restore remote tabs. Known computers (paired,
  token) are remembered in `remote.toml` under `[[computers]]` (`id`, `name`, `addr`, `token`) and listed first.
- [ ] **Step 1: Failing test** `net_io_adapter_round_trip` (an in-memory `ClientTerminal` stand-in through `NetIo`:
  output arrives via `read`, `write` reaches it, `resize` reaches it).
- [ ] **Step 2-4:** FAIL, implement, PASS; `cargo build -p inalterm`.
- [ ] **Step 5: End-to-end by hand** (when the user is not at the computer, else the user): instance A with remote on
  and a PIN; instance B (`INALTERM_CONFIG_DIR` of its own, `INALTERM_NO_HOST=1` so its own terminals stay out of A's
  host) connects through "Connect to a computer…", pairs, enters the PIN, opens A's terminal, types `echo ok`, and
  A's terminal shows the narrow size with "on <B>" until clicked.
- [ ] **Step 6: Commit** `Another computer's terminal opens as a tab`.

### Task 11: Wrap-up

- [ ] README: a "Remote" section (what it is, off by default, pairing, PIN, LAN and away, nothing on our servers);
  Keys table unchanged.
- [ ] Translations: the new strings in `crates/inal-ui/locales/*.tsv` left untranslated is acceptable (English
  fallback); Turkish done in Task 9-10.
- [ ] Full check: `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`,
  CI on the `remote` branch (workflow_dispatch) including macOS (the new code builds there: `host.rs` parts stay
  Windows-only, `inal-remote` is portable).
- [ ] Commit `Remote terminals on Windows`; the Mac session then ports the host (spec step 3) against protocol 2.
