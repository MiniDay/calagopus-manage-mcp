//! Thin client for the Calagopus **client** API (`/api/client/...`).
//!
//! Every endpoint used here was verified against the panel source
//! (`backend/src/routes/api/client/servers/…`). Authentication is
//! `Authorization: Bearer <user api key>`; no session cookie is involved, which is what
//! makes a standalone stdio MCP server possible.
//!
//! [`PanelClient`] holds the transport (building requests, decoding bodies and mapping
//! statuses onto [`PanelError`]); the individual endpoints are grouped by area in the
//! submodules below.

mod account;
mod ansi;
mod files;
mod servers;
mod upload;

use futures_util::StreamExt;
use reqwest::header::{ACCEPT, AUTHORIZATION};
use reqwest::{Client, Method, RequestBuilder, Response, StatusCode};
use serde::de::DeserializeOwned;

use crate::config::Config;
use crate::error::{PanelError, Result, extract_error_message};

pub use upload::PatchOutcome;

const USER_AGENT: &str = concat!("calagopus-manage-mcp/", env!("CARGO_PKG_VERSION"));
/// Page size used when walking directories; matches the panel's own file manager.
pub const DIRECTORY_PAGE_SIZE: i64 = 100;

#[derive(Clone)]
pub struct PanelClient {
    /// Client with a total-request timeout, for ordinary API calls.
    http: Client,
    /// Client without a total timeout, for streamed transfers.
    stream_http: Client,
    /// Normalized panel base URL, no trailing slash.
    base: String,
    api_key: String,
}

impl PanelClient {
    pub fn new(config: &Config) -> anyhow::Result<Self> {
        let http = Client::builder()
            .timeout(config.timeout)
            .connect_timeout(config.connect_timeout)
            .danger_accept_invalid_certs(config.insecure_tls)
            .user_agent(USER_AGENT)
            .build()?;

        // Transfers can legitimately take minutes, so no total timeout — but a stalled
        // socket still has to be noticed, hence the generous read timeout.
        let stream_http = Client::builder()
            .connect_timeout(config.connect_timeout)
            .read_timeout(std::time::Duration::from_secs(300))
            .danger_accept_invalid_certs(config.insecure_tls)
            .user_agent(USER_AGENT)
            .build()?;

        Ok(Self {
            http,
            stream_http,
            base: config.panel_url.clone(),
            api_key: config.api_key.clone(),
        })
    }

    /// Normalized panel URL this client talks to.
    #[must_use]
    pub fn base_url(&self) -> &str {
        &self.base
    }

    fn api_url(&self, path: &str) -> String {
        format!("{}/api/client{path}", self.base)
    }

    /// Start an authenticated request against a client-API path such as `/servers`.
    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.http
            .request(method, self.api_url(path))
            .header(AUTHORIZATION, format!("Bearer {}", self.api_key))
            .header(ACCEPT, "application/json")
    }

    /// Turn a response into a decoded body, mapping statuses onto actionable errors.
    async fn decode<T: DeserializeOwned>(
        &self,
        response: Response,
        permission: Option<&str>,
    ) -> Result<T> {
        let response = map_status(self.base.clone(), response, permission).await?;
        match response.json::<T>().await {
            Ok(value) => Ok(value),
            Err(err) => Err(PanelError::Malformed {
                detail: format!(
                    "could not decode the panel's JSON response ({err}); \
                     the panel may be running a different API version than this tool expects"
                ),
            }),
        }
    }

    /// Like [`Self::decode`] but for endpoints whose success body is empty or `{}`.
    async fn accept_empty(&self, response: Response, permission: Option<&str>) -> Result<()> {
        map_status(self.base.clone(), response, permission)
            .await
            .map(|_| ())
    }
}

fn transport_error(url: &str, error: reqwest::Error) -> PanelError {
    let detail = if error.is_timeout() {
        format!("timed out after the configured limit ({error})")
    } else if error.is_connect() {
        format!("connection failed ({error})")
    } else {
        error.to_string()
    };
    PanelError::Transport {
        url: url.to_string(),
        detail,
    }
}

/// Map a non-success status onto the matching [`PanelError`].
async fn map_status(
    base: String,
    response: Response,
    permission: Option<&str>,
) -> Result<Response> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }

    let body = response.text().await.unwrap_or_default();
    let detail = extract_error_message(&body);

    let error = match status {
        StatusCode::UNAUTHORIZED => PanelError::Unauthorized { detail },
        StatusCode::FORBIDDEN => PanelError::Forbidden { detail },
        StatusCode::NOT_FOUND => PanelError::NotFound { detail },
        StatusCode::CONFLICT => PanelError::Conflict { detail },
        StatusCode::TOO_MANY_REQUESTS => PanelError::RateLimited { detail },
        _ => PanelError::Http {
            status: status.as_u16(),
            detail: format!("{detail} ({} {})", base, status.as_str()),
        },
    };

    Err(match permission {
        Some(permission) => error.needs_permission(permission),
        None => error,
    })
}

/// Drain a response body into a file, returning the number of bytes written.
pub async fn write_body_to_path(response: Response, path: &std::path::Path) -> Result<u64> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| PanelError::Local {
                detail: format!("could not create {}: {e}", parent.display()),
            })?;
    }

    let file = tokio::fs::File::create(path)
        .await
        .map_err(|e| PanelError::Local {
            detail: format!("could not create {}: {e}", path.display()),
        })?;
    let mut writer = tokio::io::BufWriter::new(file);

    let mut stream = response.bytes_stream();
    let mut written: u64 = 0;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| PanelError::Malformed {
            detail: format!("the download broke off after {written} bytes ({e})"),
        })?;
        tokio::io::AsyncWriteExt::write_all(&mut writer, &chunk)
            .await
            .map_err(|e| PanelError::Local {
                detail: format!("could not write to {}: {e}", path.display()),
            })?;
        written += chunk.len() as u64;
    }
    tokio::io::AsyncWriteExt::flush(&mut writer)
        .await
        .map_err(|e| PanelError::Local {
            detail: format!("could not flush {}: {e}", path.display()),
        })?;

    Ok(written)
}
