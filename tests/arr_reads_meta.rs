mod common;

use common::{arr_fixture, assert_v3_request, fixture_response, v3_stub};
use sonarri18n::arr::{
    ArrClient, ArrErrorKind, CustomFormat, HttpArrClient, LanguageRef, Movie, QualityProfile,
    ReleasePush, Series,
};
use sonarri18n::config::{InstanceConfig, InstanceKind};
use std::time::Duration;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const API_KEY: &str = "secret";

fn instance(base_url: &str, url_base: &str) -> InstanceConfig {
    InstanceConfig {
        kind: InstanceKind::Sonarr,
        name: "sonarr-main".to_string(),
        base_url: base_url.to_string(),
        url_base: url_base.to_string(),
        api_key_env: "SONARR_API_KEY".to_string(),
        default_languages: None,
        check_mode: None,
    }
}

fn client_for(server: &MockServer, url_base: &str) -> HttpArrClient {
    HttpArrClient::new(
        &instance(&server.uri(), url_base),
        API_KEY.to_string(),
        reqwest::Client::new(),
    )
}

#[tokio::test]
async fn sends_v3_requests_with_api_key_and_maps_statuses() {
    // Exact v3 request with header and joined url_base.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/sonarr/api/v3/language"))
        .and(header("X-Api-Key", API_KEY))
        .respond_with(fixture_response("languages.json"))
        .mount(&server)
        .await;
    let client = client_for(&server, "/sonarr");
    let languages = client.languages().await.unwrap();
    assert_eq!(languages[0].name, "English");
    assert_v3_request(&server, "GET", "/sonarr/api/v3/language", API_KEY).await;

    // 401 => Unauthorized, and the secret never appears in error/debug text.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v3/language"))
        .respond_with(ResponseTemplate::new(401).set_body_string("unauthorized"))
        .mount(&server)
        .await;
    let client = client_for(&server, "");
    let err = client.languages().await.unwrap_err();
    assert_eq!(err.kind, ArrErrorKind::Unauthorized);
    assert!(!err.to_string().contains(API_KEY));
    assert!(!format!("{client:?}").contains(API_KEY));

    // 404 => NotFound.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v3/language"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    let client = client_for(&server, "");
    let err = client.languages().await.unwrap_err();
    assert_eq!(err.kind, ArrErrorKind::NotFound);

    // 503 => Http5xx after at most 3 attempts.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v3/language"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;
    let client = client_for(&server, "");
    let err = client.languages().await.unwrap_err();
    assert_eq!(err.kind, ArrErrorKind::Http5xx);
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 3);

    // Timeout => Timeout after at most 3 attempts.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v3/language"))
        .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_millis(250)))
        .mount(&server)
        .await;
    let http = reqwest::Client::builder()
        .timeout(Duration::from_millis(25))
        .build()
        .unwrap();
    let client = HttpArrClient::new(&instance(&server.uri(), ""), API_KEY.to_string(), http);
    let err = client.languages().await.unwrap_err();
    assert_eq!(err.kind, ArrErrorKind::Timeout);
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 3);

    // Malformed 200 JSON is a typed BadPayload.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v3/language"))
        .respond_with(ResponseTemplate::new(200).set_body_string("not-json"))
        .mount(&server)
        .await;
    let client = client_for(&server, "");
    let err = client.languages().await.unwrap_err();
    assert_eq!(err.kind, ArrErrorKind::BadPayload);

    // GET /api returns {"current":"v3","deprecated":[]}; malformed shape logs
    // and succeeds with defaults.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api"))
        .and(header("X-Api-Key", API_KEY))
        .respond_with(
            ResponseTemplate::new(200).set_body_string(r#"{"current":"v3","deprecated":[]}"#),
        )
        .mount(&server)
        .await;
    let client = client_for(&server, "");
    let version = client.api_version().await.unwrap();
    assert_eq!(version.current, "v3");
    assert!(version.deprecated.is_empty());
    assert_v3_request(&server, "GET", "/api", API_KEY).await;

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api"))
        .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"unexpected":true}"#))
        .mount(&server)
        .await;
    let client = client_for(&server, "");
    let version = client.api_version().await.unwrap();
    assert_eq!(version.current, "");
    assert!(version.deprecated.is_empty());

    // release_push posts camelCase JSON to /api/v3/release/push (Task 15).
    let server = MockServer::start().await;
    v3_stub("POST", "/api/v3/release/push", API_KEY)
        .respond_with(ResponseTemplate::new(201))
        .mount(&server)
        .await;
    let client = client_for(&server, "");
    client
        .release_push(&ReleasePush::new(
            "title",
            "http://x/get.nzb",
            "2026-12-22T00:00:00Z",
            1,
            "idx",
        ))
        .await
        .unwrap();
    assert_v3_request(&server, "POST", "/api/v3/release/push", API_KEY).await;
    let requests = server.received_requests().await.unwrap();
    let body: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(body["downloadUrl"], "http://x/get.nzb");
    assert_eq!(body["publishDate"], "2026-12-22T00:00:00Z");
}

#[tokio::test]
async fn wiremock_read_endpoints_send_exact_path_query_and_api_key() {
    let server = MockServer::start().await;
    v3_stub("GET", "/api/v3/system/status", API_KEY)
        .respond_with(fixture_response("system_status.json"))
        .mount(&server)
        .await;
    v3_stub("GET", "/api/v3/language", API_KEY)
        .respond_with(fixture_response("languages.json"))
        .mount(&server)
        .await;
    v3_stub("GET", "/api/v3/qualityprofile", API_KEY)
        .respond_with(fixture_response("qualityprofile_map.json"))
        .mount(&server)
        .await;
    v3_stub("GET", "/api/v3/customformat", API_KEY)
        .respond_with(fixture_response("customformats.json"))
        .mount(&server)
        .await;
    v3_stub("GET", "/api/v3/series/7", API_KEY)
        .respond_with(fixture_response("series.json"))
        .mount(&server)
        .await;
    v3_stub("GET", "/api/v3/movie/9", API_KEY)
        .respond_with(fixture_response("movie.json"))
        .mount(&server)
        .await;
    v3_stub("GET", "/api/v3/episode/3", API_KEY)
        .respond_with(fixture_response("episode.json"))
        .mount(&server)
        .await;
    v3_stub(
        "GET",
        "/api/v3/episode?seriesId=7&includeEpisodeFile=true",
        API_KEY,
    )
    .respond_with(
        ResponseTemplate::new(200).set_body_string(format!("[{}]", arr_fixture("episode.json"))),
    )
    .mount(&server)
    .await;

    let client = client_for(&server, "");
    assert_eq!(client.status().await.unwrap().app_name, "Sonarr");
    assert_eq!(client.languages().await.unwrap().len(), 5);
    assert_eq!(client.quality_profiles().await.unwrap()[0].id, 1);
    assert_eq!(client.custom_formats().await.unwrap().len(), 2);
    assert_eq!(client.series(7).await.unwrap().id, 7);
    assert_eq!(client.movie(9).await.unwrap().id, 9);
    assert_eq!(client.episode(3).await.unwrap().id, 3);
    let episodes = client.episodes_for_series(7).await.unwrap();
    assert_eq!(episodes.len(), 1);
    assert_eq!(episodes[0].episode_number, Some(2));

    assert_v3_request(&server, "GET", "/api/v3/system/status", API_KEY).await;
    assert_v3_request(&server, "GET", "/api/v3/language", API_KEY).await;
    assert_v3_request(&server, "GET", "/api/v3/qualityprofile", API_KEY).await;
    assert_v3_request(&server, "GET", "/api/v3/customformat", API_KEY).await;
    assert_v3_request(&server, "GET", "/api/v3/series/7", API_KEY).await;
    assert_v3_request(&server, "GET", "/api/v3/movie/9", API_KEY).await;
    assert_v3_request(&server, "GET", "/api/v3/episode/3", API_KEY).await;
    assert_v3_request(
        &server,
        "GET",
        "/api/v3/episode?seriesId=7&includeEpisodeFile=true",
        API_KEY,
    )
    .await;

    // Array-shaped qualityprofile response parses through the same endpoint.
    let server = MockServer::start().await;
    v3_stub("GET", "/api/v3/qualityprofile", API_KEY)
        .respond_with(fixture_response("qualityprofile_array.json"))
        .mount(&server)
        .await;
    let client = client_for(&server, "");
    let profiles = client.quality_profiles().await.unwrap();
    assert_eq!(profiles[0].id, 2);
    assert_eq!(profiles[0].format_items.len(), 2);
    assert_v3_request(&server, "GET", "/api/v3/qualityprofile", API_KEY).await;
}

#[test]
fn tolerant_profile_and_customformat_fixtures_parse() {
    let map: Vec<QualityProfile> =
        serde_json::from_str(&arr_fixture("qualityprofile_map.json")).unwrap();
    assert_eq!(map[0].format_items[0].format_id, 10);
    assert_eq!(map[0].format_items[0].score, 25);
    assert_eq!(map[0].format_items[1].format_id, 20);
    assert_eq!(map[0].format_items[1].score, -10);

    let array: Vec<QualityProfile> =
        serde_json::from_str(&arr_fixture("qualityprofile_array.json")).unwrap();
    assert_eq!(array[0].format_items[0].format_id, 30);
    assert_eq!(array[0].format_items[0].score, 5);
    assert_eq!(array[0].format_items[1].format_id, 40);
    assert_eq!(array[0].format_items[1].score, -5);
    assert_eq!(
        array[0].language,
        Some(LanguageRef::Name("English".to_string()))
    );

    let formats: Vec<CustomFormat> =
        serde_json::from_str(&arr_fixture("customformats.json")).unwrap();
    let english = &formats[0];
    assert_eq!(english.specs.len(), 2);
    assert_eq!(
        english.specs[0].language,
        Some(LanguageRef::Object {
            id: Some(1),
            name: Some("English".to_string())
        })
    );
    assert!(english.specs[0].required);
    assert!(!english.specs[0].negate);
    assert!(!english.specs[0].except_language);
    assert_eq!(english.specs[1].value, Some(LanguageRef::Id(2)));
    assert!(english.specs[1].negate);
    assert!(english.specs[1].except_language);
    assert!(!english.specs[1].required);
    assert_eq!(
        formats[1].specs[0].value,
        Some(LanguageRef::Name("French".to_string()))
    );

    // originalLanguage tolerates object, bare string, and numeric id.
    let series: Series = serde_json::from_str(&arr_fixture("series.json")).unwrap();
    assert_eq!(
        series.original_language,
        Some(LanguageRef::Object {
            id: Some(5),
            name: Some("Japanese".to_string())
        })
    );
    let movie: Movie = serde_json::from_str(&arr_fixture("movie.json")).unwrap();
    assert_eq!(
        movie.original_language,
        Some(LanguageRef::Name("Japanese".to_string()))
    );

    let mut numeric: serde_json::Value = serde_json::from_str(&arr_fixture("series.json")).unwrap();
    numeric["originalLanguage"] = serde_json::json!(5);
    let series_numeric: Series = serde_json::from_value(numeric).unwrap();
    assert_eq!(series_numeric.original_language, Some(LanguageRef::Id(5)));

    let mut movie_string: serde_json::Value =
        serde_json::from_str(&arr_fixture("movie.json")).unwrap();
    movie_string["originalLanguage"] = serde_json::json!({"id": 1, "name": "English"});
    let movie_object: Movie = serde_json::from_value(movie_string).unwrap();
    assert_eq!(
        movie_object.original_language,
        Some(LanguageRef::Object {
            id: Some(1),
            name: Some("English".to_string())
        })
    );
}

#[tokio::test]
async fn redirect_and_html_responses_report_clear_errors() {
    let no_redirect_http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    // 302 from an auth proxy is reported as Rejected without following.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v3/system/status"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("Location", "https://auth.example/login")
                .set_body_string("<html><body>Login</body></html>"),
        )
        .mount(&server)
        .await;
    let client = HttpArrClient::new(
        &instance(&server.uri(), ""),
        API_KEY.to_string(),
        no_redirect_http,
    );
    let err = client.status().await.unwrap_err();
    assert_eq!(err.kind, ArrErrorKind::Rejected);
    assert_eq!(err.status, Some(302));
    assert!(err.message.contains("HTTP 302"), "{}", err.message);
    assert!(
        err.message
            .contains("redirect to https://auth.example/login"),
        "{}",
        err.message
    );
    assert!(
        err.message.contains("redirects are not followed"),
        "{}",
        err.message
    );
    assert!(err.message.contains("bypass /api/*"), "{}", err.message);
    assert!(!err.message.contains(API_KEY), "{}", err.message);
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1, "redirect must not be followed");

    // 200 HTML login page returns a BadPayload with content-type, preview,
    // and proxy bypass guidance; the API key is redacted.
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v3/system/status"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            format!("<!DOCTYPE html><html><body>Authelia login {API_KEY}</body></html>"),
            "text/html; charset=utf-8",
        ))
        .mount(&server)
        .await;
    let client = HttpArrClient::new(
        &instance(&server.uri(), ""),
        API_KEY.to_string(),
        reqwest::Client::new(),
    );
    let err = client.status().await.unwrap_err();
    assert_eq!(err.kind, ArrErrorKind::BadPayload);
    assert!(
        err.message.contains("content-type: text/html"),
        "{}",
        err.message
    );
    assert!(
        err.message.contains("non-JSON HTML response"),
        "{}",
        err.message
    );
    assert!(
        err.message.contains("configure proxy bypass"),
        "{}",
        err.message
    );
    assert!(err.message.contains("<!DOCTYPE html>"), "{}", err.message);
    assert!(!err.message.contains(API_KEY), "{}", err.message);
    assert!(err.message.contains("REDACTED"), "{}", err.message);
}
