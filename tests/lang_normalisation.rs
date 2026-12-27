use sonarri18n::lang::{
    language_map_from_entries, language_matches, normalise_config_language, normalise_language,
    ChineseFamily, MatchClass,
};

#[test]
fn normalises_b_t_codes_and_chinese_matrices() {
    assert_eq!(
        normalise_language("eng", ChineseFamily::Macrolanguage, None),
        Some("en".into())
    );
    assert_eq!(
        normalise_language("ger", ChineseFamily::Macrolanguage, None),
        Some("de".into())
    );
    assert_eq!(
        normalise_language("deu", ChineseFamily::Macrolanguage, None),
        Some("de".into())
    );
    assert_eq!(
        normalise_language("cmn", ChineseFamily::Macrolanguage, None),
        Some("zh".into())
    );
    assert_eq!(
        normalise_language("cmn", ChineseFamily::Strict, None),
        Some("cmn".into())
    );
    assert_eq!(normalise_language("und", ChineseFamily::Strict, None), None);
    assert_eq!(
        normalise_language("xx-YY", ChineseFamily::Strict, None),
        Some("xx".into())
    );
    assert_eq!(
        language_matches(
            &"zh-hans".into(),
            Some(&"zh".into()),
            ChineseFamily::Macrolanguage
        ),
        MatchClass::Match
    );
    assert_eq!(
        language_matches(&"zh-hans".into(), Some(&"zh".into()), ChineseFamily::Strict),
        MatchClass::NoMatch
    );
    assert_eq!(
        language_matches(&"zh".into(), Some(&"zh-hans".into()), ChineseFamily::Strict),
        MatchClass::Match
    );
    assert_eq!(
        language_matches(&"zh".into(), Some(&"cmn".into()), ChineseFamily::Strict),
        MatchClass::NoMatch
    );
    assert_eq!(
        language_matches(&"zh".into(), None, ChineseFamily::Macrolanguage),
        MatchClass::Unknown
    );
}

#[test]
fn resolves_code_first_then_static_and_runtime_names() {
    assert_eq!(
        normalise_language("English", ChineseFamily::Macrolanguage, None),
        Some("en".into())
    );
    let map = language_map_from_entries(
        &[
            (1, "Any".into()),
            (2, "English".into()),
            (3, "Klingon".into()),
        ],
        ChineseFamily::Macrolanguage,
    );
    assert_eq!(
        normalise_language("klingon", ChineseFamily::Macrolanguage, Some(&map)),
        None
    );
    assert_eq!(
        normalise_language("Any", ChineseFamily::Macrolanguage, Some(&map)),
        None
    );
    assert_eq!(
        normalise_language("Original", ChineseFamily::Macrolanguage, Some(&map)),
        None
    );
    assert_eq!(
        normalise_language("Mandarin", ChineseFamily::Macrolanguage, Some(&map)),
        Some("zh".into())
    );
    assert_eq!(
        normalise_language("Mandarin", ChineseFamily::Strict, Some(&map)),
        Some("cmn".into())
    );
    assert_eq!(
        normalise_language("Cantonese", ChineseFamily::Macrolanguage, None),
        Some("zh".into())
    );
    assert_eq!(
        normalise_language("Cantonese", ChineseFamily::Strict, None),
        Some("yue".into())
    );
    // Runtime map entry whose canonical name is in the static table resolves.
    assert_eq!(
        normalise_language("english", ChineseFamily::Strict, Some(&map)),
        Some("en".into())
    );
}

#[test]
fn config_language_rejects_unknown_codes() {
    assert_eq!(
        normalise_config_language("en", ChineseFamily::Macrolanguage),
        Some("en".into())
    );
    assert_eq!(
        normalise_config_language("zh-Hans", ChineseFamily::Strict),
        Some("zh-hans".into())
    );
    assert_eq!(
        normalise_config_language("und", ChineseFamily::Macrolanguage),
        None
    );
    assert_eq!(
        normalise_config_language("mul", ChineseFamily::Macrolanguage),
        None
    );
    assert_eq!(
        normalise_config_language("Any", ChineseFamily::Macrolanguage),
        None
    );
    assert_eq!(
        normalise_config_language("xx", ChineseFamily::Macrolanguage),
        None
    );
    assert_eq!(
        normalise_config_language("Klingon", ChineseFamily::Macrolanguage),
        None
    );
    assert_eq!(
        normalise_config_language("English", ChineseFamily::Macrolanguage),
        Some("en".into())
    );
    // Stream normalisation passes unknown codes through (spec §8.6).
    assert_eq!(
        normalise_language("xx", ChineseFamily::Macrolanguage, None),
        Some("xx".into())
    );
    assert_eq!(
        normalise_language("mul", ChineseFamily::Macrolanguage, None),
        None
    );
}

#[test]
fn chinese_script_match_matrix_covers_every_cell_both_families() {
    // Rows: expected zh, zh-Hans, zh-Hant. Columns: zh, zho, chi, cmn, yue,
    // zh-Hans, zh-Hant, untagged/und (None). Tables are spec §8.6 verbatim.
    let streams: [Option<&str>; 8] = [
        Some("zh"),
        Some("zho"),
        Some("chi"),
        Some("cmn"),
        Some("yue"),
        Some("zh-Hans"),
        Some("zh-Hant"),
        None,
    ];
    let macro_rows: [[MatchClass; 8]; 3] = [
        [
            MatchClass::Match,
            MatchClass::Match,
            MatchClass::Match,
            MatchClass::Match,
            MatchClass::Match,
            MatchClass::Match,
            MatchClass::Match,
            MatchClass::Unknown,
        ],
        [
            MatchClass::Match,
            MatchClass::Match,
            MatchClass::Match,
            MatchClass::Match,
            MatchClass::Match,
            MatchClass::Match,
            MatchClass::NoMatch,
            MatchClass::Unknown,
        ],
        [
            MatchClass::Match,
            MatchClass::Match,
            MatchClass::Match,
            MatchClass::Match,
            MatchClass::Match,
            MatchClass::NoMatch,
            MatchClass::Match,
            MatchClass::Unknown,
        ],
    ];
    let strict_rows: [[MatchClass; 8]; 3] = [
        [
            MatchClass::Match,
            MatchClass::Match,
            MatchClass::Match,
            MatchClass::NoMatch,
            MatchClass::NoMatch,
            MatchClass::Match,
            MatchClass::Match,
            MatchClass::Unknown,
        ],
        [
            MatchClass::NoMatch,
            MatchClass::NoMatch,
            MatchClass::NoMatch,
            MatchClass::NoMatch,
            MatchClass::NoMatch,
            MatchClass::Match,
            MatchClass::NoMatch,
            MatchClass::Unknown,
        ],
        [
            MatchClass::NoMatch,
            MatchClass::NoMatch,
            MatchClass::NoMatch,
            MatchClass::NoMatch,
            MatchClass::NoMatch,
            MatchClass::NoMatch,
            MatchClass::Match,
            MatchClass::Unknown,
        ],
    ];
    let expecteds = ["zh", "zh-Hans", "zh-Hant"];
    let mut assertions = 0usize;
    for (row, expected) in expecteds.iter().enumerate() {
        for (col, stream) in streams.iter().enumerate() {
            for (family, table) in [
                (ChineseFamily::Macrolanguage, &macro_rows),
                (ChineseFamily::Strict, &strict_rows),
            ] {
                let stream_code: Option<String> = stream.map(|s| s.to_string());
                assert_eq!(
                    language_matches(&expected.to_string(), stream_code.as_ref(), family),
                    table[row][col],
                    "expected={expected} stream={stream:?} family={family:?}",
                );
                assertions += 1;
                // The literal "und" stream is Unknown in every cell too.
                if stream.is_none() {
                    assert_eq!(
                        language_matches(&expected.to_string(), Some(&"und".to_string()), family),
                        MatchClass::Unknown,
                    );
                }
            }
        }
    }
    assert_eq!(assertions, 48);
}

#[test]
fn strict_scripted_expected_never_matches_no_script_stream() {
    // Spec §8.6 strict rule: a scripted expected (any Chinese-family base,
    // including cmn/yue) matches only a script-equal stream.
    assert_eq!(
        language_matches(
            &"cmn-hans".into(),
            Some(&"cmn".into()),
            ChineseFamily::Strict
        ),
        MatchClass::NoMatch
    );
    assert_eq!(
        language_matches(
            &"yue-hant".into(),
            Some(&"yue".into()),
            ChineseFamily::Strict
        ),
        MatchClass::NoMatch
    );
    assert_eq!(
        language_matches(
            &"cmn-hans".into(),
            Some(&"cmn-hans".into()),
            ChineseFamily::Strict
        ),
        MatchClass::Match
    );
    assert_eq!(
        language_matches(&"zh-Hans".into(), Some(&"zh".into()), ChineseFamily::Strict),
        MatchClass::NoMatch
    );
    // Macrolanguage behaviour is unchanged.
    assert_eq!(
        language_matches(
            &"cmn-hans".into(),
            Some(&"cmn".into()),
            ChineseFamily::Macrolanguage
        ),
        MatchClass::Match
    );
    assert_eq!(
        language_matches(
            &"yue-hant".into(),
            Some(&"yue".into()),
            ChineseFamily::Macrolanguage
        ),
        MatchClass::Match
    );
}

#[test]
fn normalise_language_maps_legacy_and_bcp47_aliases() {
    let aliases = [
        ("no", "no"),
        ("nor", "no"),
        ("nb", "no"),
        ("nob", "no"),
        ("nn", "no"),
        ("nno", "no"),
        ("ro", "ro"),
        ("ron", "ro"),
        ("rum", "ro"),
        ("fa", "fa"),
        ("fas", "fa"),
        ("per", "fa"),
        ("cs", "cs"),
        ("ces", "cs"),
        ("cze", "cs"),
        ("el", "el"),
        ("ell", "el"),
        ("gre", "el"),
        ("he", "he"),
        ("heb", "he"),
        ("hu", "hu"),
        ("hun", "hu"),
    ];
    for (alias, expected) in aliases {
        assert_eq!(
            normalise_language(alias, ChineseFamily::Macrolanguage, None).as_deref(),
            Some(expected),
            "alias={alias}"
        );
    }
}

#[test]
fn language_matches_no_against_norwegian_aliases() {
    for alias in ["nob", "nb", "nn", "nno", "nor", "no"] {
        assert_eq!(
            language_matches(
                &"no".into(),
                Some(&alias.to_string()),
                ChineseFamily::Macrolanguage
            ),
            MatchClass::Match,
            "alias={alias}"
        );
    }
}

#[test]
fn normalise_config_language_accepts_new_codes_and_full_names() {
    let accepted = [
        ("no", "no"),
        ("ro", "ro"),
        ("fa", "fa"),
        ("cs", "cs"),
        ("el", "el"),
        ("he", "he"),
        ("hu", "hu"),
        ("czech", "cs"),
        ("greek", "el"),
        ("hebrew", "he"),
        ("hungarian", "hu"),
        ("romanian", "ro"),
        ("persian", "fa"),
        ("farsi", "fa"),
        ("norwegian bokmal", "no"),
        ("norwegian bokmål", "no"),
        ("norwegian nynorsk", "no"),
    ];
    for (input, expected) in accepted {
        assert_eq!(
            normalise_config_language(input, ChineseFamily::Macrolanguage).as_deref(),
            Some(expected),
            "input={input}"
        );
    }
    assert_eq!(
        normalise_config_language("xx", ChineseFamily::Macrolanguage),
        None
    );
}
