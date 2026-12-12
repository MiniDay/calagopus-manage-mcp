//! Protocol-layer tests: the real MCP surface over an in-process transport.
//!
//! The themed files under `tests/` call the tool methods directly, which cannot see the
//! protocol layer: tool registration, JSON Schema generation, `tools/call` dispatch, and
//! whether a tool-level error is reported as a *tool* error or tears down the session.
//!
//! These tests start the actual [`CalagopusServer`] on one end of a `tokio::io::duplex`
//! pipe and connect a real rmcp client on the other — the pattern the MCP SDK uses for its
//! own server tests (`crates/rmcp/tests/`). The mock panel and harness come from `common`,
//! so the HTTP side is identical to the rest of the suite.

mod common;

use std::sync::Arc;

use common::*;

use rmcp::RoleClient;
use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParams;
use rmcp::service::RunningService;
use serde_json::json;

/// Serve `harness`'s server over an in-process pipe and return a connected client.
async fn connect(harness: &Harness) -> RunningService<RoleClient, ()> {
    let (server_transport, client_transport) = tokio::io::duplex(4096);

    // `serve` consumes the server; the harness keeps its own copy for the mock panel and
    // scratch directory, and every clone shares the same `Arc`-backed client and sandbox.
    let server = harness.server.clone();
    tokio::spawn(async move {
        if let Ok(running) = server.serve(server_transport).await {
            let _ = running.waiting().await;
        }
    });

    ().serve(client_transport)
        .await
        .expect("the client should connect to the server")
}

/// The catalogue in writable mode, in the order the tool docs present it.
const ALL_TOOLS: [&str; 10] = [
    "calagopus_panel_info",
    "calagopus_list_servers",
    "calagopus_server_status",
    "calagopus_server_power",
    "calagopus_server_command",
    "calagopus_server_logs",
    "calagopus_server_snapshot_logs",
    "calagopus_server_files_tree",
    "calagopus_server_download",
    "calagopus_server_upload",
];

#[tokio::test]
async fn every_tool_is_registered_over_the_protocol() {
    let harness = Harness::start(&[], &["/"]).await;
    let client = connect(&harness).await;

    let tools = client.list_all_tools().await.unwrap();
    let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_ref()).collect();

    assert_eq!(
        names.len(),
        ALL_TOOLS.len(),
        "unexpected catalogue: {names:?}"
    );
    for expected in ALL_TOOLS {
        assert!(
            names.contains(&expected),
            "missing `{expected}` in {names:?}"
        );
    }

    // Every tool must carry a description and an object input schema, or an agent has
    // nothing to call it with.
    for tool in &tools {
        assert!(
            tool.description.is_some(),
            "`{}` has no description",
            tool.name
        );
        assert_eq!(
            tool.input_schema.get("type").and_then(|kind| kind.as_str()),
            Some("object"),
            "`{}` has a non-object input schema",
            tool.name
        );
    }

    let _ = client.cancel().await;
}

#[tokio::test]
async fn panel_info_round_trips_over_the_protocol() {
    let harness = Harness::start(&[], &["/"]).await;
    let client = connect(&harness).await;

    let result = client
        .call_tool(CallToolRequestParams::new("calagopus_panel_info"))
        .await
        .expect("the call should complete");
    assert_ne!(result.is_error, Some(true), "{}", text_of(&result));

    // Both the human-readable text block and the structured content cross the wire.
    assert!(text_of(&result).contains("testuser"));
    assert_eq!(structured_of(&result)["account"]["username"], "testuser");

    let _ = client.cancel().await;
}

#[tokio::test]
async fn the_input_schema_describes_the_arguments() {
    let harness = Harness::start(&[], &["/"]).await;
    let client = connect(&harness).await;

    let tools = client.list_all_tools().await.unwrap();
    let power = tools
        .iter()
        .find(|tool| tool.name == "calagopus_server_power")
        .expect("calagopus_server_power should be registered");

    let properties = power
        .input_schema
        .get("properties")
        .expect("the power tool should declare properties");
    // `action` is a required enum. schemars emits the values once under `$defs` (as a
    // `oneOf` of `const`s) and points the property at them with a `$ref`, so resolve that
    // reference and check the spellings.
    let action = properties
        .get("action")
        .expect("the power tool should take an `action`");
    let reference = action
        .get("$ref")
        .and_then(|target| target.as_str())
        .expect("`action` should reference its enum definition");
    let definition = reference
        .rsplit('/')
        .next()
        .expect("a `$ref` should name a definition");
    let variants = power
        .input_schema
        .get("$defs")
        .and_then(|defs| defs.get(definition))
        .and_then(|def| def.get("oneOf"))
        .and_then(|variants| variants.as_array())
        .expect("the referenced definition should list the enum variants");
    let spellings: Vec<&str> = variants
        .iter()
        .filter_map(|variant| variant.get("const").and_then(|value| value.as_str()))
        .collect();
    for expected in ["start", "stop", "restart", "kill"] {
        assert!(
            spellings.contains(&expected),
            "`action` is missing {expected}: {spellings:?}"
        );
    }

    let required = power
        .input_schema
        .get("required")
        .and_then(|required| required.as_array())
        .expect("the power tool should declare required arguments");
    assert!(required.iter().any(|name| name == "action"));

    let _ = client.cancel().await;
}

#[tokio::test]
async fn a_tool_level_error_is_reported_without_ending_the_session() {
    let harness = Harness::start(&[], &["/"]).await;
    let client = connect(&harness).await;

    // An empty command is rejected before any panel call, as a *tool* error rather than a
    // protocol error, so the model can read the message and correct itself.
    let result = client
        .call_tool(
            CallToolRequestParams::new("calagopus_server_command")
                .with_arguments(json!({ "command": "   " }).as_object().unwrap().clone()),
        )
        .await
        .expect("a tool-level error must not tear down the session");
    assert_eq!(result.is_error, Some(true), "{}", text_of(&result));
    assert!(text_of(&result).contains("empty"), "{}", text_of(&result));

    // The same session keeps working afterwards.
    let again = client
        .call_tool(CallToolRequestParams::new("calagopus_panel_info"))
        .await
        .unwrap();
    assert_ne!(again.is_error, Some(true), "{}", text_of(&again));

    let _ = client.cancel().await;
}

#[tokio::test]
async fn read_only_mode_hides_write_tools_over_the_protocol() {
    let state = MockState::new(&[], &["/"]);
    let base = serve(Arc::clone(&state)).await;
    let config = test_config(&base, scratch_dir("protocol-readonly"), true, None);
    let harness = Harness::with_config(state, config);
    let client = connect(&harness).await;

    let tools = client.list_all_tools().await.unwrap();
    let names: Vec<&str> = tools.iter().map(|tool| tool.name.as_ref()).collect();
    for hidden in [
        "calagopus_server_power",
        "calagopus_server_command",
        "calagopus_server_upload",
    ] {
        assert!(
            !names.contains(&hidden),
            "`{hidden}` should be hidden in read-only mode, got {names:?}"
        );
    }
    assert!(names.contains(&"calagopus_server_download"));

    // A hidden tool must not be callable either: either the protocol refuses it outright,
    // or it comes back as a tool error — never a success.
    match client
        .call_tool(CallToolRequestParams::new("calagopus_server_power"))
        .await
    {
        Err(_) => {}
        Ok(result) => assert_eq!(
            result.is_error,
            Some(true),
            "a disabled tool must not succeed: {}",
            text_of(&result)
        ),
    }

    let _ = client.cancel().await;
}
