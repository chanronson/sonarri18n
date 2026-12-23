use sonarri18n::config::Config;
use sonarri18n::evidence::{
    evaluate_verdict, extract_media_info, CheckMode, ExpectedLanguages, RawMediaInfo, RawStream,
    Verdict,
};
use sonarri18n::lang::ChineseFamily;
use std::collections::BTreeSet;

fn expected(code: &str) -> ExpectedLanguages {
    ExpectedLanguages {
        codes: BTreeSet::from([code.to_string()]),
    }
}

fn stream(language: &str) -> RawStream {
    RawStream {
        language: Some(sonarri18n::evidence::RawStreamLanguage::Code(
            language.into(),
        )),
        title: None,
        forced: false,
        hearing_impaired: false,
    }
}

#[test]
fn verdict_table_covers_all_modes_and_special_cases() {
    let e = expected("en");
    let m = vec!["en".to_string()];
    let w = vec!["ja".to_string()];
    let u: Vec<String> = vec![];
    let und = vec!["und".to_string()];
    // §9.1 table verbatim: [audio, subtitles, any, all] per row.
    let cases: Vec<(&Vec<String>, &Vec<String>, [Verdict; 4])> = vec![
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
            &und,
            &und,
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
    for (audio, subs, wants) in &cases {
        for (mode, want) in modes.iter().zip(wants.iter()) {
            let mut cfg = Config::default();
            cfg.language.chinese_family = ChineseFamily::Macrolanguage;
            assert_eq!(
                evaluate_verdict(audio, subs, &e, *mode, cfg.language.chinese_family),
                *want,
                "mode={mode:?} audio={audio:?} subs={subs:?}"
            );
        }
    }

    // Forced-only subtitles: S=U with accept_forced=false; a known
    // stream when true. Disposition filtering is the caller's job
    // (extract_media_info applies it for MediaInfo evidence).
    let mut cfg = Config::default();
    cfg.language.accept_forced_subtitles = false;
    let raw = RawMediaInfo {
        audio_streams: Some(vec![stream("en")]),
        subtitle_streams: Some(vec![RawStream {
            forced: true,
            ..stream("en")
        }]),
        ..Default::default()
    };
    let ev = extract_media_info(&raw, &cfg.evidence_options(), None);
    assert!(ev.subtitles.is_empty());
    assert_eq!(
        evaluate_verdict(
            &ev.audio,
            &ev.subtitles,
            &e,
            CheckMode::Subtitles,
            cfg.language.chinese_family
        ),
        Verdict::Unknown,
        "forced-only S=U"
    );
    assert_eq!(
        evaluate_verdict(
            &ev.audio,
            &ev.subtitles,
            &e,
            CheckMode::All,
            cfg.language.chinese_family
        ),
        Verdict::Unknown
    );
    cfg.language.accept_forced_subtitles = true;
    let ev = extract_media_info(&raw, &cfg.evidence_options(), None);
    assert_eq!(ev.subtitles, vec!["en".to_string()]);
    assert_eq!(
        evaluate_verdict(
            &ev.audio,
            &ev.subtitles,
            &e,
            CheckMode::All,
            cfg.language.chinese_family
        ),
        Verdict::Pass,
        "forced accepted becomes known stream"
    );
    // Forced wrong-language: Unknown when excluded, Fail when accepted.
    let raw_wrong = RawMediaInfo {
        subtitle_streams: Some(vec![RawStream {
            forced: true,
            ..stream("ja")
        }]),
        ..Default::default()
    };
    cfg.language.accept_forced_subtitles = false;
    let ev = extract_media_info(&raw_wrong, &cfg.evidence_options(), None);
    assert_eq!(
        evaluate_verdict(
            &[],
            &ev.subtitles,
            &e,
            CheckMode::Subtitles,
            cfg.language.chinese_family
        ),
        Verdict::Unknown
    );
    cfg.language.accept_forced_subtitles = true;
    let ev = extract_media_info(&raw_wrong, &cfg.evidence_options(), None);
    assert_eq!(
        evaluate_verdict(
            &[],
            &ev.subtitles,
            &e,
            CheckMode::Subtitles,
            cfg.language.chinese_family
        ),
        Verdict::Fail
    );

    // Commentary-only audio is U always (title contains "commentary").
    let cfg = Config::default();
    let raw = RawMediaInfo {
        audio_streams: Some(vec![RawStream {
            title: Some("Director Commentary".into()),
            ..stream("en")
        }]),
        subtitle_streams: Some(vec![stream("en")]),
        ..Default::default()
    };
    let ev = extract_media_info(&raw, &cfg.evidence_options(), None);
    assert!(ev.audio.is_empty());
    assert_eq!(
        evaluate_verdict(
            &ev.audio,
            &ev.subtitles,
            &e,
            CheckMode::Audio,
            cfg.language.chinese_family
        ),
        Verdict::Unknown,
        "commentary-only audio never fails"
    );
    assert_eq!(
        evaluate_verdict(
            &ev.audio,
            &ev.subtitles,
            &e,
            CheckMode::Any,
            cfg.language.chinese_family
        ),
        Verdict::Pass
    );
    assert_eq!(
        evaluate_verdict(
            &ev.audio,
            &ev.subtitles,
            &e,
            CheckMode::All,
            cfg.language.chinese_family
        ),
        Verdict::Unknown
    );
    // Commentary wrong-language audio is still U, never Fail.
    let raw = RawMediaInfo {
        audio_streams: Some(vec![RawStream {
            title: Some("commentary".into()),
            ..stream("ja")
        }]),
        ..Default::default()
    };
    let ev = extract_media_info(&raw, &cfg.evidence_options(), None);
    assert_eq!(
        evaluate_verdict(
            &ev.audio,
            &ev.subtitles,
            &e,
            CheckMode::Audio,
            cfg.language.chinese_family
        ),
        Verdict::Unknown
    );

    // Hearing-impaired subtitles count only when enabled.
    let raw = RawMediaInfo {
        subtitle_streams: Some(vec![RawStream {
            hearing_impaired: true,
            ..stream("en")
        }]),
        ..Default::default()
    };
    let mut cfg = Config::default();
    cfg.language.accept_hearing_impaired = true;
    let ev = extract_media_info(&raw, &cfg.evidence_options(), None);
    assert_eq!(
        evaluate_verdict(
            &[],
            &ev.subtitles,
            &e,
            CheckMode::Subtitles,
            cfg.language.chinese_family
        ),
        Verdict::Pass
    );
    cfg.language.accept_hearing_impaired = false;
    let ev = extract_media_info(&raw, &cfg.evidence_options(), None);
    assert_eq!(
        evaluate_verdict(
            &[],
            &ev.subtitles,
            &e,
            CheckMode::Subtitles,
            cfg.language.chinese_family
        ),
        Verdict::Unknown
    );

    // Chinese family, verdict-level (matches T2 pinned tests):
    // E={zh-Hans} vs stream zh => Pass Macro, Fail Strict;
    // E={zh} vs cmn/yue => Pass Macro, Fail Strict.
    for (family, want_hans, want_zh) in [
        (ChineseFamily::Macrolanguage, Verdict::Pass, Verdict::Pass),
        (ChineseFamily::Strict, Verdict::Fail, Verdict::Fail),
    ] {
        let mut cfg = Config::default();
        cfg.language.chinese_family = family;
        let fam = cfg.language.chinese_family;
        assert_eq!(
            evaluate_verdict(
                &["zh".to_string()],
                &[],
                &expected("zh-hans"),
                CheckMode::Audio,
                fam
            ),
            want_hans,
            "zh-hans vs zh {family:?}"
        );
        for s in ["cmn", "yue"] {
            assert_eq!(
                evaluate_verdict(
                    &[s.to_string()],
                    &[],
                    &expected("zh"),
                    CheckMode::Audio,
                    fam
                ),
                want_zh,
                "zh vs {s} {family:?}"
            );
        }
    }
}
