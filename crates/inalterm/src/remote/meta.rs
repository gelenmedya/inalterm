//! What a window tells the session host about each of its terminals (title, tab name, shell, where it sits, the program's
//! status mark), so a process that serves devices can list terminals of windows in other processes. Sent when something
//! changes, never otherwise. Also the other way round: which device views a terminal, for the "on <device>" mark.

use std::{
    collections::HashMap,
    sync::atomic::{AtomicU64, Ordering},
};

use gpui_kit::{App, Entity, EntityId};
use inal_term::{TerminalView, host::SessionMeta};

use super::service::RemoteState;

/// A terminal of the window with the numbers of its pane and tab.
pub struct Placed {
    pub term: Entity<TerminalView>,
    pub pane: u64,
    pub tab: u64,
}

/// One window's side of it.
pub struct MetaSync {
    window: u64,
    sent: HashMap<EntityId, SessionMeta>,
}

/// Ids are unique across the app's processes (the process id in the high bits) and stable for a window's lifetime.
fn next_window_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    (u64::from(std::process::id()) << 24) | (NEXT.fetch_add(1, Ordering::Relaxed) & 0xff_ffff)
}

impl Default for MetaSync {
    fn default() -> Self {
        MetaSync { window: next_window_id(), sent: HashMap::new() }
    }
}

impl MetaSync {
    /// Sends the description of every terminal of the window that is not the one the host last heard, and shows (or
    /// clears) the viewing device's name on each. A terminal whose shell runs in this process (no host) has nothing to send.
    pub fn sync(&mut self, terms: &[Placed], cx: &mut App) {
        self.sent.retain(|id, _| terms.iter().any(|t| t.term.entity_id() == *id));
        for placed in terms {
            let Some(session) = placed.term.read(cx).session_id() else { continue };
            let viewer = cx.try_global::<RemoteState>().and_then(|s| s.viewer_of(&session)).map(str::to_string);
            let meta = {
                let t = placed.term.read(cx);
                SessionMeta {
                    title: t.title().to_string(),
                    tab_name: t.name().map(|n| n.to_string()),
                    shell: t.shell().map(|s| s.id.clone()).unwrap_or_default(),
                    window: self.window,
                    tab: placed.tab,
                    pane: placed.pane,
                    status: t.status_name().to_string(),
                    viewer: viewer.clone(),
                }
            };
            if self.sent.get(&placed.term.entity_id()) != Some(&meta) {
                placed.term.read(cx).send_meta(meta.clone());
                self.sent.insert(placed.term.entity_id(), meta);
            }
            placed.term.update(cx, |t, cx| t.set_foreign_device(viewer, cx));
        }
    }
}
