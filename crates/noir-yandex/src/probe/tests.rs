use super::*;
use serde_json::json;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn mount(server: &MockServer, route: &str, body: serde_json::Value) {
    Mock::given(method("GET"))
        .and(path(route))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"result": body})))
        .mount(server)
        .await;
}

async fn profile(server: &MockServer) {
    mount(
        server,
        "/account/status",
        json!({"account":{"uid":42},"plus":{"hasPlus":true}}),
    )
    .await;
}

#[tokio::test]
async fn denied_access_stops_without_retrying_or_leaking_server_body() {
    for code in [401, 403] {
        let server = MockServer::start().await;
        Mock::given(path("/account/status"))
            .respond_with(
                ResponseTemplate::new(code)
                    .set_body_json(json!({"error":{"message":"token-secret-from-server"}})),
            )
            .mount(&server)
            .await;
        let report = run_at("token-secret", &ProbeOptions::default(), &server.uri())
            .await
            .unwrap();
        assert!(report.stopped);
        assert!(!report.access_confirmed);
        assert_eq!(report.checks[0].status, CheckStatus::Unavailable);
        assert!(!report.to_markdown().contains("token-secret"));
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn missing_uid_does_not_confirm_access_or_continue() {
    let server = MockServer::start().await;
    mount(&server, "/account/status", json!({})).await;
    let report = run_at("test-token", &ProbeOptions::default(), &server.uri())
        .await
        .unwrap();
    assert!(report.stopped);
    assert!(!report.access_confirmed);
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn isolated_missing_feature_does_not_prevent_later_checks() {
    let server = MockServer::start().await;
    profile(&server).await;
    mount(
        &server,
        "/users/42/likes/tracks",
        json!({"library":{"tracks":[]}}),
    )
    .await;
    Mock::given(path("/users/42/playlists/list"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    mount(&server, "/search", json!({"tracks":{"results":[]}})).await;
    mount(&server, "/rotor/stations/dashboard", json!({})).await;
    let report = run_at("test-token", &ProbeOptions::default(), &server.uri())
        .await
        .unwrap();
    assert!(report.access_confirmed);
    assert!(!report.stopped);
    assert_eq!(
        report
            .checks
            .iter()
            .find(|c| c.name == "Плейлисты")
            .unwrap()
            .status,
        CheckStatus::Unavailable
    );
    assert_eq!(
        report
            .checks
            .iter()
            .find(|c| c.name == "Поиск")
            .unwrap()
            .status,
        CheckStatus::Works
    );
    assert_eq!(
        report
            .checks
            .iter()
            .find(|c| c.name == "Аудиопоток")
            .unwrap()
            .status,
        CheckStatus::NeedsVerification
    );
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 5);
    assert!(
        requests
            .iter()
            .all(|r| r.headers["x-yandex-music-client"] == "NoirFlow/0.1.0")
    );
}

#[tokio::test]
async fn denial_mid_probe_stops_remaining_requests() {
    let server = MockServer::start().await;
    profile(&server).await;
    Mock::given(path("/users/42/likes/tracks"))
        .and(header("authorization", "OAuth test-token"))
        .respond_with(ResponseTemplate::new(403))
        .mount(&server)
        .await;
    let report = run_at("test-token", &ProbeOptions::default(), &server.uri())
        .await
        .unwrap();
    assert!(report.stopped);
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn redirects_do_not_forward_the_token() {
    let server = MockServer::start().await;
    let target = MockServer::start().await;
    Mock::given(path("/account/status"))
        .respond_with(
            ResponseTemplate::new(307)
                .insert_header("location", format!("{}/stolen", target.uri())),
        )
        .mount(&server)
        .await;
    let report = run_at("test-token", &ProbeOptions::default(), &server.uri())
        .await
        .unwrap();
    assert!(report.stopped);
    assert!(target.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn empty_token_is_rejected_before_network() {
    assert!(matches!(
        probe("  ", &ProbeOptions::default()).await,
        Err(ProbeError::MissingToken)
    ));
}

#[test]
fn ambiguous_transport_errors_stop_before_any_later_endpoint() {
    // yamuse reads the body before HTTP status; a truncated 403 body looks like Network.
    for error in [
        Error::Network("secret body".into()),
        Error::TimedOut,
        Error::InvalidResponse("secret body".into()),
    ] {
        let mut report = ProbeReport::not_run();
        assert!(!report.record(3, Err(error)));
        assert!(report.stopped);
        assert!(!report.to_markdown().contains("secret body"));
    }
}

#[tokio::test]
async fn failed_track_lookup_keeps_the_error_instead_of_claiming_missing_track() {
    for code in [429, 500] {
        let server = MockServer::start().await;
        profile(&server).await;
        mount(
            &server,
            "/users/42/likes/tracks",
            json!({"library":{"tracks":[]}}),
        )
        .await;
        mount(&server, "/users/42/playlists/list", json!([])).await;
        mount(&server, "/search", json!({"tracks":{"results":[]}})).await;
        Mock::given(method("POST"))
            .and(path("/tracks"))
            .respond_with(ResponseTemplate::new(code))
            .mount(&server)
            .await;
        mount(&server, "/rotor/stations/dashboard", json!({})).await;
        let options = ProbeOptions {
            track_id: Some(7),
            ..Default::default()
        };
        let report = run_at("test-token", &options, &server.uri()).await.unwrap();
        assert_eq!(report.checks[6].status, CheckStatus::NeedsVerification);
        assert!(!report.checks[6].detail.contains("не найден"));
    }
}

#[tokio::test]
async fn format_and_lyrics_results_do_not_reflect_untrusted_text_or_urls() {
    let server = MockServer::start().await;
    profile(&server).await;
    mount(
        &server,
        "/users/42/likes/tracks",
        json!({"library":{"tracks":[]}}),
    )
    .await;
    mount(&server, "/users/42/playlists/list", json!([])).await;
    mount(&server, "/search", json!({"tracks":{"results":[]}})).await;
    Mock::given(method("POST"))
        .and(path("/tracks"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"result":[{"id":"7","available":true}]})),
        )
        .mount(&server)
        .await;
    mount(&server, "/tracks/7/download-info", json!([
        {"codec":"mp3","bitrateInKbps":320,"preview":false,"downloadInfoUrl":"https://secret-url.invalid"},
        {"codec":"token-secret | injected\nrow","preview":true}
    ])).await;
    mount(
        &server,
        "/tracks/7/supplement",
        json!({"lyrics":{"fullLyrics":"token-secret lyrics","hasRights":true}}),
    )
    .await;
    mount(&server, "/rotor/stations/dashboard", json!({})).await;
    let options = ProbeOptions {
        track_id: Some(7),
        ..Default::default()
    };
    let report = run_at("token-secret", &options, &server.uri())
        .await
        .unwrap();
    assert!(!report.stopped);
    assert_eq!(report.checks[6].status, CheckStatus::Works);
    assert_eq!(report.checks[7].status, CheckStatus::Works);
    assert_eq!(report.checks[8].status, CheckStatus::Works);
    let markdown = report.to_markdown();
    assert!(markdown.contains("MP3, 320 кбит/с, preview=нет"));
    assert!(markdown.contains("неизвестный кодек"));
    assert!(!markdown.contains("token-secret"));
    assert!(!markdown.contains("secret-url"));
    assert_eq!(server.received_requests().await.unwrap().len(), 8);
}
