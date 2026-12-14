//! Server endpoints: listing, details, resources, power, commands and logs.

use reqwest::Method;

use crate::error::{PanelError, Result};
use crate::model::{
    CommandPayload, Pagination, PowerPayload, ResourceUsage, ResourcesEnvelope, Server,
    ServerEnvelope, ServersEnvelope,
};

use super::ansi::strip_ansi;
use super::{PanelClient, map_status, transport_error};

impl PanelClient {
    /// List owned and shared servers.
    pub async fn list_servers(
        &self,
        search: Option<&str>,
        page: i64,
        per_page: i64,
    ) -> Result<Pagination<Server>> {
        self.list_servers_with_other(search, page, per_page, false)
            .await
    }

    /// Fetch one page from the default list or the separate administrator list.
    pub async fn list_servers_with_other(
        &self,
        search: Option<&str>,
        page: i64,
        per_page: i64,
        other: bool,
    ) -> Result<Pagination<Server>> {
        let mut request = self.request(Method::GET, "/servers").query(&[
            ("other", other.to_string()),
            ("page", page.to_string()),
            ("per_page", per_page.to_string()),
        ]);
        if let Some(search) = search {
            request = request.query(&[("search", search)]);
        }
        let response = request
            .send()
            .await
            .map_err(|e| transport_error(&self.base, e))?;
        let envelope: ServersEnvelope = self.decode(response, Some("servers.read")).await?;
        Ok(envelope.servers)
    }

    /// Fetch one server by UUID, UUID prefix, or short identifier.
    pub async fn server(&self, server: &str) -> Result<Server> {
        let response = self
            .request(Method::GET, &format!("/servers/{server}"))
            .send()
            .await
            .map_err(|e| transport_error(&self.base, e))?;
        let envelope: ServerEnvelope = self.decode(response, None).await?;
        Ok(envelope.server)
    }

    /// Fetch live resource usage, if the node daemon has reported any.
    pub async fn resources(&self, server: &str) -> Result<Option<ResourceUsage>> {
        let response = self
            .request(Method::GET, &format!("/servers/{server}/resources"))
            .send()
            .await
            .map_err(|e| transport_error(&self.base, e))?;

        match map_status(self.base.clone(), response, None).await {
            Ok(response) => match response.json::<ResourcesEnvelope>().await {
                Ok(envelope) => Ok(Some(envelope.resources)),
                Err(err) => Err(PanelError::Malformed {
                    detail: format!("could not decode the resource usage payload ({err})"),
                }),
            },
            // A node that has never reported usage answers 404; that is not an error for us.
            Err(PanelError::NotFound { .. }) => Ok(None),
            Err(other) => Err(other),
        }
    }

    /// Send a power action. `action` is one of `start`, `stop`, `restart`, `kill`.
    pub async fn power(&self, server: &str, action: &str) -> Result<()> {
        let permission = match action {
            "start" => "control.start",
            "stop" | "kill" => "control.stop",
            "restart" => "control.restart",
            _ => "control.start",
        };
        let response = self
            .request(Method::POST, &format!("/servers/{server}/power"))
            .json(&PowerPayload { action })
            .send()
            .await
            .map_err(|e| transport_error(&self.base, e))?;
        self.accept_empty(response, Some(permission)).await
    }

    /// Send one console line to the server.
    pub async fn send_command(&self, server: &str, command: &str) -> Result<()> {
        let response = self
            .request(Method::POST, &format!("/servers/{server}/command"))
            .json(&CommandPayload { command })
            .send()
            .await
            .map_err(|e| transport_error(&self.base, e))?;
        self.accept_empty(response, Some("control.console")).await
    }

    /// Read the last `lines` console lines (the panel caps this at 1000).
    ///
    /// Terminal escape sequences are removed, because this feeds text an agent reads.
    pub async fn logs(&self, server: &str, lines: u32) -> Result<String> {
        Ok(strip_ansi(&self.logs_raw(server, lines).await?))
    }

    /// Read the last `lines` console lines exactly as the panel sent them.
    ///
    /// The snapshot tool stores this verbatim: a log file is read by local analysis tools,
    /// and colour codes, carriage returns and cursor controls are part of the bytes the
    /// server actually wrote. Cleaning those up is a local decision, not one to make before
    /// the file exists.
    pub async fn logs_raw(&self, server: &str, lines: u32) -> Result<String> {
        let response = self
            .request(Method::GET, &format!("/servers/{server}/logs"))
            .query(&[("lines", lines.to_string())])
            .send()
            .await
            .map_err(|e| transport_error(&self.base, e))?;
        let response =
            map_status(self.base.clone(), response, Some("control.read-console")).await?;
        response.text().await.map_err(|e| PanelError::Malformed {
            detail: format!("could not read the log response body ({e})"),
        })
    }
}
