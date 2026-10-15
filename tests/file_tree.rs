//! `calagopus_server_files_tree`: nesting, the depth limit and the file filter.

mod common;

use common::*;

use calagopus_manage_mcp::tools::FilesTreeArgs;

#[tokio::test]
async fn file_tree_renders_nested_directories() {
    let harness = Harness::start(
        &[
            ("/server.jar", b"jar"),
            ("/plugins/config.yml", b"enabled: true"),
            ("/plugins/essentials/data.yml", b"data"),
        ],
        &["/", "/plugins", "/plugins/essentials", "/world"],
    )
    .await;

    let result = harness
        .server
        .server_files_tree(parameters(FilesTreeArgs {
            server: None,
            path: None,
            depth: Some(4),
            max_entries: None,
            include_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);

    let text = text_of(&result);
    for expected in [
        "plugins/",
        "server.jar",
        "config.yml",
        "essentials/",
        "data.yml",
        "world/",
    ] {
        assert!(
            text.contains(expected),
            "tree is missing `{expected}`:\n{text}"
        );
    }
    assert!(
        structured_of(&result)["entry_count"].as_u64().unwrap() >= 6,
        "entry count looks wrong:\n{text}"
    );
}

#[tokio::test]
async fn file_tree_respects_the_depth_limit() {
    let harness = Harness::start(
        &[("/a/b/c/deep.txt", b"deep")],
        &["/", "/a", "/a/b", "/a/b/c"],
    )
    .await;

    let result = harness
        .server
        .server_files_tree(parameters(FilesTreeArgs {
            server: None,
            path: None,
            depth: Some(2),
            max_entries: None,
            include_files: None,
        }))
        .await
        .unwrap();
    assert_ok(&result);

    let text = text_of(&result);
    assert!(text.contains("a/"), "first level missing:\n{text}");
    assert!(text.contains("b/"), "second level missing:\n{text}");
    assert!(
        !text.contains("deep.txt"),
        "depth limit was ignored:\n{text}"
    );
    assert!(
        text.contains("not expanded because `depth` is 2"),
        "the depth note is missing:\n{text}"
    );
}

#[tokio::test]
async fn file_tree_can_skip_files() {
    let harness = Harness::start(&[("/server.jar", b"jar")], &["/", "/world"]).await;

    let result = harness
        .server
        .server_files_tree(parameters(FilesTreeArgs {
            server: None,
            path: None,
            depth: Some(2),
            max_entries: None,
            include_files: Some(false),
        }))
        .await
        .unwrap();
    assert_ok(&result);

    let text = text_of(&result);
    assert!(text.contains("world/"));
    assert!(
        !text.contains("server.jar"),
        "files should be hidden:\n{text}"
    );
}

#[tokio::test]
async fn file_tree_reports_a_missing_directory_as_an_error() {
    let harness = Harness::start(&[], &["/"]).await;
    let result = harness
        .server
        .server_files_tree(parameters(FilesTreeArgs {
            server: None,
            path: Some("/nope".to_string()),
            depth: None,
            max_entries: None,
            include_files: None,
        }))
        .await
        .unwrap();
    assert_tool_error(&result, "404");
}
