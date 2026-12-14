//! The `ZedStore` global: what is installed, the registry's catalog, work in progress, and the applied theme and
//! icon theme. Disk and network work runs on background threads and reports back through a channel; observers of
//! the global (`cx.observe_global::<ZedStore>`) hear every change.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures::StreamExt as _;
use futures::channel::mpsc;
use gpui_kit::{App, BorrowAppContext as _, Global, SharedString};
use tyrus_ui::{Settings, Theme};

use crate::extension::{self, Installed};
use crate::icon_theme::IconTheme;
use crate::registry::{self, CatalogEntry};
use crate::theme::{Swatch, ThemeFamily, ZedTheme, builtin_family};

/// A catalog older than this is fetched again when the Extensions page opens.
const CATALOG_MAX_AGE_SECS: u64 = 60 * 60;

/// The name the built-in themes carry as their "extension".
pub const BUILTIN_ID: &str = "tyrus";

/// The "extension" of the themes made in Tyrus (`tyrus_ui::paths::themes_dir()`).
pub const USER_ID: &str = "user";

/// Extensions read for a preview at once, and the largest archive read for one.
const PEEKS_AT_ONCE: usize = 3;
const PEEK_MAX_BYTES: usize = 8 * 1024 * 1024;

/// An extension that isn't installed, downloaded and unpacked aside so its themes can be seen before installing.
#[derive(Clone)]
pub(crate) enum Peek {
    Waiting,
    /// The unpacked extension and its themes as picker entries (worked out once: a swatch takes a while).
    Ready(Arc<Installed>, Arc<Vec<ThemeEntry>>),
    Failed,
}

/// What to do once an install started from a preview is done.
#[derive(Clone, Debug)]
enum AfterInstall {
    Theme(String),
    Icons(String),
}

/// What `previewing` holds while a draft is shown.
const DRAFT: &str = "\u{0}draft";

#[derive(Clone, Debug, PartialEq)]
pub enum CatalogStatus {
    Idle,
    Loading,
    Ready,
    /// The last fetch failed (the cached list, if any, still shows).
    Failed(SharedString),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    /// Downloading and unpacking; 0..1 (unknown size stays near the start and jumps at the end).
    Installing(f32),
    Removing,
    Failed(SharedString),
}

/// A theme for pickers: the command palette's quick theme switch and the Extensions page.
#[derive(Clone, Debug)]
pub struct ThemeEntry {
    pub name: SharedString,
    pub family: SharedString,
    pub dark: bool,
    /// The extension it comes from; `BUILTIN_ID` for Tyrus's own.
    pub extension_id: SharedString,
    pub builtin: bool,
    pub swatch: Swatch,
    /// It is the applied theme.
    pub applied: bool,
}

impl ThemeEntry {
    /// Made in Tyrus (it can be edited and deleted).
    pub fn is_user(&self) -> bool {
        self.extension_id.as_ref() == USER_ID
    }
}

/// An icon theme for pickers.
#[derive(Clone, Debug)]
pub struct IconThemeEntry {
    pub name: SharedString,
    pub family: SharedString,
    pub dark: bool,
    pub extension_id: SharedString,
    pub applied: bool,
}

struct IndexedTheme {
    entry: ThemeEntry,
    theme: Arc<ZedTheme>,
}

pub struct ZedStore {
    builtin: Arc<ThemeFamily>,
    /// Themes made in Tyrus, with their files.
    user: Vec<(PathBuf, Arc<ThemeFamily>)>,
    pub(crate) installed: Vec<Arc<Installed>>,
    themes: Vec<IndexedTheme>,
    pub(crate) catalog: Arc<Vec<CatalogEntry>>,
    pub(crate) fetched_at: Option<u64>,
    pub(crate) status: CatalogStatus,
    pub(crate) ops: HashMap<String, Op>,
    pub(crate) applied: String,
    pub(crate) applied_icons: String,
    icon_theme: Option<Arc<IconTheme>>,
    pub(crate) previewing: Option<String>,
    /// Goes up with every change, for views that cache what they derive from the store.
    pub(crate) generation: u64,
    /// Extensions read for previews, by id; the ones waiting their turn; how many are being read.
    peeks: HashMap<String, Peek>,
    peek_queue: VecDeque<(String, String)>,
    peeking: usize,
    after_install: HashMap<String, AfterInstall>,
}

impl Global for ZedStore {}

/// `extensions/installed`
pub fn installed_dir() -> PathBuf {
    tyrus_ui::paths::extensions_dir().join("installed")
}

/// `extensions/catalog.json`
fn cache_file() -> PathBuf {
    tyrus_ui::paths::extensions_dir().join("catalog.json")
}

impl ZedStore {
    fn new(installed: Vec<Installed>, cache: Option<registry::Cache>) -> Self {
        let mut s = ZedStore {
            builtin: Arc::new(builtin_family()),
            user: scan_user_themes(),
            installed: installed.into_iter().map(Arc::new).collect(),
            themes: Vec::new(),
            catalog: Arc::new(cache.as_ref().map(|c| c.entries.clone()).unwrap_or_default()),
            fetched_at: cache.map(|c| c.fetched_at),
            status: CatalogStatus::Idle,
            ops: HashMap::new(),
            applied: String::new(),
            applied_icons: String::new(),
            icon_theme: None,
            previewing: None,
            generation: 0,
            peeks: HashMap::new(),
            peek_queue: VecDeque::new(),
            peeking: 0,
            after_install: HashMap::new(),
        };
        s.reindex();
        s
    }

    /// Rebuilds the theme list after the installed set changed.
    fn reindex(&mut self) {
        let mut themes = Vec::new();
        let mut add = |fam: &ThemeFamily, ext: &str, builtin: bool| {
            for t in &fam.themes {
                themes.push(IndexedTheme {
                    entry: ThemeEntry {
                        name: t.name.clone().into(),
                        family: fam.name.clone().into(),
                        dark: t.dark,
                        extension_id: ext.to_string().into(),
                        builtin,
                        swatch: t.swatch(),
                        applied: false,
                    },
                    theme: Arc::new(t.clone()),
                });
            }
        };
        add(&self.builtin, BUILTIN_ID, true);
        for (_, fam) in &self.user {
            add(fam, USER_ID, false);
        }
        for ext in &self.installed {
            for fam in &ext.themes {
                add(fam, ext.id(), false);
            }
        }
        self.themes = themes;
        self.generation += 1;
    }

    /// An installed theme by name, else one of an extension read for a preview.
    fn theme(&self, name: &str) -> Option<Arc<ZedTheme>> {
        self.themes.iter().find(|t| t.entry.name.as_ref() == name).map(|t| t.theme.clone()).or_else(|| {
            self.peeks.values().find_map(|p| match p {
                Peek::Ready(i, _) => i.themes.iter().flat_map(|f| f.themes.iter()).find(|t| t.name == name).map(|t| Arc::new(t.clone())),
                _ => None,
            })
        })
    }

    /// The preview of an extension that isn't installed.
    pub(crate) fn peek(&self, id: &str) -> Option<&Peek> {
        self.peeks.get(id)
    }

    fn icon_theme_named(&self, name: &str) -> Option<Arc<IconTheme>> {
        self.installed.iter().flat_map(|e| e.icon_themes.iter()).find(|t| t.name == name).cloned()
    }

    pub(crate) fn installed(&self, id: &str) -> Option<&Arc<Installed>> {
        self.installed.iter().find(|e| e.id() == id)
    }

    /// The themes of one extension (`BUILTIN_ID` for Tyrus's own).
    pub(crate) fn themes_of(&self, id: &str) -> Vec<ThemeEntry> {
        self.themes
            .iter()
            .filter(|t| t.entry.extension_id.as_ref() == id)
            .map(|t| ThemeEntry { applied: t.entry.name.as_ref() == self.applied, ..t.entry.clone() })
            .collect()
    }

    pub(crate) fn applied_icons(&self) -> &str {
        &self.applied_icons
    }

    /// Whether the catalog lists a newer version of installed extension `id`.
    pub(crate) fn update_for(&self, id: &str) -> Option<&CatalogEntry> {
        let inst = self.installed(id)?;
        self.catalog.iter().find(|c| c.id == id).filter(|c| extension::is_newer(&c.version, &inst.manifest.version))
    }
}

/// The theme files in `themes/`, by name.
fn scan_user_themes() -> Vec<(PathBuf, Arc<ThemeFamily>)> {
    let Ok(dir) = std::fs::read_dir(tyrus_ui::paths::themes_dir()) else { return Vec::new() };
    let mut out: Vec<(PathBuf, Arc<ThemeFamily>)> = dir
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("json")))
        .filter_map(|p| match std::fs::read(&p).map_err(|e| e.to_string()).and_then(|b| crate::theme::parse_family(&b)) {
            Ok(f) => Some((p, Arc::new(f))),
            Err(e) => {
                log::warn!("theme {}: {e}", p.display());
                None
            }
        })
        .collect();
    out.sort_by_key(|a| a.1.name.to_lowercase());
    out
}

fn store(cx: &App) -> &ZedStore {
    cx.global::<ZedStore>()
}

fn update(cx: &mut App, f: impl FnOnce(&mut ZedStore)) {
    cx.update_global::<ZedStore, _>(|s, _| {
        f(s);
        s.generation += 1;
    });
}

/// Loads what is installed and the cached catalog, applies the theme and icon theme the settings name, and follows
/// the settings when they change on disk.
pub(crate) fn init(cx: &mut App) {
    let root = installed_dir();
    let installed = extension::scan(&root);
    let cache = registry::load_cache(&cache_file());
    cx.set_global(ZedStore::new(installed, cache));
    sync_from_settings(cx);
    cx.observe_global::<Settings>(sync_from_settings).detach();
}

/// Applies the settings' theme and icon theme if they differ from what is applied (the file was edited, or another
/// window changed them). A preview in progress is left alone.
fn sync_from_settings(cx: &mut App) {
    let (theme, icons) = {
        let s = Settings::get(cx);
        (s.zed_theme.trim().to_string(), s.zed_icon_theme.trim().to_string())
    };
    let st = store(cx);
    if st.previewing.is_none() && st.applied != theme {
        set_theme(&theme, cx);
    }
    if store(cx).applied_icons != icons {
        set_icon_theme(&icons, cx);
    }
}

/// Lays theme `name` over the look ("" goes back to rustyfiles' look) without saving it.
fn show_theme(name: &str, cx: &mut App) {
    let o = if name.is_empty() { None } else { store(cx).theme(name).map(|t| t.to_override()) };
    if o.is_none() && !name.is_empty() {
        log::warn!("zed theme {name:?} is not installed");
    }
    Theme::set_override(o, cx);
}

fn set_theme(name: &str, cx: &mut App) {
    update(cx, |s| s.applied = name.to_string());
    show_theme(name, cx);
}

fn set_icon_theme(name: &str, cx: &mut App) {
    let t = if name.is_empty() { None } else { store(cx).icon_theme_named(name) };
    if t.is_none() && !name.is_empty() {
        log::warn!("zed icon theme {name:?} is not installed");
    }
    update(cx, |s| {
        s.applied_icons = name.to_string();
        s.icon_theme = t;
    });
    cx.refresh_windows();
}

// ---- the public API (re-exported from lib.rs) ----

/// Every installed theme, Tyrus's own first, then by extension name.
pub fn installed_themes(cx: &App) -> Vec<ThemeEntry> {
    let s = store(cx);
    s.themes.iter().map(|t| ThemeEntry { applied: t.entry.name.as_ref() == s.applied, ..t.entry.clone() }).collect()
}

/// The applied theme's name ("" for rustyfiles' own look).
pub fn applied_theme(cx: &App) -> SharedString {
    store(cx).applied.clone().into()
}

/// Applies theme `name` and saves the choice (`zed_theme` in settings.toml). "" goes back to rustyfiles' look.
pub fn apply_theme(name: &str, cx: &mut App) {
    let name = name.trim().to_string();
    update(cx, |s| s.previewing = None);
    set_theme(&name, cx);
    Settings::update(cx, |s| s.zed_theme = name);
}

/// Shows theme `name` for now without saving it (a picker hovering over it); `None` goes back to the applied one.
pub fn preview_theme(name: Option<&str>, cx: &mut App) {
    match name {
        Some(n) => {
            if store(cx).previewing.as_deref() == Some(n) {
                return;
            }
            update(cx, |s| s.previewing = Some(n.to_string()));
            show_theme(n, cx);
        }
        None => {
            if store(cx).previewing.is_none() {
                return;
            }
            update(cx, |s| s.previewing = None);
            let applied = store(cx).applied.clone();
            show_theme(&applied, cx);
        }
    }
}

/// Every installed icon theme.
pub fn installed_icon_themes(cx: &App) -> Vec<IconThemeEntry> {
    let s = store(cx);
    s.installed
        .iter()
        .flat_map(|e| {
            e.icon_themes.iter().map(move |t| IconThemeEntry {
                name: t.name.clone().into(),
                family: t.family.clone().into(),
                dark: t.dark,
                extension_id: e.id().to_string().into(),
                applied: t.name == s.applied_icons,
            })
        })
        .collect()
}

/// Applies icon theme `name` and saves the choice; "" goes back to Tyrus's own icons.
pub fn apply_icon_theme(name: &str, cx: &mut App) {
    let name = name.trim().to_string();
    set_icon_theme(&name, cx);
    Settings::update(cx, |s| s.zed_icon_theme = name);
}

/// The applied icon theme.
pub fn active_icon_theme(cx: &App) -> Option<Arc<IconTheme>> {
    store(cx).icon_theme.clone()
}

/// Reads `themes/` again (a file was added or edited by hand).
pub fn reload_user_themes(cx: &mut App) {
    let user = scan_user_themes();
    update(cx, |s| {
        s.user = user;
        s.reindex();
    });
    let applied = store(cx).applied.clone();
    if store(cx).previewing.is_none() && !applied.is_empty() {
        show_theme(&applied, cx);
    }
}

/// A draft of theme `name` (any installed theme: editing one that isn't the user's makes a copy).
pub fn draft_of(name: &str, cx: &App) -> Option<crate::custom::Draft> {
    store(cx).theme(name).map(|t| crate::custom::Draft::from_theme(&t))
}

/// A name no other theme has: `name`, else `name 2`, `name 3`... `keep` is the theme being saved over.
pub fn free_name(name: &str, keep: Option<&str>, cx: &App) -> String {
    let s = store(cx);
    let base = if name.trim().is_empty() { tyrus_ui::t!("Untitled").to_string() } else { name.trim().to_string() };
    let taken = |n: &str| keep != Some(n) && s.themes.iter().any(|t| t.entry.name.as_ref() == n);
    if !taken(&base) {
        return base;
    }
    (2..).map(|i| format!("{base} {i}")).find(|n| !taken(n)).unwrap_or(base)
}

/// Shows a draft over the look without saving it; `None` goes back to the applied theme.
pub fn preview_draft(draft: Option<&crate::custom::Draft>, cx: &mut App) {
    match draft {
        Some(d) => {
            update(cx, |s| s.previewing = Some(DRAFT.to_string()));
            Theme::set_override(Some(d.to_theme().to_override()), cx);
        }
        None => preview_theme(None, cx),
    }
}

/// Saves a draft in `themes/` and applies it. `replacing` is the user theme it was opened from (its file goes, so a
/// rename leaves no copy behind). Returns the name it was saved under.
pub fn save_user_theme(draft: &crate::custom::Draft, replacing: Option<&str>, cx: &mut App) -> Result<String, String> {
    let replacing = replacing.filter(|r| store(cx).user.iter().any(|(_, f)| f.themes.iter().any(|t| t.name == *r)));
    let name = free_name(&draft.name, replacing, cx);
    let mut d = draft.clone();
    d.name = name.clone();
    let dir = tyrus_ui::paths::themes_dir();
    let old: Option<PathBuf> =
        replacing.and_then(|r| store(cx).user.iter().find(|(_, f)| f.themes.iter().any(|t| t.name == r)).map(|(p, _)| p.clone()));
    let stem = crate::custom::file_stem(&name);
    let mut path = dir.join(format!("{stem}.json"));
    let mut n = 2;
    while path.exists() && old.as_deref() != Some(path.as_path()) {
        path = dir.join(format!("{stem}-{n}.json"));
        n += 1;
    }
    tyrus_ui::paths::write_atomic(&path, d.to_json().as_bytes()).map_err(|e| e.to_string())?;
    if let Some(old) = old.filter(|o| *o != path) {
        let _ = std::fs::remove_file(old);
    }
    let user = scan_user_themes();
    update(cx, |s| {
        s.user = user;
        s.reindex();
    });
    apply_theme(&name, cx);
    Ok(name)
}

/// Deletes a theme made in Tyrus. If it was applied, rustyfiles' look comes back.
pub fn delete_user_theme(name: &str, cx: &mut App) {
    let Some(path) = store(cx).user.iter().find(|(_, f)| f.themes.iter().any(|t| t.name == name)).map(|(p, _)| p.clone()) else {
        return;
    };
    if let Err(e) = std::fs::remove_file(&path) {
        log::warn!("deleting {}: {e}", path.display());
        return;
    }
    let user = scan_user_themes();
    update(cx, |s| {
        s.user = user;
        s.reindex();
    });
    if store(cx).applied == name {
        apply_theme("", cx);
    }
}

/// Fetches the catalog if it was never fetched or is old, unless a fetch is running.
pub fn ensure_catalog(cx: &mut App) {
    let s = store(cx);
    let stale = s.fetched_at.is_none_or(|t| registry::now_secs().saturating_sub(t) > CATALOG_MAX_AGE_SECS);
    if s.status != CatalogStatus::Loading && (stale || s.catalog.is_empty()) {
        refresh_catalog(cx);
    }
}

/// Fetches the catalog from Zed's registry now.
pub fn refresh_catalog(cx: &mut App) {
    if store(cx).status == CatalogStatus::Loading {
        return;
    }
    update(cx, |s| s.status = CatalogStatus::Loading);
    let (tx, mut rx) = mpsc::unbounded::<Result<registry::Cache, String>>();
    std::thread::Builder::new()
        .name("zed-catalog".into())
        .spawn(move || {
            let r = registry::fetch_catalog().map(|entries| {
                let cache = registry::Cache { fetched_at: registry::now_secs(), entries };
                if let Err(e) = registry::save_cache(&cache_file(), &cache) {
                    log::warn!("saving the extension catalog: {e}");
                }
                prune_previews(&cache.entries);
                cache
            });
            let _ = tx.unbounded_send(r);
        })
        .ok();
    cx.spawn(async move |cx| {
        let r = rx.next().await.unwrap_or_else(|| Err("the fetch stopped".into()));
        cx.update(|cx| match r {
            Ok(cache) => update(cx, |s| {
                s.catalog = Arc::new(cache.entries);
                s.fetched_at = Some(cache.fetched_at);
                s.status = CatalogStatus::Ready;
            }),
            Err(e) => {
                log::warn!("fetching the extension catalog: {e}");
                update(cx, |s| s.status = CatalogStatus::Failed(e.into()));
            }
        });
    })
    .detach();
}

enum InstallMsg {
    Progress(f32),
    Done(Result<Box<Installed>, String>),
}

/// Downloads and installs (or updates) extension `id`.
pub fn install(id: &str, cx: &mut App) {
    if matches!(store(cx).ops.get(id), Some(Op::Installing(_) | Op::Removing)) {
        return;
    }
    let id = id.to_string();
    update(cx, |s| {
        s.ops.insert(id.clone(), Op::Installing(0.0));
    });
    let (tx, mut rx) = mpsc::unbounded::<InstallMsg>();
    let thread_id = id.clone();
    std::thread::Builder::new()
        .name("zed-install".into())
        .spawn(move || {
            let mut last = 0.0f32;
            let bytes = registry::download(&thread_id, |done, total| {
                // unknown size: creep towards half way
                let p = match total {
                    Some(t) if t > 0 => done as f32 / t as f32 * 0.9,
                    _ => 0.45 * (1.0 - (-(done as f32) / 2_000_000.0).exp()),
                };
                if p - last >= 0.01 {
                    last = p;
                    let _ = tx.unbounded_send(InstallMsg::Progress(p));
                }
            });
            let r = bytes.and_then(|b| {
                let _ = tx.unbounded_send(InstallMsg::Progress(0.95));
                extension::install_archive(&thread_id, &b, &installed_dir()).map(Box::new)
            });
            let _ = tx.unbounded_send(InstallMsg::Done(r));
        })
        .ok();
    cx.spawn(async move |cx| {
        while let Some(msg) = rx.next().await {
            let done = matches!(msg, InstallMsg::Done(_));
            cx.update(|cx| match msg {
                InstallMsg::Progress(p) => update(cx, |s| {
                    s.ops.insert(id.clone(), Op::Installing(p));
                }),
                InstallMsg::Done(Ok(inst)) => {
                    update(cx, |s| {
                        s.ops.remove(&id);
                        let inst = Arc::new(*inst);
                        match s.installed.iter_mut().find(|e| e.id() == id) {
                            Some(slot) => *slot = inst,
                            None => {
                                s.installed.push(inst);
                                s.installed.sort_by_key(|e| e.manifest.name.to_lowercase());
                            }
                        }
                        s.peeks.remove(&id);
                        s.reindex();
                    });
                    reapply_after_change(cx);
                    match cx.update_global::<ZedStore, _>(|s, _| s.after_install.remove(&id)) {
                        Some(AfterInstall::Theme(name)) => apply_theme(&name, cx),
                        Some(AfterInstall::Icons(name)) => apply_icon_theme(&name, cx),
                        None => {}
                    }
                }
                InstallMsg::Done(Err(e)) => {
                    log::warn!("installing {id}: {e}");
                    update(cx, |s| {
                        s.after_install.remove(&id);
                        s.ops.insert(id.clone(), Op::Failed(e.into()));
                    });
                }
            });
            if done {
                break;
            }
        }
    })
    .detach();
}

/// `extensions/previews`: extensions unpacked to show them before they are installed.
fn previews_dir() -> PathBuf {
    tyrus_ui::paths::extensions_dir().join("previews")
}

/// The themes of a previewed extension as picker entries.
fn peek_entries(inst: &Installed) -> Vec<ThemeEntry> {
    inst.themes
        .iter()
        .flat_map(|fam| {
            fam.themes.iter().map(move |t| ThemeEntry {
                name: t.name.clone().into(),
                family: fam.name.clone().into(),
                dark: t.dark,
                extension_id: inst.id().to_string().into(),
                builtin: false,
                swatch: t.swatch(),
                applied: false,
            })
        })
        .collect()
}

/// Reads extension `id` (at `version`) for a preview, once: from the previews folder if it was read before, else
/// downloaded and unpacked there. A few run at a time; the rest wait their turn.
pub(crate) fn want_peek(id: &str, version: &str, cx: &mut App) {
    let s = store(cx);
    if s.peeks.contains_key(id) || s.installed(id).is_some() || id == BUILTIN_ID {
        return;
    }
    let (id, version) = (id.to_string(), version.to_string());
    update(cx, |s| {
        s.peeks.insert(id.clone(), Peek::Waiting);
        s.peek_queue.push_back((id, version));
    });
    next_peeks(cx);
}

fn next_peeks(cx: &mut App) {
    while store(cx).peeking < PEEKS_AT_ONCE {
        let Some((id, version)) = cx.update_global::<ZedStore, _>(|s, _| s.peek_queue.pop_front()) else { break };
        cx.update_global::<ZedStore, _>(|s, _| s.peeking += 1);
        let (tx, mut rx) = mpsc::unbounded::<Result<Installed, String>>();
        let (tid, tver) = (id.clone(), version.clone());
        std::thread::Builder::new()
            .name("zed-peek".into())
            .spawn(move || {
                let _ = tx.unbounded_send(read_peek(&tid, &tver));
            })
            .ok();
        cx.spawn(async move |cx| {
            let r = rx.next().await.unwrap_or_else(|| Err("the reader stopped".into()));
            cx.update(|cx| {
                update(cx, |s| {
                    s.peeking = s.peeking.saturating_sub(1);
                    let peek = match r {
                        Ok(i) => {
                            let entries = peek_entries(&i);
                            Peek::Ready(Arc::new(i), Arc::new(entries))
                        }
                        Err(e) => {
                            log::debug!("preview of {id}: {e}");
                            Peek::Failed
                        }
                    };
                    s.peeks.insert(id.clone(), peek);
                });
                next_peeks(cx);
            });
        })
        .detach();
    }
}

/// The work of one preview, on its own thread.
fn read_peek(id: &str, version: &str) -> Result<Installed, String> {
    if !extension::valid_id(id) {
        return Err("not a valid id".into());
    }
    let safe_version: String = version.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+')).collect();
    let dir = previews_dir().join(format!("{id}@{safe_version}"));
    if !dir.is_dir() {
        let bytes = registry::download(id, |_, _| {})?;
        if bytes.len() > PEEK_MAX_BYTES {
            return Err("too large to preview".into());
        }
        let tmp = previews_dir().join(format!(".{id}@{safe_version}"));
        let _ = std::fs::remove_dir_all(&tmp);
        extension::extract_tar_gz(&bytes, &tmp)?;
        std::fs::rename(&tmp, &dir).map_err(|e| e.to_string())?;
    }
    let mut inst = extension::load(&dir)?;
    inst.manifest.id = id.to_string();
    Ok(inst)
}

/// Removes previews of extensions the catalog no longer lists at that version.
fn prune_previews(catalog: &[CatalogEntry]) {
    let Ok(dir) = std::fs::read_dir(previews_dir()) else { return };
    for e in dir.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        // (a name starting with "." is being unpacked right now)
        let keep = name.starts_with('.') || catalog.iter().any(|c| {
            let v: String = c.version.chars().filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '+')).collect();
            name == format!("{}@{v}", c.id)
        });
        if !keep {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// Installs extension `id` and then applies its theme `theme` (a click on a theme of a preview).
pub(crate) fn install_and_apply_theme(id: &str, theme: &str, cx: &mut App) {
    let (id, theme) = (id.to_string(), theme.to_string());
    update(cx, |s| {
        s.after_install.insert(id.clone(), AfterInstall::Theme(theme));
    });
    install(&id, cx);
}

/// Installs extension `id` and then applies its icon theme `name`.
pub(crate) fn install_and_apply_icons(id: &str, name: &str, cx: &mut App) {
    let (id, name) = (id.to_string(), name.to_string());
    update(cx, |s| {
        s.after_install.insert(id.clone(), AfterInstall::Icons(name));
    });
    install(&id, cx);
}

/// Applies the applied theme and icon theme again: an update may have changed their colours or files, and a removal
/// may have taken them away.
fn reapply_after_change(cx: &mut App) {
    let (theme, icons, previewing) = {
        let s = store(cx);
        (s.applied.clone(), s.applied_icons.clone(), s.previewing.clone())
    };
    show_theme(previewing.as_deref().unwrap_or(&theme), cx);
    set_icon_theme(&icons, cx);
}

/// Deletes extension `id`. Its theme or icon theme, if applied, goes back to the default.
pub fn remove(id: &str, cx: &mut App) {
    let Some(inst) = store(cx).installed(id).cloned() else { return };
    if matches!(store(cx).ops.get(id), Some(Op::Installing(_) | Op::Removing)) {
        return;
    }
    let id = id.to_string();
    // let go of what it provides first
    let applied = store(cx).applied.clone();
    if inst.themes.iter().flat_map(|f| f.themes.iter()).any(|t| t.name == applied) {
        apply_theme("", cx);
    }
    if inst.icon_themes.iter().any(|t| t.name == store(cx).applied_icons) {
        apply_icon_theme("", cx);
    }
    preview_theme(None, cx);
    update(cx, |s| {
        s.ops.insert(id.clone(), Op::Removing);
    });
    let (tx, mut rx) = mpsc::unbounded::<Result<(), String>>();
    let thread_id = id.clone();
    std::thread::spawn(move || {
        let _ = tx.unbounded_send(extension::remove(&thread_id, &installed_dir()));
    });
    cx.spawn(async move |cx| {
        let r = rx.next().await.unwrap_or(Ok(()));
        cx.update(|cx| {
            update(cx, |s| match r {
                Ok(()) => {
                    s.ops.remove(&id);
                    s.installed.retain(|e| e.id() != id);
                    s.reindex();
                }
                Err(e) => {
                    s.ops.insert(id.clone(), Op::Failed(e.into()));
                }
            });
        });
    })
    .detach();
}

/// The icon file for a path from the applied icon theme.
pub fn icon_path(path: &Path, is_dir: bool, expanded: bool, cx: &App) -> Option<PathBuf> {
    store(cx).icon_theme.as_ref()?.icon_for(path, is_dir, expanded)
}
