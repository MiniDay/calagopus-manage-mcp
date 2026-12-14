//! Server discovery and status: `calagopus_list_servers` and `calagopus_server_status`.

mod common;

use std::sync::Arc;

use common::*;

use calagopus_manage_mcp::tools::{ListServersArgs, ServerArgs};

#[tokio::test]
async fn other_servers_use_one_separate_filtered_request() {
    let harness = Harness::start(&[], &["/"]).await;
    for (search, expected) in [("Admin-only", 1), (SERVER_NAME, 0)] {
        let result = harness
            .server
            .list_servers(parameters(ListServersArgs {
                other: true,
                search: Some(search.into()),
                page: Some(1),
                per_page: Some(7),
            }))
            .await
            .unwrap();
        assert_ok(&result);
        let info = structured_of(&result);
        assert_eq!(info["total"], expected);
        assert_eq!(info["per_page"], 7);
        if expected == 1 {
            assert_eq!(info["servers"][0]["is_owner"], false);
            assert_eq!(info["servers"][0]["name"], "Admin-only server");
        }
    }
    assert_eq!(harness.state.calls.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn lists_servers_and_resolves_them_by_name() {
    let harness = Harness::start(&[], &["/"]).await;

    let result = harness
        .server
        .list_servers(parameters(serde_json::from_str("{}").unwrap()))
        .await
        .unwrap();
    assert_ok(&result);
    assert!(text_of(&result).contains(SERVER_NAME));
    assert!(text_of(&result).contains("25565"));

    // The default server is configured by name, so status must resolve it through the
    // name lookup rather than the UUID route.
    let result = harness
        .server
        .server_status(parameters(ServerArgs { server: None }))
        .await
        .unwrap();
    assert_ok(&result);
    assert!(text_of(&result).contains(SERVER_NAME));

    // A short identifier works too.
    let result = harness
        .server
        .server_status(parameters(ServerArgs {
            server: Some(SERVER_SHORT.to_string()),
        }))
        .await
        .unwrap();
    assert_ok(&result);
}

#[tokio::test]
async fn unknown_servers_produce_a_helpful_error() {
    let harness = Harness::start(&[], &["/"]).await;
    let result = harness
        .server
        .server_status(parameters(ServerArgs {
            server: Some("no-such-server".to_string()),
        }))
        .await
        .unwrap();
    assert_tool_error(&result, "no server matches");
}

#[tokio::test]
async fn missing_server_argument_explains_the_alternative() {
    let state = MockState::new(&[], &["/"]);
    let base = serve(Arc::clone(&state)).await;
    let config = test_config(&base, scratch_dir("nodefault"), false, None);
    let harness = Harness::with_config(state, config);

    let result = harness
        .server
        .server_status(parameters(ServerArgs { server: None }))
        .await
        .unwrap();
    assert_tool_error(&result, "calagopus_list_servers");
    assert!(text_of(&result).contains("CALAGOPUS_DEFAULT_SERVER"));
}

#[tokio::test]
async fn status_reports_live_usage() {
    let harness = Harness::start(&[], &["/"]).await;
    *harness.state.state.lock().unwrap() = "running".to_string();

    let result = harness
        .server
        .server_status(parameters(ServerArgs { server: None }))
        .await
        .unwrap();
    assert_ok(&result);

    let text = text_of(&result);
    assert!(text.contains("running"), "missing state:\n{text}");
    assert!(text.contains("memory"), "missing memory:\n{text}");
    assert!(text.contains("MiB"), "missing usage:\n{text}");
    assert!(
        text.contains("10.0.0.5:25565"),
        "missing allocation:\n{text}"
    );

    let structured = structured_of(&result);
    assert_eq!(structured["state"], "running");
    assert_eq!(structured["resources"]["network"]["rx_bytes"], 1_048_576);
    assert!(
        structured["missing_capabilities"]
            .as_array()
            .unwrap()
            .is_empty(),
        "all permissions were granted, so nothing should be missing"
    );
}
