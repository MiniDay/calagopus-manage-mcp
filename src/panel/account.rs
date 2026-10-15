//! `GET /api/client/account` and the redirect diagnosis it needs.

use reqwest::Method;

use crate::error::{PanelError, Result};
use crate::model::{Account, AccountEnvelope};

use super::{PanelClient, transport_error};

impl PanelClient {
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
}

/// Whether two URLs address the same resource, tolerating normalization differences such
/// as a trailing slash. Used to notice that a request was redirected.
fn same_url(left: &str, right: &str) -> bool {
    match (url::Url::parse(left), url::Url::parse(right)) {
        (Ok(a), Ok(b)) => a == b,
        _ => left == right,
    }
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
}
