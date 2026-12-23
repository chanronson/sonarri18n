//! Shared evidence contract: verdicts, reason codes, the *arr MediaInfo
//! parser (§8.2.2), and the pure §9.1 verdict evaluation.

use crate::lang::{
    language_matches, normalise_language, ChineseFamily, LangCode, LanguageMap, MatchClass,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Verdict {
    Pass,
    Fail,
    Unknown,
    SkippedManual,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckMode {
    Audio,
    Subtitles,
    #[default]
    Any,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EvidenceSource {
    Probe,
    Mediainfo,
    None,
}

/// Canonical verdict reason codes (§8.2.1). Serialisation is exact snake_case.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasonCode {
    Ok,
    OkMediainfo,
    Mismatch,
    MismatchMediainfo,
    NoExpectedLanguage,
    ManualImport,
    PathUnreachable,
    ProbeDisabled,
    MediainfoDisabled,
    ProbeTimeout,
    ProbeFailed,
    ProbeUnavailable,
    DownloadInProgress,
    UnsupportedExtension,
    UndOnly,
    QueueGuardPersistent,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpectedLanguages {
    pub codes: BTreeSet<LangCode>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceOptions {
    pub accept_forced_subtitles: bool,
    pub accept_hearing_impaired: bool,
    pub require_default_stream_match: bool,
    pub chinese_family: ChineseFamily,
}

impl Default for EvidenceOptions {
    fn default() -> Self {
        EvidenceOptions {
            accept_forced_subtitles: false,
            accept_hearing_impaired: true,
            require_default_stream_match: false,
            chinese_family: ChineseFamily::Macrolanguage,
        }
    }
}

/// Corroboration annotation (§8.2.1): sibling field, never replaces `reason`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Corroboration {
    pub filename_tokens: Vec<LangCode>,
    pub sidecars: Vec<SidecarEvidence>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarEvidence {
    pub file: String,
    pub language: LangCode,
}

/// A language list field in either string or array encoding (§8.2.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RawLanguageList {
    Single(String),
    Multiple(Vec<String>),
}

impl RawLanguageList {
    fn items(&self) -> Vec<&str> {
        match self {
            RawLanguageList::Single(s) => vec![s.as_str()],
            RawLanguageList::Multiple(items) => items.iter().map(String::as_str).collect(),
        }
    }
}

/// A structured stream `language` value: a string code, a numeric id, or an
/// `{id, name}` object (§8.2.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RawStreamLanguage {
    Code(String),
    Id(i64),
    Object {
        #[serde(default)]
        id: Option<i64>,
        #[serde(default)]
        name: Option<String>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawStream {
    #[serde(default)]
    pub language: Option<RawStreamLanguage>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub forced: bool,
    #[serde(default, rename = "hearingImpaired", alias = "hearing_impaired")]
    pub hearing_impaired: bool,
}

/// Tolerant *arr MediaInfo shape (§8.2.2): accepts slash-joined strings,
/// string arrays, and structured stream arrays. Null/absent/empty fields
/// mean no evidence for that scope.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RawMediaInfo {
    #[serde(default, rename = "audioLanguages", alias = "audio_languages")]
    pub audio_languages: Option<RawLanguageList>,
    #[serde(default)]
    pub subtitles: Option<RawLanguageList>,
    #[serde(default, rename = "audioStreams", alias = "audio_streams")]
    pub audio_streams: Option<Vec<RawStream>>,
    #[serde(default, rename = "subtitleStreams", alias = "subtitle_streams")]
    pub subtitle_streams: Option<Vec<RawStream>>,
}

/// Normalised MediaInfo evidence extracted from a `RawMediaInfo`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaInfoEvidence {
    pub audio: Vec<LangCode>,
    pub subtitles: Vec<LangCode>,
}

impl MediaInfoEvidence {
    pub fn has_evidence(&self) -> bool {
        !self.audio.is_empty() || !self.subtitles.is_empty()
    }
}

fn push_unique(list: &mut Vec<LangCode>, code: LangCode) {
    if !list.contains(&code) {
        list.push(code);
    }
}

/// Splits a string encoding on `/`, trims, drops empty items, normalises
/// each item (§8.2.2 parsing rules).
fn push_normalised_items(
    list: &mut Vec<LangCode>,
    values: &[&str],
    family: ChineseFamily,
    map: Option<&LanguageMap>,
) {
    for value in values {
        for item in value.split('/') {
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            if let Some(code) = normalise_language(item, family, map) {
                push_unique(list, code);
            }
        }
    }
}

fn resolve_stream_language(
    language: &RawStreamLanguage,
    family: ChineseFamily,
    map: Option<&LanguageMap>,
) -> Option<LangCode> {
    match language {
        RawStreamLanguage::Code(code) => {
            let trimmed = code.trim();
            if trimmed.is_empty() {
                return None;
            }
            // A stream language string may itself be slash-joined; take the
            // first resolvable item.
            for item in trimmed.split('/') {
                let item = item.trim();
                if !item.is_empty() {
                    if let Some(code) = normalise_language(item, family, map) {
                        return Some(code);
                    }
                }
            }
            None
        }
        RawStreamLanguage::Id(id) => {
            let name = map.and_then(|m| m.name_for_id(*id))?;
            normalise_language(name, family, map)
        }
        RawStreamLanguage::Object { id, name } => {
            // Resolve `id` via the runtime map first, then normalise the
            // resulting name (§8.2.2); fall back to a literal `name`.
            if let Some(id) = id {
                if let Some(map_ref) = map {
                    if let Some(mapped_name) = map_ref.name_for_id(*id) {
                        if let Some(code) = normalise_language(mapped_name, family, map) {
                            return Some(code);
                        }
                    }
                }
            }
            let name = name.as_deref()?;
            normalise_language(name, family, map)
        }
    }
}

fn is_commentary_title(title: Option<&str>) -> bool {
    title
        .map(|t| t.to_lowercase().contains("commentary"))
        .unwrap_or(false)
}

pub fn extract_media_info(
    raw: &RawMediaInfo,
    opts: &EvidenceOptions,
    map: Option<&LanguageMap>,
) -> MediaInfoEvidence {
    // `require_default_stream_match` is ignored for MediaInfo evidence
    // (§8.2.2): MediaInfo carries no default-stream flag.
    let family = opts.chinese_family;
    let mut evidence = MediaInfoEvidence::default();

    if let Some(list) = &raw.audio_languages {
        push_normalised_items(&mut evidence.audio, &list.items(), family, map);
    }
    if let Some(streams) = &raw.audio_streams {
        for stream in streams {
            if is_commentary_title(stream.title.as_deref()) {
                continue;
            }
            if let Some(language) = &stream.language {
                if let Some(code) = resolve_stream_language(language, family, map) {
                    push_unique(&mut evidence.audio, code);
                }
            }
        }
    }

    if let Some(list) = &raw.subtitles {
        push_normalised_items(&mut evidence.subtitles, &list.items(), family, map);
    }
    if let Some(streams) = &raw.subtitle_streams {
        for stream in streams {
            if stream.forced && !opts.accept_forced_subtitles {
                continue;
            }
            if stream.hearing_impaired && !opts.accept_hearing_impaired {
                continue;
            }
            if let Some(language) = &stream.language {
                if let Some(code) = resolve_stream_language(language, family, map) {
                    push_unique(&mut evidence.subtitles, code);
                }
            }
        }
    }

    evidence
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScopeClass {
    Match,
    Wrong,
    Unknown,
}

fn is_known_code(code: &LangCode) -> bool {
    let lower = code.trim().to_lowercase();
    let primary = lower.split('-').next().unwrap_or("");
    !primary.is_empty() && primary != "und" && primary != "mul"
}

fn classify_scope(
    scope: &[LangCode],
    expected: &ExpectedLanguages,
    family: ChineseFamily,
) -> ScopeClass {
    let mut has_known = false;
    for stream in scope {
        if !is_known_code(stream) {
            continue;
        }
        has_known = true;
        for expected_code in &expected.codes {
            if language_matches(expected_code, Some(stream), family) == MatchClass::Match {
                return ScopeClass::Match;
            }
        }
    }
    if has_known {
        ScopeClass::Wrong
    } else {
        ScopeClass::Unknown
    }
}

/// Applies the §9.1 M/W/U verdict table to pre-filtered in-scope language
/// lists. Callers apply commentary/forced/hearing-impaired/default
/// exclusions (§9.2) before calling; this function never sees dispositions.
pub fn evaluate_verdict(
    audio: &[LangCode],
    subtitles: &[LangCode],
    expected: &ExpectedLanguages,
    mode: CheckMode,
    family: ChineseFamily,
) -> Verdict {
    if expected.codes.is_empty() {
        return Verdict::Unknown;
    }
    let audio_class = classify_scope(audio, expected, family);
    let subtitle_class = classify_scope(subtitles, expected, family);
    match mode {
        CheckMode::Audio => match audio_class {
            ScopeClass::Match => Verdict::Pass,
            ScopeClass::Wrong => Verdict::Fail,
            ScopeClass::Unknown => Verdict::Unknown,
        },
        CheckMode::Subtitles => match subtitle_class {
            ScopeClass::Match => Verdict::Pass,
            ScopeClass::Wrong => Verdict::Fail,
            ScopeClass::Unknown => Verdict::Unknown,
        },
        CheckMode::Any => {
            if audio_class == ScopeClass::Match || subtitle_class == ScopeClass::Match {
                Verdict::Pass
            } else if audio_class == ScopeClass::Wrong || subtitle_class == ScopeClass::Wrong {
                Verdict::Fail
            } else {
                Verdict::Unknown
            }
        }
        CheckMode::All => {
            if audio_class == ScopeClass::Wrong || subtitle_class == ScopeClass::Wrong {
                Verdict::Fail
            } else if audio_class == ScopeClass::Match && subtitle_class == ScopeClass::Match {
                Verdict::Pass
            } else {
                Verdict::Unknown
            }
        }
    }
}
