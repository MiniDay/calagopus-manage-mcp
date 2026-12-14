//! Argument (input) types for the MCP tools.

use rmcp::schemars;
use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListServersArgs {
    /// Request the separate admin list of other servers. Requires admin servers.read.
    #[serde(default)]
    pub other: bool,
    /// Optional search term matched against server name, UUID and owner.
    pub search: Option<String>,
    /// Page number, 1-based. Defaults to 1.
    pub page: Option<i64>,
    /// Servers per page. Defaults to 50, maximum 100.
    pub per_page: Option<i64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ServerArgs {
    /// Server to act on: full UUID, 8-character short identifier, or its exact name.
    /// May be omitted when a default server is configured.
    pub server: Option<String>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum PowerAction {
    /// Power the server on.
    Start,
    /// Ask the server to shut down gracefully.
    Stop,
    /// Gracefully restart the server.
    Restart,
    /// Force-stop the server immediately. Unsaved data can be lost.
    Kill,
}

impl PowerAction {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            PowerAction::Start => "start",
            PowerAction::Stop => "stop",
            PowerAction::Restart => "restart",
            PowerAction::Kill => "kill",
        }
    }

    /// Power states that mean the action succeeded.
    pub(super) fn satisfied_by(self, state: &str) -> bool {
        match self {
            PowerAction::Start | PowerAction::Restart => state == "running",
            PowerAction::Stop | PowerAction::Kill => state == "offline",
        }
    }

    /// Whether the action can only be believed once the state has moved away from where it
    /// started.
    ///
    /// `restart` succeeds into the very state it begins in: the panel keeps reporting the
    /// old process as `running` for a moment after the request, so `running` alone would
    /// look like success before anything had happened. Requiring an observed change is what
    /// makes the wait meaningful, and a panel that never updates then ends as
    /// `settled: false` instead of a false success.
    pub(super) fn needs_state_change(self) -> bool {
        matches!(self, PowerAction::Restart)
    }

    /// Whether this action may only be sent while the server is actually `running`.
    ///
    /// Calagopus accepts `stop` and `restart` at any stage, but a stop issued while a server
    /// is still starting is only honoured by some software: Minecraft queues it and stops
    /// after boot, while Velocity discards the `exit` command and the panel then reports
    /// `stopping` forever. This MCP therefore refuses both outside `running` — the one place
    /// it is deliberately stricter than the panel. `start` and `kill` stay unrestricted.
    pub(super) fn requires_running(self) -> bool {
        matches!(self, PowerAction::Stop | PowerAction::Restart)
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct PowerArgs {
    /// Server to act on. May be omitted when a default server is configured.
    pub server: Option<String>,
    /// Which power action to send.
    pub action: PowerAction,
    /// Seconds to wait for the server to reach the expected state before returning.
    /// `0` returns as soon as the panel accepts the request. Defaults to 180 (3 minutes),
    /// maximum 300. The wait always ends here, so a panel that never updates cannot stall.
    pub wait_seconds: Option<u64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CommandArgs {
    /// Server to send the command to.
    pub server: Option<String>,
    /// Console line to send, without a trailing newline. 1–1024 characters.
    pub command: String,
    /// Lines of console output to read back after sending, so the reply to a command
    /// (for example Minecraft's `list`) is visible. Defaults to 0, maximum 1000.
    pub read_back_lines: Option<u32>,
    /// Milliseconds to wait before reading the console back. Defaults to 700.
    pub read_back_delay_ms: Option<u64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct LogsArgs {
    /// Server whose console log to read.
    pub server: Option<String>,
    /// Number of trailing lines to read. 1–1000. Defaults to 100.
    pub lines: Option<u32>,
    /// Remove ANSI escape sequences (colours, cursor controls) from the text. Defaults to
    /// true; set to false to get the console exactly as the server wrote it.
    pub strip_ansi: Option<bool>,
    /// Approximate character budget for the returned text; the most recent characters are
    /// kept when the log is longer. `0` disables truncation. Defaults to 20000.
    pub max_chars: Option<u64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct SnapshotLogsArgs {
    /// Server whose console log to snapshot.
    pub server: Option<String>,
    /// Number of trailing lines to capture. 1–1000. Defaults to 1000.
    pub lines: Option<u32>,
    /// Remove ANSI escape sequences (colours, cursor controls) from the captured text.
    /// Defaults to true; set to false to keep the console exactly as the server wrote it.
    pub strip_ansi: Option<bool>,
    /// Local directory to write the snapshot into. Absolute paths are recommended; relative
    /// paths resolve against the process working directory (`cwd`). The resolved path must be
    /// inside the allowed local directories. Defaults to `logs` (resolved against `cwd`).
    pub save_dir: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct FilesTreeArgs {
    /// Server to browse.
    pub server: Option<String>,
    /// Directory to start from. Defaults to `/`.
    pub path: Option<String>,
    /// How many levels below `path` to descend. 1–10. Defaults to 3.
    pub depth: Option<u32>,
    /// Maximum number of entries to list across the whole tree. Defaults to 2000.
    pub max_entries: Option<u32>,
    /// Include files; set to false for a directory-only overview. Defaults to true.
    pub include_files: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct DownloadArgs {
    /// Server to download from.
    pub server: Option<String>,
    /// Remote file or directory to download, e.g. `/plugins/config.yml` or `/world`.
    pub remote_path: String,
    /// Local destination. Absolute paths are recommended; relative paths resolve against the
    /// process working directory (`cwd`), and omitting `local_path` defaults to `.` (`cwd`).
    /// The resolved path must be inside the allowed local directories. For a remote directory
    /// this is the folder the tree is written into. For a single file: a path that exists as a
    /// directory, ends with a separator, or does not exist and has no file extension is treated
    /// as the destination folder and the remote file name is kept; anything else is the exact
    /// target file path, with missing parent folders created.
    pub local_path: Option<String>,
    /// Overwrite local files that already exist. Defaults to false.
    pub overwrite: Option<bool>,
    /// Only report what would be transferred, without writing anything.
    pub dry_run: Option<bool>,
    /// Maximum number of files this call may transfer. Defaults to 5000.
    pub max_files: Option<u64>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct UploadArgs {
    /// Server to upload to.
    pub server: Option<String>,
    /// Local file or directory to upload. Absolute paths are recommended; relative paths
    /// resolve against the process working directory (`cwd`). The resolved path must be inside
    /// the allowed local directories.
    pub local_path: String,
    /// Remote destination directory. When uploading a directory its own name is appended,
    /// mirroring the local layout. Defaults to `/`.
    pub remote_path: Option<String>,
    /// Overwrite remote files that already exist. Defaults to false.
    pub overwrite: Option<bool>,
    /// Only report what would be transferred, without writing anything.
    pub dry_run: Option<bool>,
    /// Maximum number of files this call may transfer. Defaults to 5000.
    pub max_files: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_power_actions_to_states() {
        assert!(PowerAction::Start.satisfied_by("running"));
        assert!(!PowerAction::Start.satisfied_by("offline"));
        assert!(PowerAction::Stop.satisfied_by("offline"));
        assert!(PowerAction::Kill.satisfied_by("offline"));
        assert!(PowerAction::Restart.satisfied_by("running"));
        // `starting` is not the goal of a restart: accepting it would settle the moment the
        // server begins coming back, and `running` is covered by the state-change rule.
        assert!(!PowerAction::Restart.satisfied_by("starting"));
    }

    #[test]
    fn only_restart_needs_the_state_to_move_first() {
        // A restart starts and ends in `running`, so it cannot be believed on sight.
        assert!(PowerAction::Restart.needs_state_change());
        assert!(!PowerAction::Start.needs_state_change());
        assert!(!PowerAction::Stop.needs_state_change());
        assert!(!PowerAction::Kill.needs_state_change());
    }

    #[test]
    fn stop_and_restart_require_a_running_server() {
        assert!(PowerAction::Stop.requires_running());
        assert!(PowerAction::Restart.requires_running());
        // `start` is what brings a stopped server up, and `kill` is the escape hatch when a
        // graceful stop is ignored, so neither may be gated on `running`.
        assert!(!PowerAction::Start.requires_running());
        assert!(!PowerAction::Kill.requires_running());
    }
}
