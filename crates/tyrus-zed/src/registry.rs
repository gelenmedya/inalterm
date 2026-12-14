//! Zed's public extension registry (no account, no key).
//!
//! - `GET https://api.zed.dev/extensions?max_schema_version=1&provides=themes` (and `provides=icon-themes`) returns
//!   `{"data": [{id, name, version, description, authors, repository, schema_version, wasm_api_version, provides,
//!   published_at, download_count}]}`.
//! - `GET https://api.zed.dev/extensions/{id}/download?min_schema_version=0&max_schema_version=1` redirects to the
//!   extension's `archive.tar.gz`.
//!
//! Calls block: run them on a background thread. The catalog is cached on disk for offline use.

use std::io::Read;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const API: &str = "https://api.zed.dev";
/// The newest extension schema Tyrus reads (themes and icon themes have not changed since 1).
pub const MAX_SCHEMA_VERSION: u32 = 1;
/// The largest archive Tyrus downloads.
const MAX_DOWNLOAD: u64 = 128 * 1024 * 1024;

pub const PROVIDES_THEMES: &str = "themes";
pub const PROVIDES_ICON_THEMES: &str = "icon-themes";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CatalogEntry {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub description: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub authors: Vec<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub repository: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub provides: Vec<String>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub published_at: String,
    #[serde(default)]
    pub download_count: u64,
}

fn null_as_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

impl CatalogEntry {
    pub fn has_themes(&self) -> bool {
        self.provides.iter().any(|p| p == PROVIDES_THEMES)
    }

    pub fn has_icon_themes(&self) -> bool {
        self.provides.iter().any(|p| p == PROVIDES_ICON_THEMES || p == "icon_themes")
    }

    /// The first author without the e-mail part.
    pub fn author(&self) -> &str {
        self.authors.first().map(|a| a.split('<').next().unwrap_or(a).trim()).unwrap_or("")
    }
}

#[derive(Deserialize)]
struct ListResponse {
    #[serde(default)]
    data: Vec<CatalogEntry>,
}

/// Parses a list response and keeps the entries that provide themes or icon themes.
pub fn parse_list(bytes: &[u8]) -> Result<Vec<CatalogEntry>, String> {
    let r: ListResponse = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    Ok(r.data.into_iter().filter(|e| !e.id.is_empty() && (e.has_themes() || e.has_icon_themes())).collect())
}

/// Puts lists together without repeats, most downloaded first.
pub fn merge(lists: impl IntoIterator<Item = Vec<CatalogEntry>>) -> Vec<CatalogEntry> {
    let mut out: Vec<CatalogEntry> = Vec::new();
    for e in lists.into_iter().flatten() {
        if !out.iter().any(|o| o.id == e.id) {
            out.push(e);
        }
    }
    out.sort_by(|a, b| b.download_count.cmp(&a.download_count).then_with(|| a.name.cmp(&b.name)));
    out
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .user_agent(format!("tyrus/{}", env!("CARGO_PKG_VERSION")))
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(120)))
        .build()
        .new_agent()
}

/// The theme and icon theme extensions in the registry.
pub fn fetch_catalog() -> Result<Vec<CatalogEntry>, String> {
    let agent = agent();
    let mut lists = Vec::new();
    for provides in [PROVIDES_THEMES, PROVIDES_ICON_THEMES] {
        let url = format!("{API}/extensions?max_schema_version={MAX_SCHEMA_VERSION}&provides={provides}");
        let mut resp = agent.get(&url).call().map_err(|e| e.to_string())?;
        let bytes = resp.body_mut().with_config().limit(32 * 1024 * 1024).read_to_vec().map_err(|e| e.to_string())?;
        lists.push(parse_list(&bytes)?);
    }
    Ok(merge(lists))
}

/// Downloads extension `id`'s archive. `progress(done, total)` is called as bytes arrive.
pub fn download(id: &str, mut progress: impl FnMut(u64, Option<u64>)) -> Result<Vec<u8>, String> {
    let url = format!("{API}/extensions/{id}/download?min_schema_version=0&max_schema_version={MAX_SCHEMA_VERSION}");
    let mut resp = agent().get(&url).call().map_err(|e| e.to_string())?;
    let total = resp.body().content_length();
    if total.is_some_and(|t| t > MAX_DOWNLOAD) {
        return Err("the archive is too large".into());
    }
    let mut reader = resp.body_mut().with_config().limit(MAX_DOWNLOAD).reader();
    let mut out = Vec::with_capacity(total.unwrap_or(1 << 20).min(MAX_DOWNLOAD) as usize);
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
        progress(out.len() as u64, total);
    }
    Ok(out)
}

/// The catalog as last fetched.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Cache {
    /// Unix seconds.
    pub fetched_at: u64,
    pub entries: Vec<CatalogEntry>,
}

pub fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn load_cache(path: &Path) -> Option<Cache> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn save_cache(path: &Path, cache: &Cache) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(cache).map_err(std::io::Error::other)?;
    tyrus_ui::paths::write_atomic(path, &bytes)
}

/// Download counts the short way: 950, 3.0K, 220K, 1.3M.
pub fn short_count(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..10_000 => format!("{:.1}K", n as f64 / 1e3),
        10_000..1_000_000 => format!("{}K", (n as f64 / 1e3).round() as u64),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

#[cfg(test)]
mod tests {
    use super::{Cache, load_cache, merge, parse_list, save_cache, short_count};

    const LIST: &str = r#"{"data":[
        {"id":"catppuccin","name":"Catppuccin","version":"0.2.27","description":"Soothing","authors":["Catppuccin <r@c.com>"],
         "repository":"https://github.com/catppuccin/zed","schema_version":1,"wasm_api_version":null,"provides":["themes"],
         "published_at":"2026-09-18T22:55:39Z","download_count":1258793},
        {"id":"html","name":"HTML","version":"0.3.2","description":null,"authors":[],"provides":["languages","grammars"],"download_count":5},
        {"id":"catppuccin-icons","name":"Catppuccin Icons","version":"1.24.0","description":"Icons","authors":["Catppuccin"],
         "provides":["icon-themes"],"download_count":662138}
    ]}"#;

    #[test]
    fn keeps_theme_extensions_only() {
        let v = parse_list(LIST.as_bytes()).unwrap();
        let ids: Vec<_> = v.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["catppuccin", "catppuccin-icons"]);
        assert!(v[0].has_themes() && !v[0].has_icon_themes());
        assert!(v[1].has_icon_themes());
        assert_eq!(v[0].author(), "Catppuccin");
        assert_eq!(v[0].download_count, 1258793);
    }

    #[test]
    fn merge_dedups_and_sorts() {
        let v = parse_list(LIST.as_bytes()).unwrap();
        let m = merge([vec![v[1].clone()], v.clone()]);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].id, "catppuccin");
    }

    #[test]
    fn cache_round_trip() {
        let path = std::env::temp_dir().join(format!("tyrus-zed-cache-{}.json", std::process::id()));
        let c = Cache { fetched_at: 42, entries: parse_list(LIST.as_bytes()).unwrap() };
        save_cache(&path, &c).unwrap();
        assert_eq!(load_cache(&path), Some(c));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn counts() {
        assert_eq!(short_count(950), "950");
        assert_eq!(short_count(3044), "3.0K");
        assert_eq!(short_count(219_784), "220K");
        assert_eq!(short_count(1_258_793), "1.3M");
    }
}
