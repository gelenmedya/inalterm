//! What is seen of a card: its text as Markdown, with the tags and dates taken out to stand below it, and the links
//! only Obsidian knows (`[[note]]`) made into ones the text view draws.

/// Links of our own inside the Markdown: a note of the vault, a tag.
pub const NOTE: &str = "tyrus-note:";
pub const TAG: &str = "tyrus-tag:";

/// How a board writes and shows what is on its cards.
#[derive(Clone, Debug, PartialEq)]
pub struct Rules {
    pub date_trigger: String,
    pub time_trigger: String,
    /// Tags and dates stand below the text, not in it.
    pub move_tags: bool,
    pub move_dates: bool,
    /// Those below the text are shown.
    pub show_tags: bool,
    pub show_dates: bool,
}

impl Default for Rules {
    fn default() -> Self {
        Self { date_trigger: "@".into(), time_trigger: "@@".into(), move_tags: true, move_dates: true, show_tags: true, show_dates: true }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Face {
    /// The first line, when more follows it or it is short.
    pub title: String,
    pub body: String,
    /// With their "#", each once.
    pub tags: Vec<String>,
    /// As written on the card, without the marks around them.
    pub date: Option<String>,
    pub time: Option<String>,
}

/// A first line that is longer is text, not a title.
const TITLE: usize = 90;

/// A card's text and the id other notes link it by (" ^abc123" at the end of its first or last line).
pub fn split_id(text: &str) -> (String, Option<(bool, String)>) {
    let id_of = |line: &str| {
        let (rest, id) = line.trim_end().rsplit_once('^')?;
        let fits = !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') && (rest.is_empty() || rest.ends_with([' ', '\t']));
        fits.then(|| (rest.trim_end().to_string(), id.to_string()))
    };
    let first = text.find('\n').unwrap_or(text.len());
    if let Some((line, id)) = id_of(&text[..first]) {
        return (line + &text[first..], Some((true, id)));
    }
    let last = text.rfind('\n').map_or(0, |n| n + 1);
    match id_of(&text[last..]) {
        Some((line, id)) => ((text[..last].to_string() + &line).trim_end().to_string(), Some((false, id))),
        None => (text.to_string(), None),
    }
}

/// Puts the id back where `split_id` found it.
pub fn join_id(text: &str, id: Option<&(bool, String)>) -> String {
    match id {
        None => text.to_string(),
        Some((true, id)) => {
            let first = text.find('\n').unwrap_or(text.len());
            format!("{} ^{id}{}", text[..first].trim_end(), &text[first..])
        }
        Some((false, id)) => format!("{} ^{id}", text.trim_end()),
    }
}

/// One piece of a card's text.
#[derive(Clone, Debug, PartialEq)]
enum Bit<'a> {
    Text(&'a str),
    Tag(&'a str),
    Date(&'a str),
    Time(&'a str),
    /// A link to a note: shown as a picture or not, the note, the words shown.
    Note(bool, &'a str, &'a str),
}

fn bits<'a>(text: &'a str, rules: &Rules) -> Vec<(usize, Bit<'a>)> {
    let mut out = Vec::new();
    let (mut plain, mut at) = (0, 0);
    while at < text.len() {
        let rest = &text[at..];
        let fresh = text[..at].chars().next_back().is_none_or(|c| c.is_whitespace() || "([,;".contains(c));
        let found = if rest.starts_with('`') {
            // code stays as it is
            let run = rest.len() - rest.trim_start_matches('`').len();
            let close = rest[run..].match_indices(&rest[..run]).find(|(i, _)| {
                let after = &rest[run + i + run..];
                !after.starts_with('`') && !rest[..run + i].ends_with('`')
            });
            at += close.map_or(run, |(i, _)| run + i + run);
            continue;
        } else if let Some(after) = rest.strip_prefix('\\') {
            at += 1 + after.chars().next().map_or(0, char::len_utf8);
            continue;
        } else if fresh && let Some((bit, len)) = braced(rest, &rules.time_trigger).map(|(t, n)| (Bit::Time(t), n)) {
            Some((bit, len))
        } else if fresh && let Some((bit, len)) = braced(rest, &rules.date_trigger).map(|(t, n)| (Bit::Date(t), n)) {
            Some((bit, len))
        } else if rest.starts_with("[[") || rest.starts_with("![[") {
            let from = rest.find("[[").unwrap_or_default() + 2;
            rest[from..].find("]]").filter(|n| !rest[from..from + n].contains('\n')).map(|n| {
                let inner = &rest[from..from + n];
                let (note, label) = inner.split_once('|').unwrap_or((inner, inner));
                (Bit::Note(from == 3, note.trim(), label.trim()), from + n + 2)
            })
        } else if fresh && rest.starts_with('#') {
            let len = rest[1..].find(|c: char| !(c.is_alphanumeric() || "_-/".contains(c))).map_or(rest.len(), |n| n + 1);
            // "#1" is a number
            rest[1..len].chars().any(|c| !c.is_ascii_digit()).then_some((Bit::Tag(&rest[..len]), len))
        } else {
            None
        };
        match found {
            Some((bit, len)) => {
                if plain < at {
                    out.push((plain, Bit::Text(&text[plain..at])));
                }
                out.push((at, bit));
                at += len;
                plain = at;
            }
            None => at += rest.chars().next().map_or(1, char::len_utf8),
        }
    }
    if plain < text.len() {
        out.push((plain, Bit::Text(&text[plain..])));
    }
    out
}

/// `@{2026-12-14}` or `@[[2026-12-14]]`: what is inside, and how long all of it is.
fn braced<'a>(text: &'a str, trigger: &str) -> Option<(&'a str, usize)> {
    let rest = text.strip_prefix(trigger).filter(|_| !trigger.is_empty())?;
    let (open, close) = if rest.starts_with('{') { ("{", "}") } else { ("[[", "]]") };
    let rest = rest.strip_prefix(open)?;
    let end = rest.find(close).filter(|n| !rest[..*n].contains('\n'))?;
    Some((&rest[..end], trigger.len() + open.len() + end + close.len()))
}

pub fn face(text: &str, rules: &Rules) -> Face {
    let mut f = Face::default();
    let mut out = String::with_capacity(text.len());
    let mut hole = false;
    for (_, bit) in bits(text, rules) {
        let before = out.len();
        match bit {
            // the spaces around what was taken out become one
            Bit::Text(t) if hole && (out.is_empty() || out.ends_with(char::is_whitespace)) => out.push_str(t.trim_start_matches(' ')),
            Bit::Text(t) => out.push_str(t),
            Bit::Tag(tag) => {
                if !f.tags.iter().any(|t| t == tag) {
                    f.tags.push(tag.into());
                }
                if !rules.move_tags {
                    out.push_str(&format!("[{tag}](<{TAG}{tag}>)"));
                }
            }
            Bit::Date(d) | Bit::Time(d) => {
                let date = matches!(bit, Bit::Date(_));
                let place = if date { &mut f.date } else { &mut f.time };
                place.get_or_insert_with(|| d.into());
                if !rules.move_dates {
                    out.push_str(d);
                }
            }
            Bit::Note(true, note, _) => out.push_str(&format!("![{note}](<{NOTE}{note}>)")),
            Bit::Note(false, note, label) => out.push_str(&format!("[{label}](<{NOTE}{note}>)")),
        }
        hole = out.len() == before;
    }
    // what was taken out leaves no holes
    let lines: Vec<&str> = out.lines().map(str::trim_end).collect();
    let out = lines.join("\n");
    let out = out.trim();
    let (first, rest) = out.split_once('\n').unwrap_or((out, ""));
    let opens_block = ["```", "~~~", "- ", "* ", "> ", "|", "1. ", "!["].iter().any(|b| first.starts_with(b));
    if opens_block || first.chars().count() > TITLE {
        f.body = out.into();
    } else {
        f.title = first.trim_start_matches('#').trim().into();
        f.body = rest.trim_matches('\n').into();
    }
    f
}

/// The text with its date (or time) set to `value`, or without one.
pub fn set_when(text: &str, rules: &Rules, time: bool, value: Option<&str>, daily_note: bool) -> String {
    let bits = bits(text, rules);
    let trigger = if time { &rules.time_trigger } else { &rules.date_trigger };
    let written = value.map(|v| if daily_note && !time { format!("{trigger}[[{v}]]") } else { format!("{trigger}{{{v}}}") });
    let found = bits.iter().position(|(_, b)| matches!(b, Bit::Time(_)) == time && matches!(b, Bit::Date(_) | Bit::Time(_)));
    match (found, written) {
        (Some(n), written) => {
            let from = bits[n].0;
            let to = bits.get(n + 1).map_or(text.len(), |(at, _)| *at);
            match written {
                Some(w) => format!("{}{w}{}", &text[..from], &text[to..]),
                // and the space that set it apart
                None => format!("{}{}", text[..from].trim_end_matches(' '), &text[to..]),
            }
        }
        (None, Some(w)) => {
            let first = text.find('\n').unwrap_or(text.len());
            format!("{} {w}{}", text[..first].trim_end(), &text[first..])
        }
        (None, None) => text.to_string(),
    }
}

/// Whether the text view would draw it as it is written: most cards are a sentence, and that needs no Markdown.
pub fn is_plain(text: &str) -> bool {
    !text.contains(['*', '_', '`', '[', ']', '<', '>', '~', '|', '\\', '&', '\n', '$']) && !text.contains("://") && !text.contains("www.") && {
        let t = text.trim_start();
        !["#", "- ", "+ ", "---", "==="].iter().any(|s| t.starts_with(s)) && !t.contains('@') && t.trim_start_matches(|c: char| c.is_ascii_digit()).chars().next().is_none_or(|c| !".)".contains(c))
    }
}

/// The places between the brackets of every check box in the text.
fn boxes(text: &str) -> impl Iterator<Item = usize> + '_ {
    let mut at = 0;
    text.split_inclusive('\n').filter_map(move |line| {
        let start = at;
        at += line.len();
        let body = line.trim_start_matches([' ', '\t', '>']);
        let mark = body.find([' ', '\t'])?;
        let is_mark = matches!(&body[..mark], "-" | "*" | "+") || body[..mark].trim_end_matches(['.', ')']).parse::<u32>().is_ok();
        let after = body[mark..].trim_start();
        let b = after.as_bytes();
        (is_mark && b.first() == Some(&b'[') && b.get(2) == Some(&b']')).then(|| start + line.len() - after.len() + 1)
    })
}

/// The box at `at` in `shown`, found again in the text it was made from.
pub fn same_box(shown: &str, at: usize, text: &str) -> Option<usize> {
    let n = boxes(shown).position(|b| b == at)?;
    boxes(text).nth(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(text: &str) -> Face {
        face(text, &Rules::default())
    }

    #[test]
    fn tags_and_dates_stand_below() {
        let f = of("Paddle #player @{2025-02-13} @@{12:30}\nilk #core/ui, son #player\n- [ ] a");
        assert_eq!((f.title.as_str(), f.body.as_str()), ("Paddle", "ilk , son\n- [ ] a"));
        assert_eq!((f.tags, f.date.as_deref(), f.time.as_deref()), (vec!["#player".into(), "#core/ui".into()], Some("2025-02-13"), Some("12:30")));
        assert_eq!(of("a #b @{2025-01-01} c").title, "a c");
        let f = of("a @[[2025-02-13]]");
        assert_eq!((f.title.as_str(), f.date.as_deref()), ("a", Some("2025-02-13")));
        // in the text where the board wants them there
        let f = face("a #b @{2025-01-01}", &Rules { move_tags: false, move_dates: false, ..Rules::default() });
        assert_eq!(f.title, "a [#b](<tyrus-tag:#b>) 2025-01-01");
    }

    #[test]
    fn a_date_is_set_and_taken_away() {
        let r = Rules::default();
        let set = |t: &str, time, v| set_when(t, &r, time, v, false);
        assert_eq!(set("a\nb", false, Some("2026-01-01")), "a @{2026-01-01}\nb");
        assert_eq!(set("a @{x} b @@{1:00}", false, Some("y")), "a @{y} b @@{1:00}");
        assert_eq!(set("a @{x} b @@{1:00}", true, Some("2:00")), "a @{x} b @@{2:00}");
        assert_eq!(set("a @{x} b", false, None), "a b");
        assert_eq!(set("a", true, None), "a");
        assert_eq!(set_when("a", &r, false, Some("x"), true), "a @[[x]]");
    }

    #[test]
    fn what_only_looks_like_one_stays() {
        for text in ["issue #12 ve a#b", "`#kod @{x}`", "posta@{x} a", "\\#değil", "``a ` #b``", "@{açık"] {
            assert_eq!((of(text).title.as_str(), of(text).tags.len(), of(text).date), (text, 0, None), "{text}");
        }
        assert_eq!(of("```\n#a\n```").body, "```\n#a\n```");
        assert_eq!(of("#türkçe-etiket").tags, ["#türkçe-etiket"]);
    }

    #[test]
    fn notes_become_links() {
        assert_eq!(of("[[Bir Not]]").title, "[Bir Not](<tyrus-note:Bir Not>)");
        assert_eq!(of("gör [[a/b#c|şu]]").title, "gör [şu](<tyrus-note:a/b#c>)");
        assert_eq!(of("![[r.png]]").body, "![r.png](<tyrus-note:r.png>)");
        assert_eq!(of("[[açık").title, "[[açık");
    }

    #[test]
    fn a_long_first_line_is_no_title() {
        let long = "çok uzun ".repeat(20);
        assert_eq!((of(&long).title.as_str(), of(&long).body.as_str()), ("", long.trim()));
        assert_eq!(of("kısa\n\niki").body, "iki");
        assert_eq!(of("- [ ] a\n- b").title, "");
    }

    #[test]
    fn the_id_is_kept_out_of_sight() {
        for text in ["a ^x1\nb", "a\nb ^x1", "a ^x1"] {
            let (shown, id) = split_id(text);
            assert!(!shown.contains('^') && id.is_some());
            assert_eq!(join_id(&shown, id.as_ref()), text);
        }
        assert_eq!(split_id("2^8").1, None);
        assert_eq!(split_id("a ^ b").1, None);
        assert_eq!(join_id(&split_id("a\nb").0, None), "a\nb");
    }

    #[test]
    fn a_box_is_found_again() {
        let text = "Baş #a\n@{2025-01-01}\n- [ ] bir #b\n\t* [x] iki\n1. [ ] üç";
        let f = of(text);
        for (n, word) in ["bir", "iki", "üç"].iter().enumerate() {
            let shown = boxes(&f.body).nth(n).unwrap();
            assert!(text[same_box(&f.body, shown, text).unwrap()..].contains(word));
        }
        assert_eq!((same_box(&f.body, 0, text), boxes(text).count()), (None, 3));
    }

    #[test]
    fn plain_text_needs_no_markdown() {
        assert!(!is_plain("a -> b"));
        assert!(is_plain("Balik hali icin ozel bir yapi (cok guzel), 5'e 3."));
        for text in ["**a**", "# a", "- a", "1. a", "a\nb", "https://a.b", "a_b", "&amp;", "a@b.c"] {
            assert!(!is_plain(text), "{text}");
        }
    }
}
