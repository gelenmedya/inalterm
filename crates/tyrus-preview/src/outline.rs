//! Places in a Markdown text: its blocks and its headings.

use markdown::mdast::Node;
use markdown::{ParseOptions, to_mdast};

/// Parses as GPUI's text view does, so both see the same blocks.
fn parse(text: &str) -> Vec<Node> {
    let mut options = ParseOptions::gfm();
    options.constructs.frontmatter = true;
    options.constructs.math_text = true;
    options.constructs.math_flow = true;
    match to_mdast(text, &options) {
        Ok(Node::Root(root)) => root.children,
        _ => Vec::new(),
    }
}

/// Where the `ix`th block starts, in bytes.
pub fn block_start(text: &str, ix: usize) -> Option<usize> {
    parse(text).get(ix)?.position().map(|p| p.start.offset)
}

/// Where the heading GitHub names `slug` starts, in bytes.
pub fn heading_start(text: &str, slug: &str) -> Option<usize> {
    let mut seen = std::collections::HashMap::<String, usize>::new();
    for node in parse(text) {
        let Node::Heading(_) = &node else { continue };
        let name = slug_of(&node.to_string());
        let n = seen.entry(name.clone()).or_default();
        // the second "Notes" is "notes-1"
        let own = if *n == 0 { name } else { format!("{name}-{n}") };
        *n += 1;
        if own == slug {
            return node.position().map(|p| p.start.offset);
        }
    }
    None
}

fn slug_of(title: &str) -> String {
    title.trim().to_lowercase().chars().filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_')).map(|c| if c == ' ' { '-' } else { c }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "---\na: b\n---\n# One *two*!\n\ntext\nmore\n\n- x\n- y\n\n## Ek Notlar\n\n## Ek Notlar\n";

    #[test]
    fn blocks_start_where_they_are() {
        let at = |ix| block_start(TEXT, ix).map(|o| TEXT[o..].lines().next().unwrap());
        assert_eq!(at(0), Some("---"));
        assert_eq!(at(1), Some("# One *two*!"));
        assert_eq!(at(3), Some("- x"));
        assert_eq!(at(9), None);
    }

    #[test]
    fn headings_by_name() {
        assert_eq!(heading_start(TEXT, "one-two"), TEXT.find("# One"));
        assert_eq!(heading_start(TEXT, "ek-notlar"), TEXT.find("## Ek"));
        assert_eq!(heading_start(TEXT, "ek-notlar-1"), TEXT.rfind("## Ek"));
        assert_eq!(heading_start(TEXT, "nope"), None);
    }
}
