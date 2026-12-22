//! Shared integration-test helpers: fixture loading and wiremock *arr v3
//! request assertions used by Task 6 and Task 7.

#![allow(dead_code)]

use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockBuilder, MockServer, Request};

/// Loads a named fixture from `tests/fixtures/arr/`.
pub fn arr_fixture(name: &str) -> String {
    let path = format!("{}/tests/fixtures/arr/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read fixture {path}: {e}"))
}

fn request_path_and_query(request: &Request) -> String {
    match request.url.query() {
        Some(query) => format!("{}?{}", request.url.path(), query),
        None => request.url.path().to_string(),
    }
}

/// Asserts that at least one request was sent with the exact method and
/// path+query, and that every matching request carried `X-Api-Key: <api_key>`.
pub async fn assert_v3_request(
    server: &MockServer,
    expected_method: &str,
    exact_path_and_query: &str,
    api_key: &str,
) {
    let requests = server.received_requests().await.unwrap();
    let matching: Vec<&Request> = requests
        .iter()
        .filter(|request| {
            request
                .method
                .as_str()
                .eq_ignore_ascii_case(expected_method)
                && request_path_and_query(request) == exact_path_and_query
        })
        .collect();
    assert!(
        !matching.is_empty(),
        "expected {expected_method} {exact_path_and_query}; received: {:?}",
        requests
            .iter()
            .map(|r| format!("{} {}", r.method, request_path_and_query(r)))
            .collect::<Vec<_>>()
    );
    for request in matching {
        let actual = request
            .headers
            .get("x-api-key")
            .and_then(|value| value.to_str().ok());
        assert_eq!(
            actual,
            Some(api_key),
            "missing or wrong X-Api-Key for {expected_method} {exact_path_and_query}"
        );
    }
}

/// Builds a wiremock stub matching an exact method, path+query, and
/// `X-Api-Key` header so the stub itself enforces the same contract as
/// [`assert_v3_request`].
pub fn v3_stub(expected_method: &str, exact_path_and_query: &str, api_key: &str) -> MockBuilder {
    let (path_only, query) = match exact_path_and_query.split_once('?') {
        Some((path_part, query_part)) => (path_part, Some(query_part)),
        None => (exact_path_and_query, None),
    };
    let mut mock = Mock::given(method(expected_method.to_ascii_uppercase()))
        .and(header("X-Api-Key", api_key))
        .and(path(path_only));
    if let Some(query) = query {
        for pair in query.split('&') {
            let (key, value) = pair
                .split_once('=')
                .unwrap_or_else(|| panic!("invalid query pair: {pair}"));
            mock = mock.and(query_param(key, value));
        }
    }
    mock
}

/// Small helper to turn a fixture file into a wiremock 200 response.
pub fn fixture_response(name: &str) -> wiremock::ResponseTemplate {
    wiremock::ResponseTemplate::new(200).set_body_string(arr_fixture(name))
}
