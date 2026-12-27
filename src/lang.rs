//! ISO 639/BCP-47 language normalisation and Chinese match matrices (§8.6).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// A normalised language code, e.g. `en`, `zh`, `zh-hans`, `cmn`.
pub type LangCode = String;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChineseFamily {
    #[default]
    Macrolanguage,
    Strict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MatchClass {
    Match,
    NoMatch,
    Unknown,
}

/// Per-instance runtime name map built from `GET /api/v3/language` entries.
#[derive(Debug, Clone, Default)]
pub struct LanguageMap {
    by_name: HashMap<String, String>,
    by_id: HashMap<i64, String>,
}

impl LanguageMap {
    pub(crate) fn name_for_id(&self, id: i64) -> Option<&str> {
        self.by_id.get(&id).map(String::as_str)
    }

    pub(crate) fn name_for_name(&self, lower_name: &str) -> Option<&str> {
        self.by_name.get(lower_name).map(String::as_str)
    }
}

pub fn language_map_from_entries(entries: &[(i64, String)], family: ChineseFamily) -> LanguageMap {
    // `family` does not change the stored entries: resolution re-applies the
    // caller's family at lookup time, so one map shape serves both families.
    let _ = family;
    let mut map = LanguageMap::default();
    for (id, name) in entries {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            continue;
        }
        map.by_name
            .insert(trimmed.to_lowercase(), trimmed.to_string());
        map.by_id.insert(*id, trimmed.to_string());
    }
    map
}

/// Static ISO 639-1 / 639-2 B / 639-2 T code table (spec §8.6).
/// Maps a lowercased primary subtag to its canonical base code, with no
/// Chinese-family folding applied yet.
fn code_table_canonical(primary: &str) -> Option<&'static str> {
    Some(match primary {
        "en" | "eng" => "en",
        "zh" | "chi" | "zho" => "zh",
        "cmn" => "cmn",
        "yue" => "yue",
        "ja" | "jpn" => "ja",
        "ko" | "kor" => "ko",
        "de" | "ger" | "deu" => "de",
        "fr" | "fre" | "fra" => "fr",
        "es" | "spa" => "es",
        "ru" | "rus" => "ru",
        "it" | "ita" => "it",
        "pt" | "por" => "pt",
        "nl" | "dut" | "nld" => "nl",
        "sv" | "swe" => "sv",
        "no" | "nor" | "nb" | "nob" | "nn" | "nno" => "no",
        "da" | "dan" => "da",
        "fi" | "fin" => "fi",
        "pl" | "pol" => "pl",
        "ro" | "ron" | "rum" => "ro",
        "fa" | "fas" | "per" => "fa",
        "cs" | "ces" | "cze" => "cs",
        "el" | "ell" | "gre" => "el",
        "he" | "heb" => "he",
        "hu" | "hun" => "hu",
        "ar" | "ara" => "ar",
        "hi" | "hin" => "hi",
        "tr" | "tur" => "tr",
        "th" | "tha" => "th",
        "vi" | "vie" => "vi",
        "id" | "ind" => "id",
        _ => return None,
    })
}

/// Closed static full-name table (spec §8.6). Input must be lowercased.
fn static_name_code(lower_name: &str, family: ChineseFamily) -> Option<LangCode> {
    let code = match lower_name {
        "english" => "en",
        "chinese" => "zh",
        "mandarin" => {
            return Some(match family {
                ChineseFamily::Macrolanguage => "zh".to_string(),
                ChineseFamily::Strict => "cmn".to_string(),
            })
        }
        "cantonese" => {
            return Some(match family {
                ChineseFamily::Macrolanguage => "zh".to_string(),
                ChineseFamily::Strict => "yue".to_string(),
            })
        }
        "japanese" => "ja",
        "korean" => "ko",
        "german" => "de",
        "french" => "fr",
        "spanish" => "es",
        "russian" => "ru",
        "italian" => "it",
        "portuguese" => "pt",
        "dutch" => "nl",
        "swedish" => "sv",
        "norwegian" | "norwegian bokmal" | "norwegian bokmål" | "norwegian nynorsk" => "no",
        "danish" => "da",
        "finnish" => "fi",
        "polish" => "pl",
        "romanian" => "ro",
        "persian" | "farsi" => "fa",
        "czech" => "cs",
        "greek" => "el",
        "hebrew" => "he",
        "hungarian" => "hu",
        "arabic" => "ar",
        "hindi" => "hi",
        "turkish" => "tr",
        "thai" => "th",
        "vietnamese" => "vi",
        "indonesian" => "id",
        _ => return None,
    };
    Some(code.to_string())
}

fn is_und_or_mul(primary: &str) -> bool {
    primary == "und" || primary == "mul"
}

/// Splits a lowercased tag into (primary, script). Script is the first
/// 4-letter alphabetic subtag after the primary (`zh-Hans`); region and
/// other subtags are ignored for matching.
fn split_tag(lower_tag: &str) -> Option<(String, Option<String>)> {
    let tag = lower_tag.trim().replace('_', "-");
    let mut parts = tag.split('-');
    let primary = parts.next()?.to_string();
    if primary.is_empty() {
        return None;
    }
    let script = parts
        .find(|p| p.len() == 4 && p.chars().all(|c| c.is_ascii_alphabetic()))
        .map(|s| s.to_string());
    Some((primary, script))
}

/// Applies the code table and Chinese-family folding to a primary subtag,
/// preserving a script subtag only for Chinese codes.
fn fold_code(primary: &str, script: Option<String>, family: ChineseFamily) -> LangCode {
    let mut base = code_table_canonical(primary).unwrap_or(primary).to_string();
    if family == ChineseFamily::Macrolanguage && (base == "cmn" || base == "yue") {
        base = "zh".to_string();
    }
    if base == "zh" || base == "cmn" || base == "yue" {
        if let Some(script) = script {
            return format!("{base}-{script}");
        }
    }
    base
}

pub fn normalise_language(
    raw: &str,
    family: ChineseFamily,
    map: Option<&LanguageMap>,
) -> Option<LangCode> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_lowercase();
    if lower == "any" || lower == "original" {
        return None;
    }
    let (primary, script) = split_tag(&lower)?;
    if is_und_or_mul(&primary) {
        return None;
    }
    let has_hyphen = lower.contains('-') || lower.contains('_');
    if has_hyphen {
        if primary.len() <= 3 && primary.chars().all(|c| c.is_ascii_alphabetic()) {
            return Some(fold_code(&primary, script, family));
        }
        // e.g. a full name used as a primary subtag: resolve as a name.
        if let Some(code) = static_name_code(&primary, family) {
            return Some(code);
        }
        if let Some(map) = map {
            if let Some(entry_name) = map.name_for_name(&primary) {
                return static_name_code(&entry_name.to_lowercase(), family);
            }
        }
        return None;
    }
    let is_alpha = trimmed.chars().all(|c| c.is_ascii_alphabetic());
    if is_alpha && trimmed.chars().count() <= 3 {
        // Code normalisation first (§8.6 rule 1).
        return Some(fold_code(&lower, None, family));
    }
    // Name resolution (§8.6 rule 2): static table first, then runtime map.
    if let Some(code) = static_name_code(&lower, family) {
        return Some(code);
    }
    if let Some(map) = map {
        if let Some(entry_name) = map.name_for_name(&lower) {
            return static_name_code(&entry_name.to_lowercase(), family);
        }
    }
    None
}

/// Config validation variant (§11): like `normalise_language` without a
/// runtime map, but unknown codes and names are rejected instead of passing.
/// `und`/`mul`/`Any`/`Original` are rejected.
pub fn normalise_config_language(raw: &str, family: ChineseFamily) -> Option<LangCode> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_lowercase();
    if lower == "any" || lower == "original" {
        return None;
    }
    let (primary, _script) = split_tag(&lower)?;
    if is_und_or_mul(&primary) {
        return None;
    }
    let has_hyphen = lower.contains('-') || lower.contains('_');
    let is_alpha = trimmed.chars().all(|c| c.is_ascii_alphabetic());
    if has_hyphen {
        if primary.len() <= 3 && code_table_canonical(&primary).is_some() {
            return normalise_language(trimmed, family, None);
        }
        if static_name_code(&primary, family).is_some() {
            return static_name_code(&primary, family);
        }
        return None;
    }
    if is_alpha && trimmed.chars().count() <= 3 {
        if code_table_canonical(&lower).is_some() {
            return normalise_language(trimmed, family, None);
        }
        return None;
    }
    static_name_code(&lower, family)
}

/// Parses a code for matching: canonical base primary (no family folding)
/// plus an optional script subtag. `und`/`mul`/empty yield `None`.
fn parse_for_match(code: &str) -> Option<(String, Option<String>)> {
    let lower = code.trim().to_lowercase();
    if lower.is_empty() {
        return None;
    }
    let (primary, script) = split_tag(&lower)?;
    if is_und_or_mul(&primary) {
        return None;
    }
    let base = code_table_canonical(&primary)
        .unwrap_or(&primary)
        .to_string();
    Some((base, script))
}

fn is_chinese_base(base: &str) -> bool {
    base == "zh" || base == "cmn" || base == "yue"
}

pub fn language_matches(
    expected: &LangCode,
    stream: Option<&LangCode>,
    family: ChineseFamily,
) -> MatchClass {
    let Some(stream) = stream else {
        return MatchClass::Unknown;
    };
    let Some((exp_base, exp_script)) = parse_for_match(expected) else {
        return MatchClass::Unknown;
    };
    let Some((stream_base, stream_script)) = parse_for_match(stream) else {
        return MatchClass::Unknown;
    };
    if exp_base == stream_base {
        if is_chinese_base(&exp_base) {
            return match (&exp_script, &stream_script) {
                (Some(exp_script), Some(stream_script)) => {
                    if exp_script == stream_script {
                        MatchClass::Match
                    } else {
                        MatchClass::NoMatch
                    }
                }
                (Some(_), None) => match family {
                    ChineseFamily::Macrolanguage => MatchClass::Match,
                    // Strict: a no-script stream never matches a scripted
                    // expected, for every Chinese-family base (§8.6).
                    ChineseFamily::Strict => MatchClass::NoMatch,
                },
                _ => MatchClass::Match,
            };
        }
        // Non-Chinese: script/region subtags do not affect matching.
        return MatchClass::Match;
    }
    // Primary subtags differ.
    if !(is_chinese_base(&exp_base) && is_chinese_base(&stream_base)) {
        return MatchClass::NoMatch;
    }
    match family {
        // `zh`, `zho`, `chi`, `cmn`, `yue` all count as Chinese; a scripted
        // stream still never matches a differently scripted expected.
        ChineseFamily::Macrolanguage => match (&exp_script, &stream_script) {
            (Some(exp_script), Some(stream_script)) if exp_script != stream_script => {
                MatchClass::NoMatch
            }
            _ => MatchClass::Match,
        },
        // `cmn` and `yue` are distinct codes and never match a `zh*` expected.
        ChineseFamily::Strict => MatchClass::NoMatch,
    }
}
