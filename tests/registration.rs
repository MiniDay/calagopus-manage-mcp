//! The registered tool catalogue: which tools exist in writable and read-only mode.

mod common;

use std::sync::Arc;

use common::*;

#[tokio::test]
async fn read_only_mode_hides_the_write_tools() {
    let state = MockState::new(&[], &["/"]);
    let base = serve(Arc::clone(&state)).await;
    let config = test_config(&base, scratch_dir("readonly"), true, None);
    let harness = Harness::with_config(state, config);
    let names = harness.server.tool_names();

    assert!(names.contains(&"calagopus_panel_info".to_string()));
    assert!(names.contains(&"calagopus_server_status".to_string()));
    assert!(names.contains(&"calagopus_server_logs".to_string()));
    assert!(names.contains(&"calagopus_server_snapshot_logs".to_string()));
    assert!(names.contains(&"calagopus_server_download".to_string()));
    assert!(!names.contains(&"calagopus_server_power".to_string()));
    assert!(!names.contains(&"calagopus_server_command".to_string()));
    assert!(!names.contains(&"calagopus_server_upload".to_string()));
}

#[tokio::test]
async fn every_tool_is_registered_in_writable_mode() {
    let harness = Harness::start(&[], &["/"]).await;
    let names = harness.server.tool_names();
    for expected in [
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
    ] {
        assert!(
            names.contains(&expected.to_string()),
            "missing {expected} in {names:?}"
        );
    }
}
