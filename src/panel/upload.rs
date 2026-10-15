//! The Wings-side resumable-upload protocol (`HEAD` for the offset, `PATCH` for chunks).

use reqwest::StatusCode;

use crate::error::{PanelError, Result, extract_error_message};

use super::{PanelClient, transport_error};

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

impl PanelClient {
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
pub(super) fn with_upload_params(url: &str, directory: &str, file: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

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
