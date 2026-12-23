use sonarri18n::evidence::{
    evaluate_verdict, extract_media_info, CheckMode, EvidenceOptions, ExpectedLanguages,
    RawMediaInfo, ReasonCode, Verdict,
};
use sonarri18n::lang::{language_map_from_entries, ChineseFamily};
use std::collections::BTreeSet;

fn load(name: &str) -> RawMediaInfo {
    let path = format!("tests/fixtures/media_info/{name}");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path}: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse {path}: {e}"))
}

fn default_opts() -> EvidenceOptions {
    EvidenceOptions {
        accept_forced_subtitles: false,
        accept_hearing_impaired: true,
        require_default_stream_match: false,
        chinese_family: ChineseFamily::Macrolanguage,
    }
}

#[test]
fn parses_mediainfo_variant_fixtures() {
    let opts = default_opts();

    let slash = load("sonarr_v3_slash.json");
    let ev = extract_media_info(&slash, &opts, None);
    assert_eq!(ev.audio, vec!["en".to_string(), "ja".to_string()]);
    assert_eq!(ev.subtitles, vec!["zh".to_string(), "en".to_string()]);

    let v5 = load("sonarr_v5_streams.json");
    let ev = extract_media_info(&v5, &opts, None);
    // Commentary-title jpn audio excluded; object-name Japanese included; und dropped.
    assert_eq!(ev.audio, vec!["en".to_string(), "ja".to_string()]);
    // Forced chi subtitle excluded by default; hearing-impaired en included.
    assert_eq!(ev.subtitles, vec!["en".to_string(), "de".to_string()]);
    let mut forced_opts = opts;
    forced_opts.accept_forced_subtitles = true;
    let ev = extract_media_info(&v5, &forced_opts, None);
    assert_eq!(
        ev.subtitles,
        vec!["zh".to_string(), "en".to_string(), "de".to_string()]
    );
    let mut no_hi = opts;
    no_hi.accept_hearing_impaired = false;
    let ev = extract_media_info(&v5, &no_hi, None);
    assert_eq!(ev.subtitles, vec!["de".to_string()]);

    let radarr = load("radarr_streams.json");
    let ev = extract_media_info(&radarr, &opts, None);
    assert_eq!(ev.audio, vec!["en".to_string(), "zh".to_string()]);
    assert_eq!(ev.subtitles, vec!["zh-hant".to_string(), "en".to_string()]);

    let webhook = load("webhook_arrays.json");
    let ev = extract_media_info(&webhook, &opts, None);
    assert_eq!(ev.audio, vec!["en".to_string(), "ja".to_string()]);
    assert_eq!(ev.subtitles, vec!["zh".to_string(), "en".to_string()]);

    let empty = load("empty_forced_commentary.json");
    let ev = extract_media_info(&empty, &opts, None);
    assert!(
        ev.audio.is_empty(),
        "commentary audio must be excluded: {:?}",
        ev.audio
    );
    assert!(
        ev.subtitles.is_empty(),
        "forced subtitle must be excluded: {:?}",
        ev.subtitles
    );
    let ev = extract_media_info(&empty, &forced_opts, None);
    assert!(ev.audio.is_empty());
    assert_eq!(ev.subtitles, vec!["en".to_string()]);

    // require_default_stream_match is ignored for MediaInfo evidence (§8.2.2).
    let mut default_opts = opts;
    default_opts.require_default_stream_match = true;
    let ev = extract_media_info(&slash, &default_opts, None);
    assert_eq!(ev.audio, vec!["en".to_string(), "ja".to_string()]);

    // Structured language objects resolve id through the runtime map.
    let map = language_map_from_entries(
        &[(2, "Japanese".into()), (3, "German".into())],
        ChineseFamily::Macrolanguage,
    );
    let ev = extract_media_info(&v5, &opts, Some(&map));
    assert_eq!(ev.audio, vec!["en".to_string(), "ja".to_string()]);
    assert_eq!(ev.subtitles, vec!["en".to_string(), "de".to_string()]);
}

#[test]
fn reason_code_serialises_exact_snake_case_strings() {
    let cases = [
        (ReasonCode::Ok, "\"ok\""),
        (ReasonCode::OkMediainfo, "\"ok_mediainfo\""),
        (ReasonCode::Mismatch, "\"mismatch\""),
        (ReasonCode::MismatchMediainfo, "\"mismatch_mediainfo\""),
        (ReasonCode::NoExpectedLanguage, "\"no_expected_language\""),
        (ReasonCode::ManualImport, "\"manual_import\""),
        (ReasonCode::PathUnreachable, "\"path_unreachable\""),
        (ReasonCode::ProbeDisabled, "\"probe_disabled\""),
        (ReasonCode::MediainfoDisabled, "\"mediainfo_disabled\""),
        (ReasonCode::ProbeTimeout, "\"probe_timeout\""),
        (ReasonCode::ProbeFailed, "\"probe_failed\""),
        (ReasonCode::ProbeUnavailable, "\"probe_unavailable\""),
        (ReasonCode::DownloadInProgress, "\"download_in_progress\""),
        (
            ReasonCode::UnsupportedExtension,
            "\"unsupported_extension\"",
        ),
        (ReasonCode::UndOnly, "\"und_only\""),
        (
            ReasonCode::QueueGuardPersistent,
            "\"queue_guard_persistent\"",
        ),
    ];
    assert_eq!(cases.len(), 16);
    for (code, expected) in cases {
        assert_eq!(serde_json::to_string(&code).unwrap(), expected);
    }
}

#[test]
fn enum_serialisations_are_exact() {
    assert_eq!(
        serde_json::to_string(&CheckMode::Audio).unwrap(),
        "\"audio\""
    );
    assert_eq!(
        serde_json::to_string(&CheckMode::Subtitles).unwrap(),
        "\"subtitles\""
    );
    assert_eq!(serde_json::to_string(&CheckMode::Any).unwrap(), "\"any\"");
    assert_eq!(serde_json::to_string(&CheckMode::All).unwrap(), "\"all\"");
    use sonarri18n::evidence::EvidenceSource;
    assert_eq!(
        serde_json::to_string(&EvidenceSource::Probe).unwrap(),
        "\"probe\""
    );
    assert_eq!(
        serde_json::to_string(&EvidenceSource::Mediainfo).unwrap(),
        "\"mediainfo\""
    );
    assert_eq!(
        serde_json::to_string(&EvidenceSource::None).unwrap(),
        "\"none\""
    );
    assert_eq!(serde_json::to_string(&Verdict::Pass).unwrap(), "\"Pass\"");
    assert_eq!(serde_json::to_string(&Verdict::Fail).unwrap(), "\"Fail\"");
    assert_eq!(
        serde_json::to_string(&Verdict::Unknown).unwrap(),
        "\"Unknown\""
    );
    assert_eq!(
        serde_json::to_string(&Verdict::SkippedManual).unwrap(),
        "\"SkippedManual\""
    );
}

#[test]
fn verdict_zh_hans_expected_zh_stream_matches_only_macrolanguage() {
    let expected = ExpectedLanguages {
        codes: ["zh-hans".into()].into_iter().collect(),
    };
    assert_eq!(
        evaluate_verdict(
            &["zh".into()],
            &[],
            &expected,
            CheckMode::Audio,
            ChineseFamily::Macrolanguage
        ),
        Verdict::Pass
    );
    assert_eq!(
        evaluate_verdict(
            &["zh".into()],
            &[],
            &expected,
            CheckMode::Audio,
            ChineseFamily::Strict
        ),
        Verdict::Fail
    );
}

#[test]
fn verdict_cmn_yue_streams_are_mismatch_for_zh_only_under_strict() {
    let expected = ExpectedLanguages {
        codes: ["zh".into()].into_iter().collect(),
    };
    for stream in ["cmn", "yue"] {
        assert_eq!(
            evaluate_verdict(
                &[stream.into()],
                &[],
                &expected,
                CheckMode::Audio,
                ChineseFamily::Macrolanguage
            ),
            Verdict::Pass
        );
        assert_eq!(
            evaluate_verdict(
                &[stream.into()],
                &[],
                &expected,
                CheckMode::Audio,
                ChineseFamily::Strict
            ),
            Verdict::Fail
        );
    }
}

#[test]
fn verdict_table_modes_over_mwu_classes() {
    // M = matching stream, W = known non-matching stream, U = empty scope.
    let expected = ExpectedLanguages {
        codes: BTreeSet::from(["en".to_string()]),
    };
    let m = vec!["en".to_string()];
    let w = vec!["ja".to_string()];
    let u: Vec<String> = vec![];
    let cases = [
        (
            &m,
            &m,
            [Verdict::Pass, Verdict::Pass, Verdict::Pass, Verdict::Pass],
        ),
        (
            &m,
            &w,
            [Verdict::Pass, Verdict::Fail, Verdict::Pass, Verdict::Fail],
        ),
        (
            &m,
            &u,
            [
                Verdict::Pass,
                Verdict::Unknown,
                Verdict::Pass,
                Verdict::Unknown,
            ],
        ),
        (
            &w,
            &m,
            [Verdict::Fail, Verdict::Pass, Verdict::Pass, Verdict::Fail],
        ),
        (
            &w,
            &w,
            [Verdict::Fail, Verdict::Fail, Verdict::Fail, Verdict::Fail],
        ),
        (
            &w,
            &u,
            [
                Verdict::Fail,
                Verdict::Unknown,
                Verdict::Fail,
                Verdict::Fail,
            ],
        ),
        (
            &u,
            &m,
            [
                Verdict::Unknown,
                Verdict::Pass,
                Verdict::Pass,
                Verdict::Unknown,
            ],
        ),
        (
            &u,
            &w,
            [
                Verdict::Unknown,
                Verdict::Fail,
                Verdict::Fail,
                Verdict::Fail,
            ],
        ),
        (
            &u,
            &u,
            [
                Verdict::Unknown,
                Verdict::Unknown,
                Verdict::Unknown,
                Verdict::Unknown,
            ],
        ),
    ];
    let modes = [
        CheckMode::Audio,
        CheckMode::Subtitles,
        CheckMode::Any,
        CheckMode::All,
    ];
    for (audio, subs, wants) in cases {
        for (mode, want) in modes.iter().zip(wants.iter()) {
            assert_eq!(
                evaluate_verdict(audio, subs, &expected, *mode, ChineseFamily::Macrolanguage),
                *want,
                "mode={mode:?} audio={audio:?} subs={subs:?}",
            );
        }
    }
}
