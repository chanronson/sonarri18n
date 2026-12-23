use sonarri18n::arr::{CustomFormat, FormatItem, LanguageRef, QualityProfile, Series};
use sonarri18n::config::{Config, InstanceConfig, InstanceKind};
use sonarri18n::engine::{derive_languages, DerivationInput};
use sonarri18n::evidence::CheckMode;
use sonarri18n::lang::{language_map_from_entries, ChineseFamily, LanguageMap};
use std::collections::BTreeMap;

fn instance(kind: InstanceKind) -> InstanceConfig {
    InstanceConfig {
        kind,
        name: "inst1".into(),
        base_url: "http://localhost:8989".into(),
        url_base: String::new(),
        api_key_env: "SONARR_API_KEY".into(),
        default_languages: None,
        check_mode: None,
    }
}

fn radarr_input() -> DerivationInput {
    DerivationInput {
        kind: InstanceKind::Radarr,
        media_id: 42,
        tvdb_id: None,
        tmdb_id: Some(100),
        title: "  My Movie  ".into(),
        original_language: Some(LanguageRef::Name("Korean".into())),
    }
}

fn sonarr_input() -> DerivationInput {
    DerivationInput {
        kind: InstanceKind::Sonarr,
        media_id: 7,
        tvdb_id: Some(200),
        tmdb_id: None,
        title: "My Show".into(),
        original_language: None,
    }
}

fn empty_map() -> LanguageMap {
    language_map_from_entries(&[], ChineseFamily::Macrolanguage)
}

fn codes(result: &sonarri18n::engine::DerivationResult) -> Vec<String> {
    result
        .expected
        .as_ref()
        .map(|e| e.codes.iter().cloned().collect())
        .unwrap_or_default()
}

fn load<T: for<'de> serde::Deserialize<'de>>(name: &str) -> T {
    let path = format!("tests/fixtures/arr/derivation/{name}");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path}: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("parse {path}: {e}"))
}

fn profile_with_formats(ids: &[i64]) -> QualityProfile {
    QualityProfile {
        id: 1,
        name: "HD-1080p".into(),
        language: None,
        format_items: ids
            .iter()
            .map(|id| FormatItem {
                format_id: *id,
                score: 0,
            })
            .collect(),
    }
}

#[test]
fn derivation_total_order_and_rank_nine() {
    let mut config = Config::default();
    let mut inst = instance(InstanceKind::Radarr);
    // Rank 1: instance ID (fr); 2: global ID (de); 3: instance title (es);
    // 4: global title (it); 5: profile (en); 6: original (ko);
    // 7: instance default (pt); 8: global default (ru).
    config
        .overrides
        .instance
        .entry("inst1".into())
        .or_default()
        .radarr_ids
        .insert("100".into(), vec!["fr".into()]);
    config
        .overrides
        .radarr_ids
        .insert("100".into(), vec!["de".into()]);
    config
        .overrides
        .instance
        .entry("inst1".into())
        .or_default()
        .radarr_titles
        .insert("my movie".into(), vec!["es".into()]);
    config
        .overrides
        .radarr_titles
        .insert("my movie".into(), vec!["it".into()]);
    config.language.use_original_language_fallback = true;
    inst.default_languages = Some(vec!["pt".into()]);
    config.language.default_languages = vec!["ru".into()];
    let profile = QualityProfile {
        id: 1,
        name: "Profile".into(),
        language: Some(LanguageRef::Name("English".into())),
        format_items: vec![],
    };
    let input = radarr_input();
    let map = empty_map();

    // Non-normalisable rank 1 value must not stop the order: global ID wins.
    config
        .overrides
        .instance
        .get_mut("inst1")
        .unwrap()
        .radarr_ids
        .insert("100".into(), vec!["und".into()]);
    let r = derive_languages(&input, Some(&profile), &[], &map, &config, &inst);
    assert_eq!(codes(&r), vec!["de"], "unnormalisable rank1 skipped");

    config
        .overrides
        .instance
        .get_mut("inst1")
        .unwrap()
        .radarr_ids
        .insert("100".into(), vec!["fr".into()]);
    let r = derive_languages(&input, Some(&profile), &[], &map, &config, &inst);
    assert_eq!(codes(&r), vec!["fr"], "rank1 instance ID");

    config
        .overrides
        .instance
        .get_mut("inst1")
        .unwrap()
        .radarr_ids
        .remove("100");
    let r = derive_languages(&input, Some(&profile), &[], &map, &config, &inst);
    assert_eq!(codes(&r), vec!["de"], "rank2 global ID");

    config.overrides.radarr_ids.remove("100");
    let r = derive_languages(&input, Some(&profile), &[], &map, &config, &inst);
    assert_eq!(codes(&r), vec!["es"], "rank3 instance title");

    config
        .overrides
        .instance
        .get_mut("inst1")
        .unwrap()
        .radarr_titles
        .remove("my movie");
    let r = derive_languages(&input, Some(&profile), &[], &map, &config, &inst);
    assert_eq!(codes(&r), vec!["it"], "rank4 global title");

    config.overrides.radarr_titles.remove("my movie");
    let r = derive_languages(&input, Some(&profile), &[], &map, &config, &inst);
    assert_eq!(codes(&r), vec!["en"], "rank5 profile");

    let r = derive_languages(&input, None, &[], &map, &config, &inst);
    assert_eq!(codes(&r), vec!["ko"], "rank6 original");

    config.language.use_original_language_fallback = false;
    let r = derive_languages(&input, None, &[], &map, &config, &inst);
    assert_eq!(codes(&r), vec!["pt"], "rank7 instance default");

    // Instance [] skips rank 7 only: global default still applies.
    inst.default_languages = Some(vec![]);
    let r = derive_languages(&input, None, &[], &map, &config, &inst);
    assert_eq!(codes(&r), vec!["ru"], "instance [] skips rank7 only");

    // Rank 9 only when both defaults resolve empty and ranks 1-6 miss.
    config.language.default_languages = vec![];
    let r = derive_languages(&input, None, &[], &map, &config, &inst);
    assert_eq!(r.expected, None, "rank9 no_expected_language");

    // Global [] skips rank 8 only: instance default still applies.
    inst.default_languages = Some(vec!["pt".into()]);
    let r = derive_languages(&input, None, &[], &map, &config, &inst);
    assert_eq!(codes(&r), vec!["pt"], "global [] skips rank8 only");

    // Kind scoping: sonarr_* never matches Radarr, radarr_* never matches Sonarr.
    let mut kc = Config::default();
    kc.language.default_languages = vec!["en".into()];
    kc.overrides
        .radarr_ids
        .insert("100".into(), vec!["fr".into()]);
    kc.overrides
        .sonarr_ids
        .insert("200".into(), vec!["de".into()]);
    kc.overrides
        .radarr_titles
        .insert("my show".into(), vec!["it".into()]);
    kc.overrides
        .sonarr_titles
        .insert("my show".into(), vec!["es".into()]);
    kc.overrides
        .instance
        .entry("inst1".into())
        .or_default()
        .sonarr_ids
        .insert("100".into(), vec!["ja".into()]);
    let r = derive_languages(
        &radarr_input(),
        None,
        &[],
        &map,
        &kc,
        &instance(InstanceKind::Radarr),
    );
    assert_eq!(codes(&r), vec!["fr"], "radarr IDs only for Radarr");
    let r = derive_languages(
        &sonarr_input(),
        None,
        &[],
        &map,
        &kc,
        &instance(InstanceKind::Sonarr),
    );
    assert_eq!(codes(&r), vec!["de"], "sonarr IDs only for Sonarr");
    // Same title, kind-specific title maps.
    let mut rad_title = radarr_input();
    rad_title.title = "My Show".into();
    rad_title.tmdb_id = Some(999);
    let r = derive_languages(
        &rad_title,
        None,
        &[],
        &map,
        &kc,
        &instance(InstanceKind::Radarr),
    );
    assert_eq!(codes(&r), vec!["it"], "radarr titles only for Radarr");

    // check_mode order: instance ID > global ID > instance title >
    // global title > instance default > engine default. Title keys
    // trim + lowercase (input title is "  My Movie  ").
    let mut mc = Config::default();
    mc.engine.check_mode = CheckMode::All;
    let mut minst = instance(InstanceKind::Radarr);
    minst.check_mode = Some(CheckMode::Audio);
    mc.overrides
        .instance
        .entry("inst1".into())
        .or_default()
        .check_mode_ids
        .insert("100".into(), CheckMode::Audio);
    mc.overrides
        .check_mode_ids
        .insert("100".into(), CheckMode::Subtitles);
    mc.overrides
        .instance
        .entry("inst1".into())
        .or_default()
        .check_mode_titles
        .insert("  MY MOVIE ".into(), CheckMode::All);
    mc.overrides
        .check_mode_titles
        .insert("my movie".into(), CheckMode::Any);
    let r = derive_languages(&input, None, &[], &map, &mc, &minst);
    assert_eq!(r.check_mode, CheckMode::Audio, "cm rank1 instance ID");
    mc.overrides
        .instance
        .get_mut("inst1")
        .unwrap()
        .check_mode_ids
        .remove("100");
    let r = derive_languages(&input, None, &[], &map, &mc, &minst);
    assert_eq!(r.check_mode, CheckMode::Subtitles, "cm rank2 global ID");
    mc.overrides.check_mode_ids.remove("100");
    let r = derive_languages(&input, None, &[], &map, &mc, &minst);
    assert_eq!(r.check_mode, CheckMode::All, "cm rank3 instance title");
    mc.overrides
        .instance
        .get_mut("inst1")
        .unwrap()
        .check_mode_titles
        .clear();
    let r = derive_languages(&input, None, &[], &map, &mc, &minst);
    assert_eq!(r.check_mode, CheckMode::Any, "cm rank4 global title");
    mc.overrides.check_mode_titles.clear();
    let r = derive_languages(&input, None, &[], &map, &mc, &minst);
    assert_eq!(r.check_mode, CheckMode::Audio, "cm rank5 instance default");
    minst.check_mode = None;
    let r = derive_languages(&input, None, &[], &map, &mc, &minst);
    assert_eq!(r.check_mode, CheckMode::All, "cm rank6 engine default");
}

#[test]
fn sonarr_profile_required_language_spec_rules() {
    let profiles_map: Vec<QualityProfile> = load("qualityprofile_formatitems_map.json");
    let profiles_array: Vec<QualityProfile> = load("qualityprofile_formatitems_array.json");
    let profiles_negative: Vec<QualityProfile> = load("qualityprofile_negative_score.json");
    let profiles_unlisted: Vec<QualityProfile> = load("qualityprofile_unlisted_format.json");
    let mut formats: Vec<CustomFormat> = Vec::new();
    for name in [
        "customformat_required_true.json",
        "customformat_negate_true.json",
        "customformat_except_language.json",
        "customformat_any_original.json",
        "customformat_spec_language.json",
        "customformat_spec_value.json",
    ] {
        let mut loaded: Vec<CustomFormat> = load(name);
        formats.append(&mut loaded);
    }
    // GET /language map: 1 English, 2 French, 3 Any, 4 Original, 5 Mandarin.
    let entries = vec![
        (1, "English".to_string()),
        (2, "French".to_string()),
        (3, "Any".to_string()),
        (4, "Original".to_string()),
        (5, "Mandarin".to_string()),
        (6, "German".to_string()),
    ];
    let map_macro = language_map_from_entries(&entries, ChineseFamily::Macrolanguage);
    let map_strict = language_map_from_entries(&entries, ChineseFamily::Strict);
    let input = sonarr_input();
    let inst = instance(InstanceKind::Sonarr);

    let mut config = Config::default();
    config.language.default_languages = vec![];
    let derive = |profile: &QualityProfile,
                  formats: &[CustomFormat],
                  map: &LanguageMap,
                  family: ChineseFamily|
     -> Vec<String> {
        let mut cfg = config.clone();
        cfg.language.chinese_family = family;
        let r = derive_languages(&input, Some(profile), formats, map, &cfg, &inst);
        codes(&r)
    };

    // formatItems map: 10 (English required) + 14 (Mandarin, score -10 ignored).
    assert_eq!(
        derive(
            &profiles_map[0],
            &formats,
            &map_macro,
            ChineseFamily::Macrolanguage
        ),
        vec!["en".to_string(), "zh".to_string()]
    );
    assert_eq!(
        derive(
            &profiles_map[0],
            &formats,
            &map_strict,
            ChineseFamily::Strict
        ),
        vec!["cmn".to_string(), "en".to_string()]
    );
    // formatItems array: 15 (French via spec.value) + 14 (Mandarin).
    assert_eq!(
        derive(
            &profiles_array[0],
            &formats,
            &map_macro,
            ChineseFamily::Macrolanguage
        ),
        vec!["fr".to_string(), "zh".to_string()]
    );
    // Negative score still counts for required=true.
    assert_eq!(
        derive(
            &profiles_negative[0],
            &formats,
            &map_macro,
            ChineseFamily::Macrolanguage
        ),
        vec!["en".to_string()]
    );
    // Unlisted format (999) never contributes.
    assert!(derive(
        &profiles_unlisted[0],
        &formats,
        &map_macro,
        ChineseFamily::Macrolanguage
    )
    .is_empty());
    // Fixtures lack format ids 11/12/13 in profiles: construct in code.
    assert!(
        derive(
            &profile_with_formats(&[11]),
            &formats,
            &map_macro,
            ChineseFamily::Macrolanguage
        )
        .is_empty(),
        "negate=true skipped"
    );
    assert!(
        derive(
            &profile_with_formats(&[12]),
            &formats,
            &map_macro,
            ChineseFamily::Macrolanguage
        )
        .is_empty(),
        "exceptLanguage=true skipped"
    );
    assert!(
        derive(
            &profile_with_formats(&[13]),
            &formats,
            &map_macro,
            ChineseFamily::Macrolanguage
        )
        .is_empty(),
        "Any/Original skipped"
    );
    assert_eq!(
        derive(
            &profile_with_formats(&[14]),
            &formats,
            &map_macro,
            ChineseFamily::Macrolanguage
        ),
        vec!["zh".to_string()],
        "spec.language lowercase implementation, Mandarin macro"
    );
    assert_eq!(
        derive(
            &profile_with_formats(&[14]),
            &formats,
            &map_strict,
            ChineseFamily::Strict
        ),
        vec!["cmn".to_string()],
        "spec.language Mandarin strict"
    );
    assert_eq!(
        derive(
            &profile_with_formats(&[15]),
            &formats,
            &map_macro,
            ChineseFamily::Macrolanguage
        ),
        vec!["fr".to_string()],
        "spec.value resolves via language map"
    );
    // Combined: only the required, non-negated, non-except English counts.
    assert_eq!(
        derive(
            &profile_with_formats(&[10, 11, 12, 13]),
            &formats,
            &map_macro,
            ChineseFamily::Macrolanguage
        ),
        vec!["en".to_string()]
    );
    // required=false and non-LanguageSpecification implementations skip.
    let extra = vec![
        CustomFormat {
            id: 20,
            name: "Not Required".into(),
            specs: vec![sonarri18n::arr::CustomFormatSpec {
                name: "Language".into(),
                implementation: "LanguageSpecification".into(),
                required: false,
                negate: false,
                except_language: false,
                language: Some(LanguageRef::Id(6)),
                value: None,
            }],
        },
        CustomFormat {
            id: 21,
            name: "Other Impl".into(),
            specs: vec![sonarri18n::arr::CustomFormatSpec {
                name: "Language".into(),
                implementation: "ReleaseSpecification".into(),
                required: true,
                negate: false,
                except_language: false,
                language: Some(LanguageRef::Id(6)),
                value: None,
            }],
        },
    ];
    assert!(derive(
        &profile_with_formats(&[20, 21]),
        &extra,
        &map_macro,
        ChineseFamily::Macrolanguage
    )
    .is_empty());
}

#[test]
fn radarr_profile_and_original_language_rules() {
    let entries = vec![
        (1, "English".to_string()),
        (2, "French".to_string()),
        (3, "Any".to_string()),
        (4, "Original".to_string()),
        (5, "Japanese".to_string()),
    ];
    let map = language_map_from_entries(&entries, ChineseFamily::Macrolanguage);
    let mut config = Config::default();
    config.language.default_languages = vec![];
    let inst = instance(InstanceKind::Radarr);
    let input = radarr_input();

    let profile_lang = |lang: LanguageRef| QualityProfile {
        id: 1,
        name: "P".into(),
        language: Some(lang),
        format_items: vec![],
    };
    let cases: Vec<(LanguageRef, Vec<&str>)> = vec![
        (LanguageRef::Id(2), vec!["fr"]),
        (LanguageRef::Name("Japanese".into()), vec!["ja"]),
        (
            LanguageRef::Object {
                id: Some(5),
                name: Some("Japanese".into()),
            },
            vec!["ja"],
        ),
        (LanguageRef::Id(3), vec![]), // Any via map
        (LanguageRef::Name("Original".into()), vec![]),
        (LanguageRef::Id(999), vec![]), // absent from map
        (
            LanguageRef::Object {
                id: Some(999),
                name: Some("French".into()),
            },
            vec![],
        ), // id absent from map: skipped, never guess from name
    ];
    for (lang, want) in cases {
        let r = derive_languages(
            &input,
            Some(&profile_lang(lang.clone())),
            &[],
            &map,
            &config,
            &inst,
        );
        let want: Vec<String> = want.iter().map(|s| s.to_string()).collect();
        assert_eq!(codes(&r), want, "profile language {lang:?}");
    }

    // originalLanguage tolerant forms (rank 6), via T7 series fixtures.
    config.language.use_original_language_fallback = true;
    for name in [
        "series_original_language_object.json",
        "series_original_language_string.json",
        "series_original_language_numeric.json",
    ] {
        let series: Series = load(name);
        let mut inp = radarr_input();
        inp.original_language = series.original_language.clone();
        let r = derive_languages(&inp, None, &[], &map, &config, &inst);
        assert_eq!(codes(&r), vec!["ja".to_string()], "original fixture {name}");
    }
    // Unresolvable original skips rank 6 only, then defaults apply.
    config.language.default_languages = vec!["en".into()];
    let mut inp = radarr_input();
    inp.original_language = Some(LanguageRef::Id(999));
    let r = derive_languages(&inp, None, &[], &map, &config, &inst);
    assert_eq!(codes(&r), vec!["en".to_string()]);
    let _ = BTreeMap::<String, String>::new();
}
