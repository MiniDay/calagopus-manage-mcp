//! `calagopus_server_download`: small/large files, directories, targets, skipping and the
//! local sandbox.

mod common;

use common::*;

use calagopus_manage_mcp::tools::DownloadArgs;

#[tokio::test]
async fn downloads_a_small_file_through_the_contents_endpoint() {
    let harness = Harness::start(&[("/motd.txt", b"hello")], &["/"]).await;

    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/motd.txt".to_string(),
            local_path: None,
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert_eq!(
        std::fs::read(harness.root.join("motd.txt")).unwrap(),
        b"hello"
    );
    assert!(
        harness.state.saw_path("/files/contents"),
        "expected the inline endpoint to be used"
    );
}

#[tokio::test]
async fn downloads_a_large_file_through_the_signed_node_url() {
    let payload = vec![b'z'; 4096];
    let harness = Harness::start(&[("/big.bin", payload.as_slice())], &["/"]).await;

    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/big.bin".to_string(),
            local_path: None,
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert_eq!(
        std::fs::read(harness.root.join("big.bin")).unwrap(),
        payload
    );
    assert!(
        harness.state.saw_path("/files/download"),
        "expected the signed-URL path to be used"
    );
    assert!(
        harness.state.saw_path("/download/file"),
        "the signed URL should have been fetched from the node endpoint"
    );
}

#[tokio::test]
async fn downloads_a_directory_preserving_structure() {
    let harness = Harness::start(
        &[
            ("/world/level.dat", b"level"),
            ("/world/region/r.0.0.mca", b"region"),
            ("/server.properties", b"motd=hi"),
        ],
        &["/", "/world", "/world/region"],
    )
    .await;

    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/world".to_string(),
            local_path: None,
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);

    assert!(harness.root.join("world/level.dat").exists());
    assert_eq!(
        std::fs::read(harness.root.join("world/region/r.0.0.mca")).unwrap(),
        b"region"
    );
    // A sibling outside the requested directory must not be pulled in.
    assert!(!harness.root.join("server.properties").exists());
}

#[tokio::test]
async fn downloads_into_an_explicit_target_path() {
    let harness = Harness::start(&[("/motd.txt", b"hello")], &["/"]).await;

    // A path that is neither an existing directory nor slash-terminated is used verbatim,
    // and its parent folders are created.
    let target = harness.root.join("backups").join("copy.txt");
    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/motd.txt".to_string(),
            local_path: Some(target.display().to_string()),
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert_eq!(
        std::fs::read(&target).unwrap(),
        b"hello",
        "{}",
        text_of(&result)
    );

    // A slash-terminated path is a destination directory, so the remote file name is kept.
    let directory = harness.root.join("into");
    let with_separator = format!("{}{}", directory.display(), std::path::MAIN_SEPARATOR);
    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/motd.txt".to_string(),
            local_path: Some(with_separator),
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert_eq!(
        std::fs::read(directory.join("motd.txt")).unwrap(),
        b"hello",
        "{}",
        text_of(&result)
    );
}

#[tokio::test]
async fn downloads_skip_existing_files_unless_overwrite_is_set() {
    let harness = Harness::start(&[("/motd.txt", b"remote")], &["/"]).await;
    std::fs::write(harness.root.join("motd.txt"), b"local").unwrap();

    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/motd.txt".to_string(),
            local_path: None,
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert_eq!(
        std::fs::read(harness.root.join("motd.txt")).unwrap(),
        b"local",
        "an existing local file must be left alone by default"
    );
    assert!(text_of(&result).contains("skipped"));

    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/motd.txt".to_string(),
            local_path: None,
            overwrite: Some(true),
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert_eq!(
        std::fs::read(harness.root.join("motd.txt")).unwrap(),
        b"remote"
    );
}

#[tokio::test]
async fn downloads_into_a_folder_that_does_not_exist_yet() {
    // `--local_path <folder>` is how "download into this directory" is normally written.
    // The folder name has no extension, so it must be created and the file placed inside,
    // not turned into a file named after the folder.
    let harness = Harness::start(&[("/motd.txt", b"hello")], &["/"]).await;
    let destination = harness.root.join("backups");

    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/motd.txt".to_string(),
            local_path: Some(destination.display().to_string()),
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);

    assert!(
        destination.is_dir(),
        "expected a directory:\n{}",
        text_of(&result)
    );
    assert_eq!(
        std::fs::read(destination.join("motd.txt")).unwrap(),
        b"hello",
        "{}",
        text_of(&result)
    );
}

#[tokio::test]
async fn transfer_results_carry_machine_readable_counts() {
    let harness = Harness::start(&[("/a.txt", b"a"), ("/b.txt", b"b")], &["/"]).await;

    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/world".to_string(),
            local_path: None,
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    // /world does not exist, so this fails as a whole; use a real directory instead.
    assert!(result.is_error == Some(true));

    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/".to_string(),
            local_path: None,
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    let structured = structured_of(&result);
    assert_eq!(structured["files_done"], 2, "{}", text_of(&result));
    assert_eq!(structured["files_skipped"], 0);
    assert_eq!(structured["files_failed"], 0);
    assert_eq!(structured["bytes"], 2);
    assert_eq!(structured["outcomes"].as_array().unwrap().len(), 2);

    // A second pass must report both files as skipped rather than failing them.
    let again = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/".to_string(),
            local_path: None,
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&again);
    let structured = structured_of(&again);
    assert_eq!(structured["files_done"], 0);
    assert_eq!(structured["files_skipped"], 2, "{}", text_of(&again));
    assert_eq!(structured["files_failed"], 0);
}

#[tokio::test]
async fn dry_run_downloads_write_nothing() {
    let harness = Harness::start(&[("/motd.txt", b"hello")], &["/"]).await;

    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/motd.txt".to_string(),
            local_path: None,
            overwrite: None,
            dry_run: Some(true),
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert!(text_of(&result).contains("dry run"));
    assert!(!harness.root.join("motd.txt").exists());
}

#[tokio::test]
async fn download_refuses_paths_outside_the_local_sandbox() {
    let harness = Harness::start(&[("/motd.txt", b"hello")], &["/"]).await;
    let outside = if cfg!(windows) {
        "C:\\Windows\\Temp\\calagopus-escape.txt"
    } else {
        "/tmp/calagopus-escape.txt"
    };

    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/motd.txt".to_string(),
            local_path: Some(outside.to_string()),
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_tool_error(&result, "outside the allowed area");
}

#[tokio::test]
async fn download_refuses_a_missing_remote_path() {
    let harness = Harness::start(&[], &["/"]).await;
    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/nope.txt".to_string(),
            local_path: None,
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_tool_error(&result, "does not exist on this server");
}

#[tokio::test]
async fn download_resolves_relative_paths_against_cwd_not_allow_dirs() {
    let state = MockState::new(&[("/motd.txt", b"hello")], &["/"]);
    let base = serve(std::sync::Arc::clone(&state)).await;
    let allowed = scratch_dir("dl-allowed");
    let cwd = scratch_dir("dl-cwd");
    let mut config = test_config(&base, allowed.clone(), false, Some(SERVER_NAME));
    config.allow_dirs.push(cwd.clone());
    let harness = Harness::with_config_and_cwd(state, config, cwd.clone());

    let result = harness
        .server
        .server_download(parameters(DownloadArgs {
            server: None,
            remote_path: "/motd.txt".to_string(),
            local_path: Some("sub/motd.txt".to_string()),
            overwrite: None,
            dry_run: None,
            max_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);
    assert_eq!(std::fs::read(cwd.join("sub/motd.txt")).unwrap(), b"hello");
    assert!(!allowed.join("sub/motd.txt").exists());
}
