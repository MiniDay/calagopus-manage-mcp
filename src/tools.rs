//! The MCP surface: tool definitions, argument shapes, and result rendering.
//!
//! Design rules that the rest of the crate leans on:
//!
//! * Every tool returns both a human-readable text block and the same data as structured
//!   content, so an agent can read the summary and a program can read the JSON.
//! * Expected failures (bad key, missing permission, server offline, path outside the
//!   sandbox) are tool-level errors, not protocol errors — the message reaches the model.
//! * `server` is optional everywhere and resolves through `CALAGOPUS_DEFAULT_SERVER` or by
//!   exact (case-insensitive) name, because agents rarely know UUIDs.

use std::sync::Arc;

use rmcp::{
    ErrorData as McpError, ServerHandler,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig},
    schemars, tool, tool_handler, tool_router,
};
use serde::{Deserialize, Serialize};

use crate::config::Config;
// NOTE: `crate::error::Result` is deliberately *not* imported here. rmcp's `#[tool_handler]`
// expands to code that writes an unqualified `Result<T, ErrorData>`; a crate-level `Result`
// alias in scope would shadow `std::result::Result` inside that expansion and fail to compile.
use crate::error::PanelError;
use crate::localfs::LocalSandbox;
use crate::model::{Account, ResourceUsage, Server, human_bytes, human_duration_ms};
use crate::panel::PanelClient;
use crate::remotepath;
use crate::transfer;
use crate::tree::{self, TreeOptions};

/// Characters kept from a log tail when the caller does not say otherwise.
const DEFAULT_LOG_CHAR_BUDGET: u64 = 20_000;
/// Files listed in a transfer result before the list is summarised instead.
const TRANSFER_OUTCOME_LIMIT: usize = 200;
/// Seconds a power action waits for the expected state when the caller does not say.
/// Long enough to cover a real restart; because the wait always ends at this deadline, a
/// panel that stops updating its state can never stall a tool call forever.
const DEFAULT_POWER_WAIT_SECONDS: u64 = 180;
/// Hard ceiling on the wait, whatever the caller asks for.
const MAX_POWER_WAIT_SECONDS: u64 = 300;

#[derive(Clone)]
pub struct CalagopusServer {
    client: Arc<PanelClient>,
    config: Arc<Config>,
    sandbox: Arc<LocalSandbox>,
    tool_router: ToolRouter<Self>,
}

// ------------------------------------------------------------------ arguments

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ListServersArgs {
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
    fn as_str(self) -> &'static str {
        match self {
            PowerAction::Start => "start",
            PowerAction::Stop => "stop",
            PowerAction::Restart => "restart",
            PowerAction::Kill => "kill",
        }
    }

    /// Power states that mean the action succeeded.
    fn satisfied_by(self, state: &str) -> bool {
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
    fn needs_state_change(self) -> bool {
        matches!(self, PowerAction::Restart)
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
    /// Approximate character budget for the returned text; the most recent characters are
    /// kept when the log is longer. `0` disables truncation. Defaults to 20000.
    pub max_chars: Option<u64>,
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
    /// Local destination. For a remote directory this is the folder the tree is written
    /// into. For a single file: a path that exists as a directory, ends with a separator,
    /// or does not exist and has no file extension is treated as the destination folder and
    /// the remote file name is kept; anything else is the exact target file path, with
    /// missing parent folders created. Relative paths resolve inside the configured local
    /// root. Defaults to the local root.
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
    /// Local file or directory to upload.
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

// --------------------------------------------------------------------- results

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
    /// Directories this server may read and write locally.
    pub local_roots: String,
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

// ------------------------------------------------------------------ the server

#[tool_router(router = tool_router)]
impl CalagopusServer {
    pub fn new(client: PanelClient, config: Config, sandbox: LocalSandbox) -> Self {
        let mut server = Self {
            client: Arc::new(client),
            config: Arc::new(config),
            sandbox: Arc::new(sandbox),
            tool_router: Self::tool_router(),
        };

        if server.config.read_only {
            for name in [
                "calagopus_server_power",
                "calagopus_server_command",
                "calagopus_server_upload",
            ] {
                server.tool_router.disable_route(name);
            }
        }

        server
    }

    /// Names of the tools that are currently exposed.
    #[must_use]
    pub fn tool_names(&self) -> Vec<String> {
        self.tool_router
            .list_all()
            .into_iter()
            .map(|tool| tool.name.to_string())
            .collect()
    }

    /// Verify the configured URL and API key, and report what the key can see.
    #[tool(
        name = "calagopus_panel_info",
        description = "Check the configured Calagopus panel: verifies the URL and API key, reports the \
                       account they belong to, how many servers the key can see, which local directories \
                       this server may read and write, and whether write tools are enabled. Call this first \
                       when other tools fail with authentication or permission errors."
    )]
    pub async fn panel_info(&self) -> std::result::Result<CallToolResult, McpError> {
        let account = match self.client.account().await {
            Ok(account) => account,
            Err(err) => return tool_error(err),
        };
        let servers = match self.client.list_servers(None, 1, 1).await {
            Ok(page) => page.total,
            // Seeing servers needs `servers.read`; the key can still be perfectly valid.
            Err(PanelError::Forbidden { .. }) => -1,
            Err(err) => return tool_error(err),
        };

        let out = PanelInfoOut {
            panel_url: self.client.base_url().to_string(),
            api_key_hint: self.config.key_hint(),
            account: account.clone(),
            server_count: servers,
            local_roots: self.sandbox.describe(),
            read_only: self.config.read_only,
            default_server: self.config.default_server.clone(),
        };

        let mut text = String::new();
        text.push_str(&format!("Panel:      {}\n", out.panel_url));
        text.push_str(&format!("API key:    {}\n", out.api_key_hint));
        text.push_str(&format!(
            "Account:    {} <{}>{}\n",
            if account.username.is_empty() {
                "(unknown)"
            } else {
                &account.username
            },
            account.email,
            if account.admin {
                "  [administrator]"
            } else {
                ""
            }
        ));
        text.push_str(&format!(
            "Servers:    {}\n",
            if servers < 0 {
                "hidden — the key lacks `servers.read`".to_string()
            } else {
                servers.to_string()
            }
        ));
        text.push_str(&format!("Local root: {}\n", out.local_roots));
        text.push_str(&format!(
            "Write ops:  {}\n",
            if out.read_only {
                "disabled (CALAGOPUS_READ_ONLY)"
            } else {
                "enabled"
            }
        ));
        if let Some(default) = &out.default_server {
            text.push_str(&format!("Default:    {default}\n"));
        }

        ok_json(out, text)
    }

    /// List the servers this API key can see.
    #[tool(
        name = "calagopus_list_servers",
        description = "List the game servers this API key can access, optionally filtered by a search term \
                       matched against name, UUID and owner. Use it to discover the exact name or UUID that \
                       every other calagopus_* tool accepts as its `server` argument."
    )]
    pub async fn list_servers(
        &self,
        Parameters(args): Parameters<ListServersArgs>,
    ) -> std::result::Result<CallToolResult, McpError> {
        let page = args.page.unwrap_or(1).max(1);
        let per_page = args.per_page.unwrap_or(50).clamp(1, 100);

        let servers = match self
            .client
            .list_servers(args.search.as_deref(), page, per_page)
            .await
        {
            Ok(servers) => servers,
            Err(err) => return tool_error(err),
        };

        let mut text = format!(
            "{} server(s) visible (page {page}, {per_page} per page, {} total):\n",
            servers.data.len(),
            servers.total
        );
        if servers.data.is_empty() {
            text.push_str("  (none)\n");
        }
        for server in &servers.data {
            text.push_str(&format!(
                "  • {}  [{}]\n      uuid={}  short={}  node={}{}\n      {}\n",
                server.name,
                server_state_label(server),
                server.uuid,
                server.uuid_short,
                server.node_name,
                server
                    .allocation
                    .as_ref()
                    .map(|allocation| format!("  {}:{}", allocation.ip, allocation.port))
                    .unwrap_or_default(),
                server_limits_label(server)
            ));
        }

        ok_json(
            ListServersOut {
                servers: servers.data,
                total: servers.total,
                page: servers.page,
                per_page: servers.per_page,
            },
            text,
        )
    }

    /// Report a server's state, limits and live usage.
    #[tool(
        name = "calagopus_server_status",
        description = "Report one server's current power state, live CPU/memory/disk/network usage, uptime, \
                       resource limits, node, allocation, and which actions the API key is allowed to perform. \
                       This is the cheap way to answer \"is the server up?\" without reading logs."
    )]
    pub async fn server_status(
        &self,
        Parameters(args): Parameters<ServerArgs>,
    ) -> std::result::Result<CallToolResult, McpError> {
        let server = match self.resolve_server(args.server.as_deref()).await {
            Ok(server) => server,
            Err(err) => return tool_error(err),
        };

        let resources = match self.client.resources(&server.uuid).await {
            Ok(resources) => resources,
            Err(PanelError::NotFound { .. }) => None,
            Err(err) => return tool_error(err),
        };

        let state = resources
            .as_ref()
            .and_then(|r| r.state.clone())
            .or_else(|| server.status.clone());

        let out = ServerStatusOut {
            permissions: server.permissions.clone(),
            missing_capabilities: missing_capabilities(&server),
            state: state.clone(),
            resources,
            server,
        };

        let mut text = format!(
            "{} ({})  —  {}\n",
            out.server.name,
            out.server.uuid_short,
            out.state.as_deref().unwrap_or("unknown state")
        );
        if let Some(resources) = &out.resources {
            if let Some(memory) = resources.memory_bytes {
                text.push_str(&format!(
                    "  memory:      {} / {}\n",
                    human_bytes(memory),
                    limit_label(resources.memory_limit_bytes)
                ));
            }
            if let Some(disk) = resources.disk_bytes {
                text.push_str(&format!("  disk:        {}\n", human_bytes(disk)));
            }
            if let Some(cpu) = resources.cpu_absolute {
                text.push_str(&format!(
                    "  cpu:         {:.1}%{}\n",
                    cpu,
                    resources
                        .cpu_limit_absolute
                        .map(|limit| format!(" of {limit:.0}%"))
                        .unwrap_or_default()
                ));
            }
            if let Some(uptime) = resources.uptime {
                text.push_str(&format!("  uptime:      {}\n", human_duration_ms(uptime)));
            }
            if let Some(network) = &resources.network {
                text.push_str(&format!(
                    "  network:     received {} / sent {}\n",
                    human_bytes(network.rx_bytes),
                    human_bytes(network.tx_bytes)
                ));
            }
        }
        text.push_str(&format!("  node:        {}\n", out.server.node_name));
        text.push_str(&format!(
            "  suspended:   {}\n",
            yes_no(out.server.is_suspended)
        ));
        if out.server.is_transferring {
            text.push_str("  transfer:    in progress\n");
        }
        if let Some(status) = &out.server.status {
            text.push_str(&format!("  install:     {status}\n"));
        }
        text.push_str(&format!(
            "  limits:      {}\n",
            server_limits_label(&out.server)
        ));
        if let Some(allocation) = &out.server.allocation {
            text.push_str(&format!(
                "  allocation:  {}:{}\n",
                allocation.ip, allocation.port
            ));
        }
        if !out.server.startup.is_empty() {
            text.push_str(&format!("  startup:     {}\n", out.server.startup));
        }
        if !out.server.sftp_host.is_empty() {
            text.push_str(&format!(
                "  sftp:        {}:{}\n",
                out.server.sftp_host, out.server.sftp_port
            ));
        }
        text.push_str(&format!(
            "  permissions: {}\n",
            if out.permissions.is_empty() {
                "(none reported)".to_string()
            } else {
                out.permissions.join(", ")
            }
        ));
        if !out.missing_capabilities.is_empty() {
            text.push_str(&format!(
                "  unavailable: {}\n",
                out.missing_capabilities.join("; ")
            ));
        }

        ok_json(out, text)
    }

    /// Start, stop, restart or kill a server.
    #[tool(
        name = "calagopus_server_power",
        description = "Start, stop, restart or force-kill one server. Waits (by default up to 3 minutes, \
                       never longer than 5) for the server to reach the expected power state before \
                       returning, and reports the state it actually observed. Requires the key to hold \
                       control.start / control.stop / control.restart on that server."
    )]
    pub async fn server_power(
        &self,
        Parameters(args): Parameters<PowerArgs>,
    ) -> std::result::Result<CallToolResult, McpError> {
        let server = match self.resolve_server(args.server.as_deref()).await {
            Ok(server) => server,
            Err(err) => return tool_error(err),
        };

        let wait_seconds = args
            .wait_seconds
            .unwrap_or(DEFAULT_POWER_WAIT_SECONDS)
            .min(MAX_POWER_WAIT_SECONDS);
        // Uptime is read alongside the state because it is the one signal that still works
        // when the panel's reported state never changes.
        let before = self.current_usage(&server.uuid).await;
        let state_before = before.as_ref().and_then(|usage| usage.state.clone());
        let uptime_before = before.as_ref().and_then(|usage| usage.uptime);

        if let Err(err) = self.client.power(&server.uuid, args.action.as_str()).await {
            return tool_error(err);
        }

        let started = std::time::Instant::now();
        let mut usage_after = before.clone();
        let mut settled = false;
        // Actions whose success state is also their starting state are only believed once
        // the server has shown that it cycled: the reported state moved away from where it
        // started, or the uptime went backwards. Either signal is enough on its own, so a
        // panel that updates only one of them still gets an honest answer.
        let mut cycled = !args.action.needs_state_change();

        if wait_seconds > 0 {
            let deadline = started + std::time::Duration::from_secs(wait_seconds);
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(1_500)).await;
                usage_after = self.current_usage(&server.uuid).await;

                if let Some(usage) = &usage_after {
                    // Only compare states that were both actually observed: a state we could
                    // not read beforehand must not look like a change.
                    let state_moved = match (state_before.as_deref(), usage.state.as_deref()) {
                        (Some(before), Some(now)) => before != now,
                        _ => false,
                    };
                    if state_moved || uptime_went_backwards(uptime_before, usage.uptime) {
                        cycled = true;
                    }
                    if cycled
                        && usage
                            .state
                            .as_deref()
                            .is_some_and(|state| args.action.satisfied_by(state))
                    {
                        settled = true;
                        break;
                    }
                }
                if std::time::Instant::now() >= deadline {
                    break;
                }
            }
        } else {
            settled = cycled
                && usage_after
                    .as_ref()
                    .and_then(|usage| usage.state.as_deref())
                    .is_some_and(|state| args.action.satisfied_by(state));
        }

        let state_after = usage_after.as_ref().and_then(|usage| usage.state.clone());
        let waited_ms = started.elapsed().as_millis() as u64;
        let note = if settled {
            None
        } else if wait_seconds == 0 {
            Some("state was not waited for (wait_seconds = 0)".to_string())
        } else if !cycled {
            Some(format!(
                "the panel reported neither a state change nor a reset uptime for `{}`, so the {} \
                 was not confirmed within {wait_seconds}s; the panel may not be updating the \
                 server state",
                state_before.as_deref().unwrap_or("its previous state"),
                args.action.as_str()
            ))
        } else {
            Some(format!(
                "the server had not reached the expected state after {wait_seconds}s; it may still be \
                 transitioning — call calagopus_server_status again in a moment"
            ))
        };

        let out = PowerOut {
            server: server.name.clone(),
            action: args.action.as_str().to_string(),
            state_before: state_before.clone(),
            state_after: state_after.clone(),
            settled,
            waited_ms,
            note: note.clone(),
        };

        let mut text = format!(
            "Sent `{}` to {} ({}).\n  before: {}\n  after:  {}\n",
            args.action.as_str(),
            server.name,
            server.uuid_short,
            state_before.as_deref().unwrap_or("unknown"),
            state_after.as_deref().unwrap_or("unknown")
        );
        if let Some(note) = &note {
            text.push_str(&format!("  note:   {note}\n"));
        }

        ok_json(out, text)
    }

    /// Send a console command, optionally reading the answer back.
    #[tool(
        name = "calagopus_server_command",
        description = "Send one console command to a running server, optionally waiting briefly and reading \
                       the last console lines back so the command's reply is visible. Requires the \
                       `control.console` permission. Prefer calagopus_server_logs for reading output without \
                       sending anything."
    )]
    pub async fn server_command(
        &self,
        Parameters(args): Parameters<CommandArgs>,
    ) -> std::result::Result<CallToolResult, McpError> {
        let server = match self.resolve_server(args.server.as_deref()).await {
            Ok(server) => server,
            Err(err) => return tool_error(err),
        };

        let command = args.command.trim_end_matches(['\r', '\n']);
        if command.trim().is_empty() {
            return tool_error(PanelError::Invalid {
                detail: "`command` is empty; pass the console line to send".to_string(),
            });
        }
        if command.chars().count() > 1024 {
            return tool_error(PanelError::Invalid {
                detail: format!(
                    "`command` is {} characters long; the panel accepts at most 1024",
                    command.chars().count()
                ),
            });
        }

        if let Err(err) = self.client.send_command(&server.uuid, command).await {
            return tool_error(console_error(err));
        }

        let read_back = args.read_back_lines.unwrap_or(0).min(1000);
        let mut console_tail = None;
        if read_back > 0 {
            let delay = args.read_back_delay_ms.unwrap_or(700).min(30_000);
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            let mut truncated = false;
            match self.client.logs(&server.uuid, read_back).await {
                Ok(text) => {
                    console_tail = Some(tail_chars(&text, DEFAULT_LOG_CHAR_BUDGET, &mut truncated))
                }
                Err(err) => {
                    console_tail = Some(format!("(could not read the console back: {err})"))
                }
            }
        }

        let mut text = format!(
            "Sent to {} ({}):\n  {}\n",
            server.name, server.uuid_short, command
        );
        if let Some(tail) = &console_tail {
            text.push_str(&format!("\nConsole tail:\n{tail}\n"));
        }

        ok_json(
            CommandOut {
                server: server.name.clone(),
                command: command.to_string(),
                console_tail,
            },
            text,
        )
    }

    /// Read the last n console lines.
    #[tool(
        name = "calagopus_server_logs",
        description = "Read the last n lines of a server's console log (n between 1 and 1000, default 100). \
                       Works whether the server is running or stopped, and requires `control.read-console`. \
                       Use it to diagnose crashes, find stack traces, or check what a command printed."
    )]
    pub async fn server_logs(
        &self,
        Parameters(args): Parameters<LogsArgs>,
    ) -> std::result::Result<CallToolResult, McpError> {
        let server = match self.resolve_server(args.server.as_deref()).await {
            Ok(server) => server,
            Err(err) => return tool_error(err),
        };

        let lines = args.lines.unwrap_or(100).clamp(1, 1000);
        let raw = match self.client.logs(&server.uuid, lines).await {
            Ok(raw) => raw,
            Err(err) => return tool_error(err),
        };

        let budget = args.max_chars.unwrap_or(DEFAULT_LOG_CHAR_BUDGET);
        let mut truncated = false;
        let content = if budget == 0 {
            raw
        } else {
            tail_chars(&raw, budget, &mut truncated)
        };

        let out = LogsOut {
            server: server.name.clone(),
            lines_requested: lines,
            lines_returned: content.lines().count(),
            truncated,
            content: content.clone(),
        };

        let mut text = format!(
            "{} — last {} line(s){}\n\n{}",
            server.name,
            lines,
            if truncated { " (truncated)" } else { "" },
            content
        );
        if truncated {
            text.push_str(&format!(
                "\n\n…older output omitted; raise `max_chars` (currently {budget}) to see more."
            ));
        }

        ok_json(out, text)
    }

    /// Show a remote directory as a tree.
    #[tool(
        name = "calagopus_server_files_tree",
        description = "List a server's files as a browsable tree, with sizes, up to a configurable depth and \
                       entry budget. Use it to see what exists before calling calagopus_server_download or \
                       calagopus_server_upload. Requires `files.read`."
    )]
    pub async fn server_files_tree(
        &self,
        Parameters(args): Parameters<FilesTreeArgs>,
    ) -> std::result::Result<CallToolResult, McpError> {
        let server = match self.resolve_server(args.server.as_deref()).await {
            Ok(server) => server,
            Err(err) => return tool_error(err),
        };

        let path = args.path.as_deref().unwrap_or("/");
        let options = TreeOptions {
            max_depth: args.depth.unwrap_or(3).clamp(1, tree::MAX_DEPTH),
            max_entries: args
                .max_entries
                .unwrap_or(2_000)
                .clamp(1, tree::MAX_ENTRIES),
            include_files: args.include_files.unwrap_or(true),
        };

        let built = match tree::build(&self.client, &server.uuid, path, &options).await {
            Ok(built) => built,
            Err(err) => return tool_error(err),
        };

        let rendered = built.render();
        let out = TreeOut {
            root: built.root.clone(),
            summary: built.summary(),
            entry_count: built.nodes.len().saturating_sub(1),
            truncated: built.truncated,
            notes: built.notes.clone(),
            tree: rendered.clone(),
        };

        // The rendered tree already carries the root path and the summary line, so the
        // text only needs to say which server it came from.
        let mut text = format!("{}\n{rendered}", server.name);
        if !built.notes.is_empty() {
            text.push('\n');
            for note in &built.notes {
                text.push_str(&format!("note: {note}\n"));
            }
        }

        ok_json(out, text)
    }

    /// Download a remote file or directory into a local directory.
    #[tool(
        name = "calagopus_server_download",
        description = "Download a file or a whole directory from a server onto this machine. Directory \
                       structure is preserved. Local paths are confined to the configured local root. Use \
                       `dry_run: true` first to see exactly what would be written. Requires `files.read-content`."
    )]
    pub async fn server_download(
        &self,
        Parameters(args): Parameters<DownloadArgs>,
    ) -> std::result::Result<CallToolResult, McpError> {
        let server = match self.resolve_server(args.server.as_deref()).await {
            Ok(server) => server,
            Err(err) => return tool_error(err),
        };

        let max_files = args
            .max_files
            .unwrap_or(self.config.max_transfer_files)
            .max(1);
        let plan =
            match transfer::plan_download(&self.client, &server.uuid, &args.remote_path, max_files)
                .await
            {
                Ok(plan) => plan,
                Err(err) => return tool_error(err),
            };

        let dry_run = args.dry_run.unwrap_or(false);
        let destination_hint = args.local_path.clone().unwrap_or_else(|| ".".to_string());

        let mut text = format!(
            "{}: {} ({} file(s)) → local `{}`{}\n",
            server.name,
            plan.root,
            plan.files.len(),
            destination_hint,
            if dry_run { "  [dry run]" } else { "" }
        );
        for note in &plan.notes {
            text.push_str(&format!("note: {note}\n"));
        }

        if dry_run {
            for file in plan.files.iter().take(TRANSFER_OUTCOME_LIMIT) {
                text.push_str(&format!(
                    "  {}  {}\n",
                    human_bytes(file.size.unwrap_or(0)),
                    file.relative
                ));
            }
            if plan.files.len() > TRANSFER_OUTCOME_LIMIT {
                text.push_str(&format!(
                    "  …and {} more\n",
                    plan.files.len() - TRANSFER_OUTCOME_LIMIT
                ));
            }
            return ok_json(
                TransferOut {
                    dry_run: true,
                    summary: format!("Would download {} file(s)", plan.files.len()),
                    files_done: 0,
                    files_skipped: 0,
                    files_failed: 0,
                    bytes: plan.files.iter().map(|f| f.size.unwrap_or(0)).sum(),
                    outcomes: Vec::new(),
                    notes: plan.notes.clone(),
                },
                text,
            );
        }

        let destination = match self.sandbox.resolve_output(&destination_hint) {
            Ok(path) => path,
            Err(err) => return tool_error(err),
        };
        // Decide "is this a folder?" before normalizing, since normalization drops the
        // trailing separator that expresses exactly that. A path that does not exist and
        // carries no extension is how "download into this folder" is normally written, and
        // treating it as a file name would quietly create a file named after the folder.
        let destination_is_directory = plan.is_directory
            || destination_hint.ends_with(['/', '\\'])
            || destination.is_dir()
            || (!destination.exists() && !has_file_extension(&destination));

        let mut report = match transfer::run_download(
            &self.client,
            &server.uuid,
            &plan,
            &destination,
            destination_is_directory,
            &self.sandbox,
            args.overwrite.unwrap_or(false),
            self.config.inline_download_limit,
        )
        .await
        {
            Ok(report) => report,
            Err(err) => return tool_error(err),
        };

        report.truncate_outcomes(TRANSFER_OUTCOME_LIMIT);
        text.push_str(&format!("\n{}\n", report.summary("Downloaded")));
        for outcome in &report.outcomes {
            let marker = match outcome.status {
                transfer::OutcomeStatus::Done => "ok  ",
                transfer::OutcomeStatus::Skipped => "skip",
                transfer::OutcomeStatus::Failed => "FAIL",
            };
            text.push_str(&format!(
                "  [{marker}] {} → {}{}\n",
                outcome.remote,
                outcome.local,
                outcome
                    .error
                    .as_ref()
                    .map(|e| format!("  ({e})"))
                    .unwrap_or_default()
            ));
        }
        for note in &report.notes {
            text.push_str(&format!("note: {note}\n"));
        }

        ok_json(transfer_out(report, false), text)
    }

    /// Upload a local file or directory to a server.
    #[tool(
        name = "calagopus_server_upload",
        description = "Upload a local file or directory to a server, creating any missing remote directories. \
                       A directory keeps its own name inside the destination, mirroring the local layout. Use \
                       `dry_run: true` first to see exactly what would be sent. Requires `files.create`."
    )]
    pub async fn server_upload(
        &self,
        Parameters(args): Parameters<UploadArgs>,
    ) -> std::result::Result<CallToolResult, McpError> {
        let server = match self.resolve_server(args.server.as_deref()).await {
            Ok(server) => server,
            Err(err) => return tool_error(err),
        };

        let source = match self.sandbox.resolve_input(&args.local_path) {
            Ok(path) => path,
            Err(err) => return tool_error(err),
        };

        let max_files = args
            .max_files
            .unwrap_or(self.config.max_transfer_files)
            .max(1);
        let plan = match transfer::plan_upload(&source, max_files) {
            Ok(plan) => plan,
            Err(err) => return tool_error(err),
        };

        let remote_base = match remotepath::normalize(args.remote_path.as_deref().unwrap_or("/")) {
            Ok(path) => path,
            Err(err) => return tool_error(err),
        };

        let dry_run = args.dry_run.unwrap_or(false);
        let mut text = format!(
            "{}: local {} `{}` ({} file(s)) → remote `{}`{}\n",
            server.name,
            if plan.is_directory {
                "directory"
            } else {
                "file"
            },
            plan.root.display(),
            plan.files.len(),
            remote_base,
            if dry_run { "  [dry run]" } else { "" }
        );
        for note in &plan.notes {
            text.push_str(&format!("note: {note}\n"));
        }

        if dry_run {
            for file in plan.files.iter().take(TRANSFER_OUTCOME_LIMIT) {
                text.push_str(&format!(
                    "  {}  {} → {}\n",
                    human_bytes(file.size),
                    file.relative,
                    remotepath::join(&remote_base, &file.relative)
                ));
            }
            if plan.files.len() > TRANSFER_OUTCOME_LIMIT {
                text.push_str(&format!(
                    "  …and {} more\n",
                    plan.files.len() - TRANSFER_OUTCOME_LIMIT
                ));
            }
            return ok_json(
                TransferOut {
                    dry_run: true,
                    summary: format!("Would upload {} file(s)", plan.files.len()),
                    files_done: 0,
                    files_skipped: 0,
                    files_failed: 0,
                    bytes: plan.files.iter().map(|f| f.size).sum(),
                    outcomes: Vec::new(),
                    notes: plan.notes.clone(),
                },
                text,
            );
        }

        let mut report = match transfer::run_upload(
            &self.client,
            &server.uuid,
            &plan,
            &remote_base,
            args.overwrite.unwrap_or(false),
            self.config.upload_chunk_size,
        )
        .await
        {
            Ok(report) => report,
            Err(err) => return tool_error(err),
        };

        report.truncate_outcomes(TRANSFER_OUTCOME_LIMIT);
        text.push_str(&format!("\n{}\n", report.summary("Uploaded")));
        for outcome in &report.outcomes {
            let marker = match outcome.status {
                transfer::OutcomeStatus::Done => "ok  ",
                transfer::OutcomeStatus::Skipped => "skip",
                transfer::OutcomeStatus::Failed => "FAIL",
            };
            text.push_str(&format!(
                "  [{marker}] {} ← {}{}\n",
                outcome.remote,
                outcome.local,
                outcome
                    .error
                    .as_ref()
                    .map(|e| format!("  ({e})"))
                    .unwrap_or_default()
            ));
        }
        for note in &report.notes {
            text.push_str(&format!("note: {note}\n"));
        }

        ok_json(transfer_out(report, false), text)
    }

    // ------------------------------------------------------------- internals

    /// Resolve the `server` argument into a concrete server record.
    async fn resolve_server(&self, requested: Option<&str>) -> crate::error::Result<Server> {
        let identifier = match requested.map(str::trim).filter(|s| !s.is_empty()) {
            Some(value) => value.to_string(),
            None => self.config.default_server.clone().ok_or_else(|| PanelError::Invalid {
                detail: "no `server` was given and CALAGOPUS_DEFAULT_SERVER is not set.\n\
                         Call calagopus_list_servers to find the server's name or UUID, then pass it as \
                         `server`, or set CALAGOPUS_DEFAULT_SERVER in the MCP server's env block."
                    .to_string(),
            })?,
        };

        // The panel accepts both the full UUID and the short identifier on this route.
        match self.client.server(&identifier).await {
            Ok(server) => return Ok(server),
            Err(PanelError::NotFound { .. }) => {}
            Err(err) => return Err(err),
        }

        // Fall back to a name lookup; agents vastly prefer names over UUIDs.
        let candidates = self.client.list_servers(Some(&identifier), 1, 50).await?;
        let exact: Vec<Server> = candidates
            .data
            .iter()
            .filter(|server| server.name.eq_ignore_ascii_case(&identifier))
            .cloned()
            .collect();

        match exact.len() {
            1 => Ok(exact.into_iter().next().unwrap_or_default()),
            0 => {
                let names: Vec<String> = candidates
                    .data
                    .iter()
                    .take(10)
                    .map(|server| format!("{} ({})", server.name, server.uuid_short))
                    .collect();
                Err(PanelError::NotFound {
                    detail: format!(
                        "no server matches `{identifier}` by UUID, short identifier, or exact name.{}",
                        if names.is_empty() {
                            String::new()
                        } else {
                            format!("\nDid you mean one of: {}", names.join(", "))
                        }
                    ),
                })
            }
            _ => Err(PanelError::Invalid {
                detail: format!(
                    "`{identifier}` matches {} servers by name; pass a UUID or short identifier instead:\n{}",
                    exact.len(),
                    exact
                        .iter()
                        .map(|server| format!("  • {} ({})", server.name, server.uuid_short))
                        .collect::<Vec<_>>()
                        .join("\n")
                ),
            }),
        }
    }

    /// Best-effort read of the current power state.
    /// Live usage — power state *and* uptime — for the wait loop, or `None` when the panel
    /// cannot be asked.
    ///
    /// Uptime travels in the same response as the state, so reading it costs nothing extra,
    /// and a restart resets it. That makes it the one signal that still proves a restart when
    /// the panel's reported state never changes.
    async fn current_usage(&self, server_uuid: &str) -> Option<ResourceUsage> {
        match self.client.resources(server_uuid).await {
            Ok(Some(resources)) => Some(resources),
            // A node that has never reported usage means nothing is running.
            Ok(None) => Some(ResourceUsage {
                state: Some("offline".to_string()),
                ..ResourceUsage::default()
            }),
            Err(err) => {
                tracing::debug!(%err, "could not read the power state");
                None
            }
        }
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for CalagopusServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "calagopus-mcp",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(INSTRUCTIONS)
    }
}

const INSTRUCTIONS: &str = "\
Controls one Calagopus game server panel over its client API.

Conventions:
- Tools take `server`, which accepts a full UUID, an 8-character short identifier, or the \
server's exact name. Call `calagopus_list_servers` first if you do not know it.
- Start with `calagopus_panel_info` when something fails with an authentication or permission \
error: it verifies the URL and API key and reports what the key can see.
- Power, command, and upload tools need the matching permission on the API key \
(control.start / control.stop / control.restart / control.console / files.create). Errors name \
the missing permission.
- Downloads and uploads only touch local paths inside the configured local root; a path outside \
it is refused with an explanation of the allowed directories.

Working style:
- `calagopus_server_status` answers \"is it up\" cheaply — prefer it over reading logs.
- `calagopus_server_logs` reads the last n console lines; `calagopus_server_command` can read \
the console back so a command's reply (e.g. Minecraft's `list`) becomes visible.
- Before transferring, run `calagopus_server_files_tree` to see the remote layout, and consider \
`dry_run: true` on download/upload to preview the exact file list.
- Power actions wait for the expected state by default and report what they observed; a \
`settled: false` result means the transition was still in progress, not that the request failed.";

// ------------------------------------------------------------------- helpers

fn ok_json<T: Serialize>(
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

fn tool_error(error: impl std::fmt::Display) -> std::result::Result<CallToolResult, McpError> {
    Ok(CallToolResult::error(vec![ContentBlock::text(
        error.to_string(),
    )]))
}

fn transfer_out(report: transfer::TransferReport, dry_run: bool) -> TransferOut {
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
fn has_file_extension(path: &std::path::Path) -> bool {
    path.extension()
        .is_some_and(|extension| !extension.is_empty())
}

/// Whether the server's uptime went backwards, which only happens when its process was
/// restarted.
///
/// Both samples must be present: an uptime we could not read tells us nothing, and treating
/// a missing reading as a reset would report a restart that never happened.
fn uptime_went_backwards(before: Option<u64>, after: Option<u64>) -> bool {
    matches!((before, after), (Some(before), Some(after)) if after < before)
}

/// Add the likely cause when the panel fails a console command with a server-side error.
///
/// A stopped server answers `POST /command` with HTTP 500 rather than a described refusal,
/// so a bare "internal server error" would leave the caller guessing.
fn console_error(error: PanelError) -> PanelError {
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
fn tail_chars(text: &str, budget: u64, truncated: &mut bool) -> String {
    let length = text.chars().count() as u64;
    if budget == 0 || length <= budget {
        return text.to_string();
    }
    *truncated = true;
    let skip = length - budget;
    text.chars().skip(skip as usize).collect()
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

fn limit_label(value: Option<u64>) -> String {
    match value {
        Some(0) | None => "unlimited".to_string(),
        Some(bytes) => human_bytes(bytes),
    }
}

/// Label for the only state the list endpoint knows: install/restore progress.
fn server_state_label(server: &Server) -> String {
    if server.is_suspended {
        return "suspended".to_string();
    }
    match &server.status {
        Some(status) => status.clone(),
        None => "ready".to_string(),
    }
}

fn server_limits_label(server: &Server) -> String {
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
fn missing_capabilities(server: &Server) -> Vec<String> {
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
