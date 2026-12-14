//! Zed icon themes: which SVG a file or folder gets.
//!
//! An icon theme file is a family: `{ "name", "author", "themes": [{ "name", "appearance", "directory_icons",
//! "named_directory_icons", "chevron_icons", "file_stems", "file_suffixes", "file_icons" }] }`. `file_stems` and
//! `file_suffixes` map names to keys of `file_icons`, which hold the SVG paths (relative to the extension's folder).

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;

#[derive(Clone, Debug, Default)]
pub struct DirIcons {
    pub collapsed: Option<PathBuf>,
    pub expanded: Option<PathBuf>,
}

impl DirIcons {
    fn pick(&self, expanded: bool) -> Option<&PathBuf> {
        if expanded { self.expanded.as_ref().or(self.collapsed.as_ref()) } else { self.collapsed.as_ref() }
    }
}

/// One icon theme, its paths made absolute (inside the extension's folder).
#[derive(Clone, Debug)]
pub struct IconTheme {
    pub name: String,
    /// The family (file) it comes from.
    pub family: String,
    pub dark: bool,
    pub directory: DirIcons,
    pub named_directories: HashMap<String, DirIcons>,
    pub chevrons: DirIcons,
    pub file_stems: HashMap<String, String>,
    pub file_suffixes: HashMap<String, String>,
    pub file_icons: HashMap<String, PathBuf>,
}

#[derive(Deserialize)]
struct FamilyContent {
    #[serde(default)]
    name: String,
    #[serde(default)]
    themes: Vec<ThemeContent>,
}

#[derive(Deserialize, Default)]
struct DirContent {
    collapsed: Option<String>,
    expanded: Option<String>,
}

#[derive(Deserialize)]
struct IconDef {
    path: String,
}

#[derive(Deserialize)]
struct ThemeContent {
    #[serde(default)]
    name: String,
    #[serde(default)]
    appearance: String,
    #[serde(default)]
    directory_icons: DirContent,
    #[serde(default)]
    named_directory_icons: HashMap<String, DirContent>,
    #[serde(default)]
    chevron_icons: DirContent,
    #[serde(default)]
    file_stems: HashMap<String, String>,
    #[serde(default)]
    file_suffixes: HashMap<String, String>,
    #[serde(default)]
    file_icons: HashMap<String, IconDef>,
}

/// A path from the theme file, inside `root`; `None` for one that would leave it.
fn resolve(root: &Path, rel: &str) -> Option<PathBuf> {
    let rel = Path::new(rel.trim());
    let mut out = root.to_path_buf();
    for c in rel.components() {
        match c {
            Component::CurDir => {}
            Component::Normal(p) => out.push(p),
            _ => return None,
        }
    }
    (out != root).then_some(out)
}

fn dir_icons(root: &Path, d: &DirContent) -> DirIcons {
    DirIcons {
        collapsed: d.collapsed.as_deref().and_then(|p| resolve(root, p)),
        expanded: d.expanded.as_deref().and_then(|p| resolve(root, p)),
    }
}

/// Reads an icon theme family; `root` is the extension's folder the SVG paths are relative to.
pub fn parse_icon_family(bytes: &[u8], root: &Path) -> Result<Vec<IconTheme>, String> {
    let fam: FamilyContent = serde_json_lenient::from_slice(bytes).map_err(|e| e.to_string())?;
    let family = fam.name.trim().to_string();
    let themes: Vec<IconTheme> = fam
        .themes
        .into_iter()
        .filter(|t| !t.name.trim().is_empty())
        .map(|t| IconTheme {
            name: t.name.trim().to_string(),
            family: if family.is_empty() { t.name.trim().to_string() } else { family.clone() },
            dark: !t.appearance.trim().eq_ignore_ascii_case("light"),
            directory: dir_icons(root, &t.directory_icons),
            named_directories: t.named_directory_icons.iter().map(|(k, d)| (k.clone(), dir_icons(root, d))).collect(),
            chevrons: dir_icons(root, &t.chevron_icons),
            file_stems: t.file_stems,
            file_suffixes: t.file_suffixes,
            file_icons: t.file_icons.iter().filter_map(|(k, d)| Some((k.clone(), resolve(root, &d.path)?))).collect(),
        })
        .collect();
    if themes.is_empty() {
        return Err("the file has no icon themes".into());
    }
    Ok(themes)
}

impl IconTheme {
    fn icon(&self, key: Option<&String>) -> Option<&PathBuf> {
        key.and_then(|k| self.file_icons.get(k))
    }

    /// Looks `name` up in a map, as written and then in lower case.
    fn lookup<'a>(map: &'a HashMap<String, String>, name: &str) -> Option<&'a String> {
        map.get(name).or_else(|| {
            let lower = name.to_lowercase();
            (lower != name).then(|| map.get(&lower)).flatten()
        })
    }

    /// The SVG for a file or folder. Folders: the named folder icon, else the theme's folder icon. Files, first match
    /// wins: the whole name in `file_stems` ("Cargo.toml", "LICENSE"), the name without its last extension in
    /// `file_stems` ("README" for README.md), the whole name in `file_suffixes` ("eslint.config.js"), then each
    /// suffix after a dot from the longest ("d.ts" before "ts"), then the "default" icon.
    pub fn icon_for(&self, path: &Path, is_dir: bool, expanded: bool) -> Option<PathBuf> {
        let name = path.file_name()?.to_string_lossy();
        if is_dir {
            let named = self.named_directories.get(name.as_ref()).or_else(|| self.named_directories.get(&name.to_lowercase()));
            return named.and_then(|d| d.pick(expanded)).or_else(|| self.directory.pick(expanded)).cloned();
        }
        if let Some(p) = self.icon(Self::lookup(&self.file_stems, &name)) {
            return Some(p.clone());
        }
        if let Some(stem) = path.file_stem().map(|s| s.to_string_lossy()).filter(|s| s.as_ref() != name.as_ref())
            && let Some(p) = self.icon(Self::lookup(&self.file_stems, &stem))
        {
            return Some(p.clone());
        }
        let mut rest: &str = &name;
        loop {
            if let Some(p) = self.icon(Self::lookup(&self.file_suffixes, rest)) {
                return Some(p.clone());
            }
            match rest.split_once('.') {
                Some((_, tail)) if !tail.is_empty() => rest = tail,
                _ => break,
            }
        }
        self.file_icons.get("default").cloned()
    }

    /// The theme's own chevron for a folder row, if it has one.
    pub fn chevron(&self, expanded: bool) -> Option<PathBuf> {
        if expanded { self.chevrons.expanded.clone() } else { self.chevrons.collapsed.clone() }
    }

    /// Every SVG the theme names (for checks and previews).
    pub fn all_icons(&self) -> impl Iterator<Item = &PathBuf> {
        self.file_icons.values()
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::parse_icon_family;

    const FIXTURE: &str = r#"{
      "name": "Fixture Icons",
      "author": "Tests",
      "themes": [{
        "name": "Fixture Icons Dark",
        "appearance": "dark",
        "directory_icons": { "collapsed": "./icons/folder.svg", "expanded": "./icons/folder_open.svg" },
        "named_directory_icons": {
          "src": { "collapsed": "./icons/folder_src.svg", "expanded": "./icons/folder_src_open.svg" },
          "docs": { "collapsed": "./icons/folder_docs.svg" }
        },
        "chevron_icons": { "collapsed": "./icons/chevron_right.svg" },
        "file_stems": { "Cargo.toml": "cargo", "README": "readme", "license": "license" },
        "file_suffixes": { "rs": "rust", "ts": "typescript", "d.ts": "typescript_def", "eslint.config.js": "eslint", "js": "javascript", "gitignore": "git", "png": "missing" },
        "file_icons": {
          "cargo": { "path": "./icons/cargo.svg" },
          "readme": { "path": "./icons/readme.svg" },
          "license": { "path": "./icons/license.svg" },
          "rust": { "path": "./icons/rust.svg" },
          "typescript": { "path": "./icons/ts.svg" },
          "typescript_def": { "path": "./icons/ts_def.svg" },
          "eslint": { "path": "./icons/eslint.svg" },
          "javascript": { "path": "./icons/js.svg" },
          "git": { "path": "./icons/git.svg" },
          "evil": { "path": "../../outside.svg" },
          "default": { "path": "./icons/file.svg" }
        }
      }]
    }"#;

    fn theme() -> super::IconTheme {
        parse_icon_family(FIXTURE.as_bytes(), Path::new("/ext")).unwrap().remove(0)
    }

    fn icon(rel: &str) -> PathBuf {
        Path::new("/ext").join("icons").join(rel)
    }

    #[test]
    fn files_follow_the_precedence() {
        let t = theme();
        let f = |p: &str| t.icon_for(Path::new(p), false, false);
        assert_eq!(f("a/Cargo.toml"), Some(icon("cargo.svg")), "whole name in stems");
        assert_eq!(f("README.md"), Some(icon("readme.svg")), "stem without extension");
        assert_eq!(f("LICENSE"), Some(icon("license.svg")), "stems in lower case");
        assert_eq!(f("eslint.config.js"), Some(icon("eslint.svg")), "whole name in suffixes beats .js");
        assert_eq!(f("types.d.ts"), Some(icon("ts_def.svg")), "longest suffix first");
        assert_eq!(f("main.ts"), Some(icon("ts.svg")));
        assert_eq!(f("lib.RS"), Some(icon("rust.svg")), "suffixes in lower case");
        assert_eq!(f(".gitignore"), Some(icon("git.svg")), "hidden files");
        assert_eq!(f("photo.png"), Some(icon("file.svg")), "a key without an icon falls through to default");
        assert_eq!(f("noext"), Some(icon("file.svg")));
    }

    #[test]
    fn folders() {
        let t = theme();
        let d = |p: &str, open: bool| t.icon_for(Path::new(p), true, open);
        assert_eq!(d("x/src", false), Some(icon("folder_src.svg")));
        assert_eq!(d("x/src", true), Some(icon("folder_src_open.svg")));
        assert_eq!(d("x/Src", true), Some(icon("folder_src_open.svg")), "names in lower case");
        assert_eq!(d("docs", true), Some(icon("folder_docs.svg")), "no open icon: the closed one");
        assert_eq!(d("other", false), Some(icon("folder.svg")));
        assert_eq!(d("other", true), Some(icon("folder_open.svg")));
        assert_eq!(t.chevron(false), Some(icon("chevron_right.svg")));
        assert_eq!(t.chevron(true), None);
    }

    #[test]
    fn paths_stay_inside_the_extension() {
        let t = theme();
        assert!(!t.file_icons.contains_key("evil"));
        assert!(t.all_icons().all(|p| p.starts_with("/ext")));
    }

    #[test]
    fn metadata() {
        let t = theme();
        assert_eq!(t.name, "Fixture Icons Dark");
        assert_eq!(t.family, "Fixture Icons");
        assert!(t.dark);
        assert!(parse_icon_family(br#"{"name":"x","themes":[]}"#, Path::new("/")).is_err());
    }
}
