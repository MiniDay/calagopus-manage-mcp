//! Log snapshots: `calagopus_server_snapshot_logs`.
//!
//! The file has to land under the process working directory (which is where `rg` will look
//! for it), so these tests use a sandbox root that sits inside the working directory. The
//! harness removes only the scratch directory it created.

mod common;

use std::path::{Path, PathBuf};

use common::*;

use calagopus_manage_mcp::tools::SnapshotLogsArgs;

/// A harness whose local root is a scratch directory under the working directory, plus the
/// relative `save_dir` that points at it.
async fn snapshot_harness() -> (Harness, String) {
    let state = MockState::new(&[], &["/"]);
    let base = serve(std::sync::Arc::clone(&state)).await;
    let root = scratch_dir("snapshot");
    let config = test_config(&base, root.clone(), false, Some(SERVER_NAME));
    let harness = Harness::with_config(state, config);
    let save_dir = relative_to_cwd(&root);
    (harness, save_dir)
}

fn relative_to_cwd(path: &Path) -> String {
    let cwd = std::env::current_dir().expect("a working directory");
    let relative = path.strip_prefix(&cwd).unwrap_or_else(|_| {
        panic!(
            "{} is not under the working directory {}",
            path.display(),
            cwd.display()
        )
    });
    relative.to_string_lossy().replace('\\', "/")
}

fn args(save_dir: String) -> SnapshotLogsArgs {
    SnapshotLogsArgs {
        server: None,
        lines: Some(10),
        strip_ansi: None,
        save_dir: Some(save_dir),
    }
}

#[tokio::test]
async fn writes_the_tail_to_an_absolute_file_under_the_working_directory() {
    let (harness, save_dir) = snapshot_harness().await;
    *harness.state.log.lock().unwrap() = (1..=500)
        .map(|line| format!("line {line}"))
        .collect::<Vec<_>>()
        .join("\n");

    let result = harness
        .server
        .server_snapshot_logs(parameters(SnapshotLogsArgs {
            lines: Some(3),
            ..args(save_dir)
        }))
        .await
        .unwrap();
    assert_ok(&result);

    let structured = structured_of(&result);
    assert_eq!(structured["requested_lines"], 3);
    assert_eq!(structured["written_lines"], 3);
    assert_eq!(structured["short_of_request"], false);
    assert_eq!(structured["overwritten"], false);

    let path = PathBuf::from(
        structured["file_path"]
            .as_str()
            .expect("file_path should be a string"),
    );
    assert!(path.is_absolute(), "{} is not absolute", path.display());
    assert!(
        path.starts_with(&harness.root),
        "{} escaped",
        path.display()
    );

    // `{server}-yyyy-mm-dd hh-mm-ss-sss.log`
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    assert_eq!(name.len(), SERVER_NAME.len() + 1 + 23 + 4, "{name}");
    assert!(name.starts_with(&format!("{SERVER_NAME}-")), "{name}");
    assert!(name.ends_with(".log"), "{name}");

    // The capture time carries its UTC offset; `parse_from_rfc3339` refuses a stamp that
    // does not, which is the property being checked.
    let captured = structured["captured_at"].as_str().unwrap();
    chrono::DateTime::parse_from_rfc3339(captured).expect("captured_at should be RFC 3339");

    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "line 498\nline 499\nline 500\n"
    );
}

#[tokio::test]
async fn keeps_control_sequences_and_stack_traces_when_stripping_is_off() {
    let (harness, save_dir) = snapshot_harness().await;
    // With `strip_ansi: false` the snapshot is raw: the colours the server wrote are kept.
    // Non-ASCII text is included so the UTF-8 round trip is covered too.
    let raw = "\u{1b}[33;1m[08:17:11 WARN]: boom\u{1b}[m\n\tat a.b.C(C.java:42)\n\tat d.E(E.java:7)\n服务器崩溃：正在重启";
    *harness.state.log.lock().unwrap() = raw.to_string();

    let result = harness
        .server
        .server_snapshot_logs(parameters(SnapshotLogsArgs {
            strip_ansi: Some(false),
            ..args(save_dir)
        }))
        .await
        .unwrap();
    assert_ok(&result);

    let path = PathBuf::from(structured_of(&result)["file_path"].as_str().unwrap());
    let content = std::fs::read_to_string(&path).unwrap();
    assert_eq!(content, format!("{raw}\n"));
    assert!(
        content.contains("\u{1b}[33;1m"),
        "escape removed:\n{content}"
    );
    assert!(
        content.contains("\tat a.b.C(C.java:42)\n"),
        "stack frame lost:\n{content}"
    );
    assert!(
        content.contains("服务器崩溃：正在重启"),
        "non-ASCII text was mangled:\n{content}"
    );
}

#[tokio::test]
async fn strips_control_sequences_by_default() {
    let (harness, save_dir) = snapshot_harness().await;
    let raw = "\u{1b}[33;1m[08:17:11 WARN]: boom\u{1b}[m\n\tat a.b.C(C.java:42)";
    *harness.state.log.lock().unwrap() = raw.to_string();

    // `strip_ansi` omitted: the default is the cleaned form.
    let result = harness
        .server
        .server_snapshot_logs(parameters(args(save_dir)))
        .await
        .unwrap();
    assert_ok(&result);

    let structured = structured_of(&result);
    assert_eq!(structured["written_lines"], 2);
    let path = PathBuf::from(structured["file_path"].as_str().unwrap());
    let content = std::fs::read_to_string(&path).unwrap();
    assert_eq!(content, "[08:17:11 WARN]: boom\n\tat a.b.C(C.java:42)\n");
    assert!(!content.contains('\u{1b}'), "escape survived:\n{content}");
}

#[tokio::test]
async fn reports_a_short_tail_when_the_panel_has_fewer_lines() {
    let (harness, save_dir) = snapshot_harness().await;
    *harness.state.log.lock().unwrap() = "alpha\nbravo\ncharlie".to_string();

    // No `lines`: the default is 1000, more than this console holds.
    let result = harness
        .server
        .server_snapshot_logs(parameters(SnapshotLogsArgs {
            lines: None,
            ..args(save_dir)
        }))
        .await
        .unwrap();
    assert_ok(&result);

    let structured = structured_of(&result);
    assert_eq!(structured["requested_lines"], 1000);
    assert_eq!(structured["written_lines"], 3);
    assert_eq!(structured["short_of_request"], true);

    let text = text_of(&result);
    assert!(text.contains("only 3 line(s)"), "{text}");
    assert!(text.contains("1000 requested"), "{text}");
}

#[tokio::test]
async fn save_dir_must_be_relative_and_stay_inside_the_working_directory() {
    let (harness, save_dir) = snapshot_harness().await;
    let cwd = std::env::current_dir().unwrap();

    let absolute = harness
        .server
        .server_snapshot_logs(parameters(args(cwd.to_string_lossy().into_owned())))
        .await
        .unwrap();
    assert_tool_error(&absolute, "relative");

    let escape = harness
        .server
        .server_snapshot_logs(parameters(args("../escape-snapshot".to_string())))
        .await
        .unwrap();
    assert_tool_error(&escape, "outside");

    // A `..` that is collapsed away is fine: the result is still inside the directory.
    let name = Path::new(&save_dir).file_name().unwrap().to_string_lossy();
    let inside = harness
        .server
        .server_snapshot_logs(parameters(args(format!("{save_dir}/../{name}"))))
        .await
        .unwrap();
    assert_ok(&inside);
}

#[tokio::test]
async fn a_save_dir_outside_the_local_sandbox_is_refused() {
    let (harness, _save_dir) = snapshot_harness().await;

    // The harness sandbox is the scratch directory itself, so its parent is still inside
    // the working directory but outside the sandbox.
    let result = harness
        .server
        .server_snapshot_logs(parameters(args("target/test-scratch".to_string())))
        .await
        .unwrap();
    assert_tool_error(&result, "outside the allowed area");
    assert_tool_error(&result, "CALAGOPUS_LOCAL_ROOT");
}
