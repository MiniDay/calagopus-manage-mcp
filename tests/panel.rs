//! Panel identity: `calagopus_panel_info` and the authentication errors it surfaces.

mod common;

use std::sync::Arc;

use common::*;

use axum::Json;
use axum::Router;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use calagopus_manage_mcp::panel::PanelClient;

#[tokio::test]
async fn panel_info_reports_the_account_and_key() {
    let harness = Harness::start(&[], &["/"]).await;
    let result = harness.server.panel_info().await.unwrap();
    assert_ok(&result);

    let text = text_of(&result);
    assert!(text.contains("testuser"), "missing username:\n{text}");
    assert!(text.contains("test@example.com"), "missing email:\n{text}");

    let structured = structured_of(&result);
    assert_eq!(structured["account"]["username"], "testuser");
    assert_eq!(structured["server_count"], 1);
    assert_eq!(structured["allowed_dirs"], json!([structured["cwd"]]));
    assert_eq!(structured["allow_all_dir"], false);
    assert!(
        structured["cwd"]
            .as_str()
            .is_some_and(|cwd| !cwd.is_empty()),
        "panel_info should report cwd"
    );
    assert!(
        structured["api_key_hint"]
            .as_str()
            .unwrap()
            .starts_with("c7sp_tes"),
        "the key hint must not leak the whole key"
    );
}

#[tokio::test]
async fn panel_info_reports_effective_directories_and_unrestricted_access() {
    for unrestricted in [false, true] {
        let state = MockState::new(&[], &["/"]);
        let base = serve(Arc::clone(&state)).await;
        let root = scratch_dir("panel-dirs");
        let mut config = test_config(&base, root.clone(), false, None);
        config
            .allow_dirs
            .extend([root.join("nested"), root.clone()]);
        config.allow_all_dir = unrestricted;
        let harness = Harness::with_config(state, config);
        let result = harness.server.panel_info().await.unwrap();
        assert_ok(&result);
        let info = structured_of(&result);
        assert_eq!(info["allow_all_dir"], unrestricted);
        if unrestricted {
            assert_eq!(info["allowed_dirs"], json!([]));
            assert!(text_of(&result).contains("unrestricted"));
        } else {
            let cwd = std::path::Path::new(info["cwd"].as_str().unwrap());
            assert_eq!(info["allowed_dirs"], json!([cwd, cwd.join("nested")]));
        }
    }
}

#[tokio::test]
async fn a_wrong_api_key_is_reported_as_an_authentication_failure() {
    let state = MockState::new(&[], &["/"]);
    let base = serve(Arc::clone(&state)).await;
    let mut config = test_config(&base, scratch_dir("wrongkey"), false, None);
    config.api_key = "c7sp_wrong_key_00000000000000000000000000000000".to_string();
    let harness = Harness::with_config(state, config);

    let result = harness.server.panel_info().await.unwrap();
    assert_tool_error(&result, "CALAGOPUS_API_KEY");
    assert!(
        text_of(&result).contains("401"),
        "the error should name the status:\n{}",
        text_of(&result)
    );
}

/// A panel URL that redirects makes reqwest drop the `Authorization` header, so the panel
/// answers 401 even though the key is fine. The error must name the redirect rather than
/// blaming the key — the mistake that produced the misleading 401 in production.
#[tokio::test]
async fn a_redirect_is_reported_as_a_redirect_not_a_wrong_key() {
    // The redirect target refuses the now-unauthenticated request.
    let target = Router::new().fallback(|| async {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "errors": ["missing authorization"] })),
        )
            .into_response()
    });
    let target_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target_base = format!("http://{}", target_listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(target_listener, target).await;
    });

    // A different port is a different origin, so reqwest strips the header — the same thing
    // an http -> https upgrade behind a reverse proxy does in production.
    let location = format!("{target_base}/api/client/account");
    let entry = Router::new().fallback(move || {
        let location = location.clone();
        async move {
            Response::builder()
                .status(StatusCode::PERMANENT_REDIRECT)
                .header(header::LOCATION, location)
                .body(axum::body::Body::empty())
                .unwrap()
        }
    });
    let entry_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let entry_base = format!("http://{}", entry_listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(entry_listener, entry).await;
    });

    let config = test_config(&entry_base, scratch_dir("redirect"), false, None);
    let client = PanelClient::new(&config).unwrap();

    let message = client.account().await.unwrap_err().to_string();
    assert!(
        message.contains("redirected"),
        "the error should explain the redirect:\n{message}"
    );
    assert!(
        message.contains(&target_base),
        "the error should name the redirect target:\n{message}"
    );
    assert!(
        !message.contains("Check CALAGOPUS_API_KEY"),
        "the error must not blame the key:\n{message}"
    );
}
