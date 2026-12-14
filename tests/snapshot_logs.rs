//! Log snapshots: `calagopus_server_snapshot_logs`.

mod common;

use std::path::PathBuf;

use common::*;

use calagopus_manage_mcp::tools::SnapshotLogsArgs;

async fn snapshot_harness() -> Harness {
    Harness::start(&[], &["/"]).await
}

fn args(save_dir: Option<String>) -> SnapshotLogsArgs {
    SnapshotLogsArgs {
        server: None,
        lines: Some(10),
        strip_ansi: None,
        save_dir,
    }
}

#[tokio::test]
async fn writes_the_tail_to_an_absolute_file_under_default_and_relative_dirs() {
    let harness = snapshot_harness().await;
    *harness.state.log.lock().unwrap() = (1..=500)
        .map(|line| format!("line {line}"))
        .collect::<Vec<_>>()
        .join("\n");

    let result = harness
        .server
        .server_snapshot_logs(parameters(SnapshotLogsArgs {
            lines: Some(3),
            ..args(None)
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
        path.starts_with(harness.root.join("logs")),
        "{} should be under default `logs` inside cwd {}",
        path.display(),
        harness.root.display()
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
async fn accepts_an_absolute_save_dir_inside_an_allowed_directory() {
    let state = MockState::new(&[], &["/"]);
    let base = serve(std::sync::Arc::clone(&state)).await;
    let allowed = scratch_dir("snapshot-allowed");
    let cwd = scratch_dir("snapshot-cwd");
    let config = test_config(&base, allowed.clone(), false, Some(SERVER_NAME));
    let harness = Harness::with_config_and_cwd(state, config, cwd);
    *harness.state.log.lock().unwrap() = "hello from abs dir".to_string();

    let target_dir = allowed.join("nested").join("snapshots");
    let result = harness
        .server
        .server_snapshot_logs(parameters(args(Some(
            target_dir.to_string_lossy().into_owned(),
        ))))
        .await
        .unwrap();
    assert_ok(&result);

    let path = PathBuf::from(structured_of(&result)["file_path"].as_str().unwrap());
    assert!(path.is_absolute(), "{} is not absolute", path.display());
    assert!(
        path.starts_with(&target_dir),
        "{} did not land inside {}",
        path.display(),
        target_dir.display()
    );
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "hello from abs dir\n"
    );

    // Because `cwd` is not in `allow_dirs`, a relative `save_dir` resolves against `cwd`
    // and is refused by the allowlist.
    let relative = harness
        .server
        .server_snapshot_logs(parameters(args(Some("logs".to_string()))))
        .await
        .unwrap();
    assert_tool_error(&relative, "outside the allowed area");
    assert_tool_error(&relative, "CALAGOPUS_ALLOW_DIR");
}

#[tokio::test]
async fn keeps_control_sequences_and_stack_traces_when_stripping_is_off() {
    let harness = snapshot_harness().await;
    // With `strip_ansi: false` the snapshot is raw: the colours the server wrote are kept.
    // Non-ASCII text is included so the UTF-8 round trip is covered too.
    let raw = "\u{1b}[33;1m[08:17:11 WARN]: boom\u{1b}[m\n\tat a.b.C(C.java:42)\n\tat d.E(E.java:7)\n服务器崩溃：正在重启";
    *harness.state.log.lock().unwrap() = raw.to_string();

    let result = harness
        .server
        .server_snapshot_logs(parameters(SnapshotLogsArgs {
            strip_ansi: Some(false),
            ..args(Some("logs".to_string()))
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
    let harness = snapshot_harness().await;
    let raw = "\u{1b}[33;1m[08:17:11 WARN]: boom\u{1b}[m\n\tat a.b.C(C.java:42)";
    *harness.state.log.lock().unwrap() = raw.to_string();

    // `strip_ansi` omitted: the default is the cleaned form.
    let result = harness
        .server
        .server_snapshot_logs(parameters(args(Some("logs".to_string()))))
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
    let harness = snapshot_harness().await;
    *harness.state.log.lock().unwrap() = "alpha\nbravo\ncharlie".to_string();

    // No `lines`: the default is 1000, more than this console holds.
    let result = harness
        .server
        .server_snapshot_logs(parameters(SnapshotLogsArgs {
            lines: None,
            ..args(Some("logs".to_string()))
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
async fn save_dir_outside_the_allowed_directories_is_refused() {
    let harness = snapshot_harness().await;
    let outside = scratch_dir("snapshot-outside");

    let escape = harness
        .server
        .server_snapshot_logs(parameters(args(Some("../escape-snapshot".to_string()))))
        .await
        .unwrap();
    assert_tool_error(&escape, "outside the allowed area");
    assert_tool_error(&escape, "CALAGOPUS_ALLOW_DIR");

    let absolute_outside = harness
        .server
        .server_snapshot_logs(parameters(args(Some(
            outside.to_string_lossy().into_owned(),
        ))))
        .await
        .unwrap();
    assert_tool_error(&absolute_outside, "outside the allowed area");
    assert_tool_error(&absolute_outside, "CALAGOPUS_ALLOW_DIR");

    // A `..` that stays inside an allowed directory is fine.
    let inside = harness
        .server
        .server_snapshot_logs(parameters(args(Some("logs/../logs".to_string()))))
        .await
        .unwrap();
    assert_ok(&inside);

    let _ = std::fs::remove_dir_all(&outside);
}
