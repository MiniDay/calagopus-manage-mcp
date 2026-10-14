//! Thin client for the Calagopus **client** API (`/api/client/...`).
//!
//! Every endpoint used here was verified against the panel source
//! (`backend/src/routes/api/client/servers/…`). Authentication is
//! `Authorization: Bearer <user api key>`; no session cookie is involved, which is what
//! makes a standalone stdio MCP server possible.

use std::time::Duration;

use futures_util::StreamExt;
use reqwest::header::{ACCEPT, AUTHORIZATION};
use reqwest::{Client, Method, RequestBuilder, Response, StatusCode};
use serde::de::DeserializeOwned;

use crate::config::Config;
use crate::error::{PanelError, Result, extract_error_message};
use crate::model::{
    Account, AccountEnvelope, CommandPayload, CreateDirectoryPayload, DirectoryEntry,
    DirectoryListing, DownloadUrl, Pagination, PowerPayload, ResourceUsage, ResourcesEnvelope,
    Server, ServerEnvelope, ServersEnvelope, StatEnvelope, StatPayload, UploadUrl,
};

const USER_AGENT: &str = concat!("calagopus-mcp/", env!("CARGO_PKG_VERSION"));
/// Page size used when walking directories; matches the panel's own file manager.
pub const DIRECTORY_PAGE_SIZE: i64 = 100;

/// Outcome of a resumable-upload `PATCH`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchOutcome {
    /// Chunk accepted; the caller advances the offset by the chunk length.
    Accepted,
    /// The daemon rejected the offset because the file on disk has a different length.
    Conflict { offset: Option<u64> },
    /// The signed upload URL expired; fetch a fresh one and retry.
    TokenExpired,
}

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
            .read_timeout(Duration::from_secs(300))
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

    // ---------------------------------------------------------------- account

    /// Identify the owner of the API key. Used as a configuration self-check.
    ///
    /// A panel whose URL redirects — most commonly `http://` to `https://` behind Caddy or
    /// nginx — makes reqwest drop the `Authorization` header, so the panel answers 401 even
    /// though the key is fine. Turn that into an error that names the redirect target
    /// rather than blaming the key.
    pub async fn account(&self) -> Result<Account> {
        let requested = self.api_url("/account");
        let response = self
            .request(Method::GET, "/account")
            .send()
            .await
            .map_err(|e| transport_error(&self.base, e))?;
        let final_url = response.url().clone();

        let error = match self.decode::<AccountEnvelope>(response, None).await {
            Ok(envelope) => return Ok(envelope.user),
            Err(err) => err,
        };

        if matches!(error, PanelError::Unauthorized { .. })
            && !same_url(&requested, final_url.as_str())
        {
            return Err(PanelError::Invalid {
                detail: format!(
                    "the panel redirected the request from {requested} to {final_url}.\n\
                     Authorization headers are not resent to a different origin, so the \
                     redirected request arrived unauthenticated and was rejected as 401.\n\
                     Point CALAGOPUS_URL at the redirect target, including its scheme \
                     (usually `https://`)."
                ),
            });
        }

        Err(error)
    }

    // ---------------------------------------------------------------- servers

    /// List servers visible to the key.
    pub async fn list_servers(
        &self,
        search: Option<&str>,
        page: i64,
        per_page: i64,
    ) -> Result<Pagination<Server>> {
        let mut request = self.request(Method::GET, "/servers").query(&[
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
    pub async fn logs(&self, server: &str, lines: u32) -> Result<String> {
        let response = self
            .request(Method::GET, &format!("/servers/{server}/logs"))
            .query(&[("lines", lines.to_string())])
            .send()
            .await
            .map_err(|e| transport_error(&self.base, e))?;
        let response =
            map_status(self.base.clone(), response, Some("control.read-console")).await?;
        let text = response.text().await.map_err(|e| PanelError::Malformed {
            detail: format!("could not read the log response body ({e})"),
        })?;
        // The panel's live console carries the terminal colours the server wrote. They are
        // noise for an agent reading the text, and both the logs tool and the command
        // read-back come through here, so strip them once at the source.
        Ok(strip_ansi(&text))
    }

    // ------------------------------------------------------------------ files

    /// List one directory page.
    pub async fn list_directory(
        &self,
        server: &str,
        directory: &str,
        page: i64,
        per_page: i64,
    ) -> Result<DirectoryListing> {
        let response = self
            .request(Method::GET, &format!("/servers/{server}/files/list"))
            .query(&[
                ("directory", directory.to_string()),
                ("page", page.to_string()),
                ("per_page", per_page.to_string()),
            ])
            .send()
            .await
            .map_err(|e| transport_error(&self.base, e))?;
        self.decode(response, Some("files.read")).await
    }

    /// Stat entries inside `root`.
    pub async fn stat(
        &self,
        server: &str,
        root: &str,
        names: &[String],
    ) -> Result<Vec<DirectoryEntry>> {
        let response = self
            .request(Method::POST, &format!("/servers/{server}/files/stat"))
            .json(&StatPayload { root, files: names })
            .send()
            .await
            .map_err(|e| transport_error(&self.base, e))?;
        let envelope: StatEnvelope = self.decode(response, Some("files.read")).await?;
        Ok(envelope.entries)
    }

    /// Create a directory inside `root`.
    pub async fn create_directory(&self, server: &str, root: &str, name: &str) -> Result<()> {
        let response = self
            .request(
                Method::POST,
                &format!("/servers/{server}/files/create-directory"),
            )
            .json(&CreateDirectoryPayload { root, name })
            .send()
            .await
            .map_err(|e| transport_error(&self.base, e))?;
        self.accept_empty(response, Some("files.create")).await
    }

    /// Ask for a signed, single-use download URL on the node daemon.
    pub async fn download_url(
        &self,
        server: &str,
        root: &str,
        file: &str,
        directory: bool,
    ) -> Result<String> {
        let response = self
            .request(Method::GET, &format!("/servers/{server}/files/download"))
            .query(&[
                ("root", root.to_string()),
                ("files", file.to_string()),
                ("directory", directory.to_string()),
            ])
            .send()
            .await
            .map_err(|e| transport_error(&self.base, e))?;
        let envelope: DownloadUrl = self.decode(response, Some("files.read-content")).await?;
        Ok(envelope.url)
    }

    /// Ask for a signed resumable-upload URL bound to a destination directory and file.
    pub async fn upload_url(&self, server: &str, directory: &str, file: &str) -> Result<String> {
        let response = self
            .request(Method::GET, &format!("/servers/{server}/files/upload"))
            .send()
            .await
            .map_err(|e| transport_error(&self.base, e))?;
        let envelope: UploadUrl = self.decode(response, Some("files.create")).await?;
        Ok(with_upload_params(&envelope.url, directory, file))
    }

    /// Open a stream over `files/contents` (raw bytes, no archive wrapping).
    pub async fn contents(&self, server: &str, file: &str) -> Result<Response> {
        let response = self
            .request(Method::GET, &format!("/servers/{server}/files/contents"))
            .query(&[("file", file.to_string())])
            .send()
            .await
            .map_err(|e| transport_error(&self.base, e))?;
        map_status(self.base.clone(), response, Some("files.read-content")).await
    }

    /// Fetch a signed node URL. No panel credentials are attached — the URL carries its
    /// own short-lived token, and the daemon lives on a different host.
    pub async fn fetch_url(&self, url: &str) -> Result<Response> {
        let response = self
            .stream_http
            .get(url)
            .send()
            .await
            .map_err(|e| transport_error(url, e))?;
        map_status(url.to_string(), response, None).await
    }

    /// `HEAD` a resumable-upload URL to learn the current on-disk offset.
    ///
    /// A daemon that does not implement `HEAD` (or has no partial file yet) is treated as
    /// "start from zero", which is the correct behaviour for a fresh upload.
    pub async fn upload_offset(&self, url: &str) -> Result<u64> {
        let response =
            self.stream_http
                .head(url)
                .send()
                .await
                .map_err(|e| PanelError::Transport {
                    url: url.to_string(),
                    detail: e.to_string(),
                })?;
        if !response.status().is_success() {
            return Ok(0);
        }
        Ok(response
            .headers()
            .get("upload-offset")
            .and_then(|value| value.to_str().ok())
            .map(strip_boolean_prefix)
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0))
    }

    /// Append one chunk of a resumable upload.
    pub async fn upload_chunk(
        &self,
        url: &str,
        body: Vec<u8>,
        offset: u64,
        total: u64,
        is_last: bool,
    ) -> Result<PatchOutcome> {
        let mut request = self
            .stream_http
            .patch(url)
            .header("Content-Type", "application/offset+octet-stream")
            .header("Upload-Offset", offset.to_string())
            .header("Upload-Length", total.to_string());
        if is_last {
            request = request.header("Upload-Complete", "?1");
        }

        let response = request
            .body(body)
            .send()
            .await
            .map_err(|e| transport_error(url, e))?;

        let status = response.status();
        let next_offset = response
            .headers()
            .get("upload-offset")
            .and_then(|value| value.to_str().ok())
            .map(strip_boolean_prefix)
            .and_then(|value| value.parse::<u64>().ok());

        if status == StatusCode::UNAUTHORIZED {
            return Ok(PatchOutcome::TokenExpired);
        }
        if status == StatusCode::CONFLICT {
            return Ok(PatchOutcome::Conflict {
                offset: next_offset,
            });
        }
        if status.is_success() {
            return Ok(PatchOutcome::Accepted);
        }

        let detail = extract_error_message(&response.text().await.unwrap_or_default());
        Err(match status {
            StatusCode::PAYLOAD_TOO_LARGE => PanelError::Http {
                status: status.as_u16(),
                detail: format!(
                    "{detail}\nThe node refused this file as too large. Raise `api.upload_limit` on the node \
                     (and the panel's upload limit) or use SFTP for very large files."
                ),
            },
            _ => PanelError::Http {
                status: status.as_u16(),
                detail,
            },
        })
    }
}

/// Percent-encode set matching JavaScript's `encodeURIComponent`, which is what the
/// panel's own file manager uses when it appends `directory` / `file` to an upload URL.
/// Keeping the two in step means a path this server builds is always one the daemon
/// decodes exactly the way the web UI's would be.
const URI_COMPONENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// Append `directory` and `file` to a signed upload URL, preserving any existing query.
fn with_upload_params(url: &str, directory: &str, file: &str) -> String {
    let separator = if url.contains('?') { '&' } else { '?' };
    format!(
        "{url}{separator}directory={}&file={}",
        percent_encoding::utf8_percent_encode(directory, URI_COMPONENT),
        percent_encoding::utf8_percent_encode(file, URI_COMPONENT)
    )
}

/// The daemon reports offsets as `?123` in some responses; strip the boolean prefix.
fn strip_boolean_prefix(value: &str) -> &str {
    value.trim().trim_start_matches('?')
}

/// Whether two URLs address the same resource, tolerating normalization differences such
/// as a trailing slash. Used to notice that a request was redirected.
fn same_url(left: &str, right: &str) -> bool {
    match (url::Url::parse(left), url::Url::parse(right)) {
        (Ok(a), Ok(b)) => a == b,
        _ => left == right,
    }
}

/// Remove ANSI escape sequences from console text.
///
/// Handles the three forms a Java server's console emits: CSI (`ESC [ … final`), OSC
/// (`ESC ] … BEL` or `ESC ] … ESC \`) and the short charset/two-byte escapes. Written by
/// hand so the crate keeps its dependency list unchanged.
fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input.chars().peekable();

    while let Some(character) = rest.next() {
        if character != '\u{1b}' {
            out.push(character);
            continue;
        }

        match rest.peek().copied() {
            // CSI: parameters and intermediates, then one byte in 0x40..=0x7e.
            Some('[') => {
                rest.next();
                for byte in rest.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&byte) {
                        break;
                    }
                }
            }
            // OSC: anything up to BEL or the two-byte string terminator.
            Some(']') => {
                rest.next();
                while let Some(byte) = rest.next() {
                    if byte == '\u{7}' {
                        break;
                    }
                    if byte == '\u{1b}' && rest.peek() == Some(&'\\') {
                        rest.next();
                        break;
                    }
                }
            }
            // Charset designation (ESC ( B and friends) takes one further byte.
            Some('(' | ')' | '*' | '+' | '#' | '%') => {
                rest.next();
                rest.next();
            }
            // Any other two-byte escape.
            Some(_) => {
                rest.next();
            }
            None => {}
        }
    }

    out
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_url_tolerates_normalization() {
        assert!(same_url(
            "https://panel.example.com/api/client/account",
            "https://panel.example.com/api/client/account",
        ));
        // Parsing normalizes the scheme and host case, so those differences are tolerated.
        assert!(same_url(
            "HTTPS://Panel.Example.com/api/client/account",
            "https://panel.example.com/api/client/account",
        ));
        // A scheme change is a different origin, and that is what makes reqwest drop the
        // Authorization header — so it must not compare equal.
        assert!(!same_url(
            "http://panel.example.com/api/client/account",
            "https://panel.example.com/api/client/account",
        ));
    }

    #[test]
    fn strips_console_colours() {
        assert_eq!(
            strip_ansi("\u{1b}[33;1m[08:17:11 WARN]: hi\u{1b}[m\r\nplain"),
            "[08:17:11 WARN]: hi\r\nplain"
        );
        assert_eq!(strip_ansi("\u{1b}]0;window title\u{7}after"), "after");
        assert_eq!(strip_ansi("\u{1b}(Bcharset"), "charset");
        assert_eq!(strip_ansi("nothing to strip"), "nothing to strip");
        // A lone escape at the end must not panic or swallow text.
        assert_eq!(strip_ansi("tail\u{1b}"), "tail");
    }

    #[test]
    fn appends_upload_params() {
        let url = with_upload_params(
            "https://node.example.com/upload/file?token=abc",
            "/plugins",
            "My Plugin/config.yml",
        );
        assert!(url.starts_with("https://node.example.com/upload/file?token=abc&directory="));
        assert!(url.contains("&file="));
        // Both parameters must be percent-encoded, slashes included, exactly like the
        // panel's own file manager encodes them.
        assert!(url.contains("directory=%2Fplugins"));
        assert!(url.contains("file=My%20Plugin%2Fconfig.yml"));
    }

    #[test]
    fn appends_upload_params_to_url_without_query() {
        let url = with_upload_params("https://node.example.com/upload/file", "/", "a.txt");
        assert!(url.contains("?directory=%2F&file=a.txt"));
    }

    #[test]
    fn strips_boolean_prefixed_offsets() {
        assert_eq!(strip_boolean_prefix("?1024"), "1024");
        assert_eq!(strip_boolean_prefix("1024"), "1024");
    }
}
