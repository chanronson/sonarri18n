mod common;

use common::{arr_fixture, assert_v3_request, fixture_response, v3_stub};
use serde_json::json;
use sonarri18n::arr::{
    ArrClient, ArrErrorKind, CustomFormat, Episode, HistoryPage, HistoryQuery, HttpArrClient,
    LanguageRef, QualityProfile, QueueItem, Series,
};
use sonarri18n::config::{InstanceConfig, InstanceKind};
use sonarri18n::evidence::{RawLanguageList, RawStreamLanguage};
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

const API_KEY: &str = "secret";

fn instance(base_url: &str) -> InstanceConfig {
    InstanceConfig {
        kind: InstanceKind::Sonarr,
        name: "sonarr-main".to_string(),
        base_url: base_url.to_string(),
        url_base: String::new(),
        api_key_env: "SONARR_API_KEY".to_string(),
        default_languages: None,
        check_mode: None,
    }
}

fn client_for(server: &MockServer) -> HttpArrClient {
    HttpArrClient::new(
        &instance(&server.uri()),
        API_KEY.to_string(),
        reqwest::Client::new(),
    )
}

#[tokio::test]
async fn reads_files_history_and_queue_with_tolerant_shapes() {
    let server = MockServer::start().await;
    v3_stub("GET", "/api/v3/episodefile/42", API_KEY)
        .respond_with(fixture_response("episodefile.json"))
        .mount(&server)
        .await;
    v3_stub("GET", "/api/v3/moviefile/88", API_KEY)
        .respond_with(fixture_response("moviefile.json"))
        .mount(&server)
        .await;
    v3_stub(
        "GET",
        "/api/v3/history?since=2026-12-22T00:00:00Z&page=1&pageSize=100",
        API_KEY,
    )
    .respond_with(fixture_response("history.json"))
    .mount(&server)
    .await;
    v3_stub("GET", "/api/v3/queue", API_KEY)
        .respond_with(fixture_response("queue.json"))
        .mount(&server)
        .await;

    let client = client_for(&server);
    let file = client.episode_file(42).await.unwrap();
    assert_eq!(file.id, 42);
    assert_eq!(file.size, Some(2_147_483_648));
    assert_eq!(file.languages.len(), 1);
    assert_eq!(
        file.media_info.as_ref().unwrap().audio_languages,
        Some(RawLanguageList::Single("English/French".to_string()))
    );
    let episode_ids: Vec<i64> = file.episodes.iter().map(|ep| ep.id).collect();
    assert_eq!(episode_ids, vec![3, 4]);

    let movie_file = client.movie_file(88).await.unwrap();
    assert_eq!(movie_file.id, 88);
    let media = movie_file.media_info.as_ref().unwrap();
    assert_eq!(media.audio_streams.as_ref().unwrap().len(), 2);
    assert_eq!(
        media.audio_streams.as_ref().unwrap()[0].language,
        Some(RawStreamLanguage::Object {
            id: Some(1),
            name: Some("English".to_string())
        })
    );
    assert_eq!(media.subtitle_streams.as_ref().unwrap().len(), 2);
    assert!(media.subtitle_streams.as_ref().unwrap()[1].forced);

    let query = HistoryQuery {
        since: Some("2026-12-22T00:00:00Z".to_string()),
        page: 1,
        page_size: 100,
        download_id: None,
    };
    let history: HistoryPage = client.history(&query).await.unwrap();
    assert_eq!(history.total_records, 3);
    assert_eq!(history.records.len(), 3);
    assert_eq!(
        history.records[0].download_id.as_deref(),
        Some("guid-sonarr-1")
    );
    assert_eq!(history.records[0].event_type, "download");
    assert_eq!(history.records[0].series_id, Some(7));
    assert_eq!(history.records[0].episode_id, Some(3));
    assert_eq!(history.records[0].episode_file_id, Some(42));
    assert_eq!(
        history.records[1].download_id.as_deref(),
        Some("guid-radarr-1")
    );
    assert_eq!(history.records[1].event_type, "Download");
    assert_eq!(history.records[1].movie_id, Some(9));
    assert_eq!(history.records[1].movie_file_id, Some(88));
    assert_eq!(history.records[2].event_type, "grab");
    // Server-side history filters are unverified (§20): filter client-side.
    let downloads: Vec<_> = history
        .records
        .iter()
        .filter(|r| r.event_type.eq_ignore_ascii_case("download"))
        .collect();
    assert_eq!(downloads.len(), 2);

    let queue: Vec<QueueItem> = client.queue().await.unwrap();
    assert_eq!(queue.len(), 2);
    assert_eq!(queue[0].id, 501);
    assert_eq!(queue[0].download_id.as_deref(), Some("guid-queue-1"));
    assert_eq!(queue[0].title, "Test.Show.S01E01E02.1080p");
    assert_eq!(queue[0].status.as_deref(), Some("downloading"));
    assert_eq!(queue[0].tracked_download_state, None);
    assert_eq!(queue[0].output_path, None);
    assert_eq!(queue[0].series_id, None);
    assert_eq!(queue[0].episode_id, None);
    assert_eq!(queue[0].movie_id, None);
    assert!(queue[0].status_messages.is_empty());
    assert_eq!(
        queue[0].languages,
        vec![
            LanguageRef::Name("English".to_string()),
            LanguageRef::Object {
                id: Some(2),
                name: Some("French".to_string())
            },
            LanguageRef::Id(5),
        ]
    );
    assert_eq!(queue[1].download_id.as_deref(), Some("guid-queue-2"));

    assert_v3_request(&server, "GET", "/api/v3/episodefile/42", API_KEY).await;
    assert_v3_request(&server, "GET", "/api/v3/moviefile/88", API_KEY).await;
    assert_v3_request(
        &server,
        "GET",
        "/api/v3/history?since=2026-12-22T00:00:00Z&page=1&pageSize=100",
        API_KEY,
    )
    .await;
    assert_v3_request(&server, "GET", "/api/v3/queue", API_KEY).await;

    // Episode file also tolerates structured audioStreams mediaInfo.
    let server = MockServer::start().await;
    Mock::given(path("/api/v3/episodefile/43"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            r#"{
              "id": 43,
              "path": "/tv/Show/S01E03.mkv",
              "languages": ["English"],
              "mediaInfo": {
                "audioStreams": [{"language": {"id": 1, "name": "English"}}],
                "subtitleStreams": [{"language": "French", "forced": true}]
              },
              "episodes": [{"id": 5}, {"id": 6}, {"id": 5}]
            }"#,
            "application/json",
        ))
        .mount(&server)
        .await;
    let file = client_for(&server).episode_file(43).await.unwrap();
    assert_eq!(
        file.media_info
            .as_ref()
            .unwrap()
            .audio_streams
            .as_ref()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(file.episodes.len(), 3);
    assert_eq!(file.episodes[0].id, 5);
    assert_eq!(file.episodes[1].id, 6);

    // moviefile 404 => ArrErrorKind::NotFound; no DoneGone decision in the client.
    let server = MockServer::start().await;
    Mock::given(path("/api/v3/moviefile/404"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    let err = client_for(&server).movie_file(404).await.unwrap_err();
    assert_eq!(err.kind, ArrErrorKind::NotFound);
    assert_eq!(err.status, Some(404));

    // History lookup by downloadId carries the exact param.
    let server = MockServer::start().await;
    v3_stub("GET", "/api/v3/history?downloadId=guid-lookup", API_KEY)
        .respond_with(fixture_response("history.json"))
        .mount(&server)
        .await;
    let lookup = HistoryQuery {
        download_id: Some("guid-lookup".to_string()),
        ..HistoryQuery::default()
    };
    assert_eq!(lookup.page, 1);
    assert_eq!(lookup.page_size, 100);
    let page = client_for(&server).history(&lookup).await.unwrap();
    assert_eq!(page.records.len(), 3);
    assert_v3_request(
        &server,
        "GET",
        "/api/v3/history?downloadId=guid-lookup",
        API_KEY,
    )
    .await;

    // Queue tolerates an `{records: [...]}` envelope.
    let server = MockServer::start().await;
    Mock::given(path("/api/v3/queue"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            r#"{"records":[{"id":77,"downloadId":"guid-env","title":"Wrapped","languages":["German"],"seriesId":12,"episodeId":"13","outputPath":"/tv/wrapped","tracked_download_state":"warning","statusMessages":[{"title":"Wrapped","messages":["problem"]}],"unknownField":{"nested":true}}],"totalRecords":1}"#,
            "application/json",
        ))
        .mount(&server)
        .await;
    let queue = client_for(&server).queue().await.unwrap();
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].id, 77);
    assert_eq!(queue[0].title, "Wrapped");
    assert_eq!(queue[0].series_id, Some(12));
    assert_eq!(queue[0].episode_id, Some(13));
    assert_eq!(queue[0].output_path.as_deref(), Some("/tv/wrapped"));
    assert_eq!(queue[0].tracked_download_state.as_deref(), Some("warning"));
    assert_eq!(queue[0].status_messages.len(), 1);
    assert_eq!(queue[0].status_messages[0].messages, vec!["problem"]);
    assert_eq!(
        queue[0].languages,
        vec![LanguageRef::Name("German".to_string())]
    );
}

#[tokio::test]
async fn wiremock_episode_by_series_uses_exact_query_and_api_key() {
    let server = MockServer::start().await;
    v3_stub(
        "GET",
        "/api/v3/episode?seriesId=7&includeEpisodeFile=true",
        API_KEY,
    )
    .respond_with(fixture_response("episode_by_series.json"))
    .mount(&server)
    .await;

    let client = client_for(&server);
    let episodes: Vec<Episode> = client.episodes_for_series(7).await.unwrap();
    assert_eq!(episodes.len(), 2);
    assert_eq!(episodes[0].id, 3);
    assert_eq!(episodes[0].season_number, Some(1));
    assert_eq!(episodes[0].episode_number, Some(1));
    assert_eq!(episodes[0].episode_file_id, Some(42));
    assert_eq!(episodes[1].id, 4);
    assert_eq!(episodes[1].season_number, Some(1));
    assert_eq!(episodes[1].episode_number, Some(2));
    assert_eq!(episodes[1].episode_file_id, Some(42));
    assert_v3_request(
        &server,
        "GET",
        "/api/v3/episode?seriesId=7&includeEpisodeFile=true",
        API_KEY,
    )
    .await;
}

#[test]
fn derivation_fixture_set_covers_profile_and_custom_format_cases() {
    let expected_files = [
        "derivation/customformat_required_true.json",
        "derivation/customformat_negate_true.json",
        "derivation/customformat_except_language.json",
        "derivation/customformat_any_original.json",
        "derivation/customformat_spec_language.json",
        "derivation/customformat_spec_value.json",
        "derivation/qualityprofile_negative_score.json",
        "derivation/qualityprofile_unlisted_format.json",
        "derivation/qualityprofile_formatitems_map.json",
        "derivation/qualityprofile_formatitems_array.json",
        "derivation/series_original_language_object.json",
        "derivation/series_original_language_string.json",
        "derivation/series_original_language_numeric.json",
    ];
    let load = |name: &str| -> serde_json::Value {
        serde_json::from_str(&arr_fixture(name))
            .unwrap_or_else(|e| panic!("invalid JSON in {name}: {e}"))
    };
    for name in expected_files {
        load(name);
    }

    let required: Vec<CustomFormat> =
        serde_json::from_str(&arr_fixture("derivation/customformat_required_true.json")).unwrap();
    assert!(required[0].specs[0].required);
    assert!(!required[0].specs[0].negate);
    assert!(!required[0].specs[0].except_language);
    assert_eq!(
        required[0].specs[0].language,
        Some(LanguageRef::Object {
            id: Some(1),
            name: Some("English".to_string())
        })
    );

    let negate: Vec<CustomFormat> =
        serde_json::from_str(&arr_fixture("derivation/customformat_negate_true.json")).unwrap();
    assert!(negate[0].specs[0].negate);

    let except: Vec<CustomFormat> =
        serde_json::from_str(&arr_fixture("derivation/customformat_except_language.json")).unwrap();
    assert!(except[0].specs[0].except_language);

    let any_original: Vec<CustomFormat> =
        serde_json::from_str(&arr_fixture("derivation/customformat_any_original.json")).unwrap();
    assert_eq!(any_original[0].specs.len(), 2);
    assert_eq!(
        any_original[0].specs[0].language.as_ref().unwrap().name(),
        Some("Any")
    );
    assert_eq!(
        any_original[0].specs[1].language.as_ref().unwrap().name(),
        Some("Original")
    );

    let spec_language: Vec<CustomFormat> =
        serde_json::from_str(&arr_fixture("derivation/customformat_spec_language.json")).unwrap();
    assert_eq!(
        spec_language[0].specs[0].language,
        Some(LanguageRef::Object {
            id: Some(5),
            name: Some("Mandarin".to_string())
        })
    );

    let spec_value: Vec<CustomFormat> =
        serde_json::from_str(&arr_fixture("derivation/customformat_spec_value.json")).unwrap();
    assert_eq!(spec_value[0].specs[0].value, Some(LanguageRef::Id(2)));

    let negative: Vec<QualityProfile> = serde_json::from_str(&arr_fixture(
        "derivation/qualityprofile_negative_score.json",
    ))
    .unwrap();
    assert_eq!(negative[0].format_items[0].score, -50);

    let unlisted: Vec<QualityProfile> = serde_json::from_str(&arr_fixture(
        "derivation/qualityprofile_unlisted_format.json",
    ))
    .unwrap();
    assert_eq!(unlisted[0].format_items[0].format_id, 999);

    let map: Vec<QualityProfile> = serde_json::from_str(&arr_fixture(
        "derivation/qualityprofile_formatitems_map.json",
    ))
    .unwrap();
    assert_eq!(map[0].format_items.len(), 2);
    assert_eq!(map[0].format_items[0].format_id, 10);

    let array: Vec<QualityProfile> = serde_json::from_str(&arr_fixture(
        "derivation/qualityprofile_formatitems_array.json",
    ))
    .unwrap();
    assert_eq!(array[0].format_items.len(), 2);
    assert_eq!(array[0].format_items[0].format_id, 15);

    let object: Series = serde_json::from_str(&arr_fixture(
        "derivation/series_original_language_object.json",
    ))
    .unwrap();
    assert_eq!(
        object.original_language,
        Some(LanguageRef::Object {
            id: Some(5),
            name: Some("Japanese".to_string())
        })
    );
    let string: Series = serde_json::from_str(&arr_fixture(
        "derivation/series_original_language_string.json",
    ))
    .unwrap();
    assert_eq!(
        string.original_language,
        Some(LanguageRef::Name("Japanese".to_string()))
    );
    let numeric: Series = serde_json::from_str(&arr_fixture(
        "derivation/series_original_language_numeric.json",
    ))
    .unwrap();
    assert_eq!(numeric.original_language, Some(LanguageRef::Id(5)));
}

#[tokio::test]
async fn library_list_reads_tolerate_array_envelope_and_single() {
    let server = MockServer::start().await;
    let series: serde_json::Value = serde_json::from_str(&arr_fixture("series.json")).unwrap();
    let movie: serde_json::Value = serde_json::from_str(&arr_fixture("movie.json")).unwrap();
    v3_stub("GET", "/api/v3/series", API_KEY)
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([series])))
        .mount(&server)
        .await;
    v3_stub("GET", "/api/v3/movie", API_KEY)
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([movie])))
        .mount(&server)
        .await;
    v3_stub("GET", "/api/v3/episodefile?seriesId=7", API_KEY)
        .respond_with(fixture_response("episodefiles.json"))
        .mount(&server)
        .await;
    v3_stub("GET", "/api/v3/moviefile?movieId=9", API_KEY)
        .respond_with(fixture_response("moviefiles.json"))
        .mount(&server)
        .await;

    let client = client_for(&server);
    let all_series = client.all_series().await.unwrap();
    assert_eq!(all_series.len(), 1);
    assert_eq!(all_series[0].id, 7);
    let all_movies = client.all_movies().await.unwrap();
    assert_eq!(all_movies.len(), 1);
    assert_eq!(all_movies[0].id, 9);
    assert_eq!(all_movies[0].movie_file_id, Some(88));
    let episode_files = client.episode_files(7).await.unwrap();
    assert_eq!(episode_files.len(), 1);
    assert_eq!(episode_files[0].id, 42);
    assert_eq!(episode_files[0].series_id, Some(7));
    assert_eq!(episode_files[0].season_number, Some(1));
    assert_eq!(episode_files[0].episode_number, Some(1));
    let movie_files = client.movie_files(9).await.unwrap();
    assert_eq!(movie_files.len(), 1);
    assert_eq!(movie_files[0].id, 88);
    assert_eq!(movie_files[0].movie_id, Some(9));
    assert_v3_request(&server, "GET", "/api/v3/series", API_KEY).await;
    assert_v3_request(&server, "GET", "/api/v3/movie", API_KEY).await;
    assert_v3_request(&server, "GET", "/api/v3/episodefile?seriesId=7", API_KEY).await;
    assert_v3_request(&server, "GET", "/api/v3/moviefile?movieId=9", API_KEY).await;

    let episode: serde_json::Value =
        serde_json::from_str(&arr_fixture("episodefiles.json")).unwrap();
    let episode_object = episode[0].clone();
    let movie_file: serde_json::Value =
        serde_json::from_str(&arr_fixture("moviefiles.json")).unwrap();

    let server = MockServer::start().await;
    Mock::given(path("/api/v3/episodefile"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"records": [episode_object]})),
        )
        .mount(&server)
        .await;
    Mock::given(path("/api/v3/moviefile"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"items": movie_file})))
        .mount(&server)
        .await;
    let client = client_for(&server);
    assert_eq!(client.episode_files(7).await.unwrap()[0].series_id, Some(7));
    assert_eq!(client.movie_files(9).await.unwrap()[0].movie_id, Some(9));

    let server = MockServer::start().await;
    Mock::given(path("/api/v3/episodefile"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": 44,
            "series_id": "8",
            "season_number": 2,
            "episode_number": 3,
            "path": "/tv/Test Show/S02E03.mkv",
            "episodes": []
        })))
        .mount(&server)
        .await;
    Mock::given(path("/api/v3/moviefile"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!(null)))
        .mount(&server)
        .await;
    let client = client_for(&server);
    let single = client.episode_files(8).await.unwrap();
    assert_eq!(single.len(), 1);
    assert_eq!(single[0].id, 44);
    assert_eq!(single[0].series_id, Some(8));
    assert_eq!(single[0].season_number, Some(2));
    assert_eq!(single[0].episode_number, Some(3));
    assert!(client.movie_files(9).await.unwrap().is_empty());
}

#[test]
fn episode_tolerates_duplicate_episode_file_and_episode_file_id_fields() {
    let episode: Episode = serde_json::from_str(
        r#"{"id":3,"seriesId":7,"seasonNumber":1,"episodeNumber":1,"hasFile":true,"episodeFileId":42,"episodeFile":{"id":42,"path":"/tv/x.mkv"}}"#,
    )
    .unwrap();
    assert_eq!(episode.id, 3);
    assert_eq!(episode.series_id, Some(7));
    assert_eq!(episode.season_number, Some(1));
    assert_eq!(episode.episode_number, Some(1));
    assert_eq!(episode.episode_file_id, Some(42));
    assert!(episode.has_file);
}

#[test]
fn movie_tolerates_duplicate_movie_file_and_movie_file_id_fields() {
    let movie: sonarri18n::arr::Movie = serde_json::from_str(
        r#"{"id":9,"title":"Test Movie","movieFileId":88,"movieFile":{"id":88,"path":"/movies/x.mkv"}}"#,
    )
    .unwrap();
    assert_eq!(movie.id, 9);
    assert_eq!(movie.title, "Test Movie");
    assert_eq!(movie.movie_file_id, Some(88));

    let no_file: sonarri18n::arr::Movie =
        serde_json::from_str(r#"{"id":9,"movieFileId":0,"movieFile":null}"#).unwrap();
    assert_eq!(no_file.movie_file_id, Some(0));

    let flat_id: sonarri18n::arr::Movie =
        serde_json::from_str(r#"{"id":9,"movieFileId":77,"movieFile":null}"#).unwrap();
    assert_eq!(flat_id.movie_file_id, Some(77));
}

#[test]
fn history_page_missing_total_records_uses_unknown_sentinel() {
    let page: HistoryPage = serde_json::from_str(
        r#"{"page":1,"pageSize":100,"records":[{"id":1,"date":"2026-12-22T03:00:00Z","eventType":"download","sourceTitle":"X"}]}"#,
    )
    .unwrap();
    assert_eq!(page.records.len(), 1);
    assert_eq!(page.total_records, u32::MAX);
}
