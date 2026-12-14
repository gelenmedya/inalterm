//! Dates and times on cards, in the formats Obsidian uses (moment.js: "YYYY-MM-DD", "ddd, MMM Do").

use chrono::{Datelike as _, NaiveDate, NaiveTime, Timelike as _};

const MONTHS: [&str; 12] =
    ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

/// Longest first: the first that fits is the one meant.
const TOKENS: [&str; 22] = [
    "YYYY", "MMMM", "dddd", "MMM", "ddd", "YY", "MM", "Mo", "DD", "Do", "HH", "hh", "mm", "ss", "M", "D", "H", "h", "m", "s", "A", "a",
];

enum Part<'a> {
    Token(&'a str),
    Text(&'a str),
}

fn parts(format: &str) -> Vec<Part<'_>> {
    let mut out = Vec::new();
    let mut rest = format;
    while let Some(c) = rest.chars().next() {
        // [text] stands for itself
        if c == '['
            && let Some(end) = rest.find(']')
        {
            out.push(Part::Text(&rest[1..end]));
            rest = &rest[end + 1..];
        } else {
            let token = TOKENS.iter().find(|t| rest.starts_with(**t));
            let len = token.map_or(c.len_utf8(), |t| t.len());
            out.push(if token.is_some() { Part::Token(&rest[..len]) } else { Part::Text(&rest[..len]) });
            rest = &rest[len..];
        }
    }
    out
}

fn ordinal(n: u32) -> String {
    let end = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{end}")
}

pub fn format(format: &str, date: NaiveDate, time: NaiveTime) -> String {
    let (month, day) = (MONTHS[date.month0() as usize], DAYS[date.weekday().num_days_from_monday() as usize]);
    let (pm, hour) = time.hour12();
    parts(format)
        .into_iter()
        .map(|part| match part {
            Part::Text(t) => t.to_string(),
            Part::Token(t) => match t {
                "YYYY" => format!("{:04}", date.year()),
                "YY" => format!("{:02}", date.year().rem_euclid(100)),
                "MMMM" => month.into(),
                "MMM" => month[..3].into(),
                "MM" => format!("{:02}", date.month()),
                "Mo" => ordinal(date.month()),
                "M" => date.month().to_string(),
                "dddd" => day.into(),
                "ddd" => day[..3].into(),
                "DD" => format!("{:02}", date.day()),
                "Do" => ordinal(date.day()),
                "D" => date.day().to_string(),
                "HH" => format!("{:02}", time.hour()),
                "H" => time.hour().to_string(),
                "hh" => format!("{hour:02}"),
                "h" => hour.to_string(),
                "mm" => format!("{:02}", time.minute()),
                "m" => time.minute().to_string(),
                "ss" => format!("{:02}", time.second()),
                "s" => time.second().to_string(),
                "A" => if pm { "PM" } else { "AM" }.into(),
                _ => if pm { "pm" } else { "am" }.into(),
            },
        })
        .collect()
}

/// The day a text in this format means.
pub fn parse_date(format: &str, text: &str) -> Option<NaiveDate> {
    let (mut year, mut month, mut day) = (None, None, None);
    let mut rest = text.trim();
    for part in parts(format) {
        match part {
            Part::Text(t) => rest = rest.strip_prefix(t)?,
            Part::Token(t @ ("MMMM" | "MMM" | "dddd" | "ddd")) => {
                let names: &[&str] = if t.starts_with('M') { &MONTHS } else { &DAYS };
                let len = |n: &str| if t.len() == 4 { n.len() } else { 3 };
                let at = names.iter().position(|n| rest.get(..len(n)).is_some_and(|r| r.eq_ignore_ascii_case(&n[..len(n)])))?;
                rest = &rest[len(names[at])..];
                if t.starts_with('M') {
                    month = Some(at as u32 + 1);
                }
            }
            Part::Token("A" | "a") => rest = rest.get(2..)?,
            Part::Token(t) => {
                let max = if t == "YYYY" { 4 } else { 2 };
                let digits = rest.bytes().take(max).take_while(u8::is_ascii_digit).count();
                let n: u32 = rest[..digits].parse().ok()?;
                rest = &rest[digits..];
                if t.ends_with('o') {
                    rest = rest.get(2..)?;
                }
                match t {
                    "YYYY" => year = Some(n as i32),
                    "YY" => year = Some(2000 + n as i32),
                    "MM" | "M" | "Mo" => month = Some(n),
                    "DD" | "D" | "Do" => day = Some(n),
                    _ => {}
                }
            }
        }
    }
    NaiveDate::from_ymd_opt(year?, month?, day?)
}

#[cfg(test)]
mod tests {
    use super::{NaiveDate, NaiveTime, format, parse_date};

    #[test]
    fn dates_are_written_and_read() {
        let (d, t) = (NaiveDate::from_ymd_opt(2026, 3, 2).unwrap(), NaiveTime::from_hms_opt(15, 4, 5).unwrap());
        for (f, text) in [
            ("YYYY-MM-DD", "2026-03-02"),
            ("ddd, MMM Do, YYYY", "Mon, Mar 2nd, 2026"),
            ("dddd D MMMM YY", "Monday 2 March 26"),
            ("[gün] D/M/YYYY", "gün 2/3/2026"),
            ("YYYY-MM-DD HH:mm:ss", "2026-03-02 15:04:05"),
        ] {
            assert_eq!(format(f, d, t), text);
            assert_eq!(parse_date(f, text), Some(d), "{f}");
        }
        assert_eq!(format("h:mm a hh A", d, t), "3:04 pm 03 PM");
        assert_eq!(format("Do", NaiveDate::from_ymd_opt(2026, 1, 12).unwrap(), t), "12th");
    }

    #[test]
    fn other_text_is_no_date() {
        for text in ["", "yarın", "2026-13-01", "2026-02-30", "2026-0", "ş026-01-01"] {
            assert_eq!(parse_date("YYYY-MM-DD", text), None, "{text}");
        }
        assert_eq!(parse_date("ddd", "şş"), None);
    }
}
