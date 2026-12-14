//! A Kanban board as Obsidian's Kanban plugin keeps it in a Markdown file: a heading per list, a list item per card, an
//! archive, and settings in a comment at the end.
//!
//! Every part holds its own lines of the file, so what is not changed here is written back as it was, whoever wrote it
//! and whatever it means to them.

use serde_json::{Map, Value};

/// Starts the settings at the end of the file.
const FOOT: &str = "%% kanban:settings";
/// Under the heading of a list whose cards are done.
const COMPLETE: &str = "**Complete**";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Board {
    /// Everything before the first list.
    head: String,
    pub lanes: Vec<Lane>,
    archive: Option<Lane>,
    foot: String,
    settings: Map<String, Value>,
    /// What a line after a card's first starts with.
    indent: &'static str,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lane {
    /// The rule above the archive.
    before: String,
    heading: String,
    /// Between the heading and the first card.
    intro: String,
    pub cards: Vec<Card>,
    /// After the last card.
    outro: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    raw: String,
    /// What follows it and is not part of it: empty lines, text the format does not know.
    gap: String,
}

/// Where a card is: the list, the place in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct At {
    pub lane: usize,
    pub card: usize,
}

/// Whether the frontmatter says that this file is a board.
pub fn is_board(text: &str) -> bool {
    let mut lines = text.lines();
    lines.next().is_some_and(|l| l.trim_end() == "---")
        && lines.take_while(|l| l.trim_end() != "---").any(|l| l.trim_start().starts_with("kanban-plugin:"))
}

/// What turns an empty note into a board.
pub const EMPTY: &str = "---\n\nkanban-plugin: board\n\n---\n\n";

fn is_rule(line: &str) -> bool {
    let mut marks = line.chars().filter(|c| !c.is_whitespace());
    let Some(first) = marks.next().filter(|c| "*-_".contains(*c)) else { return false };
    marks.clone().count() >= 2 && marks.all(|c| c == first)
}

fn is_heading(line: &str) -> bool {
    let rest = line.trim_start_matches('#');
    (1..=6).contains(&(line.len() - rest.len())) && (rest.trim().is_empty() || rest.starts_with([' ', '\t']))
}

/// The length of a list mark at the start of the line ("- ", "12. ").
fn bullet(line: &str) -> Option<usize> {
    let mark = match line.as_bytes().first()? {
        b'-' | b'*' | b'+' => 1,
        b'0'..=b'9' => {
            let digits = line.bytes().take_while(u8::is_ascii_digit).count();
            matches!(line.as_bytes().get(digits), Some(b'.' | b')')).then_some(digits + 1)?
        }
        _ => return None,
    };
    match line.as_bytes().get(mark) {
        Some(b' ' | b'\t') => Some(mark + 1),
        Some(b'\n') => Some(mark),
        _ => None,
    }
}

impl Board {
    pub fn parse(text: &str) -> Board {
        let mut board = Board { indent: "\t", ..Board::default() };
        let mut lines = text.split_inclusive('\n').peekable();
        if lines.peek().is_some_and(|l| l.trim_end() == "---") {
            board.head.push_str(lines.next().unwrap_or_default());
            for line in lines.by_ref() {
                board.head.push_str(line);
                if line.trim_end() == "---" {
                    break;
                }
            }
        }
        let mut blank = String::new();
        let mut foot = false;
        for line in lines {
            if foot || line.starts_with(FOOT) {
                foot = true;
                board.foot.push_str(line);
                continue;
            }
            if is_heading(line) {
                board.put_away(&mut blank);
                board.lanes.push(Lane { heading: line.into(), ..Lane::default() });
                continue;
            }
            let Some(lane) = board.lanes.last_mut() else {
                board.head.push_str(line);
                continue;
            };
            if line.trim().is_empty() {
                blank.push_str(line);
                continue;
            }
            if bullet(line).is_some() && !is_rule(line) {
                board.put_away(&mut blank);
                if let Some(lane) = board.lanes.last_mut() {
                    lane.cards.push(Card { raw: line.into(), gap: String::new() });
                }
                continue;
            }
            let inside = line.starts_with([' ', '\t']);
            match lane.cards.last_mut() {
                // a line of the card, also the lazy kind without indentation
                Some(card) if card.gap.is_empty() && (inside || (blank.is_empty() && !is_rule(line))) => {
                    card.raw.push_str(&std::mem::take(&mut blank));
                    card.raw.push_str(line);
                    if line.starts_with("    ") {
                        board.indent = "    ";
                    }
                }
                Some(card) => {
                    card.gap.push_str(&std::mem::take(&mut blank));
                    card.gap.push_str(line);
                }
                None => {
                    lane.intro.push_str(&std::mem::take(&mut blank));
                    lane.intro.push_str(line);
                }
            }
        }
        board.put_away(&mut blank);
        for lane in &mut board.lanes {
            match lane.cards.last_mut() {
                Some(last) => lane.outro = std::mem::take(&mut last.gap),
                None => lane.split_intro(),
            }
        }
        board.find_archive();
        board.settings = board
            .foot
            .find('{')
            .and_then(|from| Some((from, board.foot.rfind('}')?)))
            .filter(|(from, to)| from < to)
            .and_then(|(from, to)| serde_json::from_str(&board.foot[from..=to]).ok())
            .unwrap_or_default();
        board
    }

    /// Empty lines go to what they follow.
    fn put_away(&mut self, blank: &mut String) {
        let blank = std::mem::take(blank);
        match self.lanes.last_mut() {
            Some(lane) => match lane.cards.last_mut() {
                Some(card) => card.gap.push_str(&blank),
                None => lane.intro.push_str(&blank),
            },
            None => self.head.push_str(&blank),
        }
    }

    /// The last list is the archive when it is called so and a rule is above it.
    fn find_archive(&mut self) {
        let [.., above, last] = self.lanes.as_mut_slice() else { return };
        if !["Archive", "Arşiv"].contains(&last.title()) {
            return;
        }
        let mut end = if above.cards.is_empty() { std::mem::take(&mut above.intro) } else { String::new() };
        end.push_str(&above.outro);
        let at = end.trim_end().rfind('\n').map_or(0, |n| n + 1);
        let rule = is_rule(&end[at..]);
        let from = if rule { end.split_off(at) } else { String::new() };
        if above.cards.is_empty() {
            above.intro = end;
            above.split_intro();
        } else {
            above.outro = end;
        }
        if !rule {
            return;
        }
        if let Some(mut archive) = self.lanes.pop() {
            archive.before = from;
            self.archive = Some(archive);
        }
    }

    pub fn setting(&self, key: &str) -> Option<&Value> {
        self.settings.get(key)
    }

    pub fn settings(&self) -> &Map<String, Value> {
        &self.settings
    }

    pub fn set_setting(&mut self, key: &str, value: Option<Value>) {
        match value {
            Some(v) => {
                if self.settings.is_empty() {
                    self.settings.insert("kanban-plugin".into(), "board".into());
                }
                self.settings.insert(key.into(), v);
            }
            None => {
                self.settings.remove(key);
            }
        }
        let after = self.foot.find('{').and(self.foot.rfind('}')).map(|n| self.foot[n + 1..].to_string());
        let json = serde_json::to_string(&self.settings).unwrap_or_default();
        self.foot = match after {
            Some(after) => format!("{}{json}{after}", &self.foot[..self.foot.find('{').unwrap_or_default()]),
            None => format!("\n\n{FOOT}\n```\n{json}\n```\n%%"),
        };
    }

    pub fn collapsed(&self, lane: usize) -> bool {
        self.setting("list-collapse").and_then(|v| v.get(lane)).and_then(Value::as_bool).unwrap_or_default()
    }

    pub fn set_collapsed(&mut self, lane: usize, on: bool) {
        let mut all = self.all_collapsed();
        if let Some(c) = all.get_mut(lane) {
            *c = on;
        }
        self.write_collapsed(&all);
    }

    fn all_collapsed(&self) -> Vec<bool> {
        (0..self.lanes.len()).map(|i| self.collapsed(i)).collect()
    }

    /// Written only when a list is collapsed or the file already says so.
    fn write_collapsed(&mut self, all: &[bool]) {
        if self.setting("list-collapse").is_some() || all.contains(&true) {
            self.set_setting("list-collapse", Some(all.iter().copied().collect()));
        }
    }

    // ---- cards -----------------------------------------------------------------------------------------------------

    pub fn card(&self, at: At) -> Option<&Card> {
        self.lanes.get(at.lane)?.cards.get(at.card)
    }

    /// A new card for `lane`; done when the list is for done cards.
    pub fn new_card(&self, lane: usize, text: &str) -> Card {
        let mut card = Card { raw: "- [ ] \n".into(), gap: String::new() };
        card.set_done(self.lanes.get(lane).is_some_and(Lane::complete));
        card.set_text(text, self.indent);
        card
    }

    pub fn insert(&mut self, at: At, card: Card) {
        if let Some(lane) = self.lanes.get_mut(at.lane) {
            lane.cards.insert(at.card.min(lane.cards.len()), card);
        }
    }

    pub fn set_text(&mut self, at: At, text: &str) {
        let indent = self.indent;
        if let Some(card) = self.card_mut(at) {
            card.set_text(text, indent);
        }
    }

    pub fn card_mut(&mut self, at: At) -> Option<&mut Card> {
        self.lanes.get_mut(at.lane)?.cards.get_mut(at.card)
    }

    /// Takes the card out. What followed it stays behind.
    pub fn take(&mut self, at: At) -> Option<Card> {
        let lane = self.lanes.get_mut(at.lane)?;
        if at.card >= lane.cards.len() {
            return None;
        }
        let mut card = lane.cards.remove(at.card);
        let gap = std::mem::take(&mut card.gap);
        match at.card.checked_sub(1) {
            Some(n) => lane.cards[n].gap.push_str(&gap),
            None => lane.intro.push_str(&gap),
        }
        Some(card)
    }

    /// Moves a card to where `to` is before the move. A list for done cards checks it, leaving one unchecks it.
    pub fn move_card(&mut self, from: At, to: At) {
        if to.lane >= self.lanes.len() {
            return;
        }
        let complete = |b: &Board, lane: usize| b.lanes[lane].complete();
        let Some(mut card) = self.take(from) else { return };
        match (complete(self, from.lane), complete(self, to.lane)) {
            (false, true) => card.set_done(true),
            (true, false) => card.set_done(false),
            _ => {}
        }
        let earlier = from.lane == to.lane && from.card < to.card;
        self.insert(At { card: to.card - usize::from(earlier), ..to }, card);
    }

    /// Puts cards into the archive. `max`: how many it may hold, the oldest go first.
    pub fn archive(&mut self, cards: Vec<Card>, max: Option<usize>) {
        if cards.is_empty() {
            return;
        }
        let archive = self.archive.get_or_insert_with(|| Lane {
            before: "***\n\n".into(),
            heading: "## Archive\n".into(),
            intro: "\n".into(),
            cards: Vec::new(),
            outro: if self.foot.is_empty() || self.foot.starts_with('\n') { String::new() } else { "\n".into() },
        });
        archive.cards.extend(cards);
        if let Some(max) = max {
            archive.cards.drain(..archive.cards.len().saturating_sub(max));
        }
    }

    #[cfg(test)]
    fn archived(&self) -> usize {
        self.archive.as_ref().map_or(0, |a| a.cards.len())
    }

    /// Takes every card that is done, or that is in a list for done cards.
    pub fn take_done(&mut self) -> Vec<Card> {
        let mut out = Vec::new();
        for l in 0..self.lanes.len() {
            let complete = self.lanes[l].complete();
            let mut c = 0;
            while c < self.lanes[l].cards.len() {
                if complete || self.lanes[l].cards[c].done() {
                    out.extend(self.take(At { lane: l, card: c }));
                } else {
                    c += 1;
                }
            }
        }
        out
    }

    pub fn take_all(&mut self, lane: usize) -> Vec<Card> {
        std::iter::from_fn(|| self.take(At { lane, card: 0 })).collect()
    }

    // ---- lists -----------------------------------------------------------------------------------------------------

    pub fn insert_lane(&mut self, at: usize, title: &str, complete: bool) {
        let at = at.min(self.lanes.len());
        let mut all = self.all_collapsed();
        all.insert(at, false);
        let mut lane = Lane { heading: "## \n".into(), intro: "\n".into(), outro: "\n\n".into(), ..Lane::default() };
        lane.set_title(title);
        lane.set_complete(complete);
        self.lanes.insert(at, lane);
        self.write_collapsed(&all);
    }

    pub fn remove_lane(&mut self, at: usize) {
        if at < self.lanes.len() {
            let mut all = self.all_collapsed();
            all.remove(at);
            self.lanes.remove(at);
            self.write_collapsed(&all);
        }
    }

    /// Moves a list to where `to` is before the move.
    pub fn move_lane(&mut self, from: usize, to: usize) {
        if from >= self.lanes.len() || to > self.lanes.len() {
            return;
        }
        let mut all = self.all_collapsed();
        let to = to - usize::from(from < to);
        let (lane, c) = (self.lanes.remove(from), all.remove(from));
        self.lanes.insert(to, lane);
        all.insert(to, c);
        self.write_collapsed(&all);
    }

    /// Sorts a list's cards; cards with equal keys keep their order.
    pub fn sort<K: Ord>(&mut self, lane: usize, key: impl Fn(&Card) -> K) {
        if let Some(lane) = self.lanes.get_mut(lane) {
            let gaps: Vec<String> = lane.cards.iter_mut().map(|c| std::mem::take(&mut c.gap)).collect();
            lane.cards.sort_by_key(key);
            for (card, gap) in lane.cards.iter_mut().zip(gaps) {
                card.gap = gap;
            }
        }
    }
}

impl std::fmt::Display for Board {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut out = self.head.clone();
        let mut add = |part: &str| {
            // the last line of a file may lack its end; nothing is to be glued to it
            if !part.is_empty() && !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(part);
        };
        for lane in self.lanes.iter().chain(&self.archive) {
            add(&lane.before);
            add(&lane.heading);
            add(&lane.intro);
            for card in &lane.cards {
                add(&card.raw);
                add(&card.gap);
            }
            add(&lane.outro);
        }
        add(&self.foot);
        f.write_str(&out)
    }
}

impl Lane {
    /// A list without cards: the empty lines at its end stay behind a first card.
    fn split_intro(&mut self) {
        let text = self.intro.trim_end().len();
        // the line end of the last text, or one empty line
        let keep = self.intro[text..].find('\n').map_or(self.intro.len(), |n| text + n + 1);
        self.outro = self.intro.split_off(keep);
    }

    /// The heading, the limit in it too: "Doing (5)".
    pub fn title(&self) -> &str {
        self.heading.trim_start_matches('#').trim()
    }

    /// The title without the limit, and the limit.
    pub fn name(&self) -> (&str, Option<usize>) {
        let title = self.title();
        title
            .strip_suffix(')')
            .and_then(|t| t.rsplit_once('('))
            .and_then(|(name, max)| Some((name.trim_end(), Some(max.trim().parse().ok()?))))
            .unwrap_or((title, None))
    }

    pub fn set_title(&mut self, title: &str) {
        let marks = self.heading.len() - self.heading.trim_start_matches('#').len();
        let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
        self.heading = format!("{} {title}\n", "#".repeat(marks.max(1)));
    }

    /// Whether its cards are done.
    pub fn complete(&self) -> bool {
        self.intro.lines().any(|l| [COMPLETE, "**Tamamlandı**"].contains(&l.trim()))
    }

    pub fn set_complete(&mut self, on: bool) {
        if on == self.complete() {
            return;
        }
        if on {
            if !self.intro.is_empty() && !self.intro.ends_with('\n') {
                self.intro.push('\n');
            }
            self.intro.push_str(COMPLETE);
            self.intro.push('\n');
        } else {
            self.intro = self.intro.split_inclusive('\n').filter(|l| ![COMPLETE, "**Tamamlandı**"].contains(&l.trim())).collect();
        }
        for card in &mut self.cards {
            card.set_done(on);
        }
    }
}

impl Card {
    /// Where the character between the brackets is.
    fn check(&self) -> Option<usize> {
        let at = bullet(&self.raw)?;
        let b = &self.raw.as_bytes()[at..];
        (b.first() == Some(&b'[') && b.get(2) == Some(&b']') && b.get(3).is_none_or(u8::is_ascii_whitespace)).then_some(at + 1)
    }

    pub fn done(&self) -> bool {
        self.check().is_some_and(|at| self.raw.as_bytes()[at] != b' ')
    }

    pub fn set_done(&mut self, done: bool) {
        match self.check() {
            // another program's mark ("[-]") is kept as long as it means the same
            Some(at) if self.done() != done => self.raw.replace_range(at..at + 1, if done { "x" } else { " " }),
            None if done => self.raw.insert_str(bullet(&self.raw).unwrap_or_default(), "[x] "),
            _ => {}
        }
    }

    fn text_start(&self) -> usize {
        let at = self.check().map_or_else(|| bullet(&self.raw).unwrap_or_default(), |at| at + 2);
        at + usize::from(self.raw[at..].starts_with([' ', '\t']))
    }

    /// What is written on the card, without the list's marks and indentation.
    pub fn text(&self) -> String {
        let mut lines = self.raw[self.text_start()..].trim_end().lines();
        let mut out = lines.next().unwrap_or_default().to_string();
        let lines: Vec<&str> = lines.collect();
        // a tab, or as many spaces as the first line has (up to four)
        let spaces = lines.iter().find(|l| !l.trim().is_empty()).map_or(0, |l| l.bytes().take(4).take_while(|b| *b == b' ').count());
        for line in lines {
            out.push('\n');
            out.push_str(match line.strip_prefix('\t') {
                Some(rest) => rest,
                None => &line[line.bytes().take(spaces).take_while(|b| *b == b' ').count()..],
            });
        }
        out
    }

    fn set_text(&mut self, text: &str, indent: &str) {
        let start = self.text_start();
        self.raw.truncate(start);
        if !self.raw.ends_with([' ', '\t']) {
            self.raw = format!("{} ", self.raw.trim_end());
        }
        for (i, line) in text.trim().lines().enumerate() {
            if i > 0 {
                self.raw.push('\n');
                if !line.trim().is_empty() {
                    self.raw.push_str(indent);
                }
            }
            self.raw.push_str(line.trim_end());
        }
        self.raw.push('\n');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: &str = "---\n\nkanban-plugin: board\ntags: [a]\n\n---\n\n## To Do (3)\n\n- [ ] bir\n- [ ] iki #x ^abc\n\t\n\tdevamı\n\t- [ ] alt\n- [x] üç\n\n\n## Boş\n\n\n\n## Done\n\n**Complete**\n- [x] bitti\n\n\n***\n\n## Archive\n\n- [x] eski\n\n%% kanban:settings\n```\n{\"kanban-plugin\":\"board\",\"list-collapse\":[false,true,false],\"who\":{\"knows\":1}}\n```\n%%";

    fn at(lane: usize, card: usize) -> At {
        At { lane, card }
    }

    fn texts(b: &Board, lane: usize) -> Vec<String> {
        b.lanes[lane].cards.iter().map(Card::text).collect()
    }

    #[test]
    fn a_board_is_written_back_as_it_was() {
        for text in [
            FULL,
            "",
            "## a",
            "## a\n- b",
            "text\n\n# a\n\nintro\n\n* b\n+ c\n1. d\n\nloose\n\n- e\nlazy\n***\n## b\n",
            "## a\n\n***\n\n## Archive\n\n- [ ] x",
            "## a\n\n\n\n***\n\n## Archive\n",
            "## a\n- [ ] b\n***\n## Archive\n- c\n",
            "## Archive\n- c\n",
            "---\nnot closed\n## a\n",
            "## a\n\n%% kanban:settings\nbroken {\n%%\n",
            "## a\n- [ ] ```\n\t## no list\n\t```\n",
        ] {
            assert_eq!(Board::parse(text).to_string(), text);
        }
    }

    #[test]
    fn reads_lists_and_cards() {
        assert!(is_board(FULL) && !is_board("## a\n") && !is_board("---\na: b\n---\nkanban-plugin: board"));
        let b = Board::parse(FULL);
        assert_eq!(b.lanes.iter().map(Lane::name).collect::<Vec<_>>(), [("To Do", Some(3)), ("Boş", None), ("Done", None)]);
        assert_eq!(texts(&b, 0), ["bir", "iki #x ^abc\n\ndevamı\n- [ ] alt", "üç"]);
        assert_eq!(b.lanes[0].cards.iter().map(Card::done).collect::<Vec<_>>(), [false, false, true]);
        assert_eq!((b.lanes[2].complete(), b.lanes[0].complete(), b.archived()), (true, false, 1));
        assert_eq!((b.collapsed(0), b.collapsed(1), b.collapsed(9)), (false, true, false));
        // a limit is a number
        assert_eq!(Board::parse("## a (b)\n").lanes[0].name(), ("a (b)", None));
    }

    #[test]
    fn an_edit_changes_only_its_card() {
        let mut b = Board::parse(FULL);
        b.set_text(at(0, 0), "yeni\n\n  ikinci\n");
        assert_eq!(b.to_string(), FULL.replace("- [ ] bir\n", "- [ ] yeni\n\n\t  ikinci\n"));
        assert_eq!(b.card(at(0, 0)).unwrap().text(), "yeni\n\n  ikinci");
        // spaces where the file uses them
        let mut b = Board::parse("## a\n- [ ] b\n    - c\n- d\n");
        assert_eq!(b.card(at(0, 0)).unwrap().text(), "b\n- c");
        b.set_text(at(0, 1), "d\ne");
        assert_eq!(b.to_string(), "## a\n- [ ] b\n    - c\n- d\n    e\n");
        b.card_mut(at(0, 1)).unwrap().set_done(true);
        assert!(b.to_string().ends_with("- [x] d\n    e\n"));
    }

    #[test]
    fn text_keeps_its_inner_indentation() {
        let b = Board::parse("## a\n- [ ] b\n  - c\n    - d\n");
        assert_eq!(b.card(at(0, 0)).unwrap().text(), "b\n- c\n  - d");
    }

    #[test]
    fn cards_move() {
        let mut b = Board::parse(FULL);
        b.move_card(at(0, 0), at(0, 3));
        assert_eq!(texts(&b, 0), ["iki #x ^abc\n\ndevamı\n- [ ] alt", "üç", "bir"]);
        b.move_card(at(0, 2), at(0, 0));
        assert_eq!(b.to_string(), FULL);
        // an empty list, then one for done cards and back
        b.move_card(at(0, 0), at(1, 0));
        assert!(b.to_string().contains("## Boş\n\n- [ ] bir\n\n\n## Done"));
        b.move_card(at(1, 0), at(2, 0));
        assert!(b.to_string().contains("**Complete**\n- [x] bir\n- [x] bitti\n"));
        b.move_card(at(2, 0), at(0, 0));
        assert_eq!(b.to_string(), FULL);
        // out of range is left alone
        b.move_card(at(7, 0), at(0, 0));
        b.move_card(at(0, 0), at(7, 0));
        assert_eq!(b.to_string(), FULL);
    }

    #[test]
    fn what_is_not_a_card_stays_where_it_is() {
        let mut b = Board::parse("## a\n- b\n\nnote\n\n- c\n");
        b.take(at(0, 0));
        assert_eq!(b.to_string(), "## a\n\nnote\n\n- c\n");
        let mut b = Board::parse("## a\n- c\n\nnote\n\n- b\n");
        b.sort(0, Card::text);
        assert_eq!(b.to_string(), "## a\n- b\n\nnote\n\n- c\n");
    }

    #[test]
    fn the_archive_grows_at_the_end() {
        let mut b = Board::parse(FULL);
        let done = b.take_done();
        assert_eq!(done.iter().map(Card::text).collect::<Vec<_>>(), ["üç", "bitti"]);
        b.archive(done, None);
        assert!(b.to_string().contains("## Archive\n\n- [x] eski\n- [x] üç\n- [x] bitti\n\n%% kanban"));
        let more = b.take_all(0);
        b.archive(more, Some(3));
        assert_eq!(b.archived(), 3);
        // a board without one
        let mut b = Board::parse("## a\n\n- [x] b\n\n\n");
        let done = b.take_done();
        b.archive(done, None);
        assert_eq!(b.to_string(), "## a\n\n\n\n***\n\n## Archive\n\n- [x] b\n");
        assert_eq!(Board::parse(&b.to_string()).archived(), 1);
    }

    #[test]
    fn lists_come_go_and_move() {
        let mut b = Board::parse(FULL);
        b.insert_lane(1, " Yeni  (2) ", true);
        assert!(b.to_string().contains("\n\n\n## Yeni (2)\n\n**Complete**\n\n\n## Boş\n"));
        assert!(b.to_string().contains("[false,false,true,false],\"who\":{\"knows\":1}}"));
        b.remove_lane(1);
        assert_eq!(b.to_string(), FULL);
        b.move_lane(0, 3);
        assert_eq!(b.lanes.iter().map(Lane::title).collect::<Vec<_>>(), ["Boş", "Done", "To Do (3)"]);
        assert!(b.collapsed(0) && !b.collapsed(1));
        b.move_lane(2, 0);
        assert_eq!(b.to_string(), FULL);
        b.lanes[0].set_title("Yeni ad");
        b.lanes[0].set_complete(true);
        assert!(b.to_string().contains("## Yeni ad\n\n**Complete**\n- [x] bir\n"));
        b.lanes[0].set_complete(false);
        assert!(b.to_string().contains("## Yeni ad\n\n- [ ] bir\n"));
    }

    #[test]
    fn a_new_board_reads_like_the_plugins() {
        let mut b = Board::parse(EMPTY);
        b.insert_lane(0, "To Do", false);
        let card = b.new_card(0, "ilk\nsatır");
        b.insert(at(0, 0), card);
        assert_eq!(b.to_string(), "---\n\nkanban-plugin: board\n\n---\n\n## To Do\n\n- [ ] ilk\n\tsatır\n\n\n");
        b.set_collapsed(0, true);
        assert!(b.to_string().ends_with("\n\n%% kanban:settings\n```\n{\"kanban-plugin\":\"board\",\"list-collapse\":[true]}\n```\n%%"));
        assert_eq!(Board::parse(&b.to_string()).to_string(), b.to_string());
    }
}
