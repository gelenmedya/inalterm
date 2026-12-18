//! Interface language: English (source texts) plus 21 built-in translations (22 languages total).
//!
//! Code writes English: `t!("New terminal")` returns the text in the active language.
//! Turkish texts keep `add_turkish(...)` so each crate can register its own entries at start; the other 20 languages
//! load lazily from embedded TSV tables (`locales/<code>.tsv`) with zero runtime String allocations.
//!
//! The language comes from inalterm's "language" setting, else `--lang` (rustyfiles passes "system", "tr", "en" or a
//! locale such as "tr-TR"), else the OS UI language.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{LazyLock, RwLock};

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En = 0,
    Tr = 1,
    Fr = 2,
    Es = 3,
    De = 4,
    It = 5,
    Pt = 6,
    Nl = 7,
    Pl = 8,
    Sv = 9,
    Cs = 10,
    Ro = 11,
    Ru = 12,
    Uk = 13,
    Ja = 14,
    Ko = 15,
    ZhCn = 16,
    ZhTw = 17,
    Ar = 18,
    Hi = 19,
    Vi = 20,
    Id = 21,
}

impl Lang {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Tr,
            2 => Self::Fr,
            3 => Self::Es,
            4 => Self::De,
            5 => Self::It,
            6 => Self::Pt,
            7 => Self::Nl,
            8 => Self::Pl,
            9 => Self::Sv,
            10 => Self::Cs,
            11 => Self::Ro,
            12 => Self::Ru,
            13 => Self::Uk,
            14 => Self::Ja,
            15 => Self::Ko,
            16 => Self::ZhCn,
            17 => Self::ZhTw,
            18 => Self::Ar,
            19 => Self::Hi,
            20 => Self::Vi,
            21 => Self::Id,
            _ => Self::En,
        }
    }
}

/// Supported language choices shown in Settings › Language: `(setting_code, native_label)`.
pub const LANGUAGES: &[(&str, &str)] = &[
    ("en", "English"),
    ("fr", "Français"),
    ("es", "Español"),
    ("de", "Deutsch"),
    ("it", "Italiano"),
    ("pt", "Português"),
    ("nl", "Nederlands"),
    ("pl", "Polski"),
    ("tr", "Türkçe"),
    ("ru", "Русский"),
    ("uk", "Українська"),
    ("ja", "日本語"),
    ("ko", "한국어"),
    ("zh-cn", "简体中文"),
    ("zh-tw", "繁體中文"),
    ("ar", "العربية"),
    ("sv", "Svenska"),
    ("cs", "Čeština"),
    ("hi", "हिन्दी"),
    ("vi", "Tiếng Việt"),
    ("id", "Bahasa Indonesia"),
    ("ro", "Română"),
];

static LANG: AtomicU8 = AtomicU8::new(0);
static TURKISH: LazyLock<RwLock<HashMap<&'static str, &'static str>>> = LazyLock::new(|| RwLock::new(HashMap::new()));

fn parse_tsv(src: &'static str) -> HashMap<&'static str, &'static str> {
    src.lines().filter_map(|line| line.split_once('\t')).collect()
}

macro_rules! locale_table {
    ($name:ident, $file:literal) => {
        static $name: LazyLock<HashMap<&'static str, &'static str>> =
            LazyLock::new(|| parse_tsv(include_str!(concat!("../locales/", $file))));
    };
}

locale_table!(LOC_FR, "fr.tsv");
locale_table!(LOC_ES, "es.tsv");
locale_table!(LOC_DE, "de.tsv");
locale_table!(LOC_IT, "it.tsv");
locale_table!(LOC_PT, "pt.tsv");
locale_table!(LOC_NL, "nl.tsv");
locale_table!(LOC_PL, "pl.tsv");
locale_table!(LOC_SV, "sv.tsv");
locale_table!(LOC_CS, "cs.tsv");
locale_table!(LOC_RO, "ro.tsv");
locale_table!(LOC_RU, "ru.tsv");
locale_table!(LOC_UK, "uk.tsv");
locale_table!(LOC_JA, "ja.tsv");
locale_table!(LOC_KO, "ko.tsv");
locale_table!(LOC_ZH_CN, "zh-cn.tsv");
locale_table!(LOC_ZH_TW, "zh-tw.tsv");
locale_table!(LOC_AR, "ar.tsv");
locale_table!(LOC_HI, "hi.tsv");
locale_table!(LOC_VI, "vi.tsv");
locale_table!(LOC_ID, "id.tsv");

/// The language for a tag ("fr", "fr-FR", "zh-TW", "ar-SA", "en-US", "system"); `None` for "system", empty and "inherit".
pub fn parse_tag(tag: &str) -> Option<Lang> {
    let t = tag.trim().to_ascii_lowercase();
    if t.is_empty() || t == "system" || t == "inherit" {
        return None;
    }
    let mut parts = t.split(['-', '_']);
    let primary = parts.next().unwrap_or("");
    let sub = parts.next().unwrap_or("");
    let lang = match primary {
        "tr" => Lang::Tr,
        "fr" => Lang::Fr,
        "es" => Lang::Es,
        "de" => Lang::De,
        "it" => Lang::It,
        "pt" => Lang::Pt,
        "nl" => Lang::Nl,
        "pl" => Lang::Pl,
        "sv" => Lang::Sv,
        "cs" => Lang::Cs,
        "ro" => Lang::Ro,
        "ru" => Lang::Ru,
        "uk" => Lang::Uk,
        "ja" => Lang::Ja,
        "ko" => Lang::Ko,
        "zh" => match sub {
            "tw" | "hk" | "mo" | "hant" => Lang::ZhTw,
            _ => Lang::ZhCn,
        },
        "ar" => Lang::Ar,
        "hi" => Lang::Hi,
        "vi" => Lang::Vi,
        "id" => Lang::Id,
        _ => Lang::En,
    };
    Some(lang)
}

/// Sets the language from inalterm's setting (`setting`) and rustyfiles' `--lang` (`arg`), in that order, falling back
/// to the OS UI language. Adds inal-ui's own Turkish texts. Call once at start; `set_lang` changes it later.
pub fn init(setting: Option<&str>, arg: Option<&str>) {
    add_turkish(crate::i18n_tr::TR);
    let lang = setting
        .and_then(parse_tag)
        .or_else(|| arg.and_then(parse_tag))
        .or_else(|| system_tag().as_deref().and_then(parse_tag))
        .unwrap_or(Lang::En);
    set_lang(lang);
}

pub fn set_lang(lang: Lang) {
    LANG.store(lang as u8, Ordering::Relaxed);
}

pub fn lang() -> Lang {
    Lang::from_u8(LANG.load(Ordering::Relaxed))
}

/// Adds Turkish texts (English text, Turkish text). Later entries win.
pub fn add_turkish(table: &'static [(&'static str, &'static str)]) {
    let mut map = TURKISH.write().unwrap_or_else(|e| e.into_inner());
    map.extend(table.iter().copied());
}

/// The text of `key` (an English text) in the active language.
pub fn tr(key: &'static str) -> &'static str {
    let table: &HashMap<&'static str, &'static str> = match lang() {
        Lang::En => return key,
        Lang::Tr => return TURKISH.read().ok().and_then(|m| m.get(key).copied()).unwrap_or(key),
        Lang::Fr => &LOC_FR,
        Lang::Es => &LOC_ES,
        Lang::De => &LOC_DE,
        Lang::It => &LOC_IT,
        Lang::Pt => &LOC_PT,
        Lang::Nl => &LOC_NL,
        Lang::Pl => &LOC_PL,
        Lang::Sv => &LOC_SV,
        Lang::Cs => &LOC_CS,
        Lang::Ro => &LOC_RO,
        Lang::Ru => &LOC_RU,
        Lang::Uk => &LOC_UK,
        Lang::Ja => &LOC_JA,
        Lang::Ko => &LOC_KO,
        Lang::ZhCn => &LOC_ZH_CN,
        Lang::ZhTw => &LOC_ZH_TW,
        Lang::Ar => &LOC_AR,
        Lang::Hi => &LOC_HI,
        Lang::Vi => &LOC_VI,
        Lang::Id => &LOC_ID,
    };
    table.get(key).copied().unwrap_or(key)
}

/// Puts values into a text's `{name}` placeholders.
pub fn fill(text: &str, args: &[(&str, &str)]) -> String {
    args.iter().fold(text.to_string(), |s, (name, value)| s.replace(&format!("{{{name}}}"), value))
}

/// `t!("English text")`: the text in the active language.
#[macro_export]
macro_rules! t {
    ($s:literal) => {
        $crate::i18n::tr($s)
    };
}

#[cfg(windows)]
fn system_tag() -> Option<String> {
    use windows::Win32::Globalization::{GetUserDefaultUILanguage, LCIDToLocaleName};
    let mut buf = [0u16; 85];
    // SAFETY: the buffer is LOCALE_NAME_MAX_LENGTH wide, as the call asks.
    let n = unsafe { LCIDToLocaleName(GetUserDefaultUILanguage() as u32, Some(&mut buf), 0) };
    (n > 1).then(|| String::from_utf16_lossy(&buf[..n as usize - 1]))
}

#[cfg(not(windows))]
fn system_tag() -> Option<String> {
    std::env::var("LANG").ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags() {
        assert_eq!(parse_tag("zh"), Some(Lang::ZhCn));
        assert_eq!(parse_tag("zh-CN"), Some(Lang::ZhCn));
        assert_eq!(parse_tag("zh_Hans"), Some(Lang::ZhCn));
        assert_eq!(parse_tag("zh-TW"), Some(Lang::ZhTw));
        assert_eq!(parse_tag("ar"), Some(Lang::Ar));
        assert_eq!(parse_tag("ar-SA"), Some(Lang::Ar));
        assert_eq!(parse_tag("tr"), Some(Lang::Tr));
        assert_eq!(parse_tag("tr-TR"), Some(Lang::Tr));
        assert_eq!(parse_tag("fr-FR"), Some(Lang::Fr));
        assert_eq!(parse_tag("en-US"), Some(Lang::En));
        assert_eq!(parse_tag("ru-RU"), Some(Lang::Ru));
        assert_eq!(parse_tag("system"), None);
        assert_eq!(parse_tag("inherit"), None);
    }

    #[test]
    fn turkish_and_fallback() {
        static T: &[(&str, &str)] = &[("Close", "Kapat")];
        add_turkish(T);
        set_lang(Lang::Tr);
        assert_eq!(tr("Close"), "Kapat");
        assert_eq!(tr("Not translated"), "Not translated");
        set_lang(Lang::En);
        assert_eq!(tr("Close"), "Close");
    }

    #[test]
    fn every_turkish_text_keeps_the_placeholders() {
        for (en, tr) in crate::i18n_tr::TR {
            assert_eq!(placeholders(en), placeholders(tr), "{en:?} -> {tr:?}");
        }
    }

    #[test]
    fn every_tsv_locale_keeps_the_placeholders() {
        let all: &[(&str, &HashMap<&str, &str>)] = &[
            ("fr", &LOC_FR), ("es", &LOC_ES), ("de", &LOC_DE), ("it", &LOC_IT), ("pt", &LOC_PT),
            ("nl", &LOC_NL), ("pl", &LOC_PL), ("sv", &LOC_SV), ("cs", &LOC_CS), ("ro", &LOC_RO),
            ("ru", &LOC_RU), ("uk", &LOC_UK), ("ja", &LOC_JA), ("ko", &LOC_KO), ("zh-cn", &LOC_ZH_CN),
            ("zh-tw", &LOC_ZH_TW), ("ar", &LOC_AR), ("hi", &LOC_HI), ("vi", &LOC_VI), ("id", &LOC_ID),
        ];
        for (code, map) in all {
            assert!(!map.is_empty(), "locale {code} is empty");
            for (en, translated) in *map {
                assert_eq!(placeholders(en), placeholders(translated), "[{code}] {en:?} -> {translated:?}");
            }
        }
    }

    fn placeholders(s: &str) -> Vec<&str> {
        let mut out = Vec::new();
        let mut rest = s;
        while let Some(a) = rest.find('{') {
            let tail = &rest[a + 1..];
            let Some(b) = tail.find('}') else { break };
            out.push(&tail[..b]);
            rest = &tail[b + 1..];
        }
        out.sort();
        out
    }
}
