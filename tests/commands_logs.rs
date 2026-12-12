//! Console commands and log tails: `calagopus_server_command` and `calagopus_server_logs`.

mod common;

use common::*;

use calagopus_manage_mcp::tools::{CommandArgs, LogsArgs};

#[tokio::test]
async fn a_missing_permission_is_named_in_the_error() {
    let harness = Harness::start(&[], &["/"]).await;
    harness.state.deny("control.console");

    let result = harness
        .server
        .server_command(parameters(CommandArgs {
            server: None,
            command: "list".to_string(),
            read_back_lines: None,
            read_back_delay_ms: None,
        }))
        .await
        .unwrap();
    assert_tool_error(&result, "control.console");
}

#[tokio::test]
async fn commands_can_read_the_console_back() {
    let harness = Harness::start(&[], &["/"]).await;

    let result = harness
        .server
        .server_command(parameters(CommandArgs {
            server: None,
            command: "list".to_string(),
            read_back_lines: Some(5),
            read_back_delay_ms: Some(0),
        }))
        .await
        .unwrap();
    assert_ok(&result);

    let text = text_of(&result);
    assert!(text.contains("> list"), "console tail missing:\n{text}");
    assert!(
        text.contains("2 of a max of 20 players"),
        "the command's answer is missing:\n{text}"
    );
    assert_eq!(
        harness.state.commands.lock().unwrap().clone(),
        vec!["list".to_string()]
    );
}

#[tokio::test]
async fn empty_commands_are_rejected_without_calling_the_panel() {
    let harness = Harness::start(&[], &["/"]).await;
    let result = harness
        .server
        .server_command(parameters(CommandArgs {
            server: None,
            command: "   \n".to_string(),
            read_back_lines: None,
            read_back_delay_ms: None,
        }))
        .await
        .unwrap();
    assert_tool_error(&result, "empty");
    assert!(harness.state.commands.lock().unwrap().is_empty());
}

#[tokio::test]
async fn logs_are_returned_as_a_tail() {
    let harness = Harness::start(&[], &["/"]).await;
    *harness.state.log.lock().unwrap() = (1..=500)
        .map(|line| format!("line {line}"))
        .collect::<Vec<_>>()
        .join("\n");

    let result = harness
        .server
        .server_logs(parameters(LogsArgs {
            server: None,
            lines: Some(3),
            strip_ansi: None,
            max_chars: Some(0),
        }))
        .await
        .unwrap();
    assert_ok(&result);

    let structured = structured_of(&result);
    let content = structured["content"].as_str().unwrap();
    assert!(
        content.contains("line 500"),
        "expected the newest lines:\n{content}"
    );
    assert!(
        content.contains("line 498"),
        "expected exactly three lines:\n{content}"
    );
    assert!(
        !content.contains("line 497"),
        "expected only three lines:\n{content}"
    );
    assert_eq!(structured["lines_returned"], 3);
    assert_eq!(structured["truncated"], false);
}

#[tokio::test]
async fn logs_are_truncated_to_the_character_budget() {
    let harness = Harness::start(&[], &["/"]).await;
    *harness.state.log.lock().unwrap() = "x".repeat(5_000);

    let result = harness
        .server
        .server_logs(parameters(LogsArgs {
            server: None,
            lines: Some(1000),
            strip_ansi: None,
            max_chars: Some(100),
        }))
        .await
        .unwrap();
    assert_ok(&result);

    let structured = structured_of(&result);
    assert_eq!(structured["truncated"], true);
    assert_eq!(structured["content"].as_str().unwrap().len(), 100);
    assert!(text_of(&result).contains("older output omitted"));
}

#[tokio::test]
async fn ansi_escapes_are_stripped_unless_the_caller_opts_out() {
    let harness = Harness::start(&[], &["/"]).await;
    *harness.state.log.lock().unwrap() =
        "\u{1b}[33;1m[08:17:11 WARN]: boom\u{1b}[m\nplain line".to_string();

    // The default (`strip_ansi` omitted) is the cleaned form.
    let stripped = harness
        .server
        .server_logs(parameters(LogsArgs {
            server: None,
            lines: Some(10),
            strip_ansi: None,
            max_chars: Some(0),
        }))
        .await
        .unwrap();
    assert_ok(&stripped);
    let content = structured_of(&stripped)["content"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!content.contains('\u{1b}'), "escape survived:\n{content}");
    assert!(content.contains("[08:17:11 WARN]: boom"), "{content}");

    // `false` is the console exactly as the server wrote it.
    let raw = harness
        .server
        .server_logs(parameters(LogsArgs {
            server: None,
            lines: Some(10),
            strip_ansi: Some(false),
            max_chars: Some(0),
        }))
        .await
        .unwrap();
    assert_ok(&raw);
    let structured = structured_of(&raw);
    let content = structured["content"].as_str().unwrap();
    assert!(
        content.contains("\u{1b}[33;1m[08:17:11 WARN]: boom\u{1b}[m"),
        "escape was removed:\n{content}"
    );
}
