use async_trait::async_trait;
use sonarri18n::config::{CheckConfig, Config, LanguageConfig, ProbeConfig};
use sonarri18n::evidence::{
    CheckMode, EvidenceSource, ExpectedLanguages, RawMediaInfo, ReasonCode, Verdict,
};
use sonarri18n::probe::{
    probe_cache_key, ProbeCache, ProbeCacheKey, ProbeError, ProbeOutcome, ProbeService,
};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

fn expected(codes: &[&str]) -> ExpectedLanguages {
    ExpectedLanguages {
        codes: codes.iter().map(|c| (*c).to_string()).collect(),
    }
}

fn path_map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

fn service(
    probe: ProbeConfig,
    language: LanguageConfig,
    map: BTreeMap<String, String>,
    ffprobe: Option<PathBuf>,
) -> ProbeService {
    ProbeService::new(&probe, &language, &map, ffprobe).unwrap()
}

fn make_mkv(dir: &Path, name: &str, audio_lang: Option<&str>, subtitle_lang: Option<&str>) {
    let out = dir.join(name);
    let mut cmd = std::process::Command::new("ffmpeg");
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-y",
        "-f",
        "lavfi",
        "-i",
        "anullsrc=channel_layout=mono:sample_rate=8000",
    ]);
    let srt_path = dir.join("gen.srt");
    if subtitle_lang.is_some() {
        std::fs::write(&srt_path, "1\n00:00:00,000 --> 00:00:01,000\nhi\n").unwrap();
        cmd.args(["-f", "srt", "-i", srt_path.to_str().unwrap()]);
    }
    cmd.args(["-t", "0.2", "-map", "0:a"]);
    if subtitle_lang.is_some() {
        cmd.args(["-map", "1:s", "-c:s", "srt"]);
    }
    cmd.args(["-c:a", "pcm_s16le"]);
    if let Some(lang) = audio_lang {
        cmd.args(["-metadata:s:a:0", &format!("language={lang}")]);
    }
    if let Some(lang) = subtitle_lang {
        cmd.args(["-metadata:s:s:0", &format!("language={lang}")]);
    }
    cmd.arg(&out);
    let status = cmd.status().expect("run ffmpeg");
    assert!(status.success(), "ffmpeg failed generating {name}");
}

fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    std::fs::write(&path, body).unwrap();
    let mut perms = std::fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&path, perms).unwrap();
    path
}

fn line_count(path: &Path) -> usize {
    match std::fs::read_to_string(path) {
        Ok(text) => text.lines().count(),
        Err(_) => 0,
    }
}

struct MemoryCache {
    inner: Mutex<HashMap<String, ProbeOutcome>>,
    gets: AtomicUsize,
    puts: AtomicUsize,
}

impl MemoryCache {
    fn new() -> Self {
        MemoryCache {
            inner: Mutex::new(HashMap::new()),
            gets: AtomicUsize::new(0),
            puts: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl ProbeCache for MemoryCache {
    async fn probe_cache_get(
        &self,
        key: &ProbeCacheKey,
    ) -> Result<Option<ProbeOutcome>, ProbeError> {
        self.gets.fetch_add(1, Ordering::SeqCst);
        Ok(self.inner.lock().unwrap().get(key.as_str()).cloned())
    }

    async fn probe_cache_put(
        &self,
        key: &ProbeCacheKey,
        outcome: &ProbeOutcome,
    ) -> Result<(), ProbeError> {
        self.puts.fetch_add(1, Ordering::SeqCst);
        self.inner
            .lock()
            .unwrap()
            .insert(key.as_str().to_string(), outcome.clone());
        Ok(())
    }
}

#[tokio::test]
async fn synthetic_ffmpeg_probe_pass_fail_unknown() {
    let dir = tempfile::tempdir().unwrap();
    make_mkv(dir.path(), "pass.mkv", Some("eng"), Some("jpn"));
    make_mkv(dir.path(), "fail.mkv", Some("jpn"), None);
    make_mkv(dir.path(), "unknown.mkv", Some("und"), None);

    let map = path_map(&[("/tv", dir.path().to_str().unwrap())]);
    let svc = service(ProbeConfig::default(), LanguageConfig::default(), map, None);

    let pass = svc
        .inspect(
            None,
            "/tv/pass.mkv",
            None,
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        )
        .await;
    assert_eq!(pass.verdict, Verdict::Pass);
    assert_eq!(pass.reason, ReasonCode::Ok);
    assert_eq!(pass.evidence_source, EvidenceSource::Probe);
    assert_eq!(pass.audio, vec!["en".to_string()]);
    assert_eq!(pass.subtitles, vec!["ja".to_string()]);

    let fail = svc
        .inspect(
            None,
            "/tv/fail.mkv",
            None,
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        )
        .await;
    assert_eq!(fail.verdict, Verdict::Fail);
    assert_eq!(fail.reason, ReasonCode::Mismatch);
    assert_eq!(fail.evidence_source, EvidenceSource::Probe);
    assert_eq!(fail.audio, vec!["ja".to_string()]);

    let unknown = svc
        .inspect(
            None,
            "/tv/unknown.mkv",
            None,
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        )
        .await;
    assert_eq!(unknown.verdict, Verdict::Unknown);
    assert_eq!(unknown.reason, ReasonCode::UndOnly);
    assert_eq!(unknown.evidence_source, EvidenceSource::Probe);

    // Missing ffprobe binary => probe_unavailable, no MediaInfo use.
    let missing = service(
        ProbeConfig::default(),
        LanguageConfig::default(),
        path_map(&[("/tv", dir.path().to_str().unwrap())]),
        Some(PathBuf::from("/nonexistent/definitely-no-ffprobe")),
    );
    let media_info: RawMediaInfo = serde_json::from_str(r#"{"audioLanguages":"eng"}"#).unwrap();
    let unavailable = missing
        .inspect(
            None,
            "/tv/pass.mkv",
            Some(&media_info),
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        )
        .await;
    assert_eq!(unavailable.verdict, Verdict::Unknown);
    assert_eq!(unavailable.reason, ReasonCode::ProbeUnavailable);
    assert_eq!(unavailable.evidence_source, EvidenceSource::None);
}

#[tokio::test]
async fn nondefault_only_audio_with_require_default_is_unknown_und_only() {
    let dir = tempfile::tempdir().unwrap();
    let media_path = dir.path().join("streams.bin");
    std::fs::write(&media_path, b"dummy").unwrap();
    let map = path_map(&[("/tv", dir.path().to_str().unwrap())]);

    let make_script = |lang: &str| {
        write_script(
            dir.path(),
            &format!("fake-{lang}.sh"),
            &format!(
                "#!/bin/sh\nif [ \"$1\" = \"-version\" ]; then echo \"ffprobe version test\"; exit 0; fi\ncat <<'EOF'\n{{\"streams\":[{{\"codec_type\":\"audio\",\"tags\":{{\"language\":\"{lang}\"}},\"disposition\":{{\"default\":0,\"forced\":0,\"hearing_impaired\":0,\"comment\":0}}}}]}}\nEOF\n"
            ),
        )
    };

    for (lang, want_pass_when_false) in [("eng", true), ("jpn", false)] {
        let script = make_script(lang);

        let probe = ProbeConfig {
            extensions: vec!["bin".to_string()],
            ..ProbeConfig::default()
        };
        let mut lang_cfg = LanguageConfig {
            require_default_stream_match: true,
            ..LanguageConfig::default()
        };
        let svc = service(
            probe.clone(),
            lang_cfg.clone(),
            map.clone(),
            Some(script.clone()),
        );
        let outcome = svc
            .inspect(
                None,
                "/tv/streams.bin",
                None,
                &expected(&["en"]),
                CheckMode::Audio,
                None,
            )
            .await;
        assert_eq!(outcome.verdict, Verdict::Unknown);
        assert_eq!(outcome.reason, ReasonCode::UndOnly);
        assert_eq!(outcome.evidence_source, EvidenceSource::Probe);

        lang_cfg.require_default_stream_match = false;
        let svc = service(
            probe.clone(),
            lang_cfg.clone(),
            map.clone(),
            Some(script.clone()),
        );
        let outcome = svc
            .inspect(
                None,
                "/tv/streams.bin",
                None,
                &expected(&["en"]),
                CheckMode::Audio,
                None,
            )
            .await;
        if want_pass_when_false {
            assert_eq!(outcome.verdict, Verdict::Pass);
            assert_eq!(outcome.reason, ReasonCode::Ok);
        } else {
            assert_eq!(outcome.verdict, Verdict::Fail);
            assert_eq!(outcome.reason, ReasonCode::Mismatch);
        }

        // MediaInfo substitute path ignores require_default_stream_match.
        let true_cfg = LanguageConfig {
            require_default_stream_match: true,
            ..LanguageConfig::default()
        };
        let info: RawMediaInfo =
            serde_json::from_str(&format!(r#"{{"audioLanguages":"{lang}"}}"#)).unwrap();
        for cfg in [true_cfg, LanguageConfig::default()] {
            let svc = service(probe.clone(), cfg, path_map(&[]), Some(script.clone()));
            let outcome = svc
                .inspect(
                    None,
                    "/tv/streams.bin",
                    Some(&info),
                    &expected(&["en"]),
                    CheckMode::Audio,
                    None,
                )
                .await;
            assert_eq!(outcome.evidence_source, EvidenceSource::Mediainfo);
            if want_pass_when_false {
                assert_eq!(outcome.verdict, Verdict::Pass);
                assert_eq!(outcome.reason, ReasonCode::OkMediainfo);
            } else {
                assert_eq!(outcome.verdict, Verdict::Fail);
                assert_eq!(outcome.reason, ReasonCode::MismatchMediainfo);
            }
        }
    }
}

#[tokio::test]
async fn probe_cache_hit_canonicalizes_legacy_language_codes() {
    let dir = tempfile::tempdir().unwrap();
    let media_dir = dir.path().join("media");
    std::fs::create_dir(&media_dir).unwrap();
    let media_file = media_dir.join("Show.mkv");
    std::fs::write(&media_file, b"legacy").unwrap();

    let script = write_script(
        dir.path(),
        "legacy-ffprobe.sh",
        "#!/bin/sh\nif [ \"$1\" = \"-version\" ]; then echo \"ffprobe version 1.0\"; exit 0; fi\ncat <<'EOF'\n{\"streams\":[{\"codec_type\":\"audio\",\"tags\":{\"language\":\"eng\"},\"disposition\":{\"default\":1,\"forced\":0,\"hearing_impaired\":0,\"comment\":0}}]}\nEOF\n",
    );
    let svc = service(
        ProbeConfig::default(),
        LanguageConfig::default(),
        path_map(&[("/tv", media_dir.to_str().unwrap())]),
        Some(script),
    );
    let cache = std::sync::Arc::new(MemoryCache::new());
    let cache_port: std::sync::Arc<dyn ProbeCache> = cache.clone();

    let first = svc
        .inspect(
            Some(cache_port.clone()),
            "/tv/Show.mkv",
            None,
            &expected(&["en"]),
            CheckMode::Any,
            None,
        )
        .await;
    assert_eq!(first.verdict, Verdict::Pass);
    assert_eq!(cache.puts.load(Ordering::SeqCst), 1);

    {
        let mut inner = cache.inner.lock().unwrap();
        let cached = inner.values_mut().next().expect("cached outcome");
        cached.audio = vec!["nob".to_string()];
        cached.subtitles = vec!["cze".to_string()];
        cached.verdict = Verdict::Fail;
        cached.reason = ReasonCode::Mismatch;
    }

    let second = svc
        .inspect(
            Some(cache_port),
            "/tv/Show.mkv",
            None,
            &expected(&["no"]),
            CheckMode::Any,
            None,
        )
        .await;
    assert_eq!(second.audio, vec!["no".to_string()]);
    assert_eq!(second.subtitles, vec!["cs".to_string()]);
    assert_eq!(second.verdict, Verdict::Pass);
    assert_eq!(second.reason, ReasonCode::Ok);
    assert_eq!(cache.gets.load(Ordering::SeqCst), 2);
    assert_eq!(cache.puts.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn probe_cache_hit_skips_ffprobe_and_stale_key_reprobes() {
    let dir = tempfile::tempdir().unwrap();
    let media_dir = dir.path().join("media");
    std::fs::create_dir(&media_dir).unwrap();
    let media_file = media_dir.join("Show.mkv");
    std::fs::write(&media_file, b"first").unwrap();

    let counter = dir.path().join("counter");
    let script = write_script(
        dir.path(),
        "counting-ffprobe.sh",
        &format!(
            "#!/bin/sh\necho call >> \"{}\"\nif [ \"$1\" = \"-version\" ]; then echo \"ffprobe version 1.0\"; exit 0; fi\ncat <<'EOF'\n{{\"streams\":[{{\"codec_type\":\"audio\",\"tags\":{{\"language\":\"eng\"}},\"disposition\":{{\"default\":1,\"forced\":0,\"hearing_impaired\":0,\"comment\":0}}}}]}}\nEOF\n",
            counter.display()
        ),
    );

    let svc = service(
        ProbeConfig::default(),
        LanguageConfig::default(),
        path_map(&[("/tv", media_dir.to_str().unwrap())]),
        Some(script.clone()),
    );
    assert_eq!(line_count(&counter), 1, "construction runs -version once");
    assert_eq!(svc.ffprobe_version(), Some("ffprobe version 1.0"));

    let cache = std::sync::Arc::new(MemoryCache::new());
    let cache_port: std::sync::Arc<dyn ProbeCache> = cache.clone();
    let first = svc
        .inspect(
            Some(cache_port.clone()),
            "/tv/Show.mkv",
            None,
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        )
        .await;
    assert_eq!(first.verdict, Verdict::Pass);
    assert_eq!(line_count(&counter), 2, "first inspect runs ffprobe");
    assert_eq!(cache.gets.load(Ordering::SeqCst), 1);
    assert_eq!(cache.puts.load(Ordering::SeqCst), 1);

    let second = svc
        .inspect(
            Some(cache_port.clone()),
            "/tv/Show.mkv",
            None,
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        )
        .await;
    assert_eq!(second, first);
    assert_eq!(line_count(&counter), 2, "cache hit skips ffprobe");
    assert_eq!(cache.gets.load(Ordering::SeqCst), 2);
    assert_eq!(cache.puts.load(Ordering::SeqCst), 1);

    // Change size and mtime => new cache key => miss => ffprobe runs again.
    std::thread::sleep(std::time::Duration::from_millis(5));
    std::fs::write(&media_file, b"first-and-more-bytes").unwrap();
    let third = svc
        .inspect(
            Some(cache_port.clone()),
            "/tv/Show.mkv",
            None,
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        )
        .await;
    assert_eq!(third.verdict, Verdict::Pass);
    assert_eq!(line_count(&counter), 3, "stale key reprobes");
    assert_eq!(cache.puts.load(Ordering::SeqCst), 2);

    // Failed, unavailable, and timeout outcomes are never cached.
    let failing_script = write_script(
        dir.path(),
        "failing-ffprobe.sh",
        "#!/bin/sh\nif [ \"$1\" = \"-version\" ]; then exit 1; fi\nexit 1\n",
    );
    let failing_svc = service(
        ProbeConfig::default(),
        LanguageConfig::default(),
        path_map(&[("/tv", media_dir.to_str().unwrap())]),
        Some(failing_script),
    );
    let fail_cache = std::sync::Arc::new(MemoryCache::new());
    let fail_port: std::sync::Arc<dyn ProbeCache> = fail_cache.clone();
    let failed = failing_svc
        .inspect(
            Some(fail_port),
            "/tv/Show.mkv",
            None,
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        )
        .await;
    assert_eq!(failed.reason, ReasonCode::ProbeFailed);
    assert_eq!(fail_cache.puts.load(Ordering::SeqCst), 0);

    let missing_svc = service(
        ProbeConfig::default(),
        LanguageConfig::default(),
        path_map(&[("/tv", media_dir.to_str().unwrap())]),
        Some(PathBuf::from("/nonexistent/no-ffprobe-binary")),
    );
    let missing_cache = std::sync::Arc::new(MemoryCache::new());
    let missing_port: std::sync::Arc<dyn ProbeCache> = missing_cache.clone();
    let unavailable = missing_svc
        .inspect(
            Some(missing_port),
            "/tv/Show.mkv",
            None,
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        )
        .await;
    assert_eq!(unavailable.reason, ReasonCode::ProbeUnavailable);
    assert_eq!(missing_cache.puts.load(Ordering::SeqCst), 0);

    let slow_script = write_script(
        dir.path(),
        "slow-ffprobe.sh",
        "#!/bin/sh\nif [ \"$1\" = \"-version\" ]; then echo \"ffprobe version slow\"; exit 0; fi\nsleep 3\n",
    );
    let timeout_probe = ProbeConfig {
        timeout_secs: 1,
        ..ProbeConfig::default()
    };
    let timeout_svc = service(
        timeout_probe,
        LanguageConfig::default(),
        path_map(&[("/tv", media_dir.to_str().unwrap())]),
        Some(slow_script),
    );
    let timeout_cache = std::sync::Arc::new(MemoryCache::new());
    let timeout_port: std::sync::Arc<dyn ProbeCache> = timeout_cache.clone();
    let timed_out = timeout_svc
        .inspect(
            Some(timeout_port),
            "/tv/Show.mkv",
            None,
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        )
        .await;
    assert_eq!(timed_out.reason, ReasonCode::ProbeTimeout);
    assert_eq!(timeout_cache.puts.load(Ordering::SeqCst), 0);

    // Cache bypassed entirely when None.
    let before = line_count(&counter);
    let direct = svc
        .inspect(
            None,
            "/tv/Show.mkv",
            None,
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        )
        .await;
    assert_eq!(direct.verdict, Verdict::Pass);
    assert_eq!(line_count(&counter), before + 1);
}

#[test]
fn construction_without_ffprobe_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("Show.mkv"), b"x").unwrap();
    let counter = dir.path().join("counter");
    let script = write_script(
        dir.path(),
        "failing.sh",
        &format!(
            "#!/bin/sh\necho call >> \"{}\"\nexit 1\n",
            counter.display()
        ),
    );
    let svc = service(
        ProbeConfig::default(),
        LanguageConfig::default(),
        path_map(&[("/tv", dir.path().to_str().unwrap())]),
        Some(script),
    );
    assert_eq!(svc.ffprobe_version(), None);
    assert_eq!(line_count(&counter), 1, "-version attempted once");

    let media_info: RawMediaInfo = serde_json::from_str(r#"{"audioLanguages":"eng"}"#).unwrap();
    let outcome = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(svc.inspect(
            None,
            "/tv/Show.mkv",
            Some(&media_info),
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        ));
    assert_eq!(outcome.verdict, Verdict::Unknown);
    assert_eq!(outcome.reason, ReasonCode::ProbeFailed);
    assert_eq!(outcome.evidence_source, EvidenceSource::None);
    assert_eq!(line_count(&counter), 2, "inspect invokes script once");
}

#[test]
fn disabled_probe_skips_version_call() {
    let dir = tempfile::tempdir().unwrap();
    let counter = dir.path().join("counter");
    let script = write_script(
        dir.path(),
        "counting.sh",
        &format!(
            "#!/bin/sh\necho call >> \"{}\"\nexit 1\n",
            counter.display()
        ),
    );
    let mut probe = ProbeConfig {
        enabled: false,
        ..ProbeConfig::default()
    };
    let svc = service(
        probe.clone(),
        LanguageConfig::default(),
        path_map(&[("/tv", dir.path().to_str().unwrap())]),
        Some(script.clone()),
    );
    assert_eq!(line_count(&counter), 0, "disabled skips -version");
    assert_eq!(svc.ffprobe_version(), None);

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let outcome = rt.block_on(svc.inspect(
        None,
        "/tv/Show.mkv",
        None,
        &expected(&["en"]),
        CheckMode::Audio,
        None,
    ));
    assert_eq!(outcome.verdict, Verdict::Unknown);
    assert_eq!(outcome.reason, ReasonCode::ProbeDisabled);
    assert_eq!(line_count(&counter), 0, "disabled skips probe");

    probe.allow_mediainfo_fallback = false;
    let svc = service(
        probe,
        LanguageConfig::default(),
        path_map(&[("/tv", dir.path().to_str().unwrap())]),
        Some(script),
    );
    assert_eq!(line_count(&counter), 0);
    let outcome = rt.block_on(svc.inspect(
        None,
        "/tv/Show.mkv",
        None,
        &expected(&["en"]),
        CheckMode::Audio,
        None,
    ));
    assert_eq!(outcome.verdict, Verdict::Unknown);
    assert_eq!(outcome.reason, ReasonCode::MediainfoDisabled);
    assert_eq!(line_count(&counter), 0);
}

#[test]
fn constructors_from_config_and_check_config_work() {
    let mut config = Config::default();
    config.probe.enabled = false;
    let svc = ProbeService::from_config(&config).unwrap();
    assert_eq!(svc.ffprobe_version(), None);

    let check = CheckConfig {
        probe: ProbeConfig {
            enabled: false,
            ..ProbeConfig::default()
        },
        language: LanguageConfig::default(),
        check_mode: CheckMode::Any,
    };
    let svc = ProbeService::from_check_config(&check).unwrap();
    assert_eq!(svc.ffprobe_version(), None);
}

#[test]
fn probe_cache_key_includes_all_identity_components() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.mkv");
    std::fs::write(&file, b"abc").unwrap();
    let key = probe_cache_key(&file, 3, 111, 222, 333, "7.1.5");
    assert_eq!(
        key.path,
        std::fs::canonicalize(&file).unwrap().to_string_lossy()
    );
    assert_eq!(key.size, 3);
    assert_eq!(key.mtime_ns, 111);
    assert_eq!(key.inode, 222);
    assert_eq!(key.ctime_ns, 333);
    assert_eq!(key.ffprobe_version, "7.1.5");
    assert_eq!(key.as_str(), key.key.as_str());
    assert!(key.key.contains("7.1.5"));
    assert_ne!(
        key.key,
        probe_cache_key(&file, 4, 111, 222, 333, "7.1.5").key
    );
    assert_ne!(
        key.key,
        probe_cache_key(&file, 3, 112, 222, 333, "7.1.5").key
    );
    assert_ne!(
        key.key,
        probe_cache_key(&file, 3, 111, 223, 333, "7.1.5").key
    );
    assert_ne!(
        key.key,
        probe_cache_key(&file, 3, 111, 222, 334, "7.1.5").key
    );
    assert_ne!(
        key.key,
        probe_cache_key(&file, 3, 111, 222, 333, "unknown").key
    );
}

#[test]
fn probe_version_retries_when_script_is_busy() {
    let dir = tempfile::tempdir().unwrap();
    let script = write_script(
        dir.path(),
        "busy-version.sh",
        "#!/bin/sh\nif [ \"$1\" = \"-version\" ]; then echo \"ffprobe version busy\"; exit 0; fi\nexit 1\n",
    );
    let handle = std::fs::OpenOptions::new()
        .write(true)
        .open(&script)
        .unwrap();
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(50));
        drop(handle);
    });
    let svc = service(
        ProbeConfig::default(),
        LanguageConfig::default(),
        path_map(&[]),
        Some(script),
    );
    releaser.join().unwrap();
    assert_eq!(svc.ffprobe_version(), Some("ffprobe version busy"));
}

#[tokio::test]
async fn probe_inspect_retries_when_script_is_busy() {
    let dir = tempfile::tempdir().unwrap();
    let media_dir = dir.path().join("media");
    std::fs::create_dir(&media_dir).unwrap();
    std::fs::write(media_dir.join("Show.mkv"), b"file").unwrap();
    let script = write_script(
        dir.path(),
        "busy-inspect.sh",
        "#!/bin/sh\nif [ \"$1\" = \"-version\" ]; then echo \"ffprobe version busy\"; exit 0; fi\ncat <<'EOF2'\n{\"streams\":[{\"codec_type\":\"audio\",\"tags\":{\"language\":\"eng\"}}]}\nEOF2\n",
    );
    let svc = service(
        ProbeConfig::default(),
        LanguageConfig::default(),
        path_map(&[("/tv", media_dir.to_str().unwrap())]),
        Some(script.clone()),
    );
    let handle = std::fs::OpenOptions::new()
        .write(true)
        .open(&script)
        .unwrap();
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(50));
        drop(handle);
    });
    let outcome = svc
        .inspect(
            None,
            "/tv/Show.mkv",
            None,
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        )
        .await;
    releaser.join().unwrap();
    assert_eq!(outcome.verdict, Verdict::Pass);
    assert_eq!(outcome.reason, ReasonCode::Ok);
}
