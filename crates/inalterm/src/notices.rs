//! The notifications nobody has looked at yet, of every window: what the status bar's bell counts and lists. They are
//! kept in memory only, and one goes when its tab is looked at, like the dot on the tab.

use gpui_kit::{App, BorrowAppContext as _, EntityId, Global, SharedString, WeakEntity};
use inal_term::TerminalView;
use inal_ui::icons::IconName;

const MOST: usize = 50;

#[derive(Clone)]
pub struct Notice {
    pub term: WeakEntity<TerminalView>,
    pub text: SharedString,
    pub icon: IconName,
    /// When it came, in seconds since 1970.
    pub at: u64,
}

/// Oldest first.
#[derive(Default)]
pub struct Notices(Vec<Notice>);

impl Global for Notices {}

impl Notices {
    fn push(&mut self, notice: Notice) {
        self.0.push(notice);
        if self.0.len() > MOST {
            self.0.remove(0);
        }
    }
}

pub fn add(notice: Notice, cx: &mut App) {
    cx.update_global::<Notices, _>(|n, _| n.push(notice));
}

/// `term` was looked at.
pub fn seen(term: EntityId, cx: &mut App) {
    if cx.global::<Notices>().0.iter().any(|n| n.term.entity_id() == term) {
        cx.update_global::<Notices, _>(|n, _| n.0.retain(|n| n.term.entity_id() != term));
    }
}

pub fn clear(cx: &mut App) {
    cx.update_global::<Notices, _>(|n, _| n.0.clear());
}

/// Newest first, without those of closed tabs.
pub fn list(cx: &App) -> impl Iterator<Item = &Notice> {
    cx.global::<Notices>().0.iter().rev().filter(|n| n.term.upgrade().is_some())
}

#[cfg(test)]
mod tests {
    use super::{MOST, Notice, Notices};

    #[test]
    fn the_oldest_goes_when_there_are_too_many() {
        let mut n = Notices::default();
        for at in 0..MOST as u64 + 2 {
            n.push(Notice { term: gpui_kit::WeakEntity::new_invalid(), text: "".into(), icon: inal_ui::icons::IconName::Bell, at });
        }
        assert_eq!((n.0.len(), n.0[0].at), (MOST, 2));
    }
}
