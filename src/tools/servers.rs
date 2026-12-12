//! `calagopus_server_status`, `calagopus_server_power`, `calagopus_server_command`,
//! `calagopus_server_logs` and `calagopus_server_snapshot_logs`.

use chrono::Local;
use rmcp::ErrorData as McpError;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::{tool, tool_router};

use crate::error::PanelError;
use crate::model::{human_bytes, human_duration_ms};
use crate::{localfs, snapshot};

use super::args::{CommandArgs, LogsArgs, PowerArgs, ServerArgs, SnapshotLogsArgs};
use super::render::{
    console_error, limit_label, missing_capabilities, ok_json, server_limits_label, tail_chars,
    tool_error, uptime_went_backwards, yes_no,
};
use super::results::{CommandOut, LogsOut, PowerOut, ServerStatusOut, SnapshotLogsOut};
use super::{
    CalagopusServer, DEFAULT_LOG_CHAR_BUDGET, DEFAULT_POWER_WAIT_SECONDS, DEFAULT_SNAPSHOT_LINES,
    MAX_LOG_LINES, MAX_POWER_WAIT_SECONDS,
};

#[tool_router(router = server_router, vis = "pub(crate)")]
impl CalagopusServer {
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
                       returning, and reports the state it actually observed. This MCP sends `stop` and \
                       `restart` only while the server is running, and refuses them in any other state \
                       (use `kill` to force a server that is not running down). Requires the key to hold \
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

        // Deliberately stricter than the panel: `stop` and `restart` are only sent while the
        // server is actually `running`. Calagopus accepts them at any stage, but a stop issued
        // during startup is discarded by some software (Velocity drops the `exit` command),
        // which leaves the panel reporting `stopping` forever. Refusing here keeps an agent
        // from wedging a server; `start` and `kill` are left unrestricted.
        if args.action.requires_running() && state_before.as_deref() != Some("running") {
            let state = state_before.as_deref().unwrap_or("unknown");
            return tool_error(format!(
                "refusing to send `{}`: this MCP performs `stop` and `restart` only while the \
                 server is running, and its state is currently `{state}`. Calagopus itself allows \
                 a stop at any stage, but a stop sent during startup is ignored by some software \
                 (Velocity discards `exit`) and can leave the server stuck in `stopping` forever, \
                 so this is refused on purpose. Wait until the server is running, or use `kill` \
                 to force it down.",
                args.action.as_str()
            ));
        }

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
                       Use it to diagnose crashes, find stack traces, or check what a command printed. \
                       Terminal escape sequences are removed by default; set `strip_ansi: false` to keep \
                       the console exactly as the server wrote it."
    )]
    pub async fn server_logs(
        &self,
        Parameters(args): Parameters<LogsArgs>,
    ) -> std::result::Result<CallToolResult, McpError> {
        let server = match self.resolve_server(args.server.as_deref()).await {
            Ok(server) => server,
            Err(err) => return tool_error(err),
        };

        let lines = args.lines.unwrap_or(100).clamp(1, MAX_LOG_LINES);
        let strip_ansi = args.strip_ansi.unwrap_or(true);
        let raw = match self.read_console(&server.uuid, lines, strip_ansi).await {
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

    /// Write the last n console lines to a local UTF-8 file.
    #[tool(
        name = "calagopus_server_snapshot_logs",
        description = "Write the last n console lines to a UTF-8 file inside the current working \
                       directory and return its absolute path, so the file can be searched with rg, grep or \
                       an editor without putting the text into the context window. Full lines and stack \
                       traces are kept; terminal escape sequences are stripped by default and kept verbatim \
                       with `strip_ansi: false`. Files are named {server}-yyyy-mm-dd hh-mm-ss-sss.log, an \
                       existing file of that name is overwritten, and `save_dir` may only be a relative \
                       subdirectory that stays inside the working directory. Requires `control.read-console`."
    )]
    pub async fn server_snapshot_logs(
        &self,
        Parameters(args): Parameters<SnapshotLogsArgs>,
    ) -> std::result::Result<CallToolResult, McpError> {
        let server = match self.resolve_server(args.server.as_deref()).await {
            Ok(server) => server,
            Err(err) => return tool_error(err),
        };

        let capped = args.lines.is_some_and(|lines| lines > MAX_LOG_LINES);
        let requested = args
            .lines
            .unwrap_or(DEFAULT_SNAPSHOT_LINES)
            .clamp(1, MAX_LOG_LINES);

        // The base is the process working directory — the project the agent is working in —
        // so that `rg logs/…`, which is the whole point of a snapshot, finds the file.
        let cwd = match std::env::current_dir() {
            Ok(cwd) => cwd,
            Err(error) => {
                return tool_error(PanelError::Local {
                    detail: format!("could not determine the working directory: {error}"),
                });
            }
        };
        let save_dir = args
            .save_dir
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(snapshot::DEFAULT_SAVE_DIR);

        let directory = match snapshot::resolve_dir(&cwd, save_dir) {
            Ok(directory) => directory,
            Err(err) => return tool_error(err),
        };
        // The working directory is this tool's own boundary; the local sandbox is the
        // crate-wide one. A snapshot must not be the one write that slips past the latter.
        let directory = match self.sandbox.verify_path(&directory) {
            Ok(directory) => directory,
            Err(err) => return tool_error(snapshot_sandbox_error(err, &cwd)),
        };

        // Fetch first, then write: a panel that refuses the log leaves the disk untouched.
        let strip_ansi = args.strip_ansi.unwrap_or(true);
        let raw = match self.read_console(&server.uuid, requested, strip_ansi).await {
            Ok(raw) => raw,
            Err(err) => return tool_error(err),
        };

        let captured = Local::now();
        let content = snapshot::ensure_trailing_newline(&raw);
        let bytes = content.len() as u64;
        let written_lines = content.lines().count();

        let file_path = directory.join(snapshot::file_name(&server.name, &captured));
        // Check the finished path too: a pre-existing symlink of that name would otherwise
        // redirect the write somewhere else, and resolving it is what these checks do.
        let file_path = match localfs::ensure_within(&cwd, &file_path, "snapshot file") {
            Ok(file_path) => file_path,
            Err(err) => return tool_error(err),
        };
        let file_path = match self.sandbox.verify_path(&file_path) {
            Ok(file_path) => file_path,
            Err(err) => return tool_error(snapshot_sandbox_error(err, &cwd)),
        };

        let overwritten = match snapshot::write_file(&file_path, &content).await {
            Ok(overwritten) => overwritten,
            Err(err) => return tool_error(err),
        };

        let short_of_request = written_lines < requested as usize;
        let captured_at = snapshot::captured_at(&captured);

        let mut text = format!(
            "{} ({}) — captured {written_lines} of {requested} requested line(s)\n\
              file:      {}\n\
              captured:  {captured_at}\n\
              size:      {}\n",
            server.name,
            server.uuid_short,
            file_path.display(),
            human_bytes(bytes)
        );
        if short_of_request {
            text.push_str(&format!(
                "  note:      the panel returned only {written_lines} line(s); its console buffer \
                 holds less history than the {requested} requested\n"
            ));
        }
        if capped {
            text.push_str(&format!(
                "  note:      `lines` was capped at {MAX_LOG_LINES}, the most the panel returns\n"
            ));
        }
        if overwritten {
            text.push_str(&format!(
                "  note:      replaced the existing file {}\n",
                file_path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default()
            ));
        }
        text.push_str(&format!(
            "  hint:      search it with `rg -n \"<pattern>\" \"{}\"`\n",
            file_path.display()
        ));

        let out = SnapshotLogsOut {
            file_path: file_path.display().to_string(),
            requested_lines: requested,
            written_lines,
            short_of_request,
            captured_at,
            bytes,
            overwritten,
            server: server.name.clone(),
        };

        ok_json(out, text)
    }
}

/// Explain a sandbox refusal in this tool's terms.
///
/// The generic message names `CALAGOPUS_LOCAL_ROOT` but not why a path under the working
/// directory was refused, which is the confusing part: the working directory itself is no
/// longer inside the allowed area.
fn snapshot_sandbox_error(error: impl std::fmt::Display, cwd: &std::path::Path) -> String {
    format!(
        "{error}\n\
         Snapshots are written under the working directory ({}), which must also be inside the \
         local allowed area. Add that directory to CALAGOPUS_LOCAL_ROOT, or launch the MCP server \
         from a directory that is already allowed.",
        cwd.display()
    )
}
