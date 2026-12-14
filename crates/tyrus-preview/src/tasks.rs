//! Lists with check boxes that a click checks: GPUI's text view only draws them. It also holds what every piece of
//! Markdown in the panel shares: where its links and pictures lead.

use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use gpui_kit::component::text::{MarkdownNode, MarkdownParseContext, MarkdownPlugin, TextView, markdown_ast as mdast};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tyrus_ui::Theme;
use tyrus_ui::icons::{IconName, icon};

use crate::face::{NOTE, TAG};
use crate::links::{self, Target};
use crate::vault::Vault;

type OnLink = Arc<dyn Fn(Target, &mut Window, &mut App) + Send + Sync>;
type OnToggle = Arc<dyn Fn(usize, &mut Window, &mut App) + Send + Sync>;

/// How the links and pictures of `file` are followed.
#[derive(Clone)]
pub struct Follow {
    pub file: Arc<Path>,
    /// Lets go of the pictures with the file. GPUI's own store keeps them for as long as Tyrus runs.
    pub pictures: Entity<RetainAllImageCache>,
    pub on_link: OnLink,
    /// Where the notes are that links of our own name.
    pub vault: Arc<Mutex<Vault>>,
}

impl Follow {
    pub fn dress(&self, view: TextView) -> TextView {
        let (file, on_link) = (self.file.clone(), self.on_link.clone());
        let (from, pictures, vault) = (self.file.clone(), self.pictures.clone(), self.vault.clone());
        view.on_link_click(move |link, _, window, cx| {
            let own = link.strip_prefix(NOTE).map(|n| Target::Note(n.into())).or_else(|| link.strip_prefix(TAG).map(|t| Target::Tag(t.into())));
            if let Some(target) = own.or_else(|| links::resolve(link, &file)) {
                on_link(target, window, cx);
            }
        })
        .image_source(move |uri| {
            let note = uri.strip_prefix(NOTE).and_then(|n| vault.lock().unwrap_or_else(PoisonError::into_inner).find(n, &from));
            let resource: Resource = match note.map(Target::File).or_else(|| links::resolve(uri.as_ref(), &from)) {
                Some(Target::File(path)) => Resource::Path(Arc::from(path)),
                Some(Target::Web(_)) => Resource::Uri(uri.clone()),
                // nothing to show: no file has an empty name
                _ => Resource::Path(Arc::from(Path::new(""))),
            };
            let pictures = pictures.clone();
            ImageSource::Custom(Arc::new(move |window, cx| pictures.update(cx, |p, cx| p.load(&resource, window, cx))))
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mark {
    /// Checked or not, and where the character between the brackets is in the text.
    Task(bool, usize),
    Bullet,
    Number(u32),
}

#[derive(Clone, Debug, PartialEq)]
struct Item {
    depth: usize,
    mark: Mark,
    text: SharedString,
}

/// Draws lists that hold a task; the others stay with the text view.
pub struct Tasks {
    pub follow: Follow,
    /// Called with the place of the character between the brackets.
    pub on_toggle: OnToggle,
}

impl MarkdownPlugin for Tasks {
    fn is_block(&self) -> bool {
        true
    }

    fn name(&self) -> &str {
        "tyrus-tasks"
    }

    fn parse(&self, node: &mdast::Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let items = items(node, cx.source(), cx.offset())?;
        let text = items.iter().map(|i| i.text.as_ref()).collect::<Vec<_>>().join("\n");
        Some(MarkdownNode::new(self.name(), items).text(text).markdown(cx.node_source(node).unwrap_or_default()))
    }

    fn render(&self, node: &MarkdownNode, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = *Theme::get(cx).palette();
        let items: &[Item] = node.data::<Vec<Item>>().map(Vec::as_slice).unwrap_or_default();
        div().flex().flex_col().gap(px(4.)).children(items.iter().enumerate().map(|(i, item)| {
            let id = SharedString::from(format!("task-{i}-{}", item.depth));
            let mark = match item.mark {
                Mark::Task(done, at) => {
                    let toggle = self.on_toggle.clone();
                    div()
                        .id(id.clone())
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(16.))
                        .mt(px(3.))
                        .rounded(px(4.))
                        .border_1()
                        .border_color(if done { p.accent } else { p.text_tertiary })
                        .when(done, |d| d.bg(p.accent).child(icon(IconName::Check, px(12.), p.accent_text)))
                        .cursor_pointer()
                        .hover(|s| s.border_color(p.accent))
                        .on_click(move |_, window, cx| toggle(at, window, cx))
                        .into_any_element()
                }
                Mark::Bullet => div().flex_none().w(px(16.)).text_center().text_color(p.text_tertiary).child("•").into_any_element(),
                Mark::Number(n) => div().flex_none().min_w(px(16.)).text_color(p.text_tertiary).child(format!("{n}.")).into_any_element(),
            };
            let done = matches!(item.mark, Mark::Task(true, _));
            let text = TextView::markdown(SharedString::from(format!("{id}-text")), item.text.clone());
            div()
                .flex()
                .items_start()
                .gap(px(8.))
                .pl(px(24. * item.depth as f32))
                .child(mark)
                .child(div().flex_1().min_w_0().when(done, |d| d.text_color(p.text_tertiary).line_through()).child(self.follow.dress(text)))
        }))
    }
}

/// The items of a list with a task somewhere in it. `None` too when the order could not be kept (text after a list
/// inside an item).
fn items(node: &mdast::Node, source: &str, offset: usize) -> Option<Vec<Item>> {
    let mdast::Node::List(list) = node else { return None };
    let mut out = Vec::new();
    collect(list, source, offset, 0, &mut out)?;
    out.iter().any(|i| matches!(i.mark, Mark::Task(..))).then_some(out)
}

fn collect(list: &mdast::List, source: &str, offset: usize, depth: usize, out: &mut Vec<Item>) -> Option<()> {
    for (n, child) in list.children.iter().enumerate() {
        let mdast::Node::ListItem(item) = child else { continue };
        let mut parts = Vec::new();
        let mut inner = Vec::new();
        for node in &item.children {
            match node {
                mdast::Node::List(l) => inner.push(l),
                _ if !inner.is_empty() => return None,
                node => {
                    let at = node.position()?;
                    parts.push(outdent(source.get(at.start.offset..at.end.offset)?, at.start.column - 1));
                }
            }
        }
        let mark = match item.checked {
            Some(done) => {
                let start = item.position.as_ref()?.start.offset;
                let at = start + source.get(start..)?.find('[')? + 1;
                // depending on the parser the brackets are in the text or before it
                if let Some(first) = parts.first_mut()
                    && first.starts_with('[')
                    && let Some(end) = first.find(']').filter(|e| *e <= 2)
                {
                    *first = first[end + 1..].trim_start().to_string();
                }
                Mark::Task(done, offset + at)
            }
            None if list.ordered => Mark::Number(list.start.unwrap_or(1) + n as u32),
            None => Mark::Bullet,
        };
        out.push(Item { depth, mark, text: parts.join("\n\n").into() });
        for l in inner {
            collect(l, source, offset, depth + 1, out)?;
        }
    }
    Some(())
}

/// Takes the indentation of the item off the lines after the first.
fn outdent(text: &str, by: usize) -> String {
    let mut lines = text.split('\n');
    let mut out = lines.next().unwrap_or_default().to_string();
    for line in lines {
        let spaces = line.bytes().take(by).take_while(|b| *b == b' ').count();
        out.push('\n');
        out.push_str(&line[spaces..]);
    }
    out
}

/// The text with the box at `at` (from `on_toggle`) checked or unchecked: the character to put there. `None` when there
/// is no box (the text changed since it was drawn).
pub fn toggled(text: &str, at: usize) -> Option<&'static str> {
    match text.get(at.checked_sub(1)?..at + 2)? {
        "[ ]" => Some("x"),
        "[x]" | "[X]" => Some(" "),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{Item, Mark, items, mdast, toggled};

    fn of(text: &str) -> Option<Vec<Item>> {
        let mdast::Node::Root(root) = markdown::to_mdast(text, &markdown::ParseOptions::gfm()).unwrap() else { panic!() };
        root.children.iter().find_map(|n| items(n, text, 0))
    }

    #[test]
    fn tasks_know_their_place() {
        let text = "Plan:\n\n- [ ] one **b**\n- [x] two\n  more\n    * [X] üç\n- plain\n";
        let items = of(text).unwrap();
        let marks: Vec<_> = items
            .iter()
            .map(|i| match i.mark {
                Mark::Task(done, at) => (i.depth, i.text.as_ref(), Some((done, &text[at - 1..at + 2]))),
                _ => (i.depth, i.text.as_ref(), None),
            })
            .collect();
        assert_eq!(
            marks,
            [(0, "one **b**", Some((false, "[ ]"))), (0, "two\nmore", Some((true, "[x]"))), (1, "üç", Some((true, "[X]"))), (0, "plain", None)]
        );
    }

    #[test]
    fn other_lists_are_left_alone() {
        assert!(of("- a\n- b\n").is_none());
        assert!(of("1. a\n   - b\n").is_none());
        assert_eq!(of("3. a\n4. [ ] b\n").unwrap()[0].mark, Mark::Number(3));
        // nothing is put in another order
        assert!(of("- [ ] a\n  - b\n\n  after\n").is_none());
    }

    #[test]
    fn a_box_toggles() {
        let text = "- [ ] ş\n- [x] b\n- [X] c";
        assert_eq!(toggled(text, 3), Some("x"));
        assert_eq!(toggled(text, text.find("x").unwrap()), Some(" "));
        assert_eq!(toggled(text, text.find("X").unwrap()), Some(" "));
        // the text is another one by now
        for at in [0, 1, 4, 7, 8, 500] {
            assert_eq!(toggled(text, at), None, "{at}");
        }
    }
}
