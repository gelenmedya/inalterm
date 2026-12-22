//! A stand-in computer for trying the phone apps before the real inalterm shares its terminals: inal-remote's real
//! server (n0 relay and LAN discovery, as inalterm uses it) with each "terminal" a real shell in a PTY (ConPTY on
//! Windows, where it runs PowerShell; a login shell on macOS and Linux).
//!
//! cargo run -p inal-mobile --example test_pc -- [PIN]
//!
//! It prints a pairing link (also written to `inal-test-pc/link.txt` in the temp folder) and accepts every pairing request by
//! itself, printing the six digits to compare. The PIN is 1234 unless given. Keys and paired devices stay in
//! the temp folder's `inal-test-pc/` (`link.txt` there too), so a phone paired once signs in again after a restart.

fn main() -> anyhow::Result<()> {
    app::main()
}

mod app {
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    use alacritty_terminal::event::{OnResize, WindowSize};
    use alacritty_terminal::tty::{self, EventedPty, EventedReadWrite, Options, Pty, Shell};
    use inal_remote::proto::{TermMsg, TerminalInfo};
    use inal_remote::server::{Bridge, BridgeSession, Server, ServerEvent};
    use tokio::sync::watch;

    /// Output kept for a new viewer's replay.
    const HISTORY: usize = 256 * 1024;

    struct ShellTerm {
        info: Mutex<TerminalInfo>,
        pty: Mutex<Pty>,
        history: Mutex<Vec<u8>>,
        viewers: Mutex<Vec<mpsc::Sender<TermMsg>>>,
        exited: AtomicBool,
    }

    struct Pc {
        terms: Mutex<Vec<Arc<ShellTerm>>>,
        changed: watch::Sender<u64>,
        next: AtomicU64,
    }

    impl Pc {
        fn spawn(self: &Arc<Self>) -> anyhow::Result<()> {
            let n = self.next.fetch_add(1, Ordering::SeqCst);
            let size = WindowSize { num_lines: 30, num_cols: 100, cell_width: 8, cell_height: 16 };
            #[cfg(windows)]
            let (shell, args) = ("powershell.exe".to_string(), vec!["-NoLogo".to_string()]);
            #[cfg(not(windows))]
            let (shell, args) = (std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into()), vec!["-l".to_string()]);
            let mut opts = Options { shell: Some(Shell::new(shell.clone(), args)), ..Default::default() };
            opts.working_directory = dirs_home();
            opts.env.insert("TERM".into(), "xterm-256color".into());
            let pty = tty::new(&opts, size, n)?;
            let name = std::path::Path::new(&shell).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let info = TerminalInfo {
                session: format!("t{n}"),
                title: format!("{name} {n}"),
                shell: name,
                window: 1,
                tab: n,
                pane: 1,
                cols: 100,
                rows: 30,
                ..Default::default()
            };
            let t = Arc::new(ShellTerm {
                info: Mutex::new(info),
                pty: Mutex::new(pty),
                history: Mutex::new(Vec::new()),
                viewers: Mutex::new(Vec::new()),
                exited: AtomicBool::new(false),
            });
            self.terms.lock().unwrap().push(t.clone());
            self.changed.send_modify(|v| *v += 1);
            let pc = self.clone();
            std::thread::spawn(move || pump(pc, t));
            Ok(())
        }
    }

    fn dirs_home() -> Option<std::path::PathBuf> {
        std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(Into::into)
    }

    /// Copies the shell's output to its history and every viewer until it ends.
    fn pump(pc: Arc<Pc>, t: Arc<ShellTerm>) {
        let mut buf = [0u8; 16 * 1024];
        loop {
            // (the PTY is read without blocking: it is polled, and shared with the writer and resizes)
            let (read, child_gone) = {
                let mut pty = t.pty.lock().unwrap();
                let r = pty.reader().read(&mut buf);
                let gone = matches!(pty.next_child_event(), Some(tty::ChildEvent::Exited(_)));
                (r, gone)
            };
            match read {
                // (the ConPTY reader says Ok(0) for "nothing yet"; on Unix Ok(0) is the end)
                Err(_) | Ok(0) if cfg!(windows) && !matches!(read, Err(ref e) if e.kind() != std::io::ErrorKind::WouldBlock) => {
                    if child_gone {
                        eprintln!("{}: the shell exited", t.info.lock().unwrap().session);
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(4));
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if child_gone {
                        eprintln!("{}: the shell exited", t.info.lock().unwrap().session);
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(4));
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Ok(0) => {
                    eprintln!("{}: the shell's output ended", t.info.lock().unwrap().session);
                    break;
                }
                Err(e) => {
                    eprintln!("{}: reading the shell failed: {e}", t.info.lock().unwrap().session);
                    break;
                }
                Ok(n) => {
                    let bytes = buf[..n].to_vec();
                    {
                        let mut h = t.history.lock().unwrap();
                        h.extend_from_slice(&bytes);
                        if h.len() > HISTORY {
                            let cut = h.len() - HISTORY;
                            h.drain(..cut);
                        }
                    }
                    t.viewers.lock().unwrap().retain(|v| v.send(TermMsg::Output(bytes.clone())).is_ok());
                }
            }
        }
        t.exited.store(true, Ordering::SeqCst);
        for v in t.viewers.lock().unwrap().drain(..) {
            let _ = v.send(TermMsg::Exit(Some(0)));
        }
        pc.terms.lock().unwrap().retain(|x| !Arc::ptr_eq(x, &t));
        pc.changed.send_modify(|v| *v += 1);
    }

    impl Bridge for Pc {
        fn terminals(&self) -> Vec<TerminalInfo> {
            self.terms.lock().unwrap().iter().map(|t| t.info.lock().unwrap().clone()).collect()
        }

        fn open(&self, session: &str, device: &str) -> anyhow::Result<Box<dyn BridgeSession>> {
            let t = self.terms.lock().unwrap().iter().find(|t| t.info.lock().unwrap().session == session).cloned();
            let t = t.ok_or_else(|| anyhow::anyhow!("no such terminal"))?;
            let (tx, rx) = mpsc::channel();
            t.viewers.lock().unwrap().push(tx);
            println!("{device} opened {session}");
            Ok(Box::new(View { t, rx: Mutex::new(rx), closed: AtomicBool::new(false) }))
        }

        fn new_tab(&self) {
            println!("a device asked for a new tab");
            // (Bridge takes &self; the tab is spawned through the global handle)
            if let Some(pc) = PC.get()
                && let Err(e) = pc.spawn()
            {
                eprintln!("cannot start a shell: {e}");
            }
        }

        fn changed(&self) -> watch::Receiver<u64> {
            self.changed.subscribe()
        }
    }

    static PC: std::sync::OnceLock<Arc<Pc>> = std::sync::OnceLock::new();

    struct View {
        t: Arc<ShellTerm>,
        rx: Mutex<mpsc::Receiver<TermMsg>>,
        closed: AtomicBool,
    }

    impl BridgeSession for View {
        fn replay(&mut self) -> Vec<u8> {
            // a clean screen, then what the shell printed so far
            let mut r = b"\x1b[H\x1b[2J".to_vec();
            r.extend_from_slice(&self.t.history.lock().unwrap());
            r
        }

        fn next(&self) -> Option<TermMsg> {
            let rx = self.rx.lock().unwrap();
            loop {
                if self.closed.load(Ordering::SeqCst) {
                    return None;
                }
                match rx.recv_timeout(Duration::from_millis(50)) {
                    Ok(m) => return Some(m),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => return None,
                }
            }
        }

        fn input(&self, bytes: Vec<u8>) {
            let _ = self.t.pty.lock().unwrap().writer().write_all(&bytes);
        }

        fn resize(&self, cols: u16, rows: u16) {
            let size = WindowSize { num_lines: rows, num_cols: cols, cell_width: 8, cell_height: 16 };
            self.t.pty.lock().unwrap().on_resize(size);
            {
                let mut info = self.t.info.lock().unwrap();
                (info.cols, info.rows) = (cols, rows);
            }
            if let Some(pc) = PC.get() {
                pc.changed.send_modify(|v| *v += 1);
            }
            self.t.viewers.lock().unwrap().retain(|v| v.send(TermMsg::Size { cols, rows }).is_ok());
        }

        fn close(&self) {
            self.closed.store(true, Ordering::SeqCst);
        }
    }

    #[tokio::main]
    pub async fn main() -> anyhow::Result<()> {
        let pin = std::env::args().nth(1).unwrap_or_else(|| "1234".into());
        let dir = std::env::temp_dir().join("inal-test-pc");
        std::fs::create_dir_all(&dir)?;
        let key = inal_remote::secret::load_or_create_key(&dir.join("remote.key"));
        let pc = Arc::new(Pc { terms: Mutex::new(Vec::new()), changed: watch::channel(0).0, next: AtomicU64::new(1) });
        let _ = PC.set(pc.clone());
        pc.spawn()?;
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        let first_start = !dir.join("remote.toml").exists();
        let server = Server::start(key, dir.join("remote.toml"), "Test PC".into(), pc.clone(), tx).await?;
        // (setting the PIN forgets the phones' remembered tokens, as a changed PIN should: only on the first start)
        if first_start {
            server.set_pin(&pin)?;
        }
        // give the endpoint a moment to learn its relay and addresses, so the link carries them
        tokio::time::sleep(Duration::from_secs(3)).await;
        let link = inal_remote::link::encode_link(&server.begin_pairing_for(Duration::from_secs(3600)));
        std::fs::write(dir.join("link.txt"), &link)?;
        println!("PIN {pin}\npairing link (one hour, one use):\n{link}");
        while let Some(e) = events.recv().await {
            match e {
                ServerEvent::PairRequest { client_id, name, code, .. } => {
                    println!("{name} pairs, code {code}: accepted");
                    server.confirm_pairing(&client_id, true);
                }
                other => println!("{other:?}"),
            }
        }
        Ok(())
    }
}
