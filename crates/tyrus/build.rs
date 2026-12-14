//! The icon and version resource (`tyrus.rc`), on Windows. The .rc says 0.1.0 as a placeholder: the crate's version
//! is written into a copy in OUT_DIR (with the icon next to it, so the relative path in the .rc still works).
//!
//! Also on Windows: Windows Terminal's ConPTY (`vendor/conpty/<arch>/conpty.dll` and `OpenConsole.exe`) is copied next
//! to the built exe (`target/<profile>/`), where the terminal engine looks for it.

fn main() {
    println!("cargo:rerun-if-changed=tyrus.rc");
    println!("cargo:rerun-if-changed=assets/tyrus.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let ver = std::env::var("CARGO_PKG_VERSION").unwrap();
    let nums: Vec<u32> = ver.split(['.', '-', '+']).take(3).map(|p| p.parse().unwrap_or(0)).collect();
    let commas = format!("{},{},{},0", nums.first().unwrap_or(&0), nums.get(1).unwrap_or(&0), nums.get(2).unwrap_or(&0));
    let assets = out.join("assets");
    let _ = std::fs::create_dir_all(&assets);
    std::fs::copy(dir.join("assets/tyrus.ico"), assets.join("tyrus.ico")).expect("copy the icon");
    let text = std::fs::read_to_string(dir.join("tyrus.rc"))
        .expect("read tyrus.rc")
        .replace("0,1,0,0", &commas)
        .replace("\"0.1.0\"", &format!("\"{ver}\""));
    let copy = out.join("tyrus.rc");
    std::fs::write(&copy, text).expect("write tyrus.rc");
    embed_resource::compile(&copy, embed_resource::NONE).manifest_optional().expect("embed the resources");
    copy_conpty(&dir, &out);
}

/// Copies the target architecture's conpty.dll and OpenConsole.exe to the profile folder, the parent of the `build`
/// folder OUT_DIR is in (`target/<profile>/build/<crate>-<hash>/out`, or `build/<crate>/<hash>/out` in newer Cargo).
fn copy_conpty(dir: &std::path::Path, out: &std::path::Path) {
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("x86_64") => "x64",
        Ok("aarch64") => "arm64",
        _ => return,
    };
    let src = dir.join("vendor/conpty").join(arch);
    let Some(profile_dir) = out.ancestors().find(|a| a.file_name().is_some_and(|n| n == "build")).and_then(|b| b.parent()) else {
        return;
    };
    for name in ["conpty.dll", "OpenConsole.exe"] {
        let from = src.join(name);
        println!("cargo:rerun-if-changed={}", from.display());
        let to = profile_dir.join(name);
        let same = std::fs::read(&to).ok().is_some_and(|a| std::fs::read(&from).is_ok_and(|b| a == b));
        // a running Tyrus keeps these open: a copy that is already there is left alone
        if !same && let Err(e) = std::fs::copy(&from, &to) {
            println!("cargo:warning=could not copy {name} to {}: {e}", to.display());
        }
    }
}
