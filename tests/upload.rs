//! `calagopus_server_upload`: multi-chunk and empty files, directory creation, skipping and
//! the local sandbox.

mod common;

use std::sync::atomic::Ordering;

use common::*;

use calagopus_manage_mcp::tools::UploadArgs;

#[tokio::test]
async fn uploads_a_file_in_multiple_chunks() {
    let harness = Harness::start(&[], &["/"]).await;
    let source = harness.root.join("local.bin");
    let payload: Vec<u8> = (0..50u8).collect();
    std::fs::write(&source, &payload).unwrap();

    let result = harness
        .server
        .server_upload(parameters(UploadArgs {
            server: None,
            local_path: source.display().to_string(),
            remote_path: Some("/".to_string()),
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);

    assert_eq!(
        harness.state.file_contents("/local.bin").unwrap(),
        payload,
        "the reassembled upload does not match the local file"
    );
    // 50 bytes at an 8-byte chunk size must take more than one request.
    assert!(
        harness.state.patches.load(Ordering::SeqCst) >= 7,
        "expected chunked uploads, saw {} PATCH request(s)",
        harness.state.patches.load(Ordering::SeqCst)
    );
}

#[tokio::test]
async fn uploads_an_empty_file() {
    let harness = Harness::start(&[], &["/"]).await;
    let source = harness.root.join("empty.txt");
    std::fs::write(&source, b"").unwrap();

    let result = harness
        .server
        .server_upload(parameters(UploadArgs {
            server: None,
            local_path: source.display().to_string(),
            remote_path: Some("/".to_string()),
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert_eq!(
        harness.state.file_contents("/empty.txt").unwrap(),
        Vec::<u8>::new()
    );
}

#[tokio::test]
async fn uploads_a_directory_and_creates_missing_remote_directories() {
    let harness = Harness::start(&[], &["/"]).await;
    let source = harness.root.join("cfg");
    std::fs::create_dir_all(source.join("nested/deeper")).unwrap();
    std::fs::write(source.join("server.properties"), b"motd=hi").unwrap();
    std::fs::write(source.join("nested/deeper/file.txt"), b"deep").unwrap();

    let result = harness
        .server
        .server_upload(parameters(UploadArgs {
            server: None,
            local_path: source.display().to_string(),
            remote_path: Some("/config".to_string()),
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);

    assert_eq!(
        harness.state.file_contents("/config/cfg/server.properties"),
        Some(b"motd=hi".to_vec()),
        "upload report:\n{}",
        text_of(&result)
    );
    assert_eq!(
        harness
            .state
            .file_contents("/config/cfg/nested/deeper/file.txt"),
        Some(b"deep".to_vec()),
        "upload report:\n{}",
        text_of(&result)
    );

    let created: Vec<String> = harness.state.dirs.lock().unwrap().iter().cloned().collect();
    for expected in [
        "/config",
        "/config/cfg",
        "/config/cfg/nested",
        "/config/cfg/nested/deeper",
    ] {
        assert!(
            created.contains(&expected.to_string()),
            "expected `{expected}` to be created, got {created:?}"
        );
    }
}

#[tokio::test]
async fn uploads_skip_existing_remote_files_unless_overwrite_is_set() {
    let harness = Harness::start(&[("/local.bin", b"remote-original")], &["/"]).await;
    let source = harness.root.join("local.bin");
    std::fs::write(&source, b"new-local").unwrap();

    let result = harness
        .server
        .server_upload(parameters(UploadArgs {
            server: None,
            local_path: source.display().to_string(),
            remote_path: Some("/".to_string()),
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert_eq!(
        harness.state.file_contents("/local.bin").unwrap(),
        b"remote-original",
        "an existing remote file must be untouched by default"
    );
    assert!(text_of(&result).contains("skipped"));

    let result = harness
        .server
        .server_upload(parameters(UploadArgs {
            server: None,
            local_path: source.display().to_string(),
            remote_path: Some("/".to_string()),
            overwrite: Some(true),
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert_eq!(
        harness.state.file_contents("/local.bin").unwrap(),
        b"new-local"
    );
}

#[tokio::test]
async fn dry_run_uploads_write_nothing() {
    let harness = Harness::start(&[], &["/"]).await;
    let source = harness.root.join("local.bin");
    std::fs::write(&source, b"payload").unwrap();

    let result = harness
        .server
        .server_upload(parameters(UploadArgs {
            server: None,
            local_path: source.display().to_string(),
            remote_path: Some("/".to_string()),
            overwrite: None,
            dry_run: Some(true),
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert!(text_of(&result).contains("dry run"));
    assert!(harness.state.file_contents("/local.bin").is_none());
    assert_eq!(harness.state.patches.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn upload_refuses_paths_outside_the_local_sandbox() {
    let harness = Harness::start(&[], &["/"]).await;
    // The source must exist so the upload reaches the sandbox check on every OS.
    let outside = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");

    let result = harness
        .server
        .server_upload(parameters(UploadArgs {
            server: None,
            local_path: outside.display().to_string(),
            remote_path: Some("/".to_string()),
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_tool_error(&result, "outside the allowed area");
}

#[tokio::test]
async fn upload_resolves_relative_paths_against_cwd_not_allow_dirs() {
    let state = MockState::new(&[], &["/"]);
    let base = serve(std::sync::Arc::clone(&state)).await;
    let allowed = scratch_dir("ul-allowed");
    let cwd = scratch_dir("ul-cwd");
    std::fs::write(cwd.join("from-cwd.txt"), b"cwd-data").unwrap();
    std::fs::write(allowed.join("from-cwd.txt"), b"allow-data").unwrap();

    let mut config = test_config(&base, allowed, false, Some(SERVER_NAME));
    config.allow_dirs.push(cwd.clone());
    let harness = Harness::with_config_and_cwd(state, config, cwd);

    let result = harness
        .server
        .server_upload(parameters(UploadArgs {
            server: None,
            local_path: "from-cwd.txt".to_string(),
            remote_path: Some("/".to_string()),
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert_eq!(
        harness.state.file_contents("/from-cwd.txt").unwrap(),
        b"cwd-data"
    );
}
