//! Shared result construction and human-readable labels.

use rmcp::ErrorData as McpError;
use rmcp::model::{CallToolResult, ContentBlock};
use serde::Serialize;

use crate::error::PanelError;
use crate::model::{Server, human_bytes};
use crate::transfer;

use super::results::TransferOut;

pub(super) fn ok_json<T: Serialize>(
    structured: T,
    text: String,
) -> std::result::Result<CallToolResult, McpError> {
    let value = serde_json::to_value(&structured).map_err(|e| {
        McpError::internal_error(format!("could not serialise the tool result: {e}"), None)
    })?;
    let mut result = CallToolResult::structured(value);
    result.content = vec![ContentBlock::text(text)];
    Ok(result)
}

pub(super) fn tool_error(
    error: impl std::fmt::Display,
) -> std::result::Result<CallToolResult, McpError> {
    Ok(CallToolResult::error(vec![ContentBlock::text(
        error.to_string(),
    )]))
}

pub(super) fn transfer_out(report: transfer::TransferReport, dry_run: bool) -> TransferOut {
    TransferOut {
        dry_run,
        summary: format!(
            "{} done, {} skipped, {} failed, {}",
            report.files_done,
            report.files_skipped,
            report.files_failed,
            human_bytes(report.bytes)
        ),
        files_done: report.files_done,
        files_skipped: report.files_skipped,
        files_failed: report.files_failed,
        bytes: report.bytes,
        outcomes: report.outcomes,
        notes: report.notes,
    }
}

/// Whether a path's final component carries a file extension.
///
/// Used to tell "download into this folder" (`D:\backups`) apart from "write exactly this
/// file" (`D:\backups\copy.txt`) when the path does not exist yet.
pub(super) fn has_file_extension(path: &std::path::Path) -> bool {
    path.extension()
        .is_some_and(|extension| !extension.is_empty())
}

/// Whether the server's uptime went backwards, which only happens when its process was
/// restarted.
///
/// Both samples must be present: an uptime we could not read tells us nothing, and treating
/// a missing reading as a reset would report a restart that never happened.
pub(super) fn uptime_went_backwards(before: Option<u64>, after: Option<u64>) -> bool {
    matches!((before, after), (Some(before), Some(after)) if after < before)
}

/// Add the likely cause when the panel fails a console command with a server-side error.
///
/// A stopped server answers `POST /command` with HTTP 500 rather than a described refusal,
/// so a bare "internal server error" would leave the caller guessing.
pub(super) fn console_error(error: PanelError) -> PanelError {
    match error {
        PanelError::Http { status, detail } if (500..=599).contains(&status) => PanelError::Http {
            status,
            detail: format!(
                "{detail}\nThe panel could not deliver the console command. The most common cause is \
                 that the server is not running — check calagopus_server_status and start it first."
            ),
        },
        other => other,
    }
}

/// Keep the last `budget` characters of `text`, marking whether anything was dropped.
pub(super) fn tail_chars(text: &str, budget: u64, truncated: &mut bool) -> String {
    let length = text.chars().count() as u64;
    if budget == 0 || length <= budget {
        return text.to_string();
    }
    *truncated = true;
    let skip = length - budget;
    text.chars().skip(skip as usize).collect()
}

pub(super) fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

pub(super) fn limit_label(value: Option<u64>) -> String {
    match value {
        Some(0) | None => "unlimited".to_string(),
        Some(bytes) => human_bytes(bytes),
    }
}

/// Label for the only state the list endpoint knows: install/restore progress.
pub(super) fn server_state_label(server: &Server) -> String {
    if server.is_suspended {
        return "suspended".to_string();
    }
    match &server.status {
        Some(status) => status.clone(),
        None => "ready".to_string(),
    }
}

pub(super) fn server_limits_label(server: &Server) -> String {
    match &server.limits {
        Some(limits) => format!(
            "cpu={} memory={} disk={}",
            if limits.cpu == 0 {
                "unlimited".to_string()
            } else {
                format!("{}%", limits.cpu)
            },
            if limits.memory == 0 {
                "unlimited".to_string()
            } else {
                format!("{} MiB", limits.memory)
            },
            if limits.disk == 0 {
                "unlimited".to_string()
            } else {
                format!("{} MiB", limits.disk)
            }
        ),
        None => "unknown".to_string(),
    }
}

/// Which of the actions this server supports are missing from the key's permission list.
///
/// The panel reports a wildcard (`["*"]`) for a key that is not permission-restricted —
/// typically an administrator's key. Treating that as "no permissions at all" would tell
/// the user the exact opposite of the truth, so a wildcard grants everything.
pub(super) fn missing_capabilities(server: &Server) -> Vec<String> {
    if server.permissions.is_empty() || server.permissions.iter().any(|held| held == "*") {
        return Vec::new();
    }
    const REQUIRED: [(&str, &str); 7] = [
        ("control.start", "start"),
        ("control.stop", "stop"),
        ("control.restart", "restart"),
        ("control.console", "send commands"),
        ("control.read-console", "read logs"),
        ("files.read", "browse files"),
        ("files.read-content", "download files"),
    ];
    let mut missing = Vec::new();
    for (permission, action) in REQUIRED {
        if !server
            .permissions
            .iter()
            .any(|held| held.as_str() == permission)
        {
            missing.push(format!("cannot {action} (needs {permission})"));
        }
    }
    if !server
        .permissions
        .iter()
        .any(|held| held.as_str() == "files.create")
    {
        missing.push("cannot upload files (needs files.create)".to_string());
    }
    missing
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ServerLimits;

    #[test]
    fn truncates_to_the_tail() {
        let mut truncated = false;
        assert_eq!(tail_chars("abcdef", 3, &mut truncated), "def");
        assert!(truncated);

        let mut untouched = false;
        assert_eq!(tail_chars("abc", 10, &mut untouched), "abc");
        assert!(!untouched);
    }

    #[test]
    fn uptime_only_counts_when_it_literally_goes_backwards() {
        assert!(uptime_went_backwards(Some(7_200_000), Some(0)));
        assert!(uptime_went_backwards(Some(10), Some(9)));
        // Rising or unchanged uptime says nothing.
        assert!(!uptime_went_backwards(Some(0), Some(10)));
        assert!(!uptime_went_backwards(Some(10), Some(10)));
        // A reading we do not have must never look like a reset.
        assert!(!uptime_went_backwards(None, Some(0)));
        assert!(!uptime_went_backwards(Some(10), None));
        assert!(!uptime_went_backwards(None, None));
    }

    #[test]
    fn a_server_side_command_failure_names_the_likely_cause() {
        let hinted = console_error(PanelError::Http {
            status: 500,
            detail: "internal server error".to_string(),
        })
        .to_string();
        assert!(hinted.contains("not running"), "{hinted}");

        // Anything else is passed through untouched.
        let untouched = console_error(PanelError::Forbidden {
            detail: "nope".to_string(),
        })
        .to_string();
        assert_eq!(untouched, "permission denied (HTTP 403): nope");
    }

    #[test]
    fn reports_missing_permissions() {
        let server = Server {
            permissions: vec!["control.start".into(), "files.read".into()],
            ..Default::default()
        };
        let missing = missing_capabilities(&server);
        assert!(
            missing
                .iter()
                .any(|entry| entry.contains("control.console"))
        );
        assert!(!missing.iter().any(|entry| entry.contains("control.start")));
    }

    #[test]
    fn a_wildcard_permission_grants_everything() {
        // The panel returns `["*"]` for a key that is not permission-restricted; reporting
        // that as "cannot do anything" would tell the user the opposite of the truth.
        let server = Server {
            permissions: vec!["*".into()],
            ..Default::default()
        };
        assert!(missing_capabilities(&server).is_empty());

        // A key with nothing granted still reports the gap.
        let bare = Server {
            permissions: vec!["files.read".into()],
            ..Default::default()
        };
        assert!(!missing_capabilities(&bare).is_empty());
    }

    #[test]
    fn distinguishes_folder_intent_from_file_intent() {
        assert!(has_file_extension(std::path::Path::new(
            "D:\\out\\copy.txt"
        )));
        assert!(has_file_extension(std::path::Path::new(
            "server.properties"
        )));
        assert!(!has_file_extension(std::path::Path::new(
            "D:\\out\\backups"
        )));
        assert!(!has_file_extension(std::path::Path::new(
            "D:\\out\\backups\\"
        )));
    }

    #[test]
    fn formats_limit_labels() {
        let server = Server {
            limits: Some(ServerLimits {
                cpu: 200,
                memory: 4096,
                swap: -1,
                disk: 0,
                bandwidth: None,
            }),
            ..Default::default()
        };
        assert_eq!(
            server_limits_label(&server),
            "cpu=200% memory=4096 MiB disk=unlimited"
        );
    }
}
