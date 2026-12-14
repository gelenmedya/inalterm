//! The Obsidian vault a board is in: where its notes and pictures are by name, and where a new note goes.

use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};

use serde_json::{Map, Value};

/// More files than this are not looked at: the folder is something else than notes.
const MAX_FILES: usize = 100_000;

#[derive(Clone, Debug, Default)]
pub struct Vault {
    root: PathBuf,
    /// Every file by its name in lower case.
    files: HashMap<String, Vec<PathBuf>>,
    /// The vault's settings for the Kanban plugin; a board's own come before them.
    pub kanban: Map<String, Value>,
    app: Map<String, Value>,
}

fn json(path: &Path) -> Map<String, Value> {
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

impl Vault {
    /// Reads the names of the vault `file` is in, or of its folder where there is none.
    pub fn read(file: &Path) -> Vault {
        let folder = file.parent().unwrap_or(file);
        let vault = folder.ancestors().find(|a| a.join(".obsidian").is_dir());
        let root = vault.unwrap_or(folder).to_path_buf();
        let config = root.join(".obsidian");
        let mut v = Vault { kanban: json(&config.join("plugins/obsidian-kanban/data.json")), app: json(&config.join("app.json")), ..Vault::default() };
        let mut folders = vec![root.clone()];
        let mut seen = 0;
        while let Some(dir) = folders.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else { continue };
            for entry in entries.flatten() {
                seen += 1;
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') || name == "node_modules" {
                    continue;
                }
                match entry.file_type() {
                    // no links: they can lead in circles
                    Ok(t) if t.is_dir() => folders.push(entry.path()),
                    Ok(t) if t.is_file() => v.files.entry(name.to_lowercase()).or_default().push(entry.path()),
                    _ => {}
                }
            }
            if seen > MAX_FILES {
                log::info!("board: {} has too many files, the rest is not looked at", root.display());
                break;
            }
        }
        v.root = root;
        v
    }

    /// The file `[[link]]` means, seen from `from`.
    pub fn find(&self, link: &str, from: &Path) -> Option<PathBuf> {
        let link = link.split(['#', '^']).next()?.trim().replace('\\', "/").to_lowercase();
        let name = link.rsplit('/').next().filter(|n| !n.is_empty())?;
        let found = self.files.get(&format!("{name}.md")).or_else(|| self.files.get(name))?;
        let wanted = link.trim_start_matches("./").trim_start_matches('/');
        let fits = |p: &&PathBuf| {
            let path = p.strip_prefix(&self.root).unwrap_or(p).to_string_lossy().replace('\\', "/").to_lowercase();
            let path = path.strip_suffix(".md").unwrap_or(&path).to_string();
            let wanted = wanted.strip_suffix(".md").unwrap_or(wanted);
            path == wanted || path.ends_with(&format!("/{wanted}"))
        };
        // of several with the name, the one next to the board, then the one highest up
        let mut fitting: Vec<&PathBuf> = found.iter().filter(fits).collect();
        fitting.sort_by_key(|p| (p.parent() != from.parent(), p.components().count()));
        fitting.first().map(|p| p.to_path_buf())
    }

    fn inside(&self, folder: &str) -> Option<PathBuf> {
        let folder = Path::new(folder.trim().trim_matches(['/', '\\']));
        folder.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)).then(|| self.root.join(folder))
    }

    /// Makes a note called `title`: in `folder` of the vault, else where Obsidian puts new notes. Nothing is written over.
    pub fn new_note(&mut self, title: &str, folder: Option<&str>, text: &str, from: &Path) -> std::io::Result<String> {
        let name = note_name(title);
        let here = from.parent().unwrap_or(&self.root).to_path_buf();
        let own = |key: &str| self.app.get(key).and_then(Value::as_str);
        let dir = match (folder.filter(|f| !f.trim().is_empty()), own("newFileLocation")) {
            (Some(f), _) => self.inside(f),
            (None, Some("current")) => Some(here.clone()),
            (None, Some("folder")) => own("newFileFolderPath").and_then(|f| self.inside(f)),
            _ if self.root.join(".obsidian").is_dir() => Some(self.root.clone()),
            _ => None,
        }
        .unwrap_or(here);
        std::fs::create_dir_all(&dir)?;
        for n in 0..1000 {
            let name = if n == 0 { name.clone() } else { format!("{name} {n}") };
            let path = dir.join(format!("{name}.md"));
            match std::fs::File::create_new(&path) {
                Ok(mut file) => {
                    file.write_all(text.as_bytes())?;
                    self.files.entry(format!("{}.md", name.to_lowercase())).or_default().push(path);
                    return Ok(name);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        Err(std::io::ErrorKind::AlreadyExists.into())
    }

    /// The text of the template a setting names.
    pub fn template(&self, path: &str) -> Option<String> {
        let path = self.inside(path)?;
        std::fs::read_to_string(if path.extension().is_some() { path } else { path.with_extension("md") }).ok()
    }
}

/// A title as a file name Windows and Obsidian's links allow.
pub fn note_name(title: &str) -> String {
    let clean: String = title.chars().map(|c| if c.is_control() || "\\/:*?\"<>|#^[]".contains(c) { ' ' } else { c }).collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = clean.chars().take(100).collect();
    let short = short.trim_matches([' ', '.']);
    let stem = short.split('.').next().unwrap_or_default().to_uppercase();
    let device = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str())
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.ends_with(|c: char| c.is_ascii_digit()));
    match short {
        "" => "Untitled".into(),
        s if device => format!("{s}_"),
        s => s.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_are_found_and_made() {
        let root = std::env::temp_dir().join(format!("tyrus-vault-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for dir in [".obsidian/plugins/obsidian-kanban", "a/b", "c", "node_modules"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        for file in ["a/pano.md", "a/b/Not.md", "c/Not.md", "a/Yan.md", "c/resim.png", "node_modules/Yok.md", ".obsidian/Gizli.md"] {
            std::fs::write(root.join(file), "").unwrap();
        }
        std::fs::write(root.join(".obsidian/plugins/obsidian-kanban/data.json"), r#"{"lane-width":300}"#).unwrap();
        let from = root.join("a/pano.md");
        let mut v = Vault::read(&from);
        assert_eq!(v.kanban.get("lane-width").and_then(Value::as_i64), Some(300));
        let find = |v: &Vault, l: &str| v.find(l, &from).map(|p| p.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/"));
        assert_eq!(find(&v, "yan").as_deref(), Some("a/Yan.md"));
        assert_eq!(find(&v, "c/Not#başlık").as_deref(), Some("c/Not.md"));
        assert_eq!(find(&v, "Not").as_deref(), Some("c/Not.md"));
        assert_eq!(find(&v, "resim.png").as_deref(), Some("c/resim.png"));
        for none in ["Yok", "Gizli", "", "#x", "d/Not", "../../x"] {
            assert_eq!(find(&v, none), None, "{none}");
        }
        assert_eq!(v.new_note("Yeni: not?", None, "içerik", &from).unwrap(), "Yeni not");
        assert_eq!(std::fs::read_to_string(root.join("Yeni not.md")).unwrap(), "içerik");
        // one that is there is left alone
        assert_eq!(v.new_note("Yeni not", Some("notlar/iç"), "", &from).unwrap(), "Yeni not");
        assert_eq!(v.new_note("Yeni not", None, "", &from).unwrap(), "Yeni not 1");
        assert!(root.join("notlar/iç/Yeni not.md").exists());
        // never outside the vault
        v.new_note("dış", Some("../x"), "", &from).unwrap();
        assert!(root.join("a/dış.md").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn names_fit_windows() {
        assert_eq!(note_name("a/b: [c] #d"), "a b c d");
        assert_eq!(note_name("  ..."), "Untitled");
        assert_eq!(note_name("con"), "con_");
        assert_eq!(note_name("Com1.x"), "Com1.x_");
        assert_eq!(note_name(&"ş".repeat(300)).chars().count(), 100);
    }
}
