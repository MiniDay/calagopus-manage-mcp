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
//!
//! The catalogues live in three `#[tool_router]` impl blocks grouped by area — `panel_info`,
//! `servers` and `files` — whose routers [`CalagopusServer::new`] merges into one. Argument
//! types, output types and rendering helpers sit beside them in `args`, `results` and
//! `render`.

mod args;
mod files;
mod panel_info;
mod render;
mod results;
mod servers;

pub use args::*;
pub use results::*;

use std::sync::Arc;

use rmcp::ServerHandler;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::model::{Implementation, ServerCapabilities, ServerConfig};
use rmcp::tool_handler;

use crate::config::Config;
// NOTE: `crate::error::Result` is deliberately *not* imported here. rmcp's `#[tool_handler]`
// expands to code that writes an unqualified `Result<T, ErrorData>`; a crate-level `Result`
// alias in scope would shadow `std::result::Result` inside that expansion and fail to compile.
use crate::error::PanelError;
use crate::localfs::LocalSandbox;
use crate::model::{ResourceUsage, Server};
use crate::panel::PanelClient;

/// Characters kept from a log tail when the caller does not say otherwise.
const DEFAULT_LOG_CHAR_BUDGET: u64 = 20_000;
/// Lines a log snapshot captures when the caller does not say otherwise.
const DEFAULT_SNAPSHOT_LINES: u32 = 1000;
/// Hard ceiling the panel applies to any log tail.
const MAX_LOG_LINES: u32 = 1000;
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

impl CalagopusServer {
    pub fn new(client: PanelClient, config: Config, sandbox: LocalSandbox) -> Self {
        // Each area of the catalogue lives in its own `#[tool_router]` impl block (see the
        // submodules), so the full router is assembled by merging theirs.
        let mut tool_router = Self::panel_router();
        tool_router.merge(Self::server_router());
        tool_router.merge(Self::files_router());

        let mut server = Self {
            client: Arc::new(client),
            config: Arc::new(config),
            sandbox: Arc::new(sandbox),
            tool_router,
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

    /// Read the console tail, keeping terminal escapes only when the caller asks for them.
    ///
    /// `strip_ansi` defaults to true everywhere: an agent reading text does not benefit from
    /// colour codes, but a log snapshot for local analysis may need the exact bytes.
    async fn read_console(
        &self,
        server_uuid: &str,
        lines: u32,
        strip_ansi: bool,
    ) -> crate::error::Result<String> {
        if strip_ansi {
            self.client.logs(server_uuid, lines).await
        } else {
            self.client.logs_raw(server_uuid, lines).await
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
                "calagopus-manage-mcp",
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
- Local file tools (`calagopus_server_download`, `calagopus_server_upload`, \
`calagopus_server_snapshot_logs`) only touch paths inside the allowed local directories \
(`CALAGOPUS_ALLOW_DIR`, defaulting to the process working directory, unless \
`CALAGOPUS_ALLOW_ALL_DIR=true`); a path outside them is refused with an explanation of the \
allowed directories.
- Prefer passing absolute paths for `local_path` and `save_dir`; relative paths always resolve \
against the process working directory (`cwd`).

Working style:
- `calagopus_server_status` answers \"is it up\" cheaply — prefer it over reading logs.
- `calagopus_server_logs` reads the last n console lines; `calagopus_server_command` can read \
the console back so a command's reply (e.g. Minecraft's `list`) becomes visible.
- `calagopus_server_snapshot_logs` writes the same console tail to a UTF-8 file in an allowed \
local directory instead of into the context window (prefer an absolute `save_dir`; relative \
paths — including the default `logs` — resolve against the process working directory). Use it \
when the log is long or needs repeated searching, then grep that file with local tools (`rg`) \
rather than reading it here.
- Both log tools take `strip_ansi` (default true). Set it to false only when the console's \
colour codes or cursor controls are themselves the evidence.
- Before transferring, run `calagopus_server_files_tree` to see the remote layout, and consider \
`dry_run: true` on download/upload to preview the exact file list.
- Power actions wait for the expected state by default and report what they observed; a \
`settled: false` result means the transition was still in progress, not that the request failed.";
