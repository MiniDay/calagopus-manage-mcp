//! Structured (output) types for the MCP tools.

use rmcp::schemars;
use serde::Serialize;

use crate::model::{Account, ResourceUsage, Server};
use crate::transfer;

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct PanelInfoOut {
    /// Panel base URL this server talks to.
    pub panel_url: String,
    /// Non-reversible hint identifying which API key is loaded.
    pub api_key_hint: String,
    /// Account the key belongs to.
    pub account: Account,
    /// Number of servers visible to the key.
    pub server_count: i64,
    /// Effective local directory allowlist, empty when access is unrestricted.
    pub allowed_dirs: Vec<String>,
    /// Whether the local directory allowlist is disabled.
    pub allow_all_dir: bool,
    /// Process working directory, used as the base for resolving relative local paths.
    pub cwd: String,
    /// Whether write tools are disabled.
    pub read_only: bool,
    /// Server used when a tool omits `server`.
    pub default_server: Option<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ListServersOut {
    /// Matching servers.
    pub servers: Vec<Server>,
    /// Total number of matches across all pages.
    pub total: i64,
    /// Page that was returned.
    pub page: i64,
    /// Page size.
    pub per_page: i64,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct ServerStatusOut {
    /// The server record.
    pub server: Server,
    /// Live usage, absent when the node has not reported any.
    pub resources: Option<ResourceUsage>,
    /// Power state as reported by the node, when known.
    pub state: Option<String>,
    /// Permission names the API key holds on this server.
    pub permissions: Vec<String>,
    /// Actions that this key cannot perform, with the missing permission.
    pub missing_capabilities: Vec<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct PowerOut {
    /// Server the action was sent to.
    pub server: String,
    /// Action that was sent.
    pub action: String,
    /// Power state observed immediately before the action.
    pub state_before: Option<String>,
    /// Power state observed when the call returned.
    pub state_after: Option<String>,
    /// Whether the observed state matched what the action should produce.
    pub settled: bool,
    /// How long the call waited for the transition, in milliseconds.
    pub waited_ms: u64,
    /// Explains a non-settled result.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct CommandOut {
    /// Server the command was sent to.
    pub server: String,
    /// The command as accepted by the panel.
    pub command: String,
    /// Console output read back afterwards, when requested.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub console_tail: Option<String>,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct LogsOut {
    /// Server the log came from.
    pub server: String,
    /// Number of lines that were requested.
    pub lines_requested: u32,
    /// Number of lines actually returned.
    pub lines_returned: usize,
    /// True when the text was shortened to fit `max_chars`.
    pub truncated: bool,
    /// The log text.
    pub content: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct SnapshotLogsOut {
    /// Absolute path of the file that was written.
    pub file_path: String,
    /// Number of trailing lines that were requested from the panel.
    pub requested_lines: u32,
    /// Number of lines actually written to the file.
    pub written_lines: usize,
    /// True when fewer lines were written than requested, usually because the panel's
    /// console buffer holds less history than that.
    pub short_of_request: bool,
    /// Capture time as RFC 3339 with the local UTC offset.
    pub captured_at: String,
    /// Size of the written file in bytes.
    pub bytes: u64,
    /// True when a file of that name already existed and was replaced.
    pub overwritten: bool,
    /// Server the log came from.
    pub server: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct TreeOut {
    /// Remote root the tree was built from.
    pub root: String,
    /// Directory count, file count and total size.
    pub summary: String,
    /// Number of entries rendered.
    pub entry_count: usize,
    /// True when a depth or entry limit stopped the walk early.
    pub truncated: bool,
    /// Caveats worth reading.
    pub notes: Vec<String>,
    /// The rendered tree.
    pub tree: String,
}

#[derive(Debug, Serialize, schemars::JsonSchema)]
pub struct TransferOut {
    /// Whether this was a simulation only.
    pub dry_run: bool,
    /// One-line human-readable result.
    pub summary: String,
    /// Files transferred successfully.
    pub files_done: u64,
    /// Files left alone because they already existed.
    pub files_skipped: u64,
    /// Files that failed; `outcomes` holds the reason for each.
    pub files_failed: u64,
    /// Bytes moved.
    pub bytes: u64,
    /// Per-file results.
    pub outcomes: Vec<transfer::FileOutcome>,
    /// Caveats worth reading.
    pub notes: Vec<String>,
}
