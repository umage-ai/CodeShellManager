//! The UI language (`Language` in `state.json`).
//!
//! `None` means "follow the system locale": English everywhere except a Chinese system, which
//! starts in Simplified Chinese (`Language::resolve`). The app stores one of the [`Language`]
//! codes once the person picks one in Settings, so an explicit choice always wins over the
//! locale, including an explicit English on a Chinese system.
//!
//! The field is read leniently ([`deserialize_lenient`]): an unknown or loosely written value
//! (`zh_CN`, `zh-Hans`, `en-US`, a number) never makes the whole settings object unreadable; it
//! is read as the locales it names, or as "follow the system" when it names none. That is also
//! this setting's migration: older and hand-written spellings are folded here, not by a later
//! pass over the loaded state.

use serde::{Deserialize, Deserializer, Serialize};

/// A language the UI is written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Language {
    /// English. The default, and the fallback for every missing translation.
    #[default]
    #[serde(rename = "en")]
    En,
    /// Simplified Chinese (`zh-CN`).
    #[serde(rename = "zh-CN")]
    ZhCn,
}

impl Language {
    /// Every language the picker offers, in menu order.
    pub const ALL: [Language; 2] = [Language::En, Language::ZhCn];

    /// The code the setting stores and `settings_set` takes.
    pub fn code(self) -> &'static str {
        match self {
            Language::En => "en",
            Language::ZhCn => "zh-CN",
        }
    }

    /// The language's name in itself, for the settings picker.
    pub fn name(self) -> &'static str {
        match self {
            Language::En => "English",
            Language::ZhCn => "简体中文",
        }
    }

    /// A stored or reported code as a language. Case, `_` for `-`, and a region or encoding
    /// suffix (`zh_CN.UTF-8`, `en-US`, `zh-Hans`) are all accepted. `None` for anything that names
    /// neither language.
    ///
    /// Traditional Chinese (`zh-Hant`, `zh-TW`, `zh-HK`, `zh-MO`) is **not** Chinese here: the
    /// only table is Simplified, and showing it to a Traditional reader would be a wrong
    /// translation rather than a missing one. Those locales fall back to English, as the product
    /// decides today (see `docs/i18n.md`).
    pub fn from_code(code: &str) -> Option<Language> {
        let normal = code.trim().replace('_', "-").to_ascii_lowercase();
        let mut parts = normal.split(['-', '.']);
        let primary = parts.next().unwrap_or("");
        let rest: Vec<&str> = parts.collect();
        match primary {
            "en" => Some(Language::En),
            "zh" if !rest.iter().any(|p| matches!(*p, "hant" | "tw" | "hk" | "mo")) => Some(Language::ZhCn),
            _ => None,
        }
    }

    /// What the UI should use: the person's choice when there is one, else the system locale's
    /// language, else English.
    pub fn resolve(choice: Option<Language>, locale: Option<&str>) -> Language {
        choice.or_else(|| locale.and_then(Language::from_code)).unwrap_or(Language::En)
    }
}

/// Reads a `Language` tolerantly: `null`, a value naming no language, or a non-string all read
/// as "follow the system locale" (`None`) instead of failing the whole settings object.
pub fn deserialize_lenient<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Language>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(v.as_str().and_then(Language::from_code))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_round_trip() {
        for l in Language::ALL {
            assert_eq!(Language::from_code(l.code()), Some(l), "{l:?}");
        }
        assert_eq!(Language::from_code("zh_CN.UTF-8"), Some(Language::ZhCn));
        assert_eq!(Language::from_code("zh-Hans"), Some(Language::ZhCn));
        assert_eq!(Language::from_code("zh-Hans-CN"), Some(Language::ZhCn));
        assert_eq!(Language::from_code("en-US"), Some(Language::En));
        assert_eq!(Language::from_code(" EN "), Some(Language::En));
        // Traditional Chinese has no table: English is the honest choice, not a Simplified guess.
        for trad in ["zh-Hant", "zh_TW.UTF-8", "zh-HK", "zh-MO"] {
            assert_eq!(Language::from_code(trad), None, "{trad}");
        }
        for bad in ["", "c", "C.UTF-8", "fr", "de-DE", "12"] {
            assert_eq!(Language::from_code(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_choice_beats_the_locale_and_english_is_the_last_resort() {
        assert_eq!(Language::resolve(Some(Language::En), Some("zh_CN.UTF-8")), Language::En);
        assert_eq!(Language::resolve(Some(Language::ZhCn), Some("en-US")), Language::ZhCn);
        assert_eq!(Language::resolve(None, Some("zh_CN.UTF-8")), Language::ZhCn);
        assert_eq!(Language::resolve(None, Some("en-GB")), Language::En);
        assert_eq!(Language::resolve(None, Some("fr-FR")), Language::En);
        assert_eq!(Language::resolve(None, None), Language::En);
    }

    #[test]
    fn an_odd_stored_value_never_breaks_the_settings() {
        #[derive(Debug, Deserialize)]
        struct Holder {
            #[serde(default, deserialize_with = "deserialize_lenient")]
            language: Option<Language>,
        }
        // `serde_json::Error` has no `PartialEq`, so the case compares the field, not the `Result`.
        let read = |s: &str| serde_json::from_str::<Holder>(s).expect("valid JSON").language;
        assert_eq!(read(r#"{"language":"zh-CN"}"#), Some(Language::ZhCn));
        assert_eq!(read(r#"{"language":"zh_CN.UTF-8"}"#), Some(Language::ZhCn));
        assert_eq!(read(r#"{"language":null}"#), None, "follow the system");
        assert_eq!(read("{}"), None, "absent in an older file");
        assert_eq!(read(r#"{"language":"zh-Hant"}"#), None, "no Traditional table");
        for odd in [r#"{"language":"klingon"}"#, r#"{"language":7}"#, r#"{"language":{"a":1}}"#] {
            assert_eq!(read(odd), None, "{odd}");
        }
    }
}
