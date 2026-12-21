//! Human- and agent-friendly terminal addressing:
//! every terminal has a stable monotonic numeric ID (`1`, `2`, `3`, ...) and an optional unique name (`backend`,
//! `reviewer`, `tests`). Both the name and the number resolve to the same terminal.

use serde::{Deserialize, Serialize};

/// Maximum length of a custom terminal name.
pub const MAX_NAME_LEN: usize = 48;

/// How a caller identifies a terminal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Target {
    /// The calling terminal itself (`"self"` or `TYRUS_ID`).
    SelfRef,
    /// Stable positive integer ID (`1`, `2`, `3`, ...).
    Id(u32),
    /// Case-insensitive custom name (`backend`, `reviewer`, ...).
    Name(String),
}

impl Target {
    /// Parses a target string from CLI or MCP input.
    ///
    /// - `""` or `"self"` (case-insensitive) -> `Target::SelfRef`
    /// - Pure ASCII digits (optional leading `#`, e.g. `"2"` or `"#2"`) -> `Target::Id(2)`
    /// - Anything else -> `Target::Name(...)`
    pub fn parse(raw: &str) -> Result<Self, String> {
        let s = raw.trim();
        if s.is_empty() || s.eq_ignore_ascii_case("self") {
            return Ok(Self::SelfRef);
        }
        let num_str = s.strip_prefix('#').unwrap_or(s);
        if !num_str.is_empty() && num_str.bytes().all(|b| b.is_ascii_digit()) {
            let id = num_str
                .parse::<u32>()
                .ok()
                .filter(|&n| n > 0)
                .ok_or_else(|| format!("invalid terminal id: {raw}"))?;
            return Ok(Self::Id(id));
        }
        Ok(Self::Name(s.to_string()))
    }
}

/// Validates and normalizes a custom terminal name.
///
/// Rules:
/// - 1..=48 characters after trimming
/// - Only ASCII alphanumeric, `.`, `_`, `-`
/// - Cannot be all digits (reserved for numeric IDs) and cannot be `"self"` (reserved keyword)
pub fn valid_name(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("name cannot be empty".into());
    }
    if s.len() > MAX_NAME_LEN {
        return Err(format!("name is too long (max {MAX_NAME_LEN} chars)"));
    }
    if !s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) {
        return Err("name may only contain letters, digits, '.', '_' and '-'".into());
    }
    if s.bytes().all(|b| b.is_ascii_digit()) {
        return Err("name cannot be purely numeric (numbers are reserved for terminal IDs)".into());
    }
    if s.eq_ignore_ascii_case("self") {
        return Err("'self' is reserved".into());
    }
    Ok(s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_parsing() {
        assert_eq!(Target::parse("self").unwrap(), Target::SelfRef);
        assert_eq!(Target::parse("SELF").unwrap(), Target::SelfRef);
        assert_eq!(Target::parse("").unwrap(), Target::SelfRef);
        assert_eq!(Target::parse("1").unwrap(), Target::Id(1));
        assert_eq!(Target::parse("#42").unwrap(), Target::Id(42));
        assert!(Target::parse("0").is_err());
        assert_eq!(Target::parse("reviewer").unwrap(), Target::Name("reviewer".into()));
        assert_eq!(Target::parse("api-v2").unwrap(), Target::Name("api-v2".into()));
    }

    #[test]
    fn name_validation() {
        assert_eq!(valid_name("  backend  ").unwrap(), "backend");
        assert_eq!(valid_name("agent_1.a-b").unwrap(), "agent_1.a-b");
        assert!(valid_name("").is_err());
        assert!(valid_name("123").is_err());
        assert!(valid_name("self").is_err());
        assert!(valid_name("Self").is_err());
        assert!(valid_name("bad name").is_err());
        assert!(valid_name(&"a".repeat(49)).is_err());
    }
}
