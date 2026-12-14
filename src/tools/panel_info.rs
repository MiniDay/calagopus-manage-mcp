//! `calagopus_panel_info` and `calagopus_list_servers`.

use rmcp::ErrorData as McpError;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::{tool, tool_router};

use crate::error::PanelError;

use super::CalagopusServer;
use super::args::ListServersArgs;
use super::render::{ok_json, server_limits_label, server_state_label, tool_error};
use super::results::{ListServersOut, PanelInfoOut};

#[tool_router(router = panel_router, vis = "pub(crate)")]
impl CalagopusServer {
    /// Verify the configured URL and API key, and report what the key can see.
    #[tool(
        name = "calagopus_panel_info",
        description = "Check the configured Calagopus panel: verifies the URL and API key, reports the \
                       account they belong to, how many servers the key can see, the allowed local \
                       directories and process working directory (relative path base), and whether \
                       write tools are enabled. Call this first when other tools fail with \
                       authentication, permission, or local path errors."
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
            allowed_dirs: self
                .sandbox
                .allowed_dirs()
                .iter()
                .map(|dir| dir.display().to_string())
                .collect(),
            allow_all_dir: self.sandbox.allow_all_dir(),
            cwd: self.sandbox.cwd().display().to_string(),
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
        text.push_str(&format!("Allowed dirs: {}\n", self.sandbox.describe()));
        text.push_str(&format!("Working dir:  {}\n", out.cwd));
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
        description = "List owned and shared servers by default. Set other=true for a separate admin \
                       query of other servers. Use their UUID as `server` in subsequent calls because \
                       name lookup only searches the default list."
    )]
    pub async fn list_servers(
        &self,
        Parameters(args): Parameters<ListServersArgs>,
    ) -> std::result::Result<CallToolResult, McpError> {
        let page = args.page.unwrap_or(1).max(1);
        let per_page = args.per_page.unwrap_or(50).clamp(1, 100);

        let servers = match self
            .client
            .list_servers_with_other(args.search.as_deref(), page, per_page, args.other)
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
}
