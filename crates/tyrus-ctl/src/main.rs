//! `tyrus-ctl` executable: CLI, built-in MCP stdio server (`tyrus-ctl mcp`), and WSL fast bridge.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match tyrus_ctl::cli::run(&args) {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("tyrus-ctl: {e}");
            std::process::exit(1);
        }
    }
}
