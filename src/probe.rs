//! File inspection: ffprobe subprocess, extension matrix, MediaInfo fallback,
//! filename/sidecar corroboration, and the probe cache port (§8, §8.2.1-§8.2.4).

use crate::config::{CheckConfig, Config, LanguageConfig, ProbeConfig};
use crate::evidence::{
    evaluate_verdict, extract_media_info, CheckMode, Corroboration, EvidenceOptions,
    EvidenceSource, ExpectedLanguages, RawMediaInfo, ReasonCode, SidecarEvidence, Verdict,
};
use crate::lang::{normalise_language, ChineseFamily, LangCode, LanguageMap};
use crate::live::LiveState;
use crate::redact::{redact, RedactSet};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::sync::Semaphore;

#[derive(Debug, Error)]
pub enum ProbeError {
    #[error("probe cache error: {0}")]
    Cache(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeOutcome {
    pub verdict: Verdict,
    pub reason: ReasonCode,
    pub evidence_source: EvidenceSource,
    pub audio: Vec<LangCode>,
    pub subtitles: Vec<LangCode>,
    pub corroboration: Option<Corroboration>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeCacheKey {
    pub key: String,
    pub path: String,
    pub size: u64,
    pub mtime_ns: i64,
    pub inode: u64,
    pub ctime_ns: i64,
    pub ffprobe_version: String,
}

impl ProbeCacheKey {
    pub fn as_str(&self) -> &str {
        &self.key
    }
}

fn canonicalize_cached_languages(
    codes: Vec<LangCode>,
    family: ChineseFamily,
    language_map: Option<&LanguageMap>,
) -> Vec<LangCode> {
    let mut canonical = Vec::with_capacity(codes.len());
    for code in codes {
        let mapped =
            normalise_language(&code, family, language_map).unwrap_or_else(|| code.clone());
        if !canonical.contains(&mapped) {
            canonical.push(mapped);
        }
    }
    canonical
}

fn verdict_reason(verdict: Verdict) -> ReasonCode {
    match verdict {
        Verdict::Pass => ReasonCode::Ok,
        Verdict::Fail => ReasonCode::Mismatch,
        Verdict::Unknown | Verdict::SkippedManual => ReasonCode::UndOnly,
    }
}

#[async_trait]
pub trait ProbeCache: Send + Sync {
    async fn probe_cache_get(
        &self,
        key: &ProbeCacheKey,
    ) -> Result<Option<ProbeOutcome>, ProbeError>;
    async fn probe_cache_put(
        &self,
        key: &ProbeCacheKey,
        outcome: &ProbeOutcome,
    ) -> Result<(), ProbeError>;
}

/// Encodes canonical path + size + mtime_ns + inode + ctime_ns + ffprobe
/// version into a stable probe cache key (§13).
pub fn probe_cache_key(
    path: &Path,
    size: u64,
    mtime_ns: i64,
    inode: u64,
    ctime_ns: i64,
    ffprobe_version: &str,
) -> ProbeCacheKey {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let path = canonical.to_string_lossy().into_owned();
    let version = if ffprobe_version.is_empty() {
        "unknown".to_string()
    } else {
        ffprobe_version.to_string()
    };
    let key = format!(
        "{}|{}|{}|{}|{}|{}",
        path, size, mtime_ns, inode, ctime_ns, version
    );
    ProbeCacheKey {
        key,
        path,
        size,
        mtime_ns,
        inode,
        ctime_ns,
        ffprobe_version: version,
    }
}

/// Exact header-only ffprobe invocation arguments (§8.1).
pub fn ffprobe_args(path: &Path) -> Vec<String> {
    vec![
        "-v".to_string(),
        "error".to_string(),
        "-show_entries".to_string(),
        "stream=index,codec_name,codec_type:stream_tags=language,title:stream_disposition=default,forced,hearing_impaired,comment".to_string(),
        "-of".to_string(),
        "json".to_string(),
        "--".to_string(),
        path.to_string_lossy().into_owned(),
    ]
}

/// Closed filename token table (§8.2.4). Whole tokens only; group tokens
/// yield no language code.
pub fn token_language(token: &str, family: ChineseFamily) -> Option<LangCode> {
    let lower = token.trim().to_lowercase();
    let code = match lower.as_str() {
        "english" | "eng" => "en",
        "french" | "fre" | "fra" | "fr" => "fr",
        "german" | "ger" | "deu" | "de" => "de",
        "spanish" | "spa" | "es" => "es",
        "italian" | "ita" | "it" => "it",
        "japanese" | "jpn" | "ja" => "ja",
        "korean" | "kor" | "ko" => "ko",
        "chinese" | "chi" | "zho" | "zh" => "zh",
        "mandarin" | "cmn" => "cmn",
        "cantonese" | "yue" => "yue",
        "russian" | "rus" | "ru" => "ru",
        "portuguese" | "por" | "pt" => "pt",
        "dutch" | "nld" | "nl" => "nl",
        "swedish" | "swe" | "sv" => "sv",
        "norwegian" | "nor" | "no" => "no",
        "danish" | "dan" | "da" => "da",
        "finnish" | "fin" | "fi" => "fi",
        "polish" | "pol" | "pl" => "pl",
        "arabic" | "ara" | "ar" => "ar",
        "hindi" | "hin" | "hi" => "hi",
        "turkish" | "tur" | "tr" => "tr",
        "thai" | "tha" | "th" => "th",
        "vietnamese" | "vie" | "vi" => "vi",
        "indonesian" | "ind" | "id" => "id",
        "dual" | "multi" | "subbed" | "dubbed" | "hardcoded" => return None,
        _ => return None,
    };
    let code = match (code, family) {
        ("cmn" | "yue", ChineseFamily::Macrolanguage) => "zh",
        (code, _) => code,
    };
    Some(code.to_string())
}

/// Queue/release title token extraction (§9.4): every maximal ASCII letter
/// run, whole-segment closed-table match, no anchor.
pub fn title_language_tokens(title: &str, family: ChineseFamily) -> BTreeSet<LangCode> {
    let mut codes = BTreeSet::new();
    for run in title.split(|c: char| !c.is_ascii_alphabetic()) {
        if run.is_empty() {
            continue;
        }
        if let Some(code) = token_language(run, family) {
            codes.insert(code);
        }
    }
    codes
}

fn is_anchor(segment: &str) -> bool {
    if segment.len() == 4
        && segment.bytes().all(|b| b.is_ascii_digit())
        && (segment.starts_with("19") || segment.starts_with("20"))
    {
        return true;
    }
    if let Some(rest) = segment.strip_prefix('s') {
        let (left, right) = match rest.split_once('e') {
            Some((left, right)) => (left, Some(right)),
            None => (rest, None),
        };
        let left_ok =
            !left.is_empty() && left.len() <= 4 && left.bytes().all(|b| b.is_ascii_digit());
        if !left_ok {
            return false;
        }
        return match right {
            Some(right) => {
                !right.is_empty() && right.len() <= 4 && right.bytes().all(|b| b.is_ascii_digit())
            }
            None => true,
        };
    }
    false
}

fn is_token_delimiter(c: char) -> bool {
    c.is_whitespace() || matches!(c, '.' | '_' | '-' | '[' | ']' | '(' | ')')
}

fn split_token_segments(input: &str) -> Vec<String> {
    input
        .split(is_token_delimiter)
        .filter(|segment| !segment.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Scans the §8.2.4 filename region (anchor or hyphen fallback) for
/// whole-segment language tokens.
pub fn filename_tokens_for_path(path: &str, family: ChineseFamily) -> Vec<LangCode> {
    let file_name = match Path::new(path).file_name().and_then(|name| name.to_str()) {
        Some(name) => name,
        None => return Vec::new(),
    };
    let stem = Path::new(file_name)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or(file_name);
    let segments = split_token_segments(stem);
    let scanned: Vec<String> = if let Some(anchor) = segments.iter().position(|seg| is_anchor(seg))
    {
        segments[anchor..].to_vec()
    } else if let Some(pos) = stem.rfind('-') {
        split_token_segments(&stem[pos + 1..])
    } else {
        return Vec::new();
    };
    let mut tokens = Vec::new();
    for segment in scanned {
        if let Some(code) = token_language(&segment, family) {
            if !tokens.contains(&code) {
                tokens.push(code);
            }
        }
    }
    tokens
}

const IN_PROGRESS_SUFFIXES: &[&str] = &[
    ".part",
    ".!qb",
    ".crdownload",
    ".download",
    ".aria2",
    ".!ut",
    ".__!",
    ".tmp",
];

fn has_in_progress_suffix(path: &str) -> bool {
    let lower = path.to_lowercase();
    IN_PROGRESS_SUFFIXES
        .iter()
        .any(|suffix| lower.ends_with(suffix))
}

const SIDECAR_EXTENSIONS: &[&str] = &["srt", "ass", "ssa", "vtt", "sub"];

fn push_unique(list: &mut Vec<LangCode>, code: LangCode) {
    if !list.contains(&code) {
        list.push(code);
    }
}

fn unmapped_prefix(path: &str) -> String {
    let trimmed = path.trim_start_matches('/');
    match trimmed.split('/').next() {
        Some(first) if !first.is_empty() => format!("/{first}"),
        _ => "/".to_string(),
    }
}

fn warn_unmapped_once(arr_path: &str) {
    static WARNED: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let prefix = unmapped_prefix(arr_path);
    let warned = WARNED.get_or_init(|| Mutex::new(HashSet::new()));
    let insert = warned
        .lock()
        .map(|mut set| set.insert(prefix.clone()))
        .unwrap_or(false);
    if insert {
        tracing::warn!(
            path = %arr_path,
            prefix = %prefix,
            "unmapped media path prefix; treating file as path_unreachable"
        );
    }
}

const SPAWN_RETRY_ATTEMPTS: usize = 25;
const SPAWN_RETRY_DELAY: Duration = Duration::from_millis(5);

fn should_retry_spawn(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::ExecutableFileBusy | std::io::ErrorKind::Interrupted
    )
}

fn probe_version_line(path: &Path, timeout: Duration) -> Option<String> {
    let mut attempt = 0usize;
    let mut child = loop {
        match std::process::Command::new(path)
            .arg("-version")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(child) => break child,
            Err(error) if should_retry_spawn(&error) && attempt + 1 < SPAWN_RETRY_ATTEMPTS => {
                attempt += 1;
                std::thread::sleep(SPAWN_RETRY_DELAY);
            }
            Err(_) => return None,
        }
    };
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let output = child.wait_with_output().ok()?;
                let text = String::from_utf8_lossy(&output.stdout);
                let line = text.lines().next()?.trim();
                if line.is_empty() {
                    return None;
                }
                return Some(line.to_string());
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => return None,
        }
    }
}

#[derive(Debug, Deserialize)]
struct FfprobeOutput {
    streams: Vec<FfprobeStream>,
}

#[derive(Debug, Default, Deserialize)]
struct FfprobeStream {
    #[serde(default)]
    codec_type: Option<String>,
    #[serde(default)]
    tags: Option<FfprobeTags>,
    #[serde(default)]
    disposition: Option<FfprobeDisposition>,
}

#[derive(Debug, Default, Deserialize)]
struct FfprobeTags {
    #[serde(default)]
    language: Option<String>,
    #[serde(default)]
    title: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct FfprobeDisposition {
    #[serde(default)]
    default: Option<serde_json::Value>,
    #[serde(default)]
    forced: Option<serde_json::Value>,
    #[serde(default)]
    hearing_impaired: Option<serde_json::Value>,
    #[serde(default)]
    comment: Option<serde_json::Value>,
}

fn flag_is_set(value: &Option<serde_json::Value>) -> bool {
    match value {
        Some(serde_json::Value::Bool(flag)) => *flag,
        Some(serde_json::Value::Number(number)) => number.as_i64() == Some(1),
        _ => false,
    }
}

#[cfg(unix)]
fn stat_components(meta: &std::fs::Metadata) -> (i64, u64, i64) {
    use std::os::unix::fs::MetadataExt;
    let mtime_ns = meta.mtime().saturating_mul(1_000_000_000) + meta.mtime_nsec();
    let ctime_ns = meta.ctime().saturating_mul(1_000_000_000) + meta.ctime_nsec();
    (mtime_ns, meta.ino(), ctime_ns)
}

#[cfg(not(unix))]
fn stat_components(_meta: &std::fs::Metadata) -> (i64, u64, i64) {
    (0, 0, 0)
}

#[cfg(unix)]
fn file_is_readable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o444 != 0
}

#[cfg(not(unix))]
fn file_is_readable(_meta: &std::fs::Metadata) -> bool {
    true
}

pub struct ProbeService {
    baseline_probe: ProbeConfig,
    baseline_language: LanguageConfig,
    baseline_path_map: BTreeMap<String, String>,
    live: Option<Arc<RwLock<LiveState>>>,
    ffprobe_path: PathBuf,
    ffprobe_version: Option<String>,
    semaphore: Mutex<(usize, Arc<Semaphore>)>,
    redactor: Arc<RedactSet>,
}

struct ProbeSnapshot {
    enabled: bool,
    timeout_secs: u64,
    extensions: HashSet<String>,
    evidence_options: EvidenceOptions,
    allow_mediainfo_fallback: bool,
    allow_filename_fallback: bool,
    chinese_family: ChineseFamily,
    path_map: BTreeMap<String, String>,
    concurrency: usize,
}

impl ProbeService {
    /// Attaches the shared redaction set so probe path logs are redacted at
    /// origin as well as by the formatter (§14, AG4).
    pub fn with_redactor(mut self, set: Arc<RedactSet>) -> Self {
        self.redactor = set;
        self
    }

    pub fn with_live_state(mut self, live: Arc<RwLock<LiveState>>) -> Self {
        self.live = Some(live);
        self
    }

    fn snapshot(&self) -> ProbeSnapshot {
        let (probe, language, path_map) = match &self.live {
            Some(live) => {
                let live = live.read().unwrap_or_else(|poisoned| poisoned.into_inner());
                match &live.settings {
                    Some(settings) => (
                        settings.probe.clone(),
                        settings.language.clone(),
                        settings.path_map.clone(),
                    ),
                    None => (
                        self.baseline_probe.clone(),
                        self.baseline_language.clone(),
                        self.baseline_path_map.clone(),
                    ),
                }
            }
            None => (
                self.baseline_probe.clone(),
                self.baseline_language.clone(),
                self.baseline_path_map.clone(),
            ),
        };
        ProbeSnapshot {
            enabled: probe.enabled,
            timeout_secs: probe.timeout_secs.max(1),
            extensions: probe
                .extensions
                .iter()
                .map(|ext| ext.to_lowercase())
                .collect(),
            evidence_options: EvidenceOptions {
                accept_forced_subtitles: language.accept_forced_subtitles,
                accept_hearing_impaired: language.accept_hearing_impaired,
                require_default_stream_match: language.require_default_stream_match,
                chinese_family: language.chinese_family,
            },
            allow_mediainfo_fallback: probe.allow_mediainfo_fallback,
            allow_filename_fallback: probe.allow_filename_fallback,
            chinese_family: language.chinese_family,
            path_map,
            concurrency: probe.concurrency.max(1),
        }
    }

    fn semaphore_for(&self, concurrency: usize) -> Arc<Semaphore> {
        let concurrency = concurrency.max(1);
        let mut guard = self
            .semaphore
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.0 != concurrency {
            *guard = (concurrency, Arc::new(Semaphore::new(concurrency)));
        }
        guard.1.clone()
    }

    pub fn from_config(config: &Config) -> Result<Self, ProbeError> {
        Self::new(&config.probe, &config.language, &config.path_map, None)
    }

    pub fn from_check_config(config: &CheckConfig) -> Result<Self, ProbeError> {
        let mut path_map = BTreeMap::new();
        path_map.insert("/".to_string(), "/".to_string());
        Self::new(&config.probe, &config.language, &path_map, None)
    }

    pub fn new(
        probe: &ProbeConfig,
        language: &LanguageConfig,
        path_map: &BTreeMap<String, String>,
        ffprobe_path: Option<PathBuf>,
    ) -> Result<Self, ProbeError> {
        let ffprobe_path = ffprobe_path.unwrap_or_else(|| PathBuf::from("ffprobe"));
        let timeout_secs = probe.timeout_secs.max(1);
        let ffprobe_version = if probe.enabled {
            probe_version_line(&ffprobe_path, Duration::from_secs(timeout_secs))
        } else {
            None
        };
        let concurrency = probe.concurrency.max(1);
        Ok(ProbeService {
            baseline_probe: probe.clone(),
            baseline_language: language.clone(),
            baseline_path_map: path_map.clone(),
            live: None,
            ffprobe_path,
            ffprobe_version,
            semaphore: Mutex::new((concurrency, Arc::new(Semaphore::new(concurrency)))),
            redactor: Arc::new(RedactSet::empty()),
        })
    }

    pub fn ffprobe_version(&self) -> Option<&str> {
        self.ffprobe_version.as_deref()
    }

    fn has_supported_extension(snapshot: &ProbeSnapshot, arr_path: &str) -> bool {
        match Path::new(arr_path).extension().and_then(|ext| ext.to_str()) {
            Some(ext) => snapshot.extensions.contains(&ext.to_lowercase()),
            None => false,
        }
    }

    pub async fn inspect(
        &self,
        cache: Option<Arc<dyn ProbeCache>>,
        arr_path: &str,
        media_info: Option<&RawMediaInfo>,
        expected: &ExpectedLanguages,
        mode: CheckMode,
        language_map: Option<&LanguageMap>,
    ) -> ProbeOutcome {
        let snapshot = self.snapshot();
        if has_in_progress_suffix(arr_path) {
            return self.finalize(
                &snapshot,
                Verdict::Unknown,
                ReasonCode::DownloadInProgress,
                EvidenceSource::None,
                Vec::new(),
                Vec::new(),
                arr_path,
                None,
                language_map,
            );
        }
        if !Self::has_supported_extension(&snapshot, arr_path) {
            return self.finalize(
                &snapshot,
                Verdict::Unknown,
                ReasonCode::UnsupportedExtension,
                EvidenceSource::None,
                Vec::new(),
                Vec::new(),
                arr_path,
                None,
                language_map,
            );
        }
        if !snapshot.enabled {
            return self.unusable_outcome(
                &snapshot,
                ReasonCode::ProbeDisabled,
                arr_path,
                None,
                media_info,
                expected,
                mode,
                language_map,
            );
        }

        let mapped = match crate::config::map_media_path(&snapshot.path_map, arr_path) {
            Some(mapped) => mapped,
            None => {
                warn_unmapped_once(&redact(arr_path, &self.redactor));
                return self.unusable_outcome(
                    &snapshot,
                    ReasonCode::PathUnreachable,
                    arr_path,
                    None,
                    media_info,
                    expected,
                    mode,
                    language_map,
                );
            }
        };
        let meta = match tokio::fs::metadata(&mapped).await {
            Ok(meta) if meta.is_file() && file_is_readable(&meta) => meta,
            _ => {
                return self.unusable_outcome(
                    &snapshot,
                    ReasonCode::PathUnreachable,
                    arr_path,
                    Some(Path::new(&mapped)),
                    media_info,
                    expected,
                    mode,
                    language_map,
                );
            }
        };
        if tokio::fs::File::open(&mapped).await.is_err() {
            return self.unusable_outcome(
                &snapshot,
                ReasonCode::PathUnreachable,
                arr_path,
                Some(Path::new(&mapped)),
                media_info,
                expected,
                mode,
                language_map,
            );
        }

        let canonical = std::fs::canonicalize(&mapped).unwrap_or_else(|_| PathBuf::from(&mapped));
        let (mtime_ns, inode, ctime_ns) = stat_components(&meta);
        let cache_key = probe_cache_key(
            &canonical,
            meta.len(),
            mtime_ns,
            inode,
            ctime_ns,
            self.ffprobe_version.as_deref().unwrap_or("unknown"),
        );
        if let Some(cache) = cache.as_ref() {
            match cache.probe_cache_get(&cache_key).await {
                Ok(Some(mut outcome)) => {
                    // The cache key covers file identity only. Canonicalise
                    // legacy cached codes, then re-evaluate the stream
                    // languages against the current expected set and check
                    // mode so live overrides apply.
                    outcome.audio = canonicalize_cached_languages(
                        outcome.audio,
                        snapshot.chinese_family,
                        language_map,
                    );
                    outcome.subtitles = canonicalize_cached_languages(
                        outcome.subtitles,
                        snapshot.chinese_family,
                        language_map,
                    );
                    let verdict = evaluate_verdict(
                        &outcome.audio,
                        &outcome.subtitles,
                        expected,
                        mode,
                        snapshot.chinese_family,
                    );
                    outcome.verdict = verdict;
                    outcome.reason = verdict_reason(verdict);
                    return outcome;
                }
                Ok(None) => {}
                Err(err) => {
                    tracing::warn!(error = %err, "probe cache get failed; probing directly");
                }
            }
        }

        let mut parsed_outcome: Option<ProbeOutcome> = None;
        let outcome = match self.run_ffprobe(&snapshot, &mapped).await {
            ProbeRun::Parsed(streams) => {
                let (audio, subtitles) = self.filter_streams(&snapshot, streams, language_map);
                let verdict =
                    evaluate_verdict(&audio, &subtitles, expected, mode, snapshot.chinese_family);
                let reason = verdict_reason(verdict);
                let outcome = self.finalize(
                    &snapshot,
                    verdict,
                    reason,
                    EvidenceSource::Probe,
                    audio,
                    subtitles,
                    arr_path,
                    Some(Path::new(&mapped)),
                    language_map,
                );
                parsed_outcome = Some(outcome.clone());
                outcome
            }
            ProbeRun::Failed(reason) => self.finalize(
                &snapshot,
                Verdict::Unknown,
                reason,
                EvidenceSource::None,
                Vec::new(),
                Vec::new(),
                arr_path,
                Some(Path::new(&mapped)),
                language_map,
            ),
        };

        if let (Some(outcome), Some(cache)) = (parsed_outcome.as_ref(), cache.as_ref()) {
            if let Err(err) = cache.probe_cache_put(&cache_key, outcome).await {
                tracing::warn!(error = %err, "probe cache put failed");
            }
        }
        outcome
    }

    #[allow(clippy::too_many_arguments)]
    fn unusable_outcome(
        &self,
        snapshot: &ProbeSnapshot,
        base_reason: ReasonCode,
        arr_path: &str,
        scan_path: Option<&Path>,
        media_info: Option<&RawMediaInfo>,
        expected: &ExpectedLanguages,
        mode: CheckMode,
        language_map: Option<&LanguageMap>,
    ) -> ProbeOutcome {
        if !snapshot.allow_mediainfo_fallback {
            return self.finalize(
                snapshot,
                Verdict::Unknown,
                ReasonCode::MediainfoDisabled,
                EvidenceSource::None,
                Vec::new(),
                Vec::new(),
                arr_path,
                scan_path,
                language_map,
            );
        }
        if let Some(raw) = media_info {
            let evidence = extract_media_info(raw, &snapshot.evidence_options, language_map);
            if evidence.has_evidence() {
                let verdict = evaluate_verdict(
                    &evidence.audio,
                    &evidence.subtitles,
                    expected,
                    mode,
                    snapshot.chinese_family,
                );
                let reason = match verdict {
                    Verdict::Pass => ReasonCode::OkMediainfo,
                    Verdict::Fail => ReasonCode::MismatchMediainfo,
                    Verdict::Unknown | Verdict::SkippedManual => ReasonCode::UndOnly,
                };
                return self.finalize(
                    snapshot,
                    verdict,
                    reason,
                    EvidenceSource::Mediainfo,
                    evidence.audio,
                    evidence.subtitles,
                    arr_path,
                    scan_path,
                    language_map,
                );
            }
        }
        self.finalize(
            snapshot,
            Verdict::Unknown,
            base_reason,
            EvidenceSource::None,
            Vec::new(),
            Vec::new(),
            arr_path,
            scan_path,
            language_map,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize(
        &self,
        snapshot: &ProbeSnapshot,
        verdict: Verdict,
        reason: ReasonCode,
        evidence_source: EvidenceSource,
        audio: Vec<LangCode>,
        subtitles: Vec<LangCode>,
        arr_path: &str,
        scan_path: Option<&Path>,
        language_map: Option<&LanguageMap>,
    ) -> ProbeOutcome {
        let corroboration = if snapshot.allow_filename_fallback {
            let filename_tokens = filename_tokens_for_path(arr_path, snapshot.chinese_family);
            if filename_tokens.len() > 1 {
                tracing::info!(
                    detail = "filename_conflict",
                    filename_tokens = ?filename_tokens,
                    path = %redact(arr_path, &self.redactor),
                    "conflicting language tokens in filename"
                );
            }
            let scan_target = scan_path
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(arr_path));
            let sidecars = self.scan_sidecars(&scan_target, snapshot.chinese_family, language_map);
            Some(Corroboration {
                filename_tokens,
                sidecars,
            })
        } else {
            None
        };
        ProbeOutcome {
            verdict,
            reason,
            evidence_source,
            audio,
            subtitles,
            corroboration,
        }
    }

    fn scan_sidecars(
        &self,
        media_path: &Path,
        family: ChineseFamily,
        language_map: Option<&LanguageMap>,
    ) -> Vec<SidecarEvidence> {
        let media_file = match media_path.file_name().and_then(|name| name.to_str()) {
            Some(name) => name,
            None => return Vec::new(),
        };
        let media_stem = match Path::new(media_file)
            .file_stem()
            .and_then(|stem| stem.to_str())
        {
            Some(stem) => stem,
            None => return Vec::new(),
        };
        let Some(parent) = media_path.parent() else {
            return Vec::new();
        };
        let mut sidecars = Vec::new();
        scan_sidecar_dir(parent, media_stem, family, language_map, &mut sidecars);
        scan_sidecar_dir(
            &parent.join("Subs"),
            media_stem,
            family,
            language_map,
            &mut sidecars,
        );
        sidecars
    }

    async fn run_ffprobe(&self, snapshot: &ProbeSnapshot, mapped_path: &str) -> ProbeRun {
        let permit = match self
            .semaphore_for(snapshot.concurrency)
            .acquire_owned()
            .await
        {
            Ok(permit) => permit,
            Err(_) => return ProbeRun::Failed(ReasonCode::ProbeFailed),
        };
        let args = ffprobe_args(Path::new(mapped_path));
        let mut command = tokio::process::Command::new(&self.ffprobe_path);
        command
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut attempt = 0usize;
        let child = loop {
            match command.spawn() {
                Ok(child) => break child,
                Err(err) if should_retry_spawn(&err) && attempt + 1 < SPAWN_RETRY_ATTEMPTS => {
                    attempt += 1;
                    tokio::time::sleep(SPAWN_RETRY_DELAY).await;
                }
                Err(err) => {
                    let _permit = permit;
                    return if err.kind() == std::io::ErrorKind::NotFound {
                        ProbeRun::Failed(ReasonCode::ProbeUnavailable)
                    } else {
                        ProbeRun::Failed(ReasonCode::ProbeFailed)
                    };
                }
            }
        };
        let timeout = Duration::from_secs(snapshot.timeout_secs);
        let output = match tokio::time::timeout(timeout, child.wait_with_output()).await {
            Err(_) => {
                let _permit = permit;
                return ProbeRun::Failed(ReasonCode::ProbeTimeout);
            }
            Ok(Err(_)) => {
                let _permit = permit;
                return ProbeRun::Failed(ReasonCode::ProbeFailed);
            }
            Ok(Ok(output)) => output,
        };
        drop(permit);
        if !output.status.success() {
            return ProbeRun::Failed(ReasonCode::ProbeFailed);
        }
        let parsed: FfprobeOutput = match serde_json::from_slice(&output.stdout) {
            Ok(parsed) => parsed,
            Err(_) => return ProbeRun::Failed(ReasonCode::ProbeFailed),
        };
        ProbeRun::Parsed(parsed.streams)
    }

    fn filter_streams(
        &self,
        snapshot: &ProbeSnapshot,
        streams: Vec<FfprobeStream>,
        language_map: Option<&LanguageMap>,
    ) -> (Vec<LangCode>, Vec<LangCode>) {
        let opts = &snapshot.evidence_options;
        let mut audio = Vec::new();
        let mut subtitles = Vec::new();
        for stream in streams {
            let codec_type = match stream.codec_type.as_deref() {
                Some(kind) => kind,
                None => continue,
            };
            let disposition = stream.disposition.unwrap_or_default();
            let tags = stream.tags.unwrap_or_default();
            if codec_type.eq_ignore_ascii_case("audio") {
                let commentary = flag_is_set(&disposition.comment)
                    || tags
                        .title
                        .as_deref()
                        .map(|title| title.to_lowercase().contains("commentary"))
                        .unwrap_or(false);
                if commentary {
                    continue;
                }
                if opts.require_default_stream_match && !flag_is_set(&disposition.default) {
                    continue;
                }
                if let Some(code) = tags
                    .language
                    .as_deref()
                    .and_then(|raw| normalise_language(raw, snapshot.chinese_family, language_map))
                {
                    push_unique(&mut audio, code);
                }
            } else if codec_type.eq_ignore_ascii_case("subtitle") {
                if flag_is_set(&disposition.forced) && !opts.accept_forced_subtitles {
                    continue;
                }
                if flag_is_set(&disposition.hearing_impaired) && !opts.accept_hearing_impaired {
                    continue;
                }
                if opts.require_default_stream_match && !flag_is_set(&disposition.default) {
                    continue;
                }
                if let Some(code) = tags
                    .language
                    .as_deref()
                    .and_then(|raw| normalise_language(raw, snapshot.chinese_family, language_map))
                {
                    push_unique(&mut subtitles, code);
                }
            }
        }
        (audio, subtitles)
    }
}

enum ProbeRun {
    Parsed(Vec<FfprobeStream>),
    Failed(ReasonCode),
}

fn scan_sidecar_dir(
    dir: &Path,
    media_stem: &str,
    family: ChineseFamily,
    language_map: Option<&LanguageMap>,
    out: &mut Vec<SidecarEvidence>,
) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return,
    };
    let mut names: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(_) => continue,
        };
        if !file_type.is_file() {
            continue;
        }
        if let Some(name) = entry.file_name().to_str() {
            names.push(name.to_string());
        }
    }
    names.sort();
    let prefix = format!("{}.", media_stem);
    for name in names {
        let path = Path::new(&name);
        let ext = match path.extension().and_then(|ext| ext.to_str()) {
            Some(ext) => ext.to_lowercase(),
            None => continue,
        };
        if !SIDECAR_EXTENSIONS.contains(&ext.as_str()) {
            continue;
        }
        let stem = match path.file_stem().and_then(|stem| stem.to_str()) {
            Some(stem) => stem,
            None => continue,
        };
        if !stem.starts_with(&prefix) {
            continue;
        }
        let suffix = &stem[prefix.len()..];
        if suffix.is_empty() {
            continue;
        }
        let parts: Vec<&str> = suffix.split('.').filter(|part| !part.is_empty()).collect();
        if parts.is_empty() {
            continue;
        }
        let language_segment =
            if parts.len() >= 2 && parts[parts.len() - 1].eq_ignore_ascii_case("forced") {
                parts[parts.len() - 2]
            } else {
                parts[parts.len() - 1]
            };
        if let Some(language) = normalise_language(language_segment, family, language_map) {
            out.push(SidecarEvidence {
                file: name,
                language,
            });
        }
    }
}
