use sonarri18n::config::{HydraConfig, InstanceKind};
use sonarri18n::evidence::ExpectedLanguages;
use sonarri18n::hydra::{
    parse_hydra_results, query_params, select_candidate, ExcludedCandidates, HydraClient,
    HydraEndpoint, HydraError, HydraQuery, HYDRA_HTTP_TIMEOUT,
};
use sonarri18n::lang::{language_map_from_entries, ChineseFamily};
use std::collections::BTreeSet;
use std::time::Duration;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const BASE: &str = "https://hydra.example:5076";

fn cfg() -> HydraConfig {
    HydraConfig {
        base_url: BASE.to_string(),
        api_key_env: "NZBHYDRA_API_KEY".to_string(),
        tv_categories: vec![5030, 5040],
        movie_categories: vec![2000],
    }
}

fn sonarr(tvdb: Option<i64>, season: Option<u32>, episode: Option<u32>) -> HydraQuery {
    HydraQuery {
        kind: InstanceKind::Sonarr,
        title: "  My   Show ".to_string(),
        year: None,
        tvdb_id: tvdb,
        tmdb_id: None,
        imdb_id: None,
        season,
        episode,
        text: None,
        categories: Vec::new(),
        endpoint: HydraEndpoint::UsenetOnly,
    }
}

fn radarr(imdb: Option<&str>, tmdb: Option<i64>, year: Option<u32>) -> HydraQuery {
    HydraQuery {
        kind: InstanceKind::Radarr,
        title: "  My   Movie ".to_string(),
        year,
        tvdb_id: None,
        tmdb_id: tmdb,
        imdb_id: imdb.map(str::to_string),
        season: None,
        episode: None,
        text: None,
        categories: Vec::new(),
        endpoint: HydraEndpoint::UsenetOnly,
    }
}

fn pairs(params: &[(String, String)]) -> Vec<(&str, &str)> {
    params
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect()
}

fn expected(codes: &[&str]) -> ExpectedLanguages {
    ExpectedLanguages {
        codes: codes.iter().map(|s| s.to_string()).collect(),
    }
}

fn excluded() -> ExcludedCandidates {
    ExcludedCandidates::default()
}

fn fixture(name: &str) -> serde_json::Value {
    let path = format!("tests/fixtures/hydra/{name}");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    serde_json::from_str(&text).unwrap()
}

#[test]
fn builds_exact_usenet_api_queries_only() {
    let config = cfg();
    // Sonarr tvdb + season/episode: t=tvsearch&tvdbid=...&season=...&ep=...&cat=5030,5040&o=json
    let q = sonarr(Some(12345), Some(1), Some(2));
    assert_eq!(q.endpoint, HydraEndpoint::UsenetOnly);
    let params = query_params(&q, &config).expect("tvsearch params");
    assert_eq!(
        pairs(&params),
        vec![
            ("t", "tvsearch"),
            ("tvdbid", "12345"),
            ("season", "1"),
            ("ep", "2"),
            ("cat", "5030,5040"),
            ("o", "json"),
        ]
    );

    // Sonarr no tvdb but numbers present: t=search&q=<title> S01E02 ...
    let mut q = sonarr(None, Some(1), Some(2));
    let params = query_params(&q, &config).expect("text params");
    assert_eq!(
        pairs(&params),
        vec![
            ("t", "search"),
            ("q", "My Show S01E02"),
            ("cat", "5030,5040"),
            ("o", "json"),
        ]
    );
    // A pre-built text fallback is used verbatim when supplied.
    q.text = Some("My Show S01E02".to_string());
    let params = query_params(&q, &config).expect("prebuilt text params");
    assert_eq!(params[1], ("q".to_string(), "My Show S01E02".to_string()));

    // Sonarr missing numbers: None; no text fallback without numbers,
    // with or without a tvdb id.
    assert!(query_params(&sonarr(Some(12345), None, None), &config).is_none());
    assert!(query_params(&sonarr(Some(12345), Some(1), None), &config).is_none());
    assert!(query_params(&sonarr(None, None, Some(2)), &config).is_none());
    assert!(query_params(&sonarr(None, None, None), &config).is_none());

    // Radarr ids: t=movie&imdbid=<digits>&tmdbid=... stripping tt.
    let params = query_params(&radarr(Some("tt1234567"), Some(456), Some(2024)), &config)
        .expect("movie params");
    assert_eq!(
        pairs(&params),
        vec![
            ("t", "movie"),
            ("imdbid", "1234567"),
            ("tmdbid", "456"),
            ("cat", "2000"),
            ("o", "json"),
        ]
    );
    // Whichever ids exist.
    let params = query_params(&radarr(None, Some(456), None), &config).expect("tmdb only");
    assert_eq!(
        pairs(&params),
        vec![
            ("t", "movie"),
            ("tmdbid", "456"),
            ("cat", "2000"),
            ("o", "json")
        ]
    );
    let params = query_params(&radarr(Some("tt7654321"), None, None), &config).expect("imdb only");
    assert_eq!(
        pairs(&params),
        vec![
            ("t", "movie"),
            ("imdbid", "7654321"),
            ("cat", "2000"),
            ("o", "json")
        ]
    );

    // Radarr no ids: t=search&q=<title> <year>; year omitted when unknown.
    let params = query_params(&radarr(None, None, Some(2024)), &config).expect("movie text");
    assert_eq!(
        pairs(&params),
        vec![
            ("t", "search"),
            ("q", "My Movie 2024"),
            ("cat", "2000"),
            ("o", "json")
        ]
    );
    let params = query_params(&radarr(None, None, None), &config).expect("movie text no year");
    assert_eq!(
        pairs(&params),
        vec![
            ("t", "search"),
            ("q", "My Movie"),
            ("cat", "2000"),
            ("o", "json")
        ]
    );

    // Explicit query categories win over config categories when supplied.
    let mut q = sonarr(Some(9), Some(3), Some(4));
    q.categories = vec![5040];
    let params = query_params(&q, &config).unwrap();
    assert!(params.contains(&("cat".to_string(), "5040".to_string())));

    // The only endpoint value is UsenetOnly (/api); no internalapi/torznab surface exists.
    assert_eq!(HYDRA_HTTP_TIMEOUT, Duration::from_secs(30));
}

#[test]
fn parses_tolerantly_and_ranks_deterministically() {
    let json = fixture("hydra_search_results.json");
    let candidates = parse_hydra_results(&json, BASE, ChineseFamily::Macrolanguage, None);
    assert_eq!(
        candidates.len(),
        3,
        "all fixture items parse: {candidates:?}"
    );

    let alpha = &candidates[0];
    assert_eq!(alpha.title, "Show S01E01 1080p ENGLISH AAC");
    assert_eq!(alpha.normalized_title, alpha.title.to_lowercase());
    assert_eq!(alpha.size, 1073741824);
    assert_eq!(alpha.pub_date, "2025-01-01T12:00:00Z");
    assert_eq!(
        alpha.link.as_deref(),
        Some("https://hydra.example/get/alpha.nzb")
    );
    assert_eq!(
        alpha.enclosure_url.as_deref(),
        Some("https://hydra.example/get/alpha-enclosure.nzb")
    );
    assert_eq!(
        alpha.download_url.as_deref(),
        Some("https://hydra.example/get/alpha.nzb")
    );
    assert_eq!(alpha.guid, "guid-alpha");
    assert_eq!(alpha.indexer, "IndexerOne");
    assert_eq!(alpha.language_attr.as_deref(), Some("en"));
    assert_eq!(alpha.score, 50.0);
    assert_eq!(alpha.title_tokens, vec!["en".to_string()]);

    // Map-form attrs, string size/score, ISO date with offset -> UTC,
    // missing link falls back to (relative-resolved) enclosure in download_url
    // while both raw fields are kept.
    let beta = &candidates[1];
    assert_eq!(beta.size, 734003200);
    assert_eq!(beta.pub_date, "2025-01-02T11:30:00Z");
    assert_eq!(beta.link, None);
    assert_eq!(beta.enclosure_url.as_deref(), Some("/get/beta.nzb"));
    assert_eq!(
        beta.download_url.as_deref(),
        Some("https://hydra.example:5076/get/beta.nzb")
    );
    assert_eq!(beta.language_attr.as_deref(), Some("en"));
    assert_eq!(beta.score, 80.0);
    assert_eq!(beta.indexer, "IndexerTwo");

    // @attributes-wrapped attrs, case-insensitive names, numeric score.
    let gamma = &candidates[2];
    assert_eq!(gamma.language_attr.as_deref(), Some("fr"));
    assert_eq!(gamma.score, 95.0);
    assert_eq!(gamma.indexer, "NZBHydra2", "missing indexer name defaults");
    assert_eq!(gamma.title_tokens, vec!["fr".to_string()]);

    // Empty fixture parses to no candidates.
    let empty = fixture("hydra_search_empty.json");
    assert!(parse_hydra_results(&empty, BASE, ChineseFamily::Macrolanguage, None).is_empty());

    // Unparseable / missing pubDate items are skipped; the valid one survives.
    let bad = fixture("hydra_search_bad_dates.json");
    let ok = parse_hydra_results(&bad, BASE, ChineseFamily::Macrolanguage, None);
    assert_eq!(ok.len(), 1);
    assert_eq!(ok[0].guid, "guid-ok-date");
    assert_eq!(ok[0].score, 0.0, "missing score defaults to 0");

    // Ranking: attr-language match beats score; then score; exclusions and
    // dedup by guid / normalized title apply in select_candidate.
    let ranked = select_candidate(
        candidates.clone(),
        &expected(&["en"]),
        ChineseFamily::Macrolanguage,
        &excluded(),
    )
    .expect("alpha or beta wins for en");
    // gamma has the highest score (95) but its attr is fr and its title token
    // is fr outside E={en}; beta (80, en) beats alpha (50, en).
    assert_eq!(ranked.guid, "guid-beta");

    // Excluding beta by guid leaves alpha.
    let mut ex = ExcludedCandidates::default();
    ex.guids.insert("guid-beta".to_string());
    let ranked = select_candidate(
        candidates.clone(),
        &expected(&["en"]),
        ChineseFamily::Macrolanguage,
        &ex,
    )
    .expect("alpha wins after beta excluded");
    assert_eq!(ranked.guid, "guid-alpha");

    // Excluding by normalized title also works.
    let mut ex = ExcludedCandidates::default();
    ex.guids.insert("guid-beta".to_string());
    ex.normalized_titles
        .insert("show s01e01 1080p english aac".to_string());
    assert!(select_candidate(
        candidates.clone(),
        &expected(&["en"]),
        ChineseFamily::Macrolanguage,
        &ex,
    )
    .is_none());

    // Dedup: same guid or same normalized title -> first seen wins.
    let dup_json = serde_json::json!({
        "channel": { "item": [
            { "title": "Show  S01E01 1080p", "size": 1, "pubDate": "Wed, 01 Jan 2025 12:00:00 +0000",
              "link": "https://hydra.example/get/one.nzb", "guid": "dup-guid",
              "newznab:attr": [{ "name": "language", "value": "en" }] },
            { "title": "Other S01E01 1080p", "size": 999, "pubDate": "Thu, 02 Jan 2025 12:00:00 +0000",
              "link": "https://hydra.example/get/two.nzb", "guid": "dup-guid",
              "newznab:attr": [{ "name": "language", "value": "en" }, { "name": "hydraIndexerScore", "value": "99" }] },
            { "title": "show s01e01 1080p", "size": 888, "pubDate": "Fri, 03 Jan 2025 12:00:00 +0000",
              "link": "https://hydra.example/get/three.nzb", "guid": "other-guid",
              "newznab:attr": [{ "name": "language", "value": "en" }, { "name": "hydraIndexerScore", "value": "98" }] }
        ] }
    });
    let dups = parse_hydra_results(&dup_json, BASE, ChineseFamily::Macrolanguage, None);
    assert_eq!(
        dups.len(),
        3,
        "parse keeps raw candidates; dedup is at selection"
    );
    let best = select_candidate(
        dups,
        &expected(&["en"]),
        ChineseFamily::Macrolanguage,
        &excluded(),
    )
    .expect("first seen survives dedup");
    assert_eq!(best.guid, "dup-guid");
    assert_eq!(
        best.size, 1,
        "first seen wins despite later higher score/size"
    );

    // Tie-breaking after score: newer pubDate, then larger size, then guid/title ascending.
    let tie_json = serde_json::json!({
        "items": [
            { "title": "Bravo S01E01", "size": 10, "pubDate": "Wed, 01 Jan 2025 12:00:00 +0000",
              "link": "https://hydra.example/get/b.nzb", "guid": "guid-b",
              "newznab:attr": [{ "name": "language", "value": "en" }] },
            { "title": "Alpha S01E01", "size": 10, "pubDate": "Wed, 01 Jan 2025 12:00:00 +0000",
              "link": "https://hydra.example/get/a.nzb", "guid": "guid-a",
              "newznab:attr": [{ "name": "language", "value": "en" }] }
        ]
    });
    let best = select_candidate(
        parse_hydra_results(&tie_json, BASE, ChineseFamily::Macrolanguage, None),
        &expected(&["en"]),
        ChineseFamily::Macrolanguage,
        &excluded(),
    )
    .unwrap();
    assert_eq!(best.guid, "guid-a", "ascending guid breaks the final tie");

    // Both link and enclosure missing: parse keeps the candidate with both
    // fields empty; select_candidate drops it (no usable http(s) URL).
    let no_link_json = serde_json::json!({
        "items": [
            { "title": "Show S01E01 NOLINK", "size": 5, "pubDate": "Wed, 01 Jan 2025 12:00:00 +0000",
              "guid": "guid-nolink",
              "newznab:attr": [{ "name": "language", "value": "en" }] }
        ]
    });
    let parsed = parse_hydra_results(&no_link_json, BASE, ChineseFamily::Macrolanguage, None);
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].link, None);
    assert_eq!(parsed[0].enclosure_url, None);
    assert_eq!(parsed[0].download_url, None);
    assert!(select_candidate(
        parsed,
        &expected(&["en"]),
        ChineseFamily::Macrolanguage,
        &excluded()
    )
    .is_none());

    // Non-http(s) link is rejected as a download URL; a valid enclosure wins.
    let magnet_json = serde_json::json!({
        "items": [
            { "title": "Show S01E01 MAGNET", "size": 5, "pubDate": "Wed, 01 Jan 2025 12:00:00 +0000",
              "link": "magnet:?xt=urn:btih:abc", "guid": "guid-magnet",
              "enclosure": { "@attributes": { "url": "https://hydra.example/get/m.nzb" } },
              "newznab:attr": [{ "name": "language", "value": "en" }] }
        ]
    });
    let parsed = parse_hydra_results(&magnet_json, BASE, ChineseFamily::Macrolanguage, None);
    assert_eq!(parsed.len(), 1);
    assert_eq!(parsed[0].link.as_deref(), Some("magnet:?xt=urn:btih:abc"));
    assert_eq!(
        parsed[0].download_url.as_deref(),
        Some("https://hydra.example/get/m.nzb"),
        "non-http(s) link rejected, enclosure fallback used"
    );
}

#[test]
fn title_outside_e_drops_candidate_even_when_attr_matches_e() {
    let json = serde_json::json!({
        "items": [
            { "title": "French", "size": 10, "pubDate": "Wed, 01 Jan 2025 12:00:00 +0000",
              "link": "https://hydra.example/get/f.nzb", "guid": "guid-french-title",
              "newznab:attr": [
                  { "name": "language", "value": "en" },
                  { "name": "hydraIndexerScore", "value": "100" }
              ] },
            { "title": "Show S01E01 1080p", "size": 10, "pubDate": "Wed, 01 Jan 2025 12:00:00 +0000",
              "link": "https://hydra.example/get/u.nzb", "guid": "guid-unknown-title",
              "newznab:attr": [
                  { "name": "language", "value": "en" },
                  { "name": "hydraIndexerScore", "value": "1" }
              ] }
        ]
    });
    let candidates = parse_hydra_results(&json, BASE, ChineseFamily::Macrolanguage, None);
    assert_eq!(candidates.len(), 2);
    assert_eq!(candidates[0].title_tokens, vec!["fr".to_string()]);
    assert_eq!(candidates[0].language_attr.as_deref(), Some("en"));
    assert!(
        candidates[1].title_tokens.is_empty(),
        "unknown title tokens are kept"
    );

    // E={en}: the "French"-titled candidate is dropped by the title-token
    // filter before attr ranking despite attr=en and score=100.
    let best = select_candidate(
        candidates.clone(),
        &expected(&["en"]),
        ChineseFamily::Macrolanguage,
        &excluded(),
    )
    .expect("unknown-token candidate may win via attr match");
    assert_eq!(best.guid, "guid-unknown-title");

    // With only the French-titled candidate, nothing is selectable.
    let only_french = vec![candidates[0].clone()];
    assert!(select_candidate(
        only_french,
        &expected(&["en"]),
        ChineseFamily::Macrolanguage,
        &excluded(),
    )
    .is_none());

    // Multi-language E disables the single-language title-token filter.
    let best = select_candidate(
        candidates,
        &expected(&["en", "fr"]),
        ChineseFamily::Macrolanguage,
        &excluded(),
    )
    .expect("multi-language E keeps the French-titled candidate");
    assert_eq!(best.guid, "guid-french-title");
}

#[test]
fn language_attr_normalises_name_forms_via_map() {
    let map =
        language_map_from_entries(&[(9, "English".to_string())], ChineseFamily::Macrolanguage);
    let mk = |title: &str, guid: &str, lang: &str, score: &str| {
        serde_json::json!({
            "title": title, "size": 10, "pubDate": "Wed, 01 Jan 2025 12:00:00 +0000",
            "link": format!("https://hydra.example/get/{guid}.nzb"), "guid": guid,
            "newznab:attr": [
                { "name": "language", "value": lang },
                { "name": "hydraIndexerScore", "value": score }
            ]
        })
    };
    let json = serde_json::json!({
        "items": [
            mk("Show A S01E01", "guid-name-en", "English", "10"),
            mk("Show B S01E01", "guid-code-eng", "eng", "5"),
            mk("Show C S01E01", "guid-chi", "chi", "90"),
            mk("Show D S01E01", "guid-und", "und", "80"),
            mk("Show E S01E01", "guid-unknown-name", "Klingon", "70")
        ]
    });

    let macro_candidates =
        parse_hydra_results(&json, BASE, ChineseFamily::Macrolanguage, Some(&map));
    let by_guid = |guid: &str| {
        macro_candidates
            .iter()
            .find(|c| c.guid == guid)
            .unwrap_or_else(|| panic!("{guid} missing"))
            .language_attr
            .clone()
    };
    assert_eq!(by_guid("guid-name-en"), Some("en".to_string()));
    assert_eq!(by_guid("guid-code-eng"), Some("en".to_string()));
    assert_eq!(by_guid("guid-chi"), Some("zh".to_string()));
    assert_eq!(by_guid("guid-und"), None);
    assert_eq!(by_guid("guid-unknown-name"), None);

    // "Mandarin" attr: zh under Macrolanguage, cmn under Strict.
    let mandarin_json = serde_json::json!({
        "items": [mk("Show M S01E01", "guid-mandarin", "Mandarin", "1")]
    });
    let parsed = parse_hydra_results(
        &mandarin_json,
        BASE,
        ChineseFamily::Macrolanguage,
        Some(&map),
    );
    assert_eq!(parsed[0].language_attr.as_deref(), Some("zh"));
    let parsed = parse_hydra_results(&mandarin_json, BASE, ChineseFamily::Strict, Some(&map));
    assert_eq!(parsed[0].language_attr.as_deref(), Some("cmn"));

    // select_candidate ranks the map-normalised "English" candidate first for E={en}
    // (highest score among en-matching candidates here).
    let best = select_candidate(
        macro_candidates,
        &expected(&["en"]),
        ChineseFamily::Macrolanguage,
        &excluded(),
    )
    .expect("english candidate selectable");
    assert_eq!(best.guid, "guid-name-en");
}

#[test]
fn title_token_chinese_family_controls_mandarin_exclusion() {
    let json = serde_json::json!({
        "items": [
            { "title": "Show S01E01 MANDARIN 1080p", "size": 10,
              "pubDate": "Wed, 01 Jan 2025 12:00:00 +0000",
              "link": "https://hydra.example/get/m.nzb", "guid": "guid-mandarin-title",
              "newznab:attr": [{ "name": "language", "value": "zh-Hans" }] }
        ]
    });
    // Family-independent canonical token table at parse time: mandarin -> cmn.
    let candidates = parse_hydra_results(&json, BASE, ChineseFamily::Macrolanguage, None);
    assert_eq!(candidates[0].title_tokens, vec!["cmn".to_string()]);
    let candidates_strict_parse = parse_hydra_results(&json, BASE, ChineseFamily::Strict, None);
    assert_eq!(
        candidates_strict_parse[0].title_tokens,
        vec!["cmn".to_string()]
    );

    // E={zh-Hans}: title-token comparison strips the script (zh-Hans -> zh).
    // Strict: zh vs cmn is NoMatch -> candidate excluded.
    assert!(select_candidate(
        candidates.clone(),
        &expected(&["zh-Hans"]),
        ChineseFamily::Strict,
        &excluded(),
    )
    .is_none());

    // Macrolanguage: zh vs cmn is Match -> candidate selectable and selected.
    let best = select_candidate(
        candidates,
        &expected(&["zh-Hans"]),
        ChineseFamily::Macrolanguage,
        &excluded(),
    )
    .expect("mandarin token matches zh-Hans under macrolanguage");
    assert_eq!(best.guid, "guid-mandarin-title");
}

#[tokio::test]
async fn client_search_uses_usenet_api_only_with_apikey() {
    let json = fixture("hydra_search_results.json");
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api"))
        .and(query_param("t", "tvsearch"))
        .and(query_param("tvdbid", "12345"))
        .and(query_param("season", "1"))
        .and(query_param("ep", "2"))
        .and(query_param("cat", "5030,5040"))
        .and(query_param("o", "json"))
        .and(query_param("apikey", "hydra-secret"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json))
        .mount(&server)
        .await;

    let mut config = cfg();
    config.base_url = server.uri();
    let client = HydraClient::new(
        &config,
        "hydra-secret".to_string(),
        ChineseFamily::Macrolanguage,
        HYDRA_HTTP_TIMEOUT,
    );
    assert!(!format!("{client:?}").contains("hydra-secret"));

    let query = sonarr(Some(12345), Some(1), Some(2));
    let results = client.search(&query, None).await.unwrap();
    assert_eq!(results.len(), 3);
    assert_eq!(results[1].language_attr.as_deref(), Some("en"));

    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    let url = requests[0].url.path();
    assert_eq!(url, "/api", "only the Usenet /api endpoint is used");
    assert!(!url.contains("internalapi"));
    assert!(!url.contains("torznab"));

    // search_many performs one query per supplied episode and aggregates.
    let server2 = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api"))
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture("hydra_search_empty.json")))
        .mount(&server2)
        .await;
    let mut config2 = cfg();
    config2.base_url = server2.uri();
    let client2 = HydraClient::new(
        &config2,
        "hydra-secret".to_string(),
        ChineseFamily::Macrolanguage,
        HYDRA_HTTP_TIMEOUT,
    );
    let queries = vec![
        sonarr(Some(1), Some(1), Some(1)),
        sonarr(Some(1), Some(1), Some(2)),
    ];
    let many = client2.search_many(&queries, None).await.unwrap();
    assert!(many.is_empty());
    assert_eq!(server2.received_requests().await.unwrap().len(), 2);

    // A query with no params (Sonarr without episode numbers) issues no request.
    let none_results = client2
        .search(&sonarr(None, None, None), None)
        .await
        .unwrap();
    assert!(none_results.is_empty());
    assert_eq!(
        server2.received_requests().await.unwrap().len(),
        2,
        "no text fallback without numbers means no HTTP call"
    );

    // Non-2xx surfaces a typed error without leaking the api key.
    let server3 = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api"))
        .respond_with(ResponseTemplate::new(503).set_body_string("boom hydra-secret"))
        .mount(&server3)
        .await;
    let mut config3 = cfg();
    config3.base_url = server3.uri();
    let client3 = HydraClient::new(
        &config3,
        "hydra-secret".to_string(),
        ChineseFamily::Macrolanguage,
        HYDRA_HTTP_TIMEOUT,
    );
    let err = client3
        .search(&sonarr(Some(1), Some(1), Some(1)), None)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("503"), "{err}");
    assert!(!err.to_string().contains("hydra-secret"), "{err}");
}

#[test]
fn excluded_candidates_default_is_empty() {
    let ex = ExcludedCandidates::default();
    assert!(ex.guids.is_empty());
    assert!(BTreeSet::<String>::new().is_empty());
    assert!(ex.normalized_titles.is_empty());
}

#[tokio::test]
async fn search_many_collects_successes_and_errors_only_when_all_fail() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api"))
        .and(query_param("ep", "1"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api"))
        .and(query_param("ep", "2"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(fixture("hydra_search_results.json")),
        )
        .mount(&server)
        .await;
    let mut config = cfg();
    config.base_url = server.uri();
    let client = HydraClient::new(
        &config,
        "hydra-secret".to_string(),
        ChineseFamily::Macrolanguage,
        HYDRA_HTTP_TIMEOUT,
    );
    let queries = vec![
        sonarr(Some(12345), Some(1), Some(1)),
        sonarr(Some(12345), Some(1), Some(2)),
    ];
    let many = client.search_many(&queries, None).await.unwrap();
    assert_eq!(
        many.len(),
        3,
        "second query candidates survive first failure"
    );

    // All queries fail: Err(first typed error).
    let server2 = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api"))
        .respond_with(ResponseTemplate::new(503).set_body_string("boom"))
        .mount(&server2)
        .await;
    let mut config2 = cfg();
    config2.base_url = server2.uri();
    let client2 = HydraClient::new(
        &config2,
        "hydra-secret".to_string(),
        ChineseFamily::Macrolanguage,
        HYDRA_HTTP_TIMEOUT,
    );
    let err = client2.search_many(&queries, None).await.unwrap_err();
    assert!(
        matches!(err, HydraError::Http { status: 503, .. }),
        "expected first Http error, got {err:?}"
    );
}
