//! The tree as data: the folders read so far, which ones are open, and the flat list of rows the view draws. No GPUI
//! window is needed here, so all of it is unit-tested.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::SharedString;

/// One file or folder as read from disk.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub path: PathBuf,
    pub name: SharedString,
    pub is_dir: bool,
    /// A dot file, or hidden / system on Windows.
    pub hidden: bool,
    pub symlink: bool,
}

impl Entry {
    pub fn new(path: PathBuf, is_dir: bool) -> Self {
        let name: SharedString = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default().into();
        let hidden = name.starts_with('.');
        Self { path, name, is_dir, hidden, symlink: false }
    }
}

/// What a row stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    Entry,
    /// The name field of a file or folder being created, at the top of its folder.
    NewEntry { is_dir: bool },
}

#[derive(Clone, Debug)]
pub struct Row {
    pub entry: Arc<Entry>,
    /// 0 for the root's children.
    pub depth: usize,
    pub expanded: bool,
    /// Open but its children have not been read yet.
    pub loading: bool,
    pub kind: RowKind,
}

/// Folders first, then names in natural order ("file2" before "file10"), case-insensitive.
pub fn compare_entries(a: &Entry, b: &Entry) -> Ordering {
    b.is_dir.cmp(&a.is_dir).then_with(|| natural_cmp(&a.name, &b.name))
}

/// Natural, case-insensitive order: runs of digits compare by value. Ties fall back to the plain text so the order
/// is total.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let n = take_number(&mut x);
                let m = take_number(&mut y);
                // compare by value: strip leading zeros, then length, then digits
                let (nt, mt) = (n.trim_start_matches('0'), m.trim_start_matches('0'));
                let o = nt.len().cmp(&mt.len()).then_with(|| nt.cmp(mt));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(c), Some(d)) => {
                let o = c.to_lowercase().cmp(d.to_lowercase());
                if o != Ordering::Equal {
                    return o;
                }
                x.next();
                y.next();
            }
        }
    }
}

fn take_number(it: &mut std::iter::Peekable<std::str::Chars>) -> String {
    let mut s = String::new();
    while let Some(c) = it.peek().copied().filter(char::is_ascii_digit) {
        s.push(c);
        it.next();
    }
    s
}

/// The tree's state. Paths are the keys, so a folder stays open across reloads and root changes.
pub struct TreeModel {
    root: PathBuf,
    children: HashMap<PathBuf, Vec<Arc<Entry>>>,
    expanded: HashSet<PathBuf>,
    loading: HashSet<PathBuf>,
    show_hidden: bool,
    pending_new: Option<(PathBuf, bool)>,
    rows: Vec<Row>,
    visible_dirs: Vec<PathBuf>,
    needs_load: Vec<PathBuf>,
}

impl TreeModel {
    pub fn new(root: PathBuf) -> Self {
        let mut m = Self {
            root,
            children: HashMap::new(),
            expanded: HashSet::new(),
            loading: HashSet::new(),
            show_hidden: true,
            pending_new: None,
            rows: Vec::new(),
            visible_dirs: Vec::new(),
            needs_load: Vec::new(),
        };
        m.rebuild();
        m
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Shows another folder. What was read is dropped (it may be stale); which folders are open is kept.
    pub fn set_root(&mut self, root: PathBuf) {
        self.root = root;
        self.children.clear();
        self.loading.clear();
        self.pending_new = None;
        self.rebuild();
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn row(&self, ix: usize) -> Option<&Row> {
        self.rows.get(ix)
    }

    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub fn show_hidden(&self) -> bool {
        self.show_hidden
    }

    pub fn set_show_hidden(&mut self, show: bool) {
        if show != self.show_hidden {
            self.show_hidden = show;
            self.rebuild();
        }
    }

    /// Whether this folder's children have been read.
    pub fn is_loaded(&self, dir: &Path) -> bool {
        self.children.contains_key(dir)
    }

    pub fn children(&self, dir: &Path) -> Option<&[Arc<Entry>]> {
        self.children.get(dir).map(Vec::as_slice)
    }

    /// The root, then every open folder whose parents are all open (the folders worth watching).
    pub fn visible_dirs(&self) -> &[PathBuf] {
        &self.visible_dirs
    }

    /// Folders that are shown open but were never read, and are not being read. Taking them marks them loading.
    pub fn take_needs_load(&mut self) -> Vec<PathBuf> {
        let v = std::mem::take(&mut self.needs_load);
        self.loading.extend(v.iter().cloned());
        v
    }

    /// Stores what was read from `dir`, sorted. A folder that is gone from the list loses its cached children (and
    /// theirs). Returns the paths that are new compared with the previous read (empty on the first read).
    pub fn set_children(&mut self, dir: &Path, mut entries: Vec<Entry>) -> Vec<PathBuf> {
        self.loading.remove(dir);
        if dir != self.root && !dir.starts_with(&self.root) {
            return Vec::new();
        }
        entries.sort_by(compare_entries);
        let entries: Vec<Arc<Entry>> = entries.into_iter().map(Arc::new).collect();
        let mut added = Vec::new();
        if let Some(old) = self.children.get(dir) {
            let old_paths: HashSet<&PathBuf> = old.iter().map(|e| &e.path).collect();
            let new_paths: HashSet<&PathBuf> = entries.iter().map(|e| &e.path).collect();
            added = entries.iter().filter(|e| !old_paths.contains(&e.path)).map(|e| e.path.clone()).collect();
            let gone: Vec<PathBuf> =
                old.iter().filter(|e| e.is_dir && !new_paths.contains(&e.path)).map(|e| e.path.clone()).collect();
            for g in gone {
                self.forget(&g);
            }
        }
        self.children.insert(dir.to_path_buf(), entries);
        self.rebuild();
        added
    }

    /// A folder could not be read: it shows empty.
    pub fn set_failed(&mut self, dir: &Path) {
        self.loading.remove(dir);
        self.children.entry(dir.to_path_buf()).or_default();
        self.rebuild();
    }

    fn forget(&mut self, dir: &Path) {
        self.children.retain(|p, _| !p.starts_with(dir));
        self.expanded.retain(|p| !p.starts_with(dir));
        self.loading.retain(|p| !p.starts_with(dir));
    }

    pub fn is_expanded(&self, dir: &Path) -> bool {
        dir == self.root || self.expanded.contains(dir)
    }

    /// Opens a folder. Returns true when it was closed.
    pub fn expand(&mut self, dir: &Path) -> bool {
        let changed = self.expanded.insert(dir.to_path_buf());
        if changed {
            self.rebuild();
        }
        changed
    }

    /// Closes a folder (its open subfolders stay open for when it is opened again). Returns true when it was open.
    pub fn collapse(&mut self, dir: &Path) -> bool {
        let changed = self.expanded.remove(dir);
        if changed {
            if self.pending_new.as_ref().is_some_and(|(d, _)| d.starts_with(dir)) {
                self.pending_new = None;
            }
            self.rebuild();
        }
        changed
    }

    /// Closes every folder.
    pub fn collapse_all(&mut self) {
        self.expanded.clear();
        self.pending_new = None;
        self.rebuild();
    }

    /// Opens every folder between the root and `path` (not `path` itself). Returns false when `path` is not under
    /// the root.
    pub fn expand_to(&mut self, path: &Path) -> bool {
        let Ok(rel) = path.strip_prefix(&self.root) else { return false };
        let mut dir = self.root.clone();
        let mut comps: Vec<_> = rel.components().collect();
        comps.pop();
        for c in comps {
            dir.push(c);
            self.expanded.insert(dir.clone());
        }
        self.rebuild();
        true
    }

    /// Adds (or removes, with None) the name field for a new file or folder in `dir`. The folder is opened.
    pub fn set_pending_new(&mut self, pending: Option<(PathBuf, bool)>) {
        if let Some((dir, _)) = &pending
            && dir != &self.root {
                self.expanded.insert(dir.clone());
            }
        self.pending_new = pending;
        self.rebuild();
    }

    pub fn pending_new(&self) -> Option<&(PathBuf, bool)> {
        self.pending_new.as_ref()
    }

    pub fn index_of(&self, path: &Path) -> Option<usize> {
        self.rows.iter().position(|r| r.kind == RowKind::Entry && r.entry.path == path)
    }

    /// The row of the folder that holds row `ix`.
    pub fn parent_index(&self, ix: usize) -> Option<usize> {
        let depth = self.rows.get(ix)?.depth;
        if depth == 0 {
            return None;
        }
        (0..ix).rev().find(|&i| self.rows[i].depth + 1 == depth)
    }

    /// Rebuilds the flat row list from the open folders.
    pub fn rebuild(&mut self) {
        let mut rows = Vec::with_capacity(self.rows.len().max(64));
        let mut visible = vec![self.root.clone()];
        let mut needs = Vec::new();
        let root = self.root.clone();
        self.push_dir(&root, 0, &mut rows, &mut visible, &mut needs);
        self.rows = rows;
        self.visible_dirs = visible;
        self.needs_load = needs;
    }

    fn push_dir(&self, dir: &Path, depth: usize, rows: &mut Vec<Row>, visible: &mut Vec<PathBuf>, needs: &mut Vec<PathBuf>) {
        // the name field shows even before the folder is read, so it keeps its focus
        if let Some((pd, is_dir)) = &self.pending_new
            && pd == dir {
                rows.push(Row {
                    entry: Arc::new(Entry { path: dir.join(""), name: SharedString::default(), is_dir: *is_dir, hidden: false, symlink: false }),
                    depth,
                    expanded: false,
                    loading: false,
                    kind: RowKind::NewEntry { is_dir: *is_dir },
                });
            }
        let Some(children) = self.children.get(dir) else {
            if !self.loading.contains(dir) {
                needs.push(dir.to_path_buf());
            }
            return;
        };
        for e in children {
            if e.hidden && !self.show_hidden {
                continue;
            }
            let expanded = e.is_dir && self.expanded.contains(&e.path);
            let loading = expanded && !self.children.contains_key(&e.path);
            rows.push(Row { entry: e.clone(), depth, expanded, loading, kind: RowKind::Entry });
            if expanded {
                visible.push(e.path.clone());
                self.push_dir(&e.path, depth + 1, rows, visible, needs);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Entry, RowKind, TreeModel, compare_entries, natural_cmp};
    use std::cmp::Ordering;
    use std::path::{Path, PathBuf};

    fn e(path: &str, dir: bool) -> Entry {
        Entry::new(PathBuf::from(path), dir)
    }

    fn names(m: &TreeModel) -> Vec<String> {
        m.rows().iter().map(|r| format!("{}{}", "  ".repeat(r.depth), r.entry.name)).collect()
    }

    #[test]
    fn natural_order() {
        assert_eq!(natural_cmp("file2", "file10"), Ordering::Less);
        assert_eq!(natural_cmp("File10", "file9"), Ordering::Greater);
        assert_eq!(natural_cmp("a", "B"), Ordering::Less);
        assert_eq!(natural_cmp("x01", "x1"), Ordering::Less); // equal value, then plain text
        assert_eq!(natural_cmp("abc", "abcd"), Ordering::Less);
        assert_eq!(natural_cmp("v1.2.10", "v1.2.9"), Ordering::Greater);
        assert_eq!(natural_cmp("ç", "ç"), Ordering::Equal);
    }

    #[test]
    fn folders_first() {
        let mut v = [e("r/b.txt", false), e("r/z", true), e("r/A.txt", false), e("r/a", true), e("r/f10", false), e("r/f9", false)];
        v.sort_by(compare_entries);
        let n: Vec<&str> = v.iter().map(|e| e.name.as_ref()).collect();
        assert_eq!(n, ["a", "z", "A.txt", "b.txt", "f9", "f10"]);
    }

    #[test]
    fn dot_files_are_hidden() {
        assert!(e("r/.git", true).hidden);
        assert!(!e("r/src", true).hidden);
    }

    #[test]
    fn expand_collapse() {
        let mut m = TreeModel::new(PathBuf::from("r"));
        assert_eq!(m.take_needs_load(), vec![PathBuf::from("r")]);
        assert!(m.take_needs_load().is_empty(), "loading folders are not asked for twice");
        m.set_children(Path::new("r"), vec![e("r/src", true), e("r/README.md", false), e("r/.git", true)]);
        assert_eq!(names(&m), [".git", "src", "README.md"]);

        assert!(m.expand(Path::new("r/src")));
        assert!(!m.expand(Path::new("r/src")));
        assert!(m.rows()[1].loading);
        assert_eq!(m.take_needs_load(), vec![PathBuf::from("r/src")]);
        m.set_children(Path::new("r/src"), vec![e("r/src/main.rs", false), e("r/src/ui", true)]);
        assert_eq!(names(&m), [".git", "src", "  ui", "  main.rs", "README.md"]);
        assert_eq!(m.visible_dirs(), [PathBuf::from("r"), PathBuf::from("r/src")]);
        assert_eq!(m.parent_index(3), Some(1));
        assert_eq!(m.parent_index(1), None);

        m.expand(Path::new("r/src/ui"));
        m.set_children(Path::new("r/src/ui"), vec![e("r/src/ui/a.rs", false)]);
        assert_eq!(m.rows().len(), 6);

        // collapsing keeps the inner folder open for later
        assert!(m.collapse(Path::new("r/src")));
        assert_eq!(names(&m), [".git", "src", "README.md"]);
        m.expand(Path::new("r/src"));
        assert_eq!(names(&m), [".git", "src", "  ui", "    a.rs", "  main.rs", "README.md"]);

        m.collapse_all();
        assert_eq!(names(&m), [".git", "src", "README.md"]);

        m.set_show_hidden(false);
        assert_eq!(names(&m), ["src", "README.md"]);
    }

    #[test]
    fn reload_reports_new_and_forgets_gone() {
        let mut m = TreeModel::new(PathBuf::from("r"));
        m.set_children(Path::new("r"), vec![e("r/a", true), e("r/b.txt", false)]);
        m.expand(Path::new("r/a"));
        m.set_children(Path::new("r/a"), vec![e("r/a/x", false)]);
        let added = m.set_children(Path::new("r"), vec![e("r/b.txt", false), e("r/c.txt", false)]);
        assert_eq!(added, vec![PathBuf::from("r/c.txt")]);
        assert!(!m.is_loaded(Path::new("r/a")));
        assert!(!m.is_expanded(Path::new("r/a")));
        assert_eq!(names(&m), ["b.txt", "c.txt"]);
    }

    #[test]
    fn expand_to_and_reveal() {
        let mut m = TreeModel::new(PathBuf::from("r"));
        m.take_needs_load();
        assert!(m.expand_to(Path::new("r/a/b/c.txt")));
        assert!(!m.expand_to(Path::new("elsewhere/x")));
        m.set_children(Path::new("r"), vec![e("r/a", true)]);
        assert_eq!(m.take_needs_load(), vec![PathBuf::from("r/a")]);
        m.set_children(Path::new("r/a"), vec![e("r/a/b", true)]);
        assert_eq!(m.take_needs_load(), vec![PathBuf::from("r/a/b")]);
        m.set_children(Path::new("r/a/b"), vec![e("r/a/b/c.txt", false)]);
        assert_eq!(m.index_of(Path::new("r/a/b/c.txt")), Some(2));
    }

    #[test]
    fn pending_new_row() {
        let mut m = TreeModel::new(PathBuf::from("r"));
        m.set_children(Path::new("r"), vec![e("r/a", true), e("r/z.txt", false)]);
        m.set_children(Path::new("r/a"), vec![e("r/a/in.txt", false)]);
        m.set_pending_new(Some((PathBuf::from("r/a"), false)));
        assert!(m.is_expanded(Path::new("r/a")));
        assert_eq!(m.rows()[1].kind, RowKind::NewEntry { is_dir: false });
        assert_eq!(m.rows()[1].depth, 1);
        assert_eq!(m.index_of(Path::new("r/a/in.txt")), Some(2));
        m.collapse(Path::new("r/a"));
        assert!(m.pending_new().is_none());
    }

    #[test]
    fn results_for_an_old_root_are_ignored() {
        let mut m = TreeModel::new(PathBuf::from("r"));
        m.set_root(PathBuf::from("q"));
        m.set_children(Path::new("r"), vec![e("r/a", true)]);
        assert!(m.is_empty());
        assert!(!m.is_loaded(Path::new("r")));
    }
}
