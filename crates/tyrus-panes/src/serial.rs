//! The saved form of a pane layout. Item ids are opaque strings: the app writes what it needs to make the item again
//! (`PaneItem::persist_id`) and maps them back when it restores.

use serde::{Deserialize, Serialize};

use crate::tree::{Axis, Child, Node, PaneId, Split, Tree};

/// A whole layout: the split tree and which pane was active (its index in reading order).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SerializedLayout {
    #[serde(default)]
    pub active: usize,
    pub root: SerializedNode,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum SerializedNode {
    Pane {
        #[serde(default)]
        active: usize,
        items: Vec<String>,
    },
    Split {
        axis: Axis,
        weights: Vec<f32>,
        children: Vec<SerializedNode>,
    },
}

impl SerializedNode {
    /// The number of panes.
    pub fn pane_count(&self) -> usize {
        match self {
            SerializedNode::Pane { .. } => 1,
            SerializedNode::Split { children, .. } => children.iter().map(|c| c.pane_count()).sum(),
        }
    }
}

/// The saved form of `tree`; `pane` describes each live pane.
pub(crate) fn save(tree: &Tree, pane: &mut dyn FnMut(PaneId) -> SerializedNode) -> SerializedNode {
    fn go(node: &Node, pane: &mut dyn FnMut(PaneId) -> SerializedNode) -> SerializedNode {
        match node {
            Node::Leaf(id) => pane(*id),
            Node::Split(s) => {
                let live: Vec<&Child> = s.children.iter().filter(|c| !c.closing).collect();
                if live.len() == 1 {
                    return go(&live[0].node, pane);
                }
                SerializedNode::Split {
                    axis: s.axis,
                    weights: live.iter().map(|c| c.weight).collect(),
                    children: live.iter().map(|c| go(&c.node, pane)).collect(),
                }
            }
        }
    }
    go(&tree.root, pane)
}

/// Builds a tree from a saved one. `pane` makes a pane from a saved pane node, or says no (its items could not be
/// made); missing panes leave no hole: their splits shrink and collapse. `None` when no pane was made.
pub(crate) fn load(node: &SerializedNode, pane: &mut dyn FnMut(&SerializedNode) -> Option<PaneId>) -> Option<Tree> {
    fn go(node: &SerializedNode, pane: &mut dyn FnMut(&SerializedNode) -> Option<PaneId>) -> Option<Node> {
        match node {
            SerializedNode::Pane { .. } => pane(node).map(Node::Leaf),
            SerializedNode::Split { axis, weights, children } => {
                let mut kids: Vec<(Node, f32)> = Vec::new();
                for (i, c) in children.iter().enumerate() {
                    let w = weights.get(i).copied().filter(|w| w.is_finite() && *w > 0.0).unwrap_or(1.0);
                    if let Some(n) = go(c, pane) {
                        kids.push((n, w));
                    }
                }
                match kids.len() {
                    0 => None,
                    1 => kids.pop().map(|k| k.0),
                    _ => {
                        let sum: f32 = kids.iter().map(|k| k.1).sum();
                        let children = kids
                            .into_iter()
                            .map(|(n, w)| Child {
                                node: n,
                                weight: w / sum,
                                anim: tyrus_ui::motion::Motion::at(crate::tree::SPLIT_SPRING, w / sum),
                                closing: false,
                            })
                            .collect();
                        Some(Node::Split(Split { axis: *axis, children }))
                    }
                }
            }
        }
    }
    go(node, pane).map(|root| Tree { root })
}

#[cfg(test)]
mod tests {
    use super::{SerializedLayout, SerializedNode, load, save};
    use crate::SplitDirection;
    use crate::tree::{Axis, PaneId, Rect, Tree};

    fn pane(items: &[&str]) -> SerializedNode {
        SerializedNode::Pane { active: 0, items: items.iter().map(|s| s.to_string()).collect() }
    }

    #[test]
    fn round_trip_through_toml() {
        let layout = SerializedLayout {
            active: 1,
            root: SerializedNode::Split {
                axis: Axis::Horizontal,
                weights: vec![0.3, 0.7],
                children: vec![
                    pane(&["a"]),
                    SerializedNode::Split {
                        axis: Axis::Vertical,
                        weights: vec![0.5, 0.5],
                        children: vec![pane(&["b", "c"]), pane(&["d"])],
                    },
                ],
            },
        };
        let text = toml::to_string(&layout).unwrap();
        let back: SerializedLayout = toml::from_str(&text).unwrap();
        assert_eq!(back, layout);
        assert_eq!(back.root.pane_count(), 3);
    }

    #[test]
    fn save_and_load_keep_the_shape() {
        let mut t = Tree::new(PaneId(1));
        t.split(PaneId(1), PaneId(2), SplitDirection::Right, 0.0, false);
        t.split(PaneId(2), PaneId(3), SplitDirection::Down, 0.0, false);
        let saved = save(&t, &mut |id| pane(&[&id.0.to_string()]));
        let mut next = 10;
        let back = load(&saved, &mut |_| {
            next += 1;
            Some(PaneId(next))
        })
        .unwrap();
        assert_eq!(back.leaves(), vec![PaneId(11), PaneId(12), PaneId(13)]);
        let b = Rect::new(0.0, 0.0, 800.0, 600.0);
        assert_eq!(back.layout(b, 0.0, 0.0).target(PaneId(13)), Some(Rect::new(400.0, 300.0, 400.0, 300.0)));
    }

    #[test]
    fn missing_panes_collapse() {
        let saved = SerializedNode::Split {
            axis: Axis::Horizontal,
            weights: vec![0.5, 0.5],
            children: vec![pane(&["gone"]), pane(&["kept"])],
        };
        let t = load(&saved, &mut |n| match n {
            SerializedNode::Pane { items, .. } if items[0] == "kept" => Some(PaneId(7)),
            _ => None,
        })
        .unwrap();
        assert_eq!(t.leaves(), vec![PaneId(7)]);
        assert!(load(&pane(&["x"]), &mut |_| None).is_none());
    }
}
