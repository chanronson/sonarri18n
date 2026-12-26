use sonarri18n::config::{LanguageConfig, ProbeConfig};
use sonarri18n::evidence::{
    CheckMode, EvidenceSource, ExpectedLanguages, RawMediaInfo, ReasonCode, Verdict,
};
use sonarri18n::lang::ChineseFamily;
use sonarri18n::probe::{
    ffprobe_args, filename_tokens_for_path, probe_cache_key, title_language_tokens, token_language,
    ProbeService,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

static TRACING_TEST_LOCK: Mutex<()> = Mutex::new(());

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

fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join(name);
    std::fs::write(&path, body).unwrap();
    let mut perms = std::fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&path, perms).unwrap();
    path
}

fn make_mkv(dir: &Path, name: &str, audio_lang: &str) {
    let out = dir.join(name);
    let status = std::process::Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "anullsrc=channel_layout=mono:sample_rate=8000",
            "-t",
            "0.2",
            "-map",
            "0:a",
            "-c:a",
            "pcm_s16le",
            "-metadata:s:a:0",
            &format!("language={audio_lang}"),
        ])
        .arg(&out)
        .status()
        .expect("run ffmpeg");
    assert!(status.success(), "ffmpeg failed generating {name}");
}

#[derive(Clone, Default)]
struct Buffer(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Buffer {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Buffer {
    type Writer = Buffer;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

impl Buffer {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

#[test]
fn probe_args_match_exact_header_only_command() {
    let args = ffprobe_args(Path::new("/tmp/x.mkv"));
    assert_eq!(
        args,
        vec![
            "-v".to_string(),
            "error".to_string(),
            "-show_entries".to_string(),
            "stream=index,codec_name,codec_type:stream_tags=language,title:stream_disposition=default,forced,hearing_impaired,comment".to_string(),
            "-of".to_string(),
            "json".to_string(),
            "--".to_string(),
            "/tmp/x.mkv".to_string(),
        ]
    );
    assert!(!args.iter().any(|a| a.contains("count_packets")));
    assert!(!args.iter().any(|a| a.contains("show_packets")));
    assert!(!args.iter().any(|a| a == "-analyze_frames"));
}

#[test]
fn filename_tokens_use_anchor_and_whole_segments() {
    assert_eq!(
        filename_tokens_for_path(
            "/tv/The.English.Patient.1998.1080p.mkv",
            ChineseFamily::Macrolanguage
        ),
        vec![] as Vec<String>
    );
    assert_eq!(
        filename_tokens_for_path(
            "/tv/The.Patient.1998.English.1080p.mkv",
            ChineseFamily::Macrolanguage
        ),
        vec!["en".to_string()]
    );
    assert_eq!(
        filename_tokens_for_path("/tv/ENGINE.mkv", ChineseFamily::Macrolanguage),
        vec![] as Vec<String>
    );
    assert_eq!(
        token_language("chinese", ChineseFamily::Macrolanguage),
        Some("zh".into())
    );
    assert_eq!(
        token_language("chinese", ChineseFamily::Strict),
        Some("zh".into())
    );
    assert_eq!(
        token_language("cmn", ChineseFamily::Macrolanguage),
        Some("zh".into())
    );
    assert_eq!(
        token_language("cmn", ChineseFamily::Strict),
        Some("cmn".into())
    );
    assert_eq!(token_language("ENGINE", ChineseFamily::Macrolanguage), None);
    let title = title_language_tokens("Show.English.WEB-DL", ChineseFamily::Macrolanguage);
    assert_eq!(title, std::collections::BTreeSet::from(["en".to_string()]));
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn outcome_matrix_and_precedence_are_exact() {
    let _log_lock = TRACING_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let media_dir = dir.path().join("media");
    std::fs::create_dir(&media_dir).unwrap();
    let map = path_map(&[("/tv", media_dir.to_str().unwrap())]);
    let enabled = service(
        ProbeConfig::default(),
        LanguageConfig::default(),
        map.clone(),
        None,
    );

    // In-progress suffix precedence beats unsupported extension and disabled.
    for suffix in [
        ".part",
        ".PART",
        ".!qB",
        ".!QB",
        ".crdownload",
        ".download",
        ".aria2",
        ".!ut",
        ".__!",
        ".tmp",
    ] {
        let path = format!("/tv/Show.xyz{suffix}");
        let outcome = enabled
            .inspect(
                None,
                &path,
                None,
                &expected(&["en"]),
                CheckMode::Audio,
                None,
            )
            .await;
        assert_eq!(outcome.verdict, Verdict::Unknown, "suffix={suffix}");
        assert_eq!(
            outcome.reason,
            ReasonCode::DownloadInProgress,
            "suffix={suffix}"
        );
        assert_eq!(outcome.evidence_source, EvidenceSource::None);
    }
    let disabled_cfg = ProbeConfig {
        enabled: false,
        ..ProbeConfig::default()
    };
    let disabled = service(
        disabled_cfg.clone(),
        LanguageConfig::default(),
        map.clone(),
        None,
    );
    let outcome = disabled
        .inspect(
            None,
            "/tv/Show.mkv.part",
            None,
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        )
        .await;
    assert_eq!(outcome.reason, ReasonCode::DownloadInProgress);

    // Unsupported extension.
    let outcome = enabled
        .inspect(
            None,
            "/tv/Show.xyz",
            None,
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        )
        .await;
    assert_eq!(outcome.verdict, Verdict::Unknown);
    assert_eq!(outcome.reason, ReasonCode::UnsupportedExtension);
    assert_eq!(outcome.evidence_source, EvidenceSource::None);

    // Disabled and unreachable.
    let outcome = disabled
        .inspect(
            None,
            "/tv/Show.mkv",
            None,
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        )
        .await;
    assert_eq!(outcome.verdict, Verdict::Unknown);
    assert_eq!(outcome.reason, ReasonCode::ProbeDisabled);
    assert_eq!(outcome.evidence_source, EvidenceSource::None);

    let outcome = enabled
        .inspect(
            None,
            "/unmapped-matrix/Show.mkv",
            None,
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        )
        .await;
    assert_eq!(outcome.verdict, Verdict::Unknown);
    assert_eq!(outcome.reason, ReasonCode::PathUnreachable);
    assert_eq!(outcome.evidence_source, EvidenceSource::None);

    // allow_mediainfo_fallback=false overrides path_unreachable and probe_disabled.
    let media_info_en: RawMediaInfo = serde_json::from_str(r#"{"audioLanguages":"eng"}"#).unwrap();
    let no_mi_cfg = ProbeConfig {
        allow_mediainfo_fallback: false,
        ..ProbeConfig::default()
    };
    let no_mi_enabled = service(
        no_mi_cfg.clone(),
        LanguageConfig::default(),
        map.clone(),
        None,
    );
    let no_mi_disabled = service(
        ProbeConfig {
            enabled: false,
            ..no_mi_cfg
        },
        LanguageConfig::default(),
        map.clone(),
        None,
    );
    for (svc, path) in [
        (&no_mi_enabled, "/unmapped-matrix/Show.mkv"),
        (&no_mi_disabled, "/tv/Show.mkv"),
    ] {
        let outcome = svc
            .inspect(
                None,
                path,
                Some(&media_info_en),
                &expected(&["en"]),
                CheckMode::Audio,
                None,
            )
            .await;
        assert_eq!(outcome.verdict, Verdict::Unknown);
        assert_eq!(outcome.reason, ReasonCode::MediainfoDisabled);
        assert_eq!(outcome.evidence_source, EvidenceSource::None);
        assert!(outcome.audio.is_empty());
        assert!(outcome.subtitles.is_empty());
    }

    // Non-eligible failures never read MediaInfo.
    let garbage = media_dir.join("garbage.mkv");
    std::fs::write(&garbage, b"not a media container").unwrap();
    let failed = enabled
        .inspect(
            None,
            "/tv/garbage.mkv",
            Some(&media_info_en),
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        )
        .await;
    assert_eq!(failed.verdict, Verdict::Unknown);
    assert_eq!(failed.reason, ReasonCode::ProbeFailed);
    assert_eq!(failed.evidence_source, EvidenceSource::None);

    let missing = service(
        ProbeConfig::default(),
        LanguageConfig::default(),
        map.clone(),
        Some(PathBuf::from("/nonexistent/ffprobe-for-matrix")),
    );
    let unavailable = missing
        .inspect(
            None,
            "/tv/garbage.mkv",
            Some(&media_info_en),
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        )
        .await;
    assert_eq!(unavailable.reason, ReasonCode::ProbeUnavailable);
    assert_eq!(unavailable.evidence_source, EvidenceSource::None);

    let slow_script = write_script(
        dir.path(),
        "slow.sh",
        "#!/bin/sh\nif [ \"$1\" = \"-version\" ]; then echo \"ffprobe version slow\"; exit 0; fi\nsleep 3\n",
    );
    let slow = service(
        ProbeConfig {
            timeout_secs: 1,
            ..ProbeConfig::default()
        },
        LanguageConfig::default(),
        map.clone(),
        Some(slow_script),
    );
    let timed_out = slow
        .inspect(
            None,
            "/tv/garbage.mkv",
            Some(&media_info_en),
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        )
        .await;
    assert_eq!(timed_out.reason, ReasonCode::ProbeTimeout);
    assert_eq!(timed_out.evidence_source, EvidenceSource::None);

    for (path, want) in [
        ("/tv/garbage.mkv.part", ReasonCode::DownloadInProgress),
        ("/tv/garbage.xyz", ReasonCode::UnsupportedExtension),
    ] {
        let outcome = enabled
            .inspect(
                None,
                path,
                Some(&media_info_en),
                &expected(&["en"]),
                CheckMode::Audio,
                None,
            )
            .await;
        assert_eq!(outcome.reason, want);
        assert_eq!(outcome.evidence_source, EvidenceSource::None);
    }

    // MediaInfo obtained only on path_unreachable / probe_disabled.
    let unreachable_mi = enabled
        .inspect(
            None,
            "/unmapped-matrix/Show.mkv",
            Some(&media_info_en),
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        )
        .await;
    assert_eq!(unreachable_mi.verdict, Verdict::Pass);
    assert_eq!(unreachable_mi.reason, ReasonCode::OkMediainfo);
    assert_eq!(unreachable_mi.evidence_source, EvidenceSource::Mediainfo);
    assert_eq!(unreachable_mi.audio, vec!["en".to_string()]);

    let media_info_ja: RawMediaInfo = serde_json::from_str(r#"{"audioLanguages":"jpn"}"#).unwrap();
    let disabled_mi = disabled
        .inspect(
            None,
            "/tv/Show.mkv",
            Some(&media_info_ja),
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        )
        .await;
    assert_eq!(disabled_mi.verdict, Verdict::Fail);
    assert_eq!(disabled_mi.reason, ReasonCode::MismatchMediainfo);
    assert_eq!(disabled_mi.evidence_source, EvidenceSource::Mediainfo);
    assert_eq!(disabled_mi.subtitles, vec![] as Vec<String>);

    let disabled_no_mi = disabled
        .inspect(
            None,
            "/tv/Show.mkv",
            None,
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        )
        .await;
    assert_eq!(disabled_no_mi.verdict, Verdict::Unknown);
    assert_eq!(disabled_no_mi.reason, ReasonCode::ProbeDisabled);
    assert_eq!(disabled_no_mi.evidence_source, EvidenceSource::None);

    let empty_info: RawMediaInfo = serde_json::from_str(r#"{"audioLanguages":""}"#).unwrap();
    let disabled_empty = disabled
        .inspect(
            None,
            "/tv/Show.mkv",
            Some(&empty_info),
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        )
        .await;
    assert_eq!(disabled_empty.reason, ReasonCode::ProbeDisabled);
    assert_eq!(disabled_empty.evidence_source, EvidenceSource::None);

    // Filename conflict annotates only; probe Pass stands despite CHINESE token/sidecar.
    make_mkv(&media_dir, "Show.2020.Chinese.mkv", "eng");
    let media_file = media_dir.join("Show.2020.Chinese.mkv");
    let sidecar = media_dir.join("Show.2020.Chinese.zh.srt");
    std::fs::write(&sidecar, b"subtitle").unwrap();
    let conflict = enabled
        .inspect(
            None,
            "/tv/Show.2020.Chinese.mkv",
            None,
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        )
        .await;
    assert_eq!(conflict.verdict, Verdict::Pass);
    assert_eq!(conflict.reason, ReasonCode::Ok);
    assert_eq!(conflict.evidence_source, EvidenceSource::Probe);
    let corroboration = conflict.corroboration.as_ref().unwrap();
    assert_eq!(corroboration.filename_tokens, vec!["zh".to_string()]);
    assert_eq!(corroboration.sidecars.len(), 1);
    assert_eq!(corroboration.sidecars[0].language, "zh");

    // allow_filename_fallback=false => corroboration None, other fields unchanged.
    let no_name_cfg = ProbeConfig {
        allow_filename_fallback: false,
        ..ProbeConfig::default()
    };
    let no_name = service(no_name_cfg, LanguageConfig::default(), map.clone(), None);
    let plain = no_name
        .inspect(
            None,
            "/tv/Show.2020.Chinese.mkv",
            None,
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        )
        .await;
    assert_eq!(plain.corroboration, None);
    assert_eq!(plain.verdict, conflict.verdict);
    assert_eq!(plain.reason, conflict.reason);
    assert_eq!(plain.evidence_source, conflict.evidence_source);
    assert_eq!(plain.audio, conflict.audio);
    assert_eq!(plain.subtitles, conflict.subtitles);

    std::fs::remove_file(&sidecar).unwrap();
    std::fs::remove_file(&media_file).unwrap();

    // Sidecars scan next-to-file and Subs/ for srt/ass/ssa/vtt/sub; bare Movie.srt unknown.
    make_mkv(&media_dir, "Movie.mkv", "eng");
    for name in [
        "Movie.en.srt",
        "Movie.fr.ass",
        "Movie.ja.ssa",
        "Movie.zh-Hans.vtt",
        "Movie.zh-Hant.sub",
        "Movie.en.forced.srt",
        "Movie.srt",
        "Other.en.srt",
    ] {
        std::fs::write(media_dir.join(name), b"x").unwrap();
    }
    let subs_dir = media_dir.join("Subs");
    std::fs::create_dir(&subs_dir).unwrap();
    std::fs::write(subs_dir.join("Movie.de.srt"), b"x").unwrap();

    let sidecar_outcome = enabled
        .inspect(
            None,
            "/tv/Movie.mkv",
            None,
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        )
        .await;
    assert_eq!(sidecar_outcome.verdict, Verdict::Pass);
    let corroboration = sidecar_outcome.corroboration.as_ref().unwrap();
    let pairs: Vec<(String, String)> = corroboration
        .sidecars
        .iter()
        .map(|s| (s.file.clone(), s.language.clone()))
        .collect();
    for expected_pair in [
        ("Movie.en.srt".to_string(), "en".to_string()),
        ("Movie.fr.ass".to_string(), "fr".to_string()),
        ("Movie.ja.ssa".to_string(), "ja".to_string()),
        ("Movie.zh-Hans.vtt".to_string(), "zh-hans".to_string()),
        ("Movie.zh-Hant.sub".to_string(), "zh-hant".to_string()),
        ("Movie.en.forced.srt".to_string(), "en".to_string()),
        ("Movie.de.srt".to_string(), "de".to_string()),
    ] {
        assert!(
            pairs.contains(&expected_pair),
            "missing sidecar {:?} in {:?}",
            expected_pair,
            pairs
        );
    }
    assert_eq!(pairs.len(), 7, "unexpected sidecars: {:?}", pairs);
    assert!(!pairs.iter().any(|(file, _)| file == "Movie.srt"));
    assert!(!pairs.iter().any(|(file, _)| file == "Other.en.srt"));
}

// current_thread: set_default below is thread-local, so the task must not
// migrate between worker threads across awaits (CI flake: 0 log matches).
#[tokio::test(flavor = "current_thread")]
#[allow(clippy::await_holding_lock)]
async fn unmapped_path_warns_once_per_prefix() {
    let _log_lock = TRACING_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let buffer = Buffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(buffer.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let svc = service(
        ProbeConfig::default(),
        LanguageConfig::default(),
        path_map(&[]),
        None,
    );
    for path in ["/unmapped/Show/a.mkv", "/unmapped/Other/b.mkv"] {
        let outcome = svc
            .inspect(None, path, None, &expected(&["en"]), CheckMode::Audio, None)
            .await;
        assert_eq!(outcome.verdict, Verdict::Unknown);
        assert_eq!(outcome.reason, ReasonCode::PathUnreachable);
    }
    let logs = buffer.text();
    assert_eq!(
        logs.matches("unmapped media path").count(),
        1,
        "logs: {logs}"
    );

    // probe_cache_key includes canonical path, size, mtime_ns, inode, ctime_ns, ffprobe version.
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("x.mkv");
    std::fs::write(&file, b"abc").unwrap();
    let key = probe_cache_key(&file, 3, 10, 20, 30, "7.1.5");
    let canonical = std::fs::canonicalize(&file).unwrap();
    assert!(key.path.contains(canonical.to_str().unwrap()));
    assert_eq!(key.size, 3);
    assert_eq!(key.mtime_ns, 10);
    assert_eq!(key.inode, 20);
    assert_eq!(key.ctime_ns, 30);
    assert_eq!(key.ffprobe_version, "7.1.5");
    assert!(key.key.contains("3"));
    assert!(key.key.contains("10"));
    assert!(key.key.contains("20"));
    assert!(key.key.contains("30"));
    assert!(key.key.contains("7.1.5"));
}

#[test]
fn closed_filename_token_table_delimiters_groups_and_conflicts() {
    let macro_family = ChineseFamily::Macrolanguage;
    for name in [
        "/tv/Show.2020.English.FRENCH.mkv",
        "/tv/Show.2020.English_French.mkv",
        "/tv/Show.2020.English-French.mkv",
        "/tv/Show.2020.[English](French).mkv",
    ] {
        assert_eq!(
            filename_tokens_for_path(name, macro_family),
            vec!["en".to_string(), "fr".to_string()],
            "name={name}"
        );
    }

    // Group tokens yield no code (annotate only).
    assert_eq!(
        filename_tokens_for_path(
            "/tv/Show.2020.dual.multi.subbed.dubbed.hardcoded.mkv",
            macro_family
        ),
        vec![] as Vec<String>
    );

    // cmn/yue resolve to zh under Macrolanguage and stay cmn/yue under Strict.
    assert_eq!(
        filename_tokens_for_path("/tv/Show.2020.cmn.yue.mkv", ChineseFamily::Macrolanguage),
        vec!["zh".to_string()]
    );
    assert_eq!(
        filename_tokens_for_path("/tv/Show.2020.cmn.yue.mkv", ChineseFamily::Strict),
        vec!["cmn".to_string(), "yue".to_string()]
    );

    let table_cases = [
        ("Show.2020.english.mkv", Some("en")),
        ("Show.2020.eng.mkv", Some("en")),
        ("Show.2020.french.mkv", Some("fr")),
        ("Show.2020.fre.mkv", Some("fr")),
        ("Show.2020.fra.mkv", Some("fr")),
        ("Show.2020.fr.mkv", Some("fr")),
        ("Show.2020.german.mkv", Some("de")),
        ("Show.2020.ger.mkv", Some("de")),
        ("Show.2020.deu.mkv", Some("de")),
        ("Show.2020.de.mkv", Some("de")),
        ("Show.2020.spanish.mkv", Some("es")),
        ("Show.2020.spa.mkv", Some("es")),
        ("Show.2020.es.mkv", Some("es")),
        ("Show.2020.italian.mkv", Some("it")),
        ("Show.2020.ita.mkv", Some("it")),
        ("Show.2020.it.mkv", Some("it")),
        ("Show.2020.japanese.mkv", Some("ja")),
        ("Show.2020.jpn.mkv", Some("ja")),
        ("Show.2020.ja.mkv", Some("ja")),
        ("Show.2020.korean.mkv", Some("ko")),
        ("Show.2020.kor.mkv", Some("ko")),
        ("Show.2020.ko.mkv", Some("ko")),
        ("Show.2020.chinese.mkv", Some("zh")),
        ("Show.2020.chi.mkv", Some("zh")),
        ("Show.2020.zho.mkv", Some("zh")),
        ("Show.2020.zh.mkv", Some("zh")),
        ("Show.2020.russian.mkv", Some("ru")),
        ("Show.2020.rus.mkv", Some("ru")),
        ("Show.2020.ru.mkv", Some("ru")),
        ("Show.2020.portuguese.mkv", Some("pt")),
        ("Show.2020.por.mkv", Some("pt")),
        ("Show.2020.pt.mkv", Some("pt")),
        ("Show.2020.dutch.mkv", Some("nl")),
        ("Show.2020.nld.mkv", Some("nl")),
        ("Show.2020.nl.mkv", Some("nl")),
        ("Show.2020.swedish.mkv", Some("sv")),
        ("Show.2020.swe.mkv", Some("sv")),
        ("Show.2020.sv.mkv", Some("sv")),
        ("Show.2020.norwegian.mkv", Some("no")),
        ("Show.2020.nor.mkv", Some("no")),
        ("Show.2020.no.mkv", Some("no")),
        ("Show.2020.danish.mkv", Some("da")),
        ("Show.2020.dan.mkv", Some("da")),
        ("Show.2020.da.mkv", Some("da")),
        ("Show.2020.finnish.mkv", Some("fi")),
        ("Show.2020.fin.mkv", Some("fi")),
        ("Show.2020.fi.mkv", Some("fi")),
        ("Show.2020.polish.mkv", Some("pl")),
        ("Show.2020.pol.mkv", Some("pl")),
        ("Show.2020.pl.mkv", Some("pl")),
        ("Show.2020.arabic.mkv", Some("ar")),
        ("Show.2020.ara.mkv", Some("ar")),
        ("Show.2020.ar.mkv", Some("ar")),
        ("Show.2020.hindi.mkv", Some("hi")),
        ("Show.2020.hin.mkv", Some("hi")),
        ("Show.2020.hi.mkv", Some("hi")),
        ("Show.2020.turkish.mkv", Some("tr")),
        ("Show.2020.tur.mkv", Some("tr")),
        ("Show.2020.tr.mkv", Some("tr")),
        ("Show.2020.thai.mkv", Some("th")),
        ("Show.2020.tha.mkv", Some("th")),
        ("Show.2020.th.mkv", Some("th")),
        ("Show.2020.vietnamese.mkv", Some("vi")),
        ("Show.2020.vie.mkv", Some("vi")),
        ("Show.2020.vi.mkv", Some("vi")),
        ("Show.2020.indonesian.mkv", Some("id")),
        ("Show.2020.ind.mkv", Some("id")),
        ("Show.2020.id.mkv", Some("id")),
    ];
    for (name, want) in table_cases {
        let tokens = filename_tokens_for_path(&format!("/tv/{name}"), macro_family);
        assert_eq!(
            tokens,
            want.map(|c| vec![c.to_string()]).unwrap_or_default(),
            "name={name}"
        );
    }

    // Conflicting tokens populate corroboration.filename_tokens (string array only)
    // and log detail filename_conflict, never changing the primary reason.
    let dir = tempfile::tempdir().unwrap();
    let media_dir = dir.path().join("media");
    std::fs::create_dir(&media_dir).unwrap();
    make_mkv(&media_dir, "Show.2020.English.French.mkv", "eng");
    let buffer = Buffer::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(buffer.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let svc = service(
        ProbeConfig::default(),
        LanguageConfig::default(),
        path_map(&[("/tv", media_dir.to_str().unwrap())]),
        None,
    );
    let outcome = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(svc.inspect(
            None,
            "/tv/Show.2020.English.French.mkv",
            None,
            &expected(&["en"]),
            CheckMode::Audio,
            None,
        ));
    assert_eq!(outcome.verdict, Verdict::Pass);
    assert_eq!(outcome.reason, ReasonCode::Ok);
    let corroboration = outcome.corroboration.as_ref().unwrap();
    assert_eq!(
        corroboration.filename_tokens,
        vec!["en".to_string(), "fr".to_string()]
    );
    let json = serde_json::to_value(&outcome).unwrap();
    assert!(json["corroboration"]["filename_tokens"].is_array());
    let serialized = serde_json::to_string(&outcome).unwrap();
    assert!(!serialized.contains("filename_conflict"));
    let logs = buffer.text();
    assert!(
        logs.contains("filename_conflict"),
        "expected filename_conflict log, got: {logs}"
    );
}
