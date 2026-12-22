# inalterm everywhere: remote terminals between phones, PCs and Macs (design)

Status: design, not built. 2026-12-22.

## Why

The user runs Claude Code, Codex and Antigravity CLI in inalterm on a Windows PC for hours. They want to use those
same terminals from their phone, exactly as they look on the PC: the same screen, colours and boxes, a full
keyboard, from home or away. inalterm's main purpose is to be the best terminal for these agents on Windows, and this
extends it to the phone. It also works between computers: any inalterm, on Windows or on a Mac, shares its
terminals and opens another computer's.

## Goals

- An iOS app and an Android app that list the PC's open inalterm terminals and open any of them as a full terminal:
  what the program draws on the PC is what the phone draws.
- Works on the same Wi-Fi and over the internet, without the user setting up port forwarding or a VPN.
- Pair a phone once (QR code + a 6-digit code to compare), then it connects by itself.
- A PIN, set on the PC, asked at every connection; the phone may remember it (until the PIN changes or the PC says
  "forget remembered PINs").
- On the PC, next to the inalterm logo: how many devices are connected now. A click lists paired devices with
  "Disconnect" and "Remove".
- The phone can open a new tab on the PC.
- Between computers: an inalterm on Windows or macOS opens a terminal of another inalterm (Windows or macOS) as a
  tab of its own window, with that computer's name on the tab. Phones only connect; computers both share and
  connect.
- macOS shares its terminals as Windows does: the session host is ported to macOS, which also gives the Mac
  updates that end nothing (as on Windows since 0.1.5).
- The phone app's look follows inalterm's HyperGlass: Liquid Glass (SwiftUI) on iOS, a blurred glass surface on
  Android.

## Non-goals

- Push notifications when the app is closed (the user said not needed). So: no server of ours at all.
- The PC's desktop, files or file transfer. Only terminals.
- Starting the PC or inalterm remotely. inalterm must be running.
- Linux. The Unix session host may work there, but it is not built for or tested on Linux.

## Anti-goals (a failure even if it works)

- Remote access on by default, or a terminal reachable by any device that was not paired on the PC by the user.
- Terminal content passing through or stored on anyone's server in readable form.
- Elevated ("as administrator") terminals reachable from the phone.
- The PC window flickering, losing output or changing behaviour while a phone watches.
- A phone terminal that looks or behaves differently from the PC for these agents (wrong colours, broken box
  drawing, keys that do not arrive as on the PC).

## Decisions

### Screen size: the last device used sets it

A terminal has one size (Claude Code and the others lay their screen out for one width). The phone in portrait fits
about 45-50 columns; a PC pane is 90-110 even in two columns.

- When the phone opens a terminal, and again when the user types there or the phone's view size changes, the
  terminal is resized to the phone's grid (columns from its width, rows from the space above the keyboard).
  Opening alone resizes (the user's choice): a 100-column grid scaled to a phone is unreadable, and the PC pane
  stays narrow until the user clicks into it on the PC.
- The PC keeps showing it live at that size (narrow, the rest of the pane empty) with a "on <phone name>" badge.
- When the user clicks into or types in that terminal on the PC, it goes back to the PC's size; the phone keeps
  showing it, scaled to fit its width.
- The agents redraw on resize, so a switch breaks nothing.
- The phone resizes first and then takes the replay. History written at the PC's width wraps as it falls in the
  narrower grid; the current screen is right once the program redraws. Accepted (the PC's own restart hand-over
  lives with the same). No screen-state snapshot in the host. (Builder's call.)

### Connection: iroh

[iroh](https://iroh.computer) 1.x (stable since June 2026): QUIC between two endpoints identified by public keys,
NAT traversal with relay fallback, end-to-end encrypted. Its default public relays are used at first; a relay of our
own can be configured later without changing anything else. Swift and Kotlin bindings exist, but the phone uses iroh
from our own Rust core, not through those bindings.

Considered and not chosen:
- RustDesk's model (our own rendezvous server and relay on a VPS): the same result with servers to write and run;
  iroh can use a self-hosted relay if that is ever wanted.
- LAN only, or Tailscale: does not meet "from away" without the user setting up something else.

### Phone app: shared Rust core, native UI, terminal drawn by Rust

- A Rust crate (`inal-mobile`) built as a static library for iOS and a shared library for Android, exposed with
  UniFFI: iroh connection, pairing, PIN, the protocol, alacritty_terminal (the same grid and parser as the PC), key
  encoding, and the terminal renderer.
- The terminal is drawn by Rust with wgpu (Metal on iOS, Vulkan/GLES on Android) into a native view the UI hands it.
  One renderer for both phones.
- Everything else is native: SwiftUI on iOS (terminal list, pairing, PIN, settings, the key row above the keyboard),
  Jetpack Compose on Android.

Considered and not chosen:
- Each platform draws the terminal itself (Core Text/Metal in Swift, Canvas in Kotlin): the best native text feel,
  but the drawing is written twice and the two phones drift apart.
- A web terminal (Tauri mobile + xterm.js): fastest to build, but not Rust-native, slower, and no real Liquid Glass.

The riskiest part is text on the phone with wgpu (fonts, emoji, Turkish and CJK, box drawing, crisp at the phone's
scale). It is the first thing built (a spike that draws a fixed Claude Code screen on the iPhone). If it looks wrong,
only the renderer switches to native drawing; the rest stays.

### PC side: in the inalterm app, talking to the session host

- One inalterm app process (not the session host) runs the iroh endpoint when remote access is on: the first one to
  take a `Local\inalterm.remote` mutex. Several app processes are common (rustyfiles' "Open in inalterm" starts one
  each time), so the terminal list does not come from that process's windows: every window tells the session host
  each of its sessions' title, tab name, window and status mark (a new `Meta` frame), and the remote process reads
  the list from the host. "+" opens the tab in the window that was active last, in the folder of its active
  terminal; a window in another process is reached through the host as well (a `NewTab` request the owning process
  picks up). When the owning process exits, the next one takes the mutex. (Builder's call.) The session host keeps
  listening only on its local pipe; nothing about it is exposed to the network.
- The app bridges a phone to a session through the host: the host gets a way to have several clients on one session
  (see below), and the app opens a client per terminal the phone views.
- The PC's iroh secret key and the paired devices are kept in `%APPDATA%\inalterm\remote.toml` (the secret protected
  with DPAPI for the current user).
- Terminals in an elevated window run in a separate elevated host; they are never listed to the phone.
- The same holds on macOS once the host is ported: the app process runs the endpoint and bridges to the host.
- With `INALTERM_NO_HOST=1` (no session host) the phone sees no terminals; the settings say so.
- While inalterm restarts for an update, the phone shows "reconnecting" and reattaches when the new window is up.

### Between computers

- A desktop inalterm opens a remote terminal as a tab: the same `TerminalView` and engine, fed by a network source
  instead of ConPTY or the local host (the engine already has a host-backed source to follow). The tab shows the
  computer's name; the size rule is the same as for a phone (last device used).
- Finding the other computer: inalterms on the same network show up in "Connect to a computer" by themselves (iroh's
  local discovery); one elsewhere is reached by pasting a pairing link the other shows (its endpoint id and a
  one-time secret, as in the phone's QR code). Then the same 6-digit comparison, the same PIN.
- The device panel next to the logo shows both directions: who is connected to this computer, and which computers
  this one has tabs open on.

### Session host on macOS

Today `host.rs` is Windows only (named pipes, ConPTY); on the Mac the shells live in the window's process (#28).
The host is ported so the Mac works like Windows:
- Same framing and the same protocol 2 (with `Watch`, `Meta`, `NewTab`), over a Unix domain socket in a folder only
  the user can open (`~/Library/Application Support/inalterm/host/<build>.sock`, mode 0700 folder).
- Shells on a PTY in the host (alacritty_terminal's `tty`, as the Mac window uses now), the same replay.
- The host runs from its own copy outside the app bundle (`~/Library/Application Support/inalterm/host/<build>/`),
  detached from the window (`setsid`), and ends a few seconds after its last session, as on Windows.
- The window detaches its sessions on restart and attaches again, so a Mac restart or update ends nothing.
- `INALTERM_NO_HOST=1` keeps today's in-window shells.

### Session host: several clients per session

Today a session has one client (`Inner::client`); `Attach` fails while one is attached. Changes:
- A new first frame `Watch` (id): joins a session as an extra client without taking it from the window. The host
  sends `Ready` and `Replay` to it as to `Attach`, then every `Output` to all clients.
- `Input` from any client goes to the shell; `Resize` from any client applies (the "last device used" rule is decided
  by the app, which sends the resize).
- A watcher ending never closes the session; only the owning client's rules (today's) do.
- `PROTOCOL` goes to 2 (a new host kind next to the old one, as the protocol already plans for).

### Pairing, PIN and trust

- Remote access is off until the user turns it on in Settings › Remote (and sets a PIN, required: 4-8 digits).
- Pairing: "Add phone" shows a QR code with the PC's endpoint id, a one-time pairing secret (valid 5 minutes) and
  the PC's name. The phone connects and proves the secret; both screens then show the same 6-digit code derived from
  both keys and the secret; the user confirms on the PC. The PC stores the phone's endpoint id and name.
- Every connection: the PC accepts only endpoint ids of paired devices (others are dropped before any app data). It
  then asks for the PIN: a challenge from the PC, the phone answers with a value derived from the PIN and the
  challenge, so the PIN itself never crosses the wire. 5 wrong answers lock that device out for a minute, doubling
  each time.
- "Remember PIN" on the phone: the PC gives the phone a random token (stored hashed on the PC, in the iOS Keychain /
  Android Keystore on the phone); later connections present it instead of asking. Changing the PIN or "forget
  remembered PINs" clears all tokens.
- "Disconnect" ends that device's connection now; "Remove" also deletes the pairing.

### Protocol (app ↔ phone, over one iroh connection)

ALPN `inalterm/remote/1`. Messages are length-prefixed, serialized with a compact binary format (postcard).
- A control stream: hello (versions, device name), auth (PIN challenge/answer or token), the list of terminals with
  their title, tab name, shell, window, and inalterm's status mark (working, waiting for you, done), pushed again when
  it changes; open a new tab; disconnect.
- One stream per terminal the phone views: replay (the host's snapshot), then output, input, resize, exit. The bytes
  are the host's own, so the phone's alacritty grid gets exactly what the PC's does.

### PC user interface

- Title bar, next to the logo: a small phone glyph with the number of devices connected now, shown only while it is
  at least 1 (or while pairing).
- Its click opens a panel: paired devices (name, connected now or last seen, which terminal it views), "Disconnect",
  "Remove", "Add phone" (QR + code to compare), a link to Settings › Remote.
- Settings › Remote: on/off, PIN, "forget remembered PINs", the relay in use, the paired devices.
- A terminal a phone views shows a small "on <phone name>" mark on its tab.

### Phone user interface

- Terminal list: each pane is an entry, grouped by tab and by PC window, with the status marks; a "+" for a new tab with the default shell.
- Terminal view: the grid on top, the system keyboard below, and above the keyboard a key row: Esc, Tab, Ctrl
  (sticky), Alt (sticky), arrows, and keys the agents use (Shift+Tab, /, |, ~). Shift+Enter makes a new line as on
  the PC (kitty keyboard protocol and win32-input-mode encoding come from the same code the PC uses).
- Text input goes through a native text-input view on each platform, so Turkish characters, autocorrect off by
  default, dictation and CJK input methods (composition) work from the start; Rust gets committed text and keys.
  (Builder's call.)
- Pinch to change the font size; scroll back through history with a swipe when the program does not take the mouse.
- Pairing screen (QR scanner, code to compare), PIN prompt with "Remember".

## Order of work

1. Text spike on the iPhone (wgpu, fixed Claude Code screen): decides the renderer. Built on the Mac, alongside 2.
2. Windows: session host protocol 2 (`Watch`, `Meta`, `NewTab`), the iroh endpoint, pairing, PIN, the device panel,
   Settings › Remote, and the desktop client (a remote terminal as a tab). Tested Windows to Windows with two
   inalterm instances (separate config folders) on the PC.
3. macOS: the session host port, then sharing and connecting (Mac to PC, PC to Mac).
4. `inal-mobile` core and the iOS app (the user's iPhone and the Mac are ready: Xcode 27.3, Rust iOS targets,
   Apple Developer team; an "Apple Development" certificate is created on the first device build).
5. Android app on the same core.
6. App Store / Play Store release: a separate step, decided later.

## Building and testing

- The Windows side is built and tested on the Windows PC; since a desktop inalterm is itself a client, two instances
  test the whole path before any phone exists.
- The macOS host and the Mac side are built and tested on the user's Mac by the Mac session.
- iOS is built on the user's Mac by the Mac session (Claude Code there), coordinated by message; installing to the
  iPhone needs the user's one-time approval of Xcode's device support package. Minimum iOS 26 (Liquid Glass).
- Android: minimum Android 10, tested on the user's Android phone (and an emulator on the PC).

## Left to the builder

- Where the code lives: the proposal is in this repo (`crates/inal-remote` for the protocol and pairing shared by PC
  and phone, `crates/inal-mobile` for the phone core, `apps/ios`, `apps/android`).
- The PC's key and terminal code that the phone reuses (key encoding, the replay format, colours) currently sits in
  `inal-term`, which depends on GPUI. It has to be split into a GPUI-free crate both sides use.
- The exact wire format, the font set shipped with the app (Cascadia Mono / Menlo-like default, plus emoji from the
  system where the platform allows), how the iOS app keeps the connection while in the background (it does not need
  to: it reconnects when opened).
