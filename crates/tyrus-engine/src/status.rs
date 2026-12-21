//! OSC 7501, the Program Status Protocol (spec revision 0.4): a program reports whether it is idle, working, done,
//! blocked on the user or failed. `ESC ] 7501 ; key=value:key=value ST`; `msg` and `title` are base64 UTF-8. A report
//! fully replaces the record of its `id`; `state=clear` removes a record and its descendants (all of them without an
//! id). `working` and `blocked` records end with the process or at the next prompt (OSC 133;A).
//!
//! The query `ESC ] 7501 ; ? ST` is answered with `ESC ] 7501 ; ? ST`.

use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    Idle,
    Done,
    Error,
    Working,
    Blocked,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub state: State,
    /// `permission`, `question` or `auth` (blocked only).
    pub kind: Option<String>,
    pub progress: Option<u8>,
    pub app: Option<String>,
    pub title: Option<String>,
    pub msg: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Report {
    Set { id: String, record: Record },
    /// Removes the record `id` and its descendants; the empty id removes all.
    Clear { id: String },
}

const MAX_SEQ: usize = 4096;
const MAX_RECORDS: usize = 64;

/// The answer to the feature query.
pub const QUERY_REPLY: &str = "\x1b]7501;?\x1b\\";

fn is_app(v: &str) -> bool {
    (1..=32).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.+-".contains(&b))
}

fn valid_id(id: &str) -> bool {
    id.len() <= 128 && id.split('/').count() <= 8 && id.split('/').all(is_app)
}

/// Decodes base64 (standard alphabet, padding optional) to one line of text: `None` when it is not base64, not UTF-8,
/// too long or has a control character.
fn text(v: &str, max_encoded: usize, max_decoded: usize) -> Option<String> {
    if v.len() > max_encoded {
        return None;
    }
    let v = v.trim_end_matches('=');
    let mut bits = 0u32;
    let mut n = 0;
    let mut out = Vec::with_capacity(v.len() * 3 / 4);
    for b in v.bytes() {
        let x = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32;
        bits = bits << 6 | x;
        n += 6;
        if n >= 8 {
            n -= 8;
            out.push((bits >> n) as u8);
            bits &= (1 << n) - 1;
        }
    }
    if n >= 6 || out.len() > max_decoded {
        return None;
    }
    let s = String::from_utf8(out).ok()?;
    (!s.chars().any(char::is_control)).then_some(s)
}

/// Parses an OSC body after `7501;`. `None`: ignore it (malformed, over a limit, unknown state, or the query).
pub fn parse(body: &str) -> Option<Report> {
    if body.len() > MAX_SEQ {
        return None;
    }
    let mut pairs: BTreeMap<&str, &str> = BTreeMap::new();
    for pair in body.split(':') {
        let Some((k, v)) = pair.split_once('=') else { continue };
        let (k, v) = (k.trim(), v.trim());
        if k.is_empty() || k.len() > 16 || !k.bytes().all(|b| b.is_ascii_lowercase()) {
            continue;
        }
        if !v.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.,+/=-".contains(&b)) {
            continue;
        }
        pairs.insert(k, v);
    }
    let id = pairs.get("id").copied().unwrap_or("");
    if !id.is_empty() && !valid_id(id) {
        return None;
    }
    let state = match *pairs.get("state")? {
        "idle" => State::Idle,
        "working" => State::Working,
        "done" => State::Done,
        "blocked" => State::Blocked,
        "error" => State::Error,
        "clear" => return Some(Report::Clear { id: id.to_string() }),
        _ => return None,
    };
    // free text: a bad value drops the whole report
    let msg = match pairs.get("msg") {
        Some(v) => Some(text(v, 2732, 2048)?),
        None => None,
    };
    let title = match pairs.get("title") {
        Some(v) => Some(text(v, 256, 192)?),
        None => None,
    };
    let kind = pairs
        .get("kind")
        .filter(|k| state == State::Blocked && matches!(**k, "permission" | "question" | "auth"))
        .map(|k| k.to_string());
    let progress = pairs
        .get("progress")
        .filter(|_| matches!(state, State::Working | State::Blocked))
        .and_then(|p| p.parse::<u8>().ok())
        .filter(|p| *p <= 100);
    let app = pairs.get("app").filter(|a| is_app(a)).map(|a| a.to_string());
    Some(Report::Set { id: id.to_string(), record: Record { state, kind, progress, app, title, msg } })
}

/// The records one terminal keeps.
#[derive(Default, Debug)]
pub struct Store {
    /// id → (record, last update)
    records: BTreeMap<String, (Record, u64)>,
    tick: u64,
}

fn descends(id: &str, root: &str) -> bool {
    root.is_empty() || id == root || id.starts_with(root) && id.as_bytes().get(root.len()) == Some(&b'/')
}

impl Store {
    pub fn apply(&mut self, report: Report) {
        self.tick += 1;
        match report {
            Report::Clear { id } => self.records.retain(|k, _| !descends(k, &id)),
            Report::Set { id, record } => {
                self.records.insert(id, (record, self.tick));
                if self.records.len() > MAX_RECORDS
                    && let Some(oldest) = self.records.iter().min_by_key(|(_, (_, t))| *t).map(|(k, _)| k.clone())
                {
                    self.records.remove(&oldest);
                }
            }
        }
    }

    /// The process ended or a prompt came: `working` and `blocked` records go.
    pub fn expire(&mut self) {
        self.records.retain(|_, (r, _)| !matches!(r.state, State::Working | State::Blocked));
    }

    /// What the tab shows: the most pressing record (blocked, then working, error, done, idle), the newest of a kind.
    pub fn summary(&self) -> Option<&Record> {
        self.records.values().max_by_key(|(r, t)| (r.state, *t)).map(|(r, _)| r)
    }

    /// Summary converted into the wire [`tyrus_proto::StatusInfo`] representation.
    pub fn summary_info(&self) -> tyrus_proto::StatusInfo {
        match self.summary() {
            Some(r) => tyrus_proto::StatusInfo {
                state: match r.state {
                    State::Idle => tyrus_proto::StatusKind::Idle,
                    State::Working => tyrus_proto::StatusKind::Working,
                    State::Blocked => tyrus_proto::StatusKind::Waiting,
                    State::Done => tyrus_proto::StatusKind::Done,
                    State::Error => tyrus_proto::StatusKind::Error,
                },
                progress: r.progress,
                kind: r.kind.clone(),
                app: r.app.clone(),
                title: r.title.clone(),
                msg: r.msg.clone(),
            },
            None => tyrus_proto::StatusInfo {
                state: tyrus_proto::StatusKind::Idle,
                progress: None,
                kind: None,
                app: None,
                title: None,
                msg: None,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(body: &str) -> Record {
        match parse(body) {
            Some(Report::Set { record, .. }) => record,
            other => panic!("{body}: {other:?}"),
        }
    }

    #[test]
    fn reports_parse_by_the_spec() {
        // "Apply 3 to add?" base64
        let r = set("state=blocked:kind=permission:app=terraform:msg=QXBwbHkgMyB0byBhZGQ/");
        assert_eq!(r.state, State::Blocked);
        assert_eq!(r.kind.as_deref(), Some("permission"));
        assert_eq!(r.app.as_deref(), Some("terraform"));
        assert_eq!(r.msg.as_deref(), Some("Apply 3 to add?"));
        // whitespace stripped, unknown keys and malformed pairs skipped, last duplicate wins
        let r = set(" state = idle :x=1:junk:state=working:progress=40");
        assert_eq!((r.state, r.progress), (State::Working, Some(40)));
        // progress only with working/blocked, out of range is indeterminate; kind only with blocked
        assert_eq!(set("state=done:progress=40").progress, None);
        assert_eq!(set("state=working:progress=101").progress, None);
        assert_eq!(set("state=working:kind=auth").kind, None);
        // padding optional
        assert_eq!(set("state=done:msg=aGk").msg.as_deref(), Some("hi"));
    }

    #[test]
    fn bad_reports_are_dropped_whole() {
        assert_eq!(parse("kind=auth"), None, "no state");
        assert_eq!(parse("state=sleeping"), None);
        // a value with bytes outside the set is a malformed pair: skipped, the rest applies
        assert_eq!(set("state=done:msg=!!!").msg, None);
        // control character in the text ("a\nb")
        assert_eq!(parse("state=done:msg=YQpi"), None);
        assert_eq!(parse("state=done:id=a//b"), None, "an invalid id is not redirected to the root");
        assert_eq!(parse(&format!("state=done:msg={}", "QUFB".repeat(700))), None, "msg over its encoded limit");
    }

    #[test]
    fn the_store_replaces_clears_and_expires() {
        let mut s = Store::default();
        s.apply(parse("state=working:app=a").unwrap());
        s.apply(parse("state=done:id=x").unwrap());
        assert_eq!(s.summary().unwrap().state, State::Working);
        s.apply(parse("state=blocked:id=x/y:kind=question").unwrap());
        assert_eq!(s.summary().unwrap().state, State::Blocked);
        // a report replaces its record whole
        s.apply(parse("state=idle").unwrap());
        assert_eq!(s.summary().unwrap().state, State::Blocked);
        s.apply(parse("state=clear:id=x").unwrap());
        assert_eq!(s.summary().unwrap().state, State::Idle);
        s.apply(parse("state=working:id=w").unwrap());
        s.apply(parse("state=error:id=e").unwrap());
        s.expire();
        assert_eq!(s.summary().unwrap().state, State::Error);
        s.apply(parse("state=clear").unwrap());
        assert!(s.summary().is_none());
    }
}
