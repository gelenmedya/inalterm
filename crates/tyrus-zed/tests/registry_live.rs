//! Talks to Zed's real registry: `cargo test -p tyrus-zed -- --ignored`.

use std::path::Path;

use tyrus_zed::{extension, registry};

#[test]
#[ignore = "needs the network"]
fn catalog_download_install_and_parse() {
    let catalog = registry::fetch_catalog().expect("catalog");
    assert!(catalog.iter().filter(|e| e.has_themes()).count() > 50);
    assert!(catalog.iter().any(|e| e.has_icon_themes()));

    let root = std::env::temp_dir().join(format!("tyrus-zed-live-{}", std::process::id()));
    for id in ["catppuccin", "catppuccin-icons"] {
        let mut calls = 0;
        let bytes = registry::download(id, |_, _| calls += 1).expect("download");
        assert!(calls > 0);
        let inst = extension::install_archive(id, &bytes, &root).expect("install");
        let themes: usize = inst.themes.iter().map(|f| f.themes.len()).sum();
        eprintln!("{id}: {} theme families ({themes} themes), {} icon themes", inst.themes.len(), inst.icon_themes.len());
        for fam in &inst.themes {
            for t in &fam.themes {
                let o = t.to_override();
                assert!(o.ui.len() > 10, "{} maps most keys", t.name);
                assert!(t.colors.contains_key("terminal.ansi.red"), "{}", t.name);
            }
        }
        for it in &inst.icon_themes {
            let f = it.icon_for(Path::new("main.rs"), false, false).expect("an icon for main.rs");
            assert!(f.is_file(), "{}", f.display());
            let d = it.icon_for(Path::new("src"), true, true).expect("a folder icon");
            assert!(d.is_file(), "{}", d.display());
        }
    }
    assert_eq!(extension::scan(&root).len(), 2);
    let _ = std::fs::remove_dir_all(&root);
}
