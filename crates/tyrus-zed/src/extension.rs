//! Installed extensions on disk: the manifest (`extension.toml`, or the older `extension.json`), safe extraction of
//! a downloaded `.tar.gz`, and loading the theme and icon theme files an extension carries.
//!
//! Layout: `extensions/installed/<id>/` holds the unpacked archive. Nothing an archive says can write outside it.

use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;

use crate::icon_theme::{IconTheme, parse_icon_family};
use crate::theme::{ThemeFamily, parse_family};

/// The most an archive may unpack to, so a hostile one can't fill the disk.
const MAX_UNPACKED: u64 = 512 * 1024 * 1024;

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Manifest {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub repository: Option<String>,
    /// Theme files, relative to the extension's folder.
    #[serde(default)]
    pub themes: Vec<String>,
    #[serde(default)]
    pub icon_themes: Vec<String>,
}

/// An extension on disk, its files read.
#[derive(Clone, Debug)]
pub struct Installed {
    pub manifest: Manifest,
    pub dir: PathBuf,
    pub themes: Vec<ThemeFamily>,
    pub icon_themes: Vec<Arc<IconTheme>>,
}

impl Installed {
    pub fn id(&self) -> &str {
        &self.manifest.id
    }
}

/// A path from an archive or a manifest, made relative and checked: `None` for an absolute path, a drive or `..`.
pub fn safe_relative(p: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::Normal(s) => out.push(s),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

/// Unpacks a `.tar.gz` into `dest` (created). Only plain files and folders are written; links and devices are
/// skipped; an entry that would land outside `dest` fails the whole unpack.
pub fn extract_tar_gz(bytes: &[u8], dest: &Path) -> Result<(), String> {
    fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    let gz = flate2::read::GzDecoder::new(bytes);
    let mut archive = tar::Archive::new(gz);
    let mut total = 0u64;
    for entry in archive.entries().map_err(|e| e.to_string())? {
        let mut entry = entry.map_err(|e| e.to_string())?;
        let raw = entry.path().map_err(|e| e.to_string())?.into_owned();
        let kind = entry.header().entry_type();
        let Some(rel) = safe_relative(&raw) else {
            // "./" is the archive's own root
            if raw.components().all(|c| matches!(c, Component::CurDir)) {
                continue;
            }
            return Err(format!("unsafe path in archive: {}", raw.display()));
        };
        let target = dest.join(&rel);
        if kind.is_dir() {
            fs::create_dir_all(&target).map_err(|e| e.to_string())?;
        } else if kind.is_file() {
            total += entry.size();
            if total > MAX_UNPACKED {
                return Err("archive is too large".into());
            }
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut buf = Vec::with_capacity(entry.size().min(16 << 20) as usize);
            entry.read_to_end(&mut buf).map_err(|e| e.to_string())?;
            fs::write(&target, buf).map_err(|e| e.to_string())?;
        } else {
            log::debug!("skipping {:?} entry {}", kind, raw.display());
        }
    }
    Ok(())
}

/// The folder holding `extension.toml`: `dir` itself, or its only subfolder (archives packed with a top folder).
fn manifest_root(dir: &Path) -> PathBuf {
    let has = |d: &Path| d.join("extension.toml").is_file() || d.join("extension.json").is_file();
    if has(dir) {
        return dir.to_path_buf();
    }
    let subdirs: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    match subdirs.as_slice() {
        [only] if has(only) => only.clone(),
        _ => dir.to_path_buf(),
    }
}

pub fn read_manifest(dir: &Path) -> Result<Manifest, String> {
    let toml_path = dir.join("extension.toml");
    let json_path = dir.join("extension.json");
    let mut m: Manifest = if let Ok(text) = fs::read_to_string(&toml_path) {
        toml::from_str(&text).map_err(|e| format!("extension.toml: {e}"))?
    } else if let Ok(bytes) = fs::read(&json_path) {
        serde_json_lenient::from_slice(&bytes).map_err(|e| format!("extension.json: {e}"))?
    } else {
        return Err("no extension.toml".into());
    };
    if m.id.trim().is_empty() {
        m.id = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    }
    if m.name.trim().is_empty() {
        m.name = m.id.clone();
    }
    Ok(m)
}

/// The `.json` files of `dir/sub`, sorted.
fn json_files(dir: &Path, sub: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir.join(sub))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("json")))
        .collect();
    v.sort();
    v
}

/// The files the manifest lists (checked to stay inside), else every `.json` in the usual folder.
fn listed_files(root: &Path, listed: &[String], sub: &str) -> Vec<PathBuf> {
    if listed.is_empty() {
        return json_files(root, sub);
    }
    listed.iter().filter_map(|p| safe_relative(Path::new(p))).map(|p| root.join(p)).collect()
}

/// Reads an installed extension's manifest and its theme and icon theme files. A broken theme file is logged and
/// skipped; the rest of the extension still loads.
pub fn load(dir: &Path) -> Result<Installed, String> {
    let root = manifest_root(dir);
    let mut manifest = read_manifest(&root)?;
    // the folder name is the id Tyrus installed it under
    if let Some(name) = dir.file_name() {
        manifest.id = name.to_string_lossy().into_owned();
    }
    let mut themes = Vec::new();
    for f in listed_files(&root, &manifest.themes, "themes") {
        match fs::read(&f).map_err(|e| e.to_string()).and_then(|b| parse_family(&b)) {
            Ok(fam) => themes.push(fam),
            Err(e) => log::warn!("theme {}: {e}", f.display()),
        }
    }
    let mut icon_themes = Vec::new();
    for f in listed_files(&root, &manifest.icon_themes, "icon_themes") {
        match fs::read(&f).map_err(|e| e.to_string()).and_then(|b| parse_icon_family(&b, &root)) {
            Ok(list) => icon_themes.extend(list.into_iter().map(Arc::new)),
            Err(e) => log::warn!("icon theme {}: {e}", f.display()),
        }
    }
    Ok(Installed { manifest, dir: dir.to_path_buf(), themes, icon_themes })
}

/// Every extension under `root` (folders starting with "." are work in progress and skipped), sorted by name.
pub fn scan(root: &Path) -> Vec<Installed> {
    let mut out: Vec<Installed> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')))
        .filter_map(|p| match load(&p) {
            Ok(i) => Some(i),
            Err(e) => {
                log::warn!("extension {}: {e}", p.display());
                None
            }
        })
        .collect();
    out.sort_by_key(|i| i.manifest.name.to_lowercase());
    out
}

/// Whether `id` is fit to be a folder name (what the registry sends; checked anyway).
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('.')
        && id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Unpacks a downloaded archive as extension `id` under `root`: into a staging folder first, then swapped in, so a
/// failed install leaves the old version in place.
pub fn install_archive(id: &str, bytes: &[u8], root: &Path) -> Result<Installed, String> {
    if !valid_id(id) {
        return Err(format!("bad extension id {id:?}"));
    }
    let staging = root.join(format!(".staging-{id}"));
    let _ = fs::remove_dir_all(&staging);
    let result = (|| {
        extract_tar_gz(bytes, &staging)?;
        read_manifest(&manifest_root(&staging))?;
        let target = root.join(id);
        if target.exists() {
            fs::remove_dir_all(&target).map_err(|e| e.to_string())?;
        }
        fs::rename(&staging, &target).map_err(|e| e.to_string())?;
        load(&target)
    })();
    let _ = fs::remove_dir_all(&staging);
    result
}

/// Deletes extension `id` under `root`.
pub fn remove(id: &str, root: &Path) -> Result<(), String> {
    if !valid_id(id) {
        return Err(format!("bad extension id {id:?}"));
    }
    let dir = root.join(id);
    match fs::remove_dir_all(&dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

/// Whether version `a` is newer than `b` (dotted numbers; a part that isn't a number compares as text).
pub fn is_newer(a: &str, b: &str) -> bool {
    let parts = |s: &str| -> Vec<String> { s.trim().trim_start_matches('v').split(['.', '-', '+']).map(str::to_string).collect() };
    let (pa, pb) = (parts(a), parts(b));
    for i in 0..pa.len().max(pb.len()) {
        let x = pa.get(i).map(String::as_str).unwrap_or("0");
        let y = pb.get(i).map(String::as_str).unwrap_or("0");
        let ord = match (x.parse::<u64>(), y.parse::<u64>()) {
            (Ok(x), Ok(y)) => x.cmp(&y),
            _ => x.cmp(y),
        };
        if ord != std::cmp::Ordering::Equal {
            return ord == std::cmp::Ordering::Greater;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{extract_tar_gz, install_archive, is_newer, remove, safe_relative, scan, valid_id};

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tyrus-zed-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    /// A gzipped tar of (path, contents); paths are written raw into the header, so tests can build hostile ones.
    fn targz(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut tar_bytes = Vec::new();
        {
            let mut b = tar::Builder::new(&mut tar_bytes);
            for (path, data) in entries {
                let mut h = tar::Header::new_gnu();
                h.set_size(data.len() as u64);
                h.set_mode(0o644);
                h.set_entry_type(tar::EntryType::Regular);
                let name = &mut h.as_gnu_mut().unwrap().name;
                name[..path.len()].copy_from_slice(path.as_bytes());
                h.set_cksum();
                b.append(&h, *data).unwrap();
            }
            b.finish().unwrap();
        }
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        std::io::Write::write_all(&mut gz, &tar_bytes).unwrap();
        gz.finish().unwrap()
    }

    #[test]
    fn safe_paths() {
        assert_eq!(safe_relative(Path::new("./a/b.json")), Some(PathBuf::from("a/b.json")));
        assert_eq!(safe_relative(Path::new("../x")), None);
        assert_eq!(safe_relative(Path::new("a/../../x")), None);
        assert_eq!(safe_relative(Path::new("/etc/passwd")), None);
        assert_eq!(safe_relative(Path::new(".")), None);
        #[cfg(windows)]
        {
            assert_eq!(safe_relative(Path::new("C:\\Windows\\x")), None);
            assert_eq!(safe_relative(Path::new("C:x")), None);
        }
    }

    #[test]
    fn extracts_plain_files() {
        let dir = scratch("plain");
        let bytes = targz(&[("./extension.toml", b"id = \"x\""), ("./themes/a.json", b"{}")]);
        extract_tar_gz(&bytes, &dir).unwrap();
        assert!(dir.join("extension.toml").is_file());
        assert_eq!(std::fs::read(dir.join("themes/a.json")).unwrap(), b"{}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_to_climb_out() {
        for evil in ["../evil.txt", "a/../../evil.txt", "/abs/evil.txt"] {
            let dir = scratch("evil");
            let bytes = targz(&[("ok.txt", b"1"), (evil, b"x")]);
            assert!(extract_tar_gz(&bytes, &dir.join("inner")).is_err(), "{evil}");
            assert!(!dir.join("evil.txt").exists());
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn install_scan_remove() {
        let root = scratch("install");
        let theme = br##"{"name":"Fam","themes":[{"name":"Fam Dark","appearance":"dark","style":{"background":"#000"}}]}"##;
        let icons = br#"{"name":"Ic","themes":[{"name":"Ic One","appearance":"dark","file_icons":{"default":{"path":"./icons/f.svg"}}}]}"#;
        let bytes = targz(&[
            ("./extension.toml", b"id = \"fam\"\nname = \"Fam\"\nversion = \"1.2.0\"\nthemes = [\"themes/fam.json\"]\n"),
            ("./themes/fam.json", theme),
            ("./icon_themes/ic.json", icons),
            ("./icons/f.svg", b"<svg/>"),
        ]);
        let inst = install_archive("fam", &bytes, &root).unwrap();
        assert_eq!(inst.manifest.version, "1.2.0");
        assert_eq!(inst.themes.len(), 1);
        assert_eq!(inst.themes[0].themes[0].name, "Fam Dark");
        // icon_themes not listed in the manifest: found in the usual folder
        assert_eq!(inst.icon_themes.len(), 1);
        assert!(inst.icon_themes[0].file_icons["default"].starts_with(root.join("fam")));
        assert!(!root.join(".staging-fam").exists());
        let all = scan(&root);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].id(), "fam");
        // a broken archive leaves the installed one alone
        assert!(install_archive("fam", b"not a tarball", &root).is_err());
        assert!(root.join("fam/extension.toml").is_file());
        remove("fam", &root).unwrap();
        assert!(scan(&root).is_empty());
        assert!(install_archive("../x", &bytes, &root).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn versions() {
        assert!(is_newer("1.10.0", "1.9.3"));
        assert!(is_newer("0.2.27", "0.2.3"));
        assert!(is_newer("1.0.1", "1.0"));
        assert!(!is_newer("1.0", "1.0.0"));
        assert!(!is_newer("0.9", "1.0"));
        assert!(is_newer("v2", "1.99"));
    }

    #[test]
    fn ids() {
        assert!(valid_id("catppuccin-icons"));
        assert!(!valid_id("../x"));
        assert!(!valid_id("a/b"));
        assert!(!valid_id(".hidden"));
        assert!(!valid_id(""));
    }
}
