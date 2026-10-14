//! Error type for everything that can go wrong while talking to a Calagopus panel.
//!
//! Messages are written to be actionable: an agent reading them should be able to tell
//! whether the API key is wrong, a permission is missing, or the server is simply not
//! in a state where the action makes sense.

use std::fmt;

#[derive(Debug)]
pub enum PanelError {
    /// The panel could not be reached at all (DNS, TCP, TLS, timeout).
    Transport { url: String, detail: String },
    /// HTTP 401 — key missing, invalid, expired, or disabled.
    Unauthorized { detail: String },
    /// HTTP 403 — key is valid but lacks a permission.
    Forbidden { detail: String },
    /// HTTP 404 — no such server, file, or endpoint.
    NotFound { detail: String },
    /// HTTP 409 — the server is suspended, installing, or transferring.
    Conflict { detail: String },
    /// HTTP 429 — rate limited.
    RateLimited { detail: String },
    /// Any other non-success status.
    Http { status: u16, detail: String },
    /// The panel answered with a body we could not make sense of.
    Malformed { detail: String },
    /// Something about the local filesystem or local path argument.
    Local { detail: String },
    /// The caller passed an argument we refuse to act on.
    Invalid { detail: String },
}

impl PanelError {
    /// The permission name to tell the user about, given the operation that failed.
    #[must_use]
    pub fn needs_permission(self, permission: &str) -> Self {
        match self {
            PanelError::Forbidden { detail } => PanelError::Forbidden {
                detail: format!(
                    "{detail}\nThe API key is valid but is missing the `{permission}` permission on this server. \
                     Edit the key under Account → API Keys and grant it, or create a new key with that permission."
                ),
            },
            other => other,
        }
    }

    /// True when retrying the same request could plausibly succeed.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            PanelError::Transport { .. } | PanelError::RateLimited { .. }
        )
    }
}

impl fmt::Display for PanelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PanelError::Transport { url, detail } => write!(
                f,
                "could not reach the Calagopus panel at {url}: {detail}\n\
                 Check that CALAGOPUS_URL points at a running panel and that this machine can reach it."
            ),
            PanelError::Unauthorized { detail } => write!(
                f,
                "the panel rejected the API key (HTTP 401): {detail}\n\
                 Check CALAGOPUS_API_KEY: keys are shown only once when created, and a disabled key is refused too."
            ),
            PanelError::Forbidden { detail } => write!(f, "permission denied (HTTP 403): {detail}"),
            PanelError::NotFound { detail } => write!(f, "not found (HTTP 404): {detail}"),
            PanelError::Conflict { detail } => {
                write!(f, "the server is unavailable (HTTP 409): {detail}")
            }
            PanelError::RateLimited { detail } => {
                write!(
                    f,
                    "the panel rate limited this request (HTTP 429): {detail}"
                )
            }
            PanelError::Http { status, detail } => {
                write!(f, "the panel returned HTTP {status}: {detail}")
            }
            PanelError::Malformed { detail } => write!(f, "unexpected panel response: {detail}"),
            PanelError::Local { detail } => write!(f, "{detail}"),
            PanelError::Invalid { detail } => write!(f, "{detail}"),
        }
    }
}

impl std::error::Error for PanelError {}

impl From<PanelError> for String {
    fn from(value: PanelError) -> Self {
        value.to_string()
    }
}

pub type Result<T> = std::result::Result<T, PanelError>;

/// Extract a human-readable message from a Calagopus error body.
///
/// The panel answers failures with `{"errors": ["…"]}` (see `shared::ApiError` in the
/// panel source); reverse proxies in front of it may instead return HTML, so fall back
/// to a truncated raw body.
pub fn extract_error_message(body: &str) -> String {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(body) {
        if let Some(errors) = value.get("errors").and_then(|e| e.as_array()) {
            let joined = errors
                .iter()
                .filter_map(|item| item.as_str())
                .collect::<Vec<_>>()
                .join("; ");
            if !joined.is_empty() {
                return joined;
            }
        }
        if let Some(message) = value.get("error").and_then(|e| e.as_str()) {
            return message.to_string();
        }
        if let Some(message) = value.get("message").and_then(|e| e.as_str()) {
            return message.to_string();
        }
    }

    let trimmed = body.trim();
    if trimmed.is_empty() {
        return "(no response body)".to_string();
    }
    let single_line: String = trimmed.split_whitespace().collect::<Vec<_>>().join(" ");
    if single_line.chars().count() > 300 {
        let cut: String = single_line.chars().take(300).collect();
        format!("{cut}…")
    } else {
        single_line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_panel_error_arrays() {
        assert_eq!(
            extract_error_message(r#"{"errors":["server not found"]}"#),
            "server not found"
        );
        assert_eq!(extract_error_message(r#"{"errors":["a","b"]}"#), "a; b");
    }

    #[test]
    fn falls_back_to_raw_bodies() {
        assert_eq!(
            extract_error_message("<html>502</html>"),
            "<html>502</html>"
        );
        assert_eq!(extract_error_message("   "), "(no response body)");
    }

    #[test]
    fn permission_hint_is_appended_once() {
        let err = PanelError::Forbidden {
            detail: "nope".into(),
        }
        .needs_permission("control.console");
        let text = err.to_string();
        assert!(text.contains("control.console"));
    }
}
